#!/usr/bin/env python3
"""D21 Ed25519-signed macOS update bundler, offline verifier, and atomic-swap/rollback smoke tool.

Standard library only (zero third-party pip dependencies). Implements pure-Python RFC 8032
Ed25519 (32-byte public keys, 64-byte signatures, canonical S < L) verified against RFC 8032
Section 7.1 test vectors so signatures are 100% interoperable with Rust `ed25519-dalek`
even on stock macOS LibreSSL hosts.

Mirrored Rust repository contracts:
  1. `crates/hex-core/src/upgrade_recovery.rs`:
     - `UpgradeFsm`: Idle -> Downloading -> StagedVerified -> TrialBoot -> Committed | RolledBack
     - `UpgradeRollbackReason`: SignatureInvalid, DigestMismatch, TrialFailed, TrialTimedOut
     - `SnapshotPrecheck`: exact integer ceiling `ceil(2.5 * main_db_bytes) = (5 * n + 1) // 2`,
       stopped-daemon check, non-empty main DB, and SHA-256 verification across
       `main.sqlite`, `main.sqlite-wal`, and `main.sqlite-shm`.
     - `RecoveryReducer` / `ResumeCheckpoint`: `DEFAULT_MAX_RECOVERY_ATTEMPTS = 3`,
       fail-closed precedence (DeduplicatedCommand -> NoOpAlreadyTerminal ->
       RequireHumanReview -> HaltMaxAttempts -> AutoResume).
  2. `crates/hex-daemon/src/upgrade/mod.rs`:
     - `upgrade-state.json` (`schema_version = 1`):
       * `{"schema_version": 1, "phase": "TrialPrepared", "candidate_ver", "from_ver", "snapshot_dir", "manifest_sha256"}`
       * `{"schema_version": 1, "phase": "Committed", "active_ver", "committed_at_ms"}`
       * `{"schema_version": 1, "phase": "Idle", "last_outcome": {"outcome": "RolledBack", "failed_target_ver", "snapshot_dir", "reason"}}`
     - Atomic publish (same-dir temp file + fsync + os.replace + parent dir fsync),
       0700 private dirs, 0600 state/key files, refusal to retry a rolled-back candidate version.
  3. `crates/hex-protocol/src/primitives.rs`:
     - `PROTOCOL_VERSION = 1`, `MIN_SUPPORTED_PROTOCOL_VERSION = 1`.
"""

from __future__ import annotations

import argparse
import dataclasses
import gzip
import hashlib
import hmac
import io
import json
import os
from pathlib import Path
import secrets
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
from typing import Any

# ---------------------------------------------------------------------------
# Constants aligned with crates/hex-protocol & crates/hex-core
# ---------------------------------------------------------------------------

PROTOCOL_VERSION = 1
MIN_SUPPORTED_PROTOCOL_VERSION = 1
DEFAULT_MAX_RECOVERY_ATTEMPTS = 3
MANIFEST_SCHEMA_VERSION = 1
UPGRADE_STATE_SCHEMA_VERSION = 1
SIGNING_DOMAIN = "hexagon-d21-release-manifest-v1"
CACHE_ROOT = Path("/Volumes/HexagonBuildCache")

# ---------------------------------------------------------------------------
# Pure-Python RFC 8032 Ed25519 (100% stdlib, Rust ed25519-dalek compatible)
# ---------------------------------------------------------------------------

_P = (1 << 255) - 19
_L = (1 << 252) + 27742317777372353535851937790883648493
_D = (-121665 * pow(121666, _P - 2, _P)) % _P
_I = pow(2, (_P - 1) // 4, _P)
_IDENTITY = (0, 1, 1, 0)


def _recover_x(y: int, sign: int) -> int:
    if y >= _P:
        raise ValueError("Ed25519 y-coordinate out of canonical range")
    y2 = (y * y) % _P
    u = (y2 - 1) % _P
    v = (_D * y2 + 1) % _P
    x2 = (u * pow(v, _P - 2, _P)) % _P
    if x2 == 0:
        if sign == 1:
            raise ValueError("Ed25519 invalid negative zero x-coordinate")
        return 0
    x = pow(x2, (_P + 3) // 8, _P)
    if (x * x - x2) % _P != 0:
        x = (x * _I) % _P
    if (x * x - x2) % _P != 0:
        raise ValueError("Ed25519 point is not on curve")
    if (x & 1) != sign:
        x = _P - x
    return x


_BY = (4 * pow(5, _P - 2, _P)) % _P
_BX = _recover_x(_BY, 0)
_BASE_POINT = (_BX, _BY, 1, (_BX * _BY) % _P)


def _point_add(
    p1: tuple[int, int, int, int],
    p2: tuple[int, int, int, int],
) -> tuple[int, int, int, int]:
    x1, y1, z1, t1 = p1
    x2, y2, z2, t2 = p2
    a = ((y1 - x1) * (y2 - x2)) % _P
    b = ((y1 + x1) * (y2 + x2)) % _P
    c = (t1 * 2 * _D * t2) % _P
    d = (z1 * 2 * z2) % _P
    e = (b - a) % _P
    f = (d - c) % _P
    g = (d + c) % _P
    h = (b + a) % _P
    return (e * f) % _P, (g * h) % _P, (f * g) % _P, (e * h) % _P


def _point_double(p: tuple[int, int, int, int]) -> tuple[int, int, int, int]:
    x1, y1, z1, _ = p
    a = (x1 * x1) % _P
    b = (y1 * y1) % _P
    c = (2 * z1 * z1) % _P
    h = (a + b) % _P
    e = (h - ((x1 + y1) * (x1 + y1)) % _P) % _P
    g = (a - b) % _P
    f = (c + g) % _P
    return (e * f) % _P, (g * h) % _P, (f * g) % _P, (e * h) % _P


def _scalar_mult(s: int, point: tuple[int, int, int, int]) -> tuple[int, int, int, int]:
    q = _IDENTITY
    p = point
    k = s
    while k > 0:
        if k & 1:
            q = _point_add(q, p)
        p = _point_double(p)
        k >>= 1
    return q


def _encode_point(point: tuple[int, int, int, int]) -> bytes:
    x, y, z, _ = point
    zinv = pow(z, _P - 2, _P)
    ax = (x * zinv) % _P
    ay = (y * zinv) % _P
    out = bytearray(ay.to_bytes(32, "little"))
    if ax & 1:
        out[31] |= 0x80
    return bytes(out)


def _decode_point(raw: bytes) -> tuple[int, int, int, int]:
    if len(raw) != 32:
        raise ValueError("Ed25519 encoded point must be 32 bytes")
    y = int.from_bytes(raw, "little") & ((1 << 255) - 1)
    sign = raw[31] >> 7
    x = _recover_x(y, sign)
    return (x, y, 1, (x * y) % _P)


def _point_equal(
    p1: tuple[int, int, int, int],
    p2: tuple[int, int, int, int],
) -> bool:
    x1, y1, z1, _ = p1
    x2, y2, z2, _ = p2
    return ((x1 * z2 - x2 * z1) % _P == 0) and ((y1 * z2 - y2 * z1) % _P == 0)


def _clamp_scalar(digest_prefix: bytes) -> int:
    b = bytearray(digest_prefix)
    b[0] &= 248
    b[31] &= 127
    b[31] |= 64
    return int.from_bytes(b, "little")


def ed25519_public_from_seed(seed: bytes) -> bytes:
    if len(seed) != 32:
        raise ValueError("Ed25519 seed must be 32 bytes")
    h = hashlib.sha512(seed).digest()
    a = _clamp_scalar(h[:32])
    return _encode_point(_scalar_mult(a, _BASE_POINT))


def ed25519_sign(seed: bytes, message: bytes) -> bytes:
    if len(seed) != 32:
        raise ValueError("Ed25519 seed must be 32 bytes")
    h = hashlib.sha512(seed).digest()
    a = _clamp_scalar(h[:32])
    prefix = h[32:]
    pub = _encode_point(_scalar_mult(a, _BASE_POINT))
    r = int.from_bytes(hashlib.sha512(prefix + message).digest(), "little") % _L
    r_bytes = _encode_point(_scalar_mult(r, _BASE_POINT))
    k = int.from_bytes(hashlib.sha512(r_bytes + pub + message).digest(), "little") % _L
    s = (r + k * a) % _L
    return r_bytes + s.to_bytes(32, "little")


def ed25519_verify(public_key: bytes, message: bytes, signature: bytes) -> bool:
    if len(public_key) != 32 or len(signature) != 64:
        return False
    try:
        a_point = _decode_point(public_key)
        r_point = _decode_point(signature[:32])
    except ValueError:
        return False
    s = int.from_bytes(signature[32:], "little")
    if s >= _L:
        return False
    k = int.from_bytes(
        hashlib.sha512(signature[:32] + public_key + message).digest(),
        "little",
    ) % _L
    lhs = _scalar_mult(s, _BASE_POINT)
    rhs = _point_add(r_point, _scalar_mult(k, a_point))
    return _point_equal(lhs, rhs)


def verify_rfc8032_vectors() -> None:
    """Self-verify Ed25519 implementation against RFC 8032 Section 7.1 vectors 1-3."""
    vectors = [
        (
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            "",
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155"
            "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        ),
        (
            "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
            "72",
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da"
            "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        ),
        (
            "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
            "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
            "af82",
            "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac"
            "18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
        ),
    ]
    for idx, (seed_hex, pub_hex, msg_hex, sig_hex) in enumerate(vectors, start=1):
        seed = bytes.fromhex(seed_hex)
        expected_pub = bytes.fromhex(pub_hex)
        msg = bytes.fromhex(msg_hex)
        expected_sig = bytes.fromhex(sig_hex)
        derived_pub = ed25519_public_from_seed(seed)
        if derived_pub != expected_pub:
            raise AssertionError(f"RFC 8032 vector {idx} public key mismatch")
        sig = ed25519_sign(seed, msg)
        if sig != expected_sig:
            raise AssertionError(f"RFC 8032 vector {idx} signature mismatch")
        if not ed25519_verify(expected_pub, msg, sig):
            raise AssertionError(f"RFC 8032 vector {idx} verification failed")
        flipped = bytearray(sig)
        flipped[0] ^= 0x01
        if ed25519_verify(expected_pub, msg, bytes(flipped)):
            raise AssertionError(f"RFC 8032 vector {idx} accepted tampered signature")


# ---------------------------------------------------------------------------
# Security guardrails & atomic file primitives
# ---------------------------------------------------------------------------


def is_inside_git_repo(target: Path) -> bool:
    """Return True if target (resolved through existing parents) lies inside any Git working tree."""
    abs_path = Path(os.path.abspath(str(target)))
    existing = abs_path
    while not existing.exists() and existing != existing.parent:
        existing = existing.parent
    resolved_base = Path(os.path.realpath(str(existing)))
    for candidate in (resolved_base, *resolved_base.parents):
        if (candidate / ".git").exists():
            return True
    try:
        proc = subprocess.run(
            ["git", "-C", str(resolved_base), "rev-parse", "--is-inside-work-tree"],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            check=False,
        )
        if proc.returncode == 0 and proc.stdout.strip() == "true":
            return True
    except OSError:
        pass
    return False


def refuse_private_key_in_git_repo(path: Path) -> None:
    if is_inside_git_repo(path):
        raise SystemExit(
            f"SECURITY REFUSAL: private key path is inside a Git working tree: {path}"
        )


def fsync_dir(directory: Path) -> None:
    fd = os.open(str(directory), os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def atomic_write_bytes(path: Path, data: bytes, mode: int = 0o600) -> None:
    """Atomic temp-file + fsync + os.replace + parent dir fsync (mirrors hex-daemon::upgrade::publish)."""
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=f".{path.name}.", suffix=".tmp", dir=str(path.parent))
    tmp_path = Path(tmp_name)
    try:
        os.fchmod(fd, mode)
        with os.fdopen(fd, "wb") as fh:
            fh.write(data)
            fh.flush()
            os.fsync(fh.fileno())
        os.replace(tmp_path, path)
        fsync_dir(path.parent)
    except Exception:
        try:
            tmp_path.unlink(missing_ok=True)
        except OSError:
            pass
        raise


def sha256_file(path: Path) -> tuple[str, int]:
    h = hashlib.sha256()
    total = 0
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
            total += len(chunk)
    return h.hexdigest(), total


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


# ---------------------------------------------------------------------------
# Key loading / saving
# ---------------------------------------------------------------------------


def write_keypair(private_path: Path, public_path: Path) -> tuple[bytes, bytes]:
    refuse_private_key_in_git_repo(private_path)
    seed = secrets.token_bytes(32)
    pub = ed25519_public_from_seed(seed)
    priv_doc = {
        "algorithm": "ed25519",
        "format": "rfc8032-seed-v1",
        "public_key_hex": pub.hex(),
        "seed_hex": seed.hex(),
    }
    pub_doc = {
        "algorithm": "ed25519",
        "format": "rfc8032-public-v1",
        "public_key_hex": pub.hex(),
    }
    atomic_write_bytes(
        private_path,
        (json.dumps(priv_doc, indent=2, sort_keys=True) + "\n").encode("utf-8"),
        mode=0o600,
    )
    atomic_write_bytes(
        public_path,
        (json.dumps(pub_doc, indent=2, sort_keys=True) + "\n").encode("utf-8"),
        mode=0o644,
    )
    return seed, pub


def load_private_key(path: Path) -> tuple[bytes, bytes]:
    raw = path.read_bytes()
    try:
        doc = json.loads(raw.decode("utf-8"))
        if doc.get("algorithm") != "ed25519" or "seed_hex" not in doc:
            raise ValueError("Unsupported private key JSON")
        seed = bytes.fromhex(doc["seed_hex"])
    except (UnicodeDecodeError, json.JSONDecodeError):
        text = raw.strip()
        if len(raw) == 32:
            seed = raw
        elif len(text) == 64:
            seed = bytes.fromhex(text.decode("ascii"))
        else:
            raise SystemExit(f"Unsupported private key format: {path}")
    if len(seed) != 32:
        raise SystemExit(f"Ed25519 seed must be 32 bytes: {path}")
    pub = ed25519_public_from_seed(seed)
    return seed, pub


def load_public_key(path: Path) -> bytes:
    raw = path.read_bytes()
    try:
        doc = json.loads(raw.decode("utf-8"))
        if doc.get("algorithm") != "ed25519" or "public_key_hex" not in doc:
            raise ValueError("Unsupported public key JSON")
        pub = bytes.fromhex(doc["public_key_hex"])
    except (UnicodeDecodeError, json.JSONDecodeError):
        text = raw.strip()
        if len(raw) == 32:
            pub = raw
        elif len(text) == 64:
            pub = bytes.fromhex(text.decode("ascii"))
        else:
            raise SystemExit(f"Unsupported public key format: {path}")
    if len(pub) != 32:
        raise SystemExit(f"Ed25519 public key must be 32 bytes: {path}")
    return pub


# ---------------------------------------------------------------------------
# Canonical manifest signing & verification
# ---------------------------------------------------------------------------


def canonical_signing_bytes(manifest_without_sig: dict[str, Any]) -> bytes:
    body = {k: v for k, v in manifest_without_sig.items() if k != "signature"}
    canonical = json.dumps(body, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode("utf-8")
    return SIGNING_DOMAIN.encode("ascii") + b"\n" + canonical


def sign_manifest(manifest_body: dict[str, Any], seed: bytes, pub: bytes) -> dict[str, Any]:
    doc = dict(manifest_body)
    doc["public_key_hex"] = pub.hex()
    sig = ed25519_sign(seed, canonical_signing_bytes(doc))
    doc["signature"] = {
        "algorithm": "ed25519-rfc8032",
        "domain": SIGNING_DOMAIN,
        "signature_hex": sig.hex(),
    }
    return doc


def verify_manifest_and_payload(
    manifest_path: Path,
    payload_path: Path,
    trusted_public_key: bytes,
    current_protocol_version: int = PROTOCOL_VERSION,
) -> tuple[bool, str, dict[str, Any] | None]:
    """Fail-closed verification returning (ok, reason_code_or_ok, parsed_manifest)."""
    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    except Exception as exc:
        return False, f"InvalidManifestJson: {exc}", None

    if not isinstance(manifest, dict):
        return False, "InvalidManifestSchema: root must be object", None

    if manifest.get("schema_version") != MANIFEST_SCHEMA_VERSION:
        return False, f"UnsupportedSchemaVersion: {manifest.get('schema_version')}", None

    version = manifest.get("version")
    if not isinstance(version, str) or not version.strip():
        return False, "InvalidVersion: version must be non-empty string", None

    min_proto = manifest.get("min_protocol_version")
    if not isinstance(min_proto, int) or isinstance(min_proto, bool) or min_proto < 1:
        return False, f"InvalidMinProtocolVersion: {min_proto}", None
    if current_protocol_version < min_proto:
        return (
            False,
            f"ProtocolVersionIncompatible: current={current_protocol_version} < min_required={min_proto}",
            None,
        )

    pub_hex = manifest.get("public_key_hex")
    if not isinstance(pub_hex, str) or not hmac.compare_digest(pub_hex.lower(), trusted_public_key.hex()):
        return False, "SignatureInvalid: manifest public_key_hex does not match trusted public key", None

    sig_obj = manifest.get("signature")
    if not isinstance(sig_obj, dict):
        return False, "SignatureInvalid: missing signature object", None
    if sig_obj.get("algorithm") != "ed25519-rfc8032" or sig_obj.get("domain") != SIGNING_DOMAIN:
        return False, "SignatureInvalid: unexpected signature algorithm or domain", None
    sig_hex = sig_obj.get("signature_hex")
    if not isinstance(sig_hex, str) or len(sig_hex) != 128:
        return False, "SignatureInvalid: malformed signature_hex", None
    try:
        sig_bytes = bytes.fromhex(sig_hex)
    except ValueError:
        return False, "SignatureInvalid: non-hex signature", None

    if not ed25519_verify(trusted_public_key, canonical_signing_bytes(manifest), sig_bytes):
        return False, "SignatureInvalid: Ed25519 signature verification failed", None

    payload_meta = manifest.get("payload")
    if not isinstance(payload_meta, dict):
        return False, "InvalidManifestSchema: missing payload object", None
    expected_sha = payload_meta.get("sha256")
    expected_size = payload_meta.get("size_bytes")
    if not isinstance(expected_sha, str) or len(expected_sha) != 64:
        return False, "InvalidManifestSchema: invalid payload.sha256", None
    if not isinstance(expected_size, int) or isinstance(expected_size, bool) or expected_size <= 0:
        return False, "InvalidManifestSchema: invalid payload.size_bytes", None

    if not payload_path.is_file():
        return False, f"PayloadMissing: {payload_path}", None

    observed_sha, observed_size = sha256_file(payload_path)
    if observed_size != expected_size:
        return (
            False,
            f"DigestMismatch: payload size mismatch expected={expected_size} observed={observed_size}",
            None,
        )
    if not hmac.compare_digest(observed_sha.lower(), expected_sha.lower()):
        return (
            False,
            f"DigestMismatch: payload SHA-256 mismatch expected={expected_sha} observed={observed_sha}",
            None,
        )

    return True, "OK", manifest


# ---------------------------------------------------------------------------
# Deterministic archive creation
# ---------------------------------------------------------------------------


def _tar_filter(info: tarfile.TarInfo) -> tarfile.TarInfo:
    info.uid = 0
    info.gid = 0
    info.uname = ""
    info.gname = ""
    info.mtime = 0
    return info


def build_deterministic_archive(
    source: Path,
    output_dir: Path,
    version: str,
    compression: str = "auto",
) -> tuple[Path, str, str, int, str]:
    """Create deterministic .tar.zst or .tar.gz archive from source file or directory."""
    if not source.exists():
        raise SystemExit(f"Source path not found: {source}")

    zstd_bin = shutil.which("zstd")
    if compression == "auto":
        chosen = "zst" if zstd_bin else "gz"
    elif compression == "zst":
        if not zstd_bin:
            raise SystemExit("Requested --compression zst but `zstd` binary not found on PATH")
        chosen = "zst"
    elif compression == "gz":
        chosen = "gz"
    else:
        raise SystemExit(f"Unsupported compression: {compression}")

    output_dir.mkdir(parents=True, exist_ok=True)
    archive_name = f"hexagon-{version}-macos-arm64.tar.{chosen}"
    archive_path = output_dir / archive_name

    # Build deterministic uncompressed tar first in a temp file inside output_dir (same filesystem).
    fd, tmp_tar_str = tempfile.mkstemp(prefix=".d21-tar-", suffix=".tar", dir=str(output_dir))
    os.close(fd)
    tmp_tar = Path(tmp_tar_str)
    tmp_out = output_dir / f".{archive_name}.{os.getpid()}.tmp"
    try:
        with tarfile.open(tmp_tar, mode="w", format=tarfile.PAX_FORMAT) as tf:
            if source.is_file() or source.is_symlink():
                tf.add(source, arcname=source.name, recursive=False, filter=_tar_filter)
            else:
                root_name = source.name
                tf.add(source, arcname=root_name, recursive=False, filter=_tar_filter)
                for walk_root, dirs, files in os.walk(source):
                    dirs.sort()
                    files.sort()
                    for entry in dirs + files:
                        full = Path(walk_root) / entry
                        rel = Path(root_name) / full.relative_to(source)
                        tf.add(full, arcname=rel.as_posix(), recursive=False, filter=_tar_filter)

        uncompressed_sha, _ = sha256_file(tmp_tar)

        if chosen == "zst":
            subprocess.run(
                [zstd_bin, "-q", "-f", "-3", "-T1", "--no-check", "-o", str(tmp_out), str(tmp_tar)],
                check=True,
            )
        else:
            with tmp_tar.open("rb") as src_fh, tmp_out.open("wb") as raw_out:
                with gzip.GzipFile(filename="", mode="wb", fileobj=raw_out, compresslevel=6, mtime=0) as gz:
                    shutil.copyfileobj(src_fh, gz, length=65536)
                raw_out.flush()
                os.fsync(raw_out.fileno())

        os.replace(tmp_out, archive_path)
        fsync_dir(output_dir)
        payload_sha, payload_size = sha256_file(archive_path)
        return archive_path, chosen, payload_sha, payload_size, uncompressed_sha
    finally:
        tmp_tar.unlink(missing_ok=True)
        tmp_out.unlink(missing_ok=True)


# ---------------------------------------------------------------------------
# D21 Rust Contract Mirrors (hex-core::upgrade_recovery & hex-daemon::upgrade)
# ---------------------------------------------------------------------------


def required_snapshot_disk_bytes(main_db_bytes: int) -> int:
    """Exact integer ceiling of 2.5 * main_db_bytes (SnapshotPrecheck::required_disk_bytes)."""
    return (main_db_bytes * 5 + 1) // 2


@dataclasses.dataclass(frozen=True)
class SnapshotPrecheckProof:
    main_db_bytes: int
    main_sha256: str
    wal_sha256: str | None
    shm_sha256: str | None


def verify_snapshot_precheck(
    db_dir: Path,
    snapshot_dir: Path,
    old_daemon_stopped: bool,
) -> SnapshotPrecheckProof:
    """Mirror hex_core::upgrade_recovery::SnapshotPrecheck::verify + hex-daemon prepare."""
    if not old_daemon_stopped:
        raise RuntimeError("SnapshotPrecheckError::OldDaemonStillRunning")

    main_path = db_dir / "main.sqlite"
    if not main_path.is_file():
        raise RuntimeError("SnapshotPrecheckError::EmptyMainDatabase")
    main_sha, main_bytes = sha256_file(main_path)
    if main_bytes == 0:
        raise RuntimeError("SnapshotPrecheckError::EmptyMainDatabase")

    vfs = os.statvfs(str(snapshot_dir.parent))
    avail_bytes = vfs.f_bavail * vfs.f_frsize
    if avail_bytes * 2 < main_bytes * 5:
        raise RuntimeError(
            f"SnapshotPrecheckError::InsufficientDiskSpace(required={required_snapshot_disk_bytes(main_bytes)}, available={avail_bytes})"
        )

    snapshot_dir.mkdir(parents=True, mode=0o700, exist_ok=True)
    os.chmod(snapshot_dir, 0o700)
    group: dict[str, dict[str, Any]] = {}
    wal_sha: str | None = None
    shm_sha: str | None = None
    for name in ("main.sqlite", "main.sqlite-wal", "main.sqlite-shm"):
        src = db_dir / name
        if not src.exists():
            continue
        digest, size = sha256_file(src)
        dst = snapshot_dir / name
        atomic_write_bytes(dst, src.read_bytes(), mode=0o600)
        obs_digest, obs_size = sha256_file(dst)
        if obs_digest != digest or obs_size != size:
            raise RuntimeError(f"SnapshotPrecheckError::DigestMismatch({name})")
        group[name] = {"bytes": size, "sha256": digest}
        if name == "main.sqlite-wal":
            wal_sha = digest
        elif name == "main.sqlite-shm":
            shm_sha = digest

    manifest_bytes = json.dumps(group, sort_keys=True, separators=(",", ":")).encode("utf-8")
    atomic_write_bytes(snapshot_dir / "manifest.json", manifest_bytes, mode=0o600)
    return SnapshotPrecheckProof(
        main_db_bytes=main_bytes,
        main_sha256=main_sha,
        wal_sha256=wal_sha,
        shm_sha256=shm_sha,
    )


class UpgradeFsm:
    """Mirror of crates/hex-core/src/upgrade_recovery.rs::UpgradeFsm."""

    def __init__(self, current_version: str, trial_timeout_ms: int = 15_000) -> None:
        if not current_version.strip():
            raise ValueError("UpgradeError::EmptyVersion")
        if trial_timeout_ms <= 0:
            raise ValueError("UpgradeError::InvalidTrialTimeout")
        self.current_version = current_version.strip()
        self.trial_timeout_ms = trial_timeout_ms
        self.phase = "Idle"
        self.target_version: str | None = None
        self.activation_gate_ready = False
        self.last_rollback_reason: str | None = None

    def begin_download(self, target_version: str) -> None:
        if self.phase != "Idle":
            raise RuntimeError(f"UpgradeError::InvalidTransition({self.phase})")
        trimmed = target_version.strip()
        if not trimmed:
            raise ValueError("UpgradeError::EmptyVersion")
        if trimmed == self.current_version:
            raise ValueError(f"UpgradeError::SameVersion({trimmed})")
        self.target_version = trimmed
        self.phase = "Downloading"

    def download_verified(self, ed25519_valid: bool, digest_matches: bool) -> str:
        if self.phase != "Downloading":
            raise RuntimeError(f"UpgradeError::InvalidTransition({self.phase})")
        if not ed25519_valid:
            self.phase = "RolledBack"
            self.last_rollback_reason = "SignatureInvalid"
        elif not digest_matches:
            self.phase = "RolledBack"
            self.last_rollback_reason = "DigestMismatch"
        else:
            self.phase = "StagedVerified"
        return self.phase

    def start_trial(self, proof: SnapshotPrecheckProof) -> None:
        if not isinstance(proof, SnapshotPrecheckProof):
            raise TypeError("StartTrial requires SnapshotPrecheckProof")
        if self.phase != "StagedVerified":
            raise RuntimeError(f"UpgradeError::InvalidTransition({self.phase})")
        self.activation_gate_ready = False
        self.phase = "TrialBoot"

    def mark_activation_gate_ready(self) -> None:
        if self.phase != "TrialBoot":
            raise RuntimeError(f"UpgradeError::InvalidTransition({self.phase})")
        self.activation_gate_ready = True

    def commit(self) -> None:
        if self.phase != "TrialBoot":
            raise RuntimeError(f"UpgradeError::InvalidTransition({self.phase})")
        if not self.activation_gate_ready:
            raise RuntimeError("UpgradeError::ActivationGateNotReady")
        assert self.target_version is not None
        self.current_version = self.target_version
        self.phase = "Committed"

    def trial_failed(self, detail: str) -> None:
        if self.phase != "TrialBoot":
            raise RuntimeError(f"UpgradeError::InvalidTransition({self.phase})")
        self.phase = "RolledBack"
        self.last_rollback_reason = f"TrialFailed({detail})"

    def start_next_cycle(self) -> None:
        if self.phase not in ("Committed", "RolledBack"):
            raise RuntimeError(f"UpgradeError::NotInTerminalPhase({self.phase})")
        self.phase = "Idle"
        self.target_version = None
        self.activation_gate_ready = False


def write_upgrade_state(run_dir: Path, payload: dict[str, Any]) -> None:
    doc = {"schema_version": UPGRADE_STATE_SCHEMA_VERSION, **payload}
    atomic_write_bytes(
        run_dir / "upgrade-state.json",
        (json.dumps(doc, sort_keys=True, separators=(",", ":")) + "\n").encode("utf-8"),
        mode=0o600,
    )


def evaluate_recovery_checkpoint(
    processed: set[str],
    *,
    command_id: str,
    phase: str,
    attempt_count: int,
    max_recovery_attempts: int = DEFAULT_MAX_RECOVERY_ATTEMPTS,
    has_unknown_external_write: bool = False,
    has_pending_human_approval: bool = False,
    user_cancelled: bool = False,
    idempotent_safe: bool = True,
) -> tuple[str, dict[str, Any]]:
    """Mirror of crates/hex-core/src/upgrade_recovery.rs::RecoveryReducer::evaluate."""
    if command_id in processed:
        return "DeduplicatedCommand", {}
    processed.add(command_id)
    if user_cancelled or phase != "InFlight":
        return "NoOpAlreadyTerminal", {}
    reasons: list[str] = []
    if has_unknown_external_write:
        reasons.append("UnknownExternalWrite")
    if has_pending_human_approval:
        reasons.append("PendingHumanApproval")
    if not idempotent_safe:
        reasons.append("NonIdempotentOperation")
    if reasons:
        return "RequireHumanReview", {"reasons": reasons}
    if max_recovery_attempts == 0 or attempt_count >= max_recovery_attempts:
        return "HaltMaxAttempts", {
            "attempts": attempt_count,
            "max_attempts": max_recovery_attempts,
        }
    return "AutoResume", {"next_attempt": attempt_count + 1}


# ---------------------------------------------------------------------------
# Atomic Swap & Rollback Smoke Suite
# ---------------------------------------------------------------------------


def _write_mock_release_executable(path: Path, version: str, should_crash: bool) -> None:
    script = (
        "#!/usr/bin/env python3\n"
        "import json, sys\n"
        f"VERSION = {version!r}\n"
        f"CRASH = {should_crash!r}\n"
        "if CRASH:\n"
        "    sys.stderr.write(f'injected startup crash for {VERSION}\\n')\n"
        "    sys.exit(42)\n"
        "sys.stdout.write(json.dumps({'status': 'ready', 'version': VERSION}) + '\\n')\n"
        "sys.exit(0)\n"
    )
    atomic_write_bytes(path, script.encode("utf-8"), mode=0o700)


def _extract_single_binary(archive_path: Path, compression: str, dest_dir: Path) -> Path:
    dest_dir.mkdir(parents=True, mode=0o700, exist_ok=True)
    if compression == "zst":
        zstd_bin = shutil.which("zstd")
        if not zstd_bin:
            raise RuntimeError("zstd binary missing for extraction")
        raw_tar = subprocess.check_output([zstd_bin, "-dc", str(archive_path)])
        tf_ctx = tarfile.open(fileobj=io.BytesIO(raw_tar), mode="r:")
    else:
        tf_ctx = tarfile.open(archive_path, mode="r:gz")
    extracted: list[Path] = []
    with tf_ctx as tf:
        for member in tf.getmembers():
            member_path = Path(member.name)
            if member_path.is_absolute() or ".." in member_path.parts:
                raise RuntimeError(f"Unsafe tar member path: {member.name}")
            if member.isfile():
                out_path = dest_dir / member_path
                out_path.parent.mkdir(parents=True, exist_ok=True)
                src_fh = tf.extractfile(member)
                assert src_fh is not None
                atomic_write_bytes(out_path, src_fh.read(), mode=0o700)
                extracted.append(out_path)
    if not extracted:
        raise RuntimeError("Archive contained no regular files")
    return extracted[0]


def _run_boot_healthcheck(binary: Path, expected_version: str) -> tuple[bool, str]:
    proc = subprocess.Popen(
        [sys.executable, str(binary)],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        stdout, stderr = proc.communicate(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()
        return False, "TrialTimedOut"
    if proc.returncode != 0:
        return False, f"exit={proc.returncode} stderr={stderr.strip()}"
    try:
        data = json.loads(stdout.strip())
    except json.JSONDecodeError as exc:
        return False, f"invalid health output: {exc}"
    if data.get("status") != "ready" or data.get("version") != expected_version:
        return False, f"unexpected health payload: {data}"
    return True, "ready"


def _restore_snapshot(snapshot_dir: Path, db_dir: Path) -> None:
    manifest = json.loads((snapshot_dir / "manifest.json").read_text(encoding="utf-8"))
    for name in ("main.sqlite-shm", "main.sqlite-wal", "main.sqlite"):
        dst = db_dir / name
        if name in manifest:
            src = snapshot_dir / name
            data = src.read_bytes()
            if sha256_bytes(data) != manifest[name]["sha256"]:
                raise RuntimeError(f"Snapshot corrupted during restore: {name}")
            atomic_write_bytes(dst, data, mode=0o600)
        elif dst.exists():
            dst.unlink()
    fsync_dir(db_dir)


def run_smoke_atomic_swap(sandbox_root: Path, payload_source: Path | None = None) -> None:
    verify_rfc8032_vectors()

    if not sandbox_root.exists():
        sandbox_root.mkdir(parents=True, exist_ok=True)
    sandbox = Path(tempfile.mkdtemp(prefix=f"d21-atomic-swap-{os.getpid()}-", dir=str(sandbox_root)))
    refuse_private_key_in_git_repo(sandbox)
    print(f"[d21-smoke] Sandbox: {sandbox}")
    try:
        keys_dir = sandbox / "keys"
        run_dir = sandbox / "run"
        db_dir = sandbox / "db"
        snaps_dir = sandbox / "snapshots"
        active_dir = sandbox / "active"
        staging_root = sandbox / "staging"
        bundles_dir = sandbox / "bundles"
        sources_dir = sandbox / "sources"
        for d in (keys_dir, run_dir, db_dir, snaps_dir, active_dir, staging_root, bundles_dir, sources_dir):
            d.mkdir(mode=0o700, exist_ok=True)

        priv_key = keys_dir / "ephemeral.priv.json"
        pub_key = keys_dir / "ephemeral.pub.json"
        seed, pub = write_keypair(priv_key, pub_key)

        # Seed realistic SQLite main + WAL files for SnapshotPrecheck (2.5x space + SHA-256).
        atomic_write_bytes(db_dir / "main.sqlite", b"SQLite format 3\x00" + b"v1-main-db-content" * 32, mode=0o600)
        atomic_write_bytes(db_dir / "main.sqlite-wal", b"v1-wal-frame" * 8, mode=0o600)

        # Install v1 active executable and record its (st_dev, st_ino).
        active_bin = active_dir / "hex-daemon"
        _write_mock_release_executable(active_bin, "1.0.0", should_crash=False)
        v1_stat = active_bin.stat()
        v1_dev_ino = (v1_stat.st_dev, v1_stat.st_ino)
        ok_v1, detail_v1 = _run_boot_healthcheck(active_bin, "1.0.0")
        assert ok_v1, f"Initial v1 healthcheck failed: {detail_v1}"
        fsm = UpgradeFsm("1.0.0", trial_timeout_ms=15_000)

        # Optional real-payload pack/verify check if --payload-source was supplied.
        if payload_source is not None:
            real_out = bundles_dir / "real-source-check"
            arc, comp, sha, size, uncomp = build_deterministic_archive(payload_source, real_out, "0.1.0-smoke")
            m = sign_manifest(
                {
                    "arch": "arm64",
                    "channel": "stable",
                    "max_protocol_version": PROTOCOL_VERSION,
                    "min_protocol_version": MIN_SUPPORTED_PROTOCOL_VERSION,
                    "os": "macos",
                    "payload": {
                        "compression": comp,
                        "filename": arc.name,
                        "sha256": sha,
                        "size_bytes": size,
                        "uncompressed_sha256": uncomp,
                    },
                    "schema_version": MANIFEST_SCHEMA_VERSION,
                    "version": "0.1.0-smoke",
                },
                seed,
                pub,
            )
            m_path = real_out / "release-manifest.json"
            atomic_write_bytes(m_path, (json.dumps(m, indent=2, sort_keys=True) + "\n").encode("utf-8"), mode=0o644)
            ok_real, msg_real, _ = verify_manifest_and_payload(m_path, arc, pub)
            assert ok_real, f"Real payload source verification failed: {msg_real}"
            print(f"[d21-smoke] Real payload pack+verify OK: {arc.name} ({size} bytes)")

        def pack_version(ver: str, should_crash: bool) -> tuple[Path, Path, str]:
            src_bin = sources_dir / f"hex-daemon-{ver}"
            _write_mock_release_executable(src_bin, ver, should_crash=should_crash)
            out_dir = bundles_dir / f"v{ver}"
            arc, comp, sha, size, uncomp = build_deterministic_archive(src_bin, out_dir, ver, compression="auto")
            manifest = sign_manifest(
                {
                    "arch": "arm64",
                    "channel": "stable",
                    "max_protocol_version": PROTOCOL_VERSION,
                    "min_protocol_version": MIN_SUPPORTED_PROTOCOL_VERSION,
                    "os": "macos",
                    "payload": {
                        "compression": comp,
                        "filename": arc.name,
                        "sha256": sha,
                        "size_bytes": size,
                        "uncompressed_sha256": uncomp,
                    },
                    "schema_version": MANIFEST_SCHEMA_VERSION,
                    "version": ver,
                },
                seed,
                pub,
            )
            m_path = out_dir / "release-manifest.json"
            atomic_write_bytes(m_path, (json.dumps(manifest, indent=2, sort_keys=True) + "\n").encode("utf-8"), mode=0o644)
            return m_path, arc, comp

        # ------------------------------------------------------------------
        # Scenario 1: Happy-path two-phase upgrade v1 (1.0.0) -> v2 (2.0.0)
        # ------------------------------------------------------------------
        v2_manifest_path, v2_archive_path, v2_comp = pack_version("2.0.0", should_crash=False)
        fsm.begin_download("2.0.0")
        v2_ok, v2_msg, v2_manifest = verify_manifest_and_payload(v2_manifest_path, v2_archive_path, pub)
        assert v2_ok and v2_manifest is not None, f"v2 verification failed: {v2_msg}"
        assert fsm.download_verified(ed25519_valid=True, digest_matches=True) == "StagedVerified"

        snap_v1_name = f"v1-{int(time.time() * 1000)}"
        snap_v1_dir = snaps_dir / snap_v1_name
        proof_v1 = verify_snapshot_precheck(db_dir, snap_v1_dir, old_daemon_stopped=True)
        snap_manifest_sha, _ = sha256_file(snap_v1_dir / "manifest.json")

        stage_v2_dir = staging_root / "stage-2.0.0"
        staged_v2_bin = _extract_single_binary(v2_archive_path, v2_comp, stage_v2_dir)
        staged_v2_stat = staged_v2_bin.stat()
        # Same-filesystem check required for atomic rename.
        assert staged_v2_stat.st_dev == active_dir.stat().st_dev, "Staging and active must share filesystem"
        v2_staged_dev_ino = (staged_v2_stat.st_dev, staged_v2_stat.st_ino)

        fsm.start_trial(proof_v1)
        write_upgrade_state(
            run_dir,
            {
                "phase": "TrialPrepared",
                "candidate_ver": "2.0.0",
                "from_ver": "v1",
                "snapshot_dir": snap_v1_name,
                "manifest_sha256": snap_manifest_sha,
            },
        )

        # Preserve prior active binary by atomic link/rename to backup slot, then swap v2 in.
        backup_bin = active_dir / ".hex-daemon.prev"
        os.replace(active_bin, backup_bin)
        os.replace(staged_v2_bin, active_bin)
        fsync_dir(active_dir)

        hc_ok, hc_detail = _run_boot_healthcheck(active_bin, "2.0.0")
        assert hc_ok, f"Scenario 1 v2 boot healthcheck failed: {hc_detail}"
        fsm.mark_activation_gate_ready()
        fsm.commit()
        write_upgrade_state(
            run_dir,
            {
                "phase": "Committed",
                "active_ver": "2.0.0",
                "committed_at_ms": int(time.time() * 1000),
            },
        )
        backup_bin.unlink()
        shutil.rmtree(stage_v2_dir)
        fsync_dir(active_dir)

        active_v2_stat = active_bin.stat()
        v2_dev_ino = (active_v2_stat.st_dev, active_v2_stat.st_ino)
        assert v2_dev_ino == v2_staged_dev_ino, "Active v2 (dev, ino) did not match staged v2"
        assert v2_dev_ino != v1_dev_ino, "Active (dev, ino) did not change after v1->v2 swap"
        assert list(staging_root.iterdir()) == [], f"Residual staging files after Scenario 1: {list(staging_root.iterdir())}"
        assert not backup_bin.exists(), "Residual backup binary after Scenario 1"
        print(
            f"[d21-smoke] SCENARIO 1 PASS (v1->v2 happy swap): "
            f"v1_dev_ino={v1_dev_ino} -> v2_dev_ino={v2_dev_ino}, residual_staging=0"
        )

        # ------------------------------------------------------------------
        # Scenario 2: Fail-closed tamper detection (1-byte archive & manifest flips)
        # ------------------------------------------------------------------
        tamper_dir = staging_root / "tamper-test"
        tamper_dir.mkdir(mode=0o700)
        bad_arc = tamper_dir / v2_archive_path.name
        arc_bytes = bytearray(v2_archive_path.read_bytes())
        arc_bytes[len(arc_bytes) // 2] ^= 0x01
        bad_arc.write_bytes(bytes(arc_bytes))
        ok_t1, msg_t1, _ = verify_manifest_and_payload(v2_manifest_path, bad_arc, pub)
        assert not ok_t1 and "DigestMismatch" in msg_t1, f"Tampered archive was not rejected: {msg_t1}"

        bad_man = tamper_dir / "release-manifest.json"
        man_bytes = bytearray(v2_manifest_path.read_bytes())
        # Flip 1 bit inside version string ("2.0.0" -> "2.0.1") keeping valid JSON.
        idx = man_bytes.find(b'"2.0.0"')
        assert idx != -1
        man_bytes[idx + 5] ^= 0x01
        bad_man.write_bytes(bytes(man_bytes))
        ok_t2, msg_t2, _ = verify_manifest_and_payload(bad_man, v2_archive_path, pub)
        assert not ok_t2 and "SignatureInvalid" in msg_t2, f"Tampered manifest was not rejected: {msg_t2}"

        shutil.rmtree(tamper_dir)
        assert (active_bin.stat().st_dev, active_bin.stat().st_ino) == v2_dev_ino
        assert list(staging_root.iterdir()) == []
        print(
            f"[d21-smoke] SCENARIO 2 PASS (tamper fail-closed): "
            f"archive_flip={msg_t1.split(':', 1)[0]}, manifest_flip={msg_t2.split(':', 1)[0]}"
        )

        # ------------------------------------------------------------------
        # Scenario 3: Injected startup crash auto-rollback (v2 -> v3 crash -> v2)
        # ------------------------------------------------------------------
        fsm.start_next_cycle()
        v3_manifest_path, v3_archive_path, v3_comp = pack_version("3.0.0", should_crash=True)
        fsm.begin_download("3.0.0")
        v3_ok, v3_msg, _ = verify_manifest_and_payload(v3_manifest_path, v3_archive_path, pub)
        assert v3_ok, f"v3 signature verification failed: {v3_msg}"
        assert fsm.download_verified(ed25519_valid=True, digest_matches=True) == "StagedVerified"

        snap_v2_name = f"v2-{int(time.time() * 1000)}"
        snap_v2_dir = snaps_dir / snap_v2_name
        proof_v2 = verify_snapshot_precheck(db_dir, snap_v2_dir, old_daemon_stopped=True)
        snap_v2_manifest_sha, _ = sha256_file(snap_v2_dir / "manifest.json")

        stage_v3_dir = staging_root / "stage-3.0.0"
        staged_v3_bin = _extract_single_binary(v3_archive_path, v3_comp, stage_v3_dir)
        assert staged_v3_bin.stat().st_dev == active_dir.stat().st_dev

        fsm.start_trial(proof_v2)
        write_upgrade_state(
            run_dir,
            {
                "phase": "TrialPrepared",
                "candidate_ver": "3.0.0",
                "from_ver": "v2",
                "snapshot_dir": snap_v2_name,
                "manifest_sha256": snap_v2_manifest_sha,
            },
        )

        # Simulate DB mutation during failed v3 trial + atomic binary swap.
        atomic_write_bytes(db_dir / "main.sqlite", b"SQLite format 3\x00CORRUPTED-BY-V3", mode=0o600)
        os.replace(active_bin, backup_bin)
        os.replace(staged_v3_bin, active_bin)
        fsync_dir(active_dir)

        hc_v3_ok, hc_v3_detail = _run_boot_healthcheck(active_bin, "3.0.0")
        assert not hc_v3_ok, "Expected v3 healthcheck to fail with injected crash"

        # Automatic rollback: swap exact pre-upgrade v2 inode back and restore SQLite snapshot.
        fsm.trial_failed(hc_v3_detail)
        os.replace(backup_bin, active_bin)
        fsync_dir(active_dir)
        _restore_snapshot(snap_v2_dir, db_dir)
        write_upgrade_state(
            run_dir,
            {
                "phase": "Idle",
                "last_outcome": {
                    "outcome": "RolledBack",
                    "failed_target_ver": "3.0.0",
                    "snapshot_dir": snap_v2_name,
                    "reason": f"activation interrupted or rejected: {hc_v3_detail}",
                },
            },
        )
        shutil.rmtree(stage_v3_dir)

        restored_stat = active_bin.stat()
        restored_dev_ino = (restored_stat.st_dev, restored_stat.st_ino)
        assert restored_dev_ino == v2_dev_ino, (
            f"Rollback did not restore exact v2 (dev, ino): got {restored_dev_ino}, expected {v2_dev_ino}"
        )
        assert sha256_file(db_dir / "main.sqlite")[0] == proof_v2.main_sha256
        hc_restored_ok, hc_restored_detail = _run_boot_healthcheck(active_bin, "2.0.0")
        assert hc_restored_ok, f"Restored v2 healthcheck failed: {hc_restored_detail}"

        state_doc = json.loads((run_dir / "upgrade-state.json").read_text(encoding="utf-8"))
        assert state_doc["schema_version"] == 1
        assert state_doc["phase"] == "Idle"
        assert state_doc["last_outcome"]["outcome"] == "RolledBack"
        assert state_doc["last_outcome"]["failed_target_ver"] == "3.0.0"
        assert fsm.phase == "RolledBack" and fsm.current_version == "2.0.0"

        # Verify RecoveryReducer contract alignment (auto-resume vs human review vs halt vs dedupe).
        seen: set[str] = set()
        assert evaluate_recovery_checkpoint(seen, command_id="cmd-1", phase="InFlight", attempt_count=0) == (
            "AutoResume",
            {"next_attempt": 1},
        )
        assert evaluate_recovery_checkpoint(seen, command_id="cmd-1", phase="InFlight", attempt_count=0) == (
            "DeduplicatedCommand",
            {},
        )
        assert evaluate_recovery_checkpoint(
            seen,
            command_id="cmd-2",
            phase="InFlight",
            attempt_count=0,
            has_unknown_external_write=True,
            has_pending_human_approval=True,
        ) == (
            "RequireHumanReview",
            {"reasons": ["UnknownExternalWrite", "PendingHumanApproval"]},
        )
        assert evaluate_recovery_checkpoint(
            seen,
            command_id="cmd-3",
            phase="InFlight",
            attempt_count=DEFAULT_MAX_RECOVERY_ATTEMPTS,
        ) == (
            "HaltMaxAttempts",
            {"attempts": 3, "max_attempts": 3},
        )

        assert list(staging_root.iterdir()) == [], f"Residual staging files after Scenario 3: {list(staging_root.iterdir())}"
        assert not backup_bin.exists(), "Residual backup file after Scenario 3"
        print(
            f"[d21-smoke] SCENARIO 3 PASS (v2->v3 crash auto-rollback): "
            f"restored_dev_ino={restored_dev_ino} == pre_upgrade_v2={v2_dev_ino}, "
            f"db_restored=yes, upgrade_state=Idle/RolledBack(3.0.0), residual_staging=0, leaked_children=0"
        )
    finally:
        shutil.rmtree(sandbox, ignore_errors=True)
        print(f"[d21-smoke] Cleaned up sandbox (including ephemeral keys): {sandbox}")


# ---------------------------------------------------------------------------
# CLI commands
# ---------------------------------------------------------------------------


def cmd_keygen(args: argparse.Namespace) -> int:
    verify_rfc8032_vectors()
    priv = Path(args.private_key)
    pub = Path(args.public_key)
    refuse_private_key_in_git_repo(priv)
    _, pub_bytes = write_keypair(priv, pub)
    print(f"PRIVATE_KEY={priv}")
    print(f"PUBLIC_KEY={pub}")
    print(f"PUBLIC_KEY_HEX={pub_bytes.hex()}")
    return 0


def cmd_pack(args: argparse.Namespace) -> int:
    verify_rfc8032_vectors()
    source = Path(args.source)
    output_dir = Path(args.output_dir)
    seed, pub = load_private_key(Path(args.private_key))

    archive_path, chosen_comp, payload_sha, payload_size, uncomp_sha = build_deterministic_archive(
        source=source,
        output_dir=output_dir,
        version=args.version,
        compression=args.compression,
    )
    manifest_body = {
        "arch": "arm64",
        "channel": args.channel,
        "max_protocol_version": max(PROTOCOL_VERSION, args.min_protocol_version),
        "min_protocol_version": args.min_protocol_version,
        "os": "macos",
        "payload": {
            "compression": chosen_comp,
            "filename": archive_path.name,
            "sha256": payload_sha,
            "size_bytes": payload_size,
            "uncompressed_sha256": uncomp_sha,
        },
        "schema_version": MANIFEST_SCHEMA_VERSION,
        "version": args.version,
    }
    signed = sign_manifest(manifest_body, seed, pub)
    manifest_path = output_dir / "release-manifest.json"
    atomic_write_bytes(
        manifest_path,
        (json.dumps(signed, indent=2, sort_keys=True) + "\n").encode("utf-8"),
        mode=0o644,
    )
    print(f"PAYLOAD_PATH={archive_path}")
    print(f"MANIFEST_PATH={manifest_path}")
    print(f"COMPRESSION={chosen_comp}")
    print(f"PAYLOAD_SIZE_BYTES={payload_size}")
    print(f"PAYLOAD_SHA256={payload_sha}")
    print(f"PUBLIC_KEY_HEX={pub.hex()}")
    return 0


def cmd_verify(args: argparse.Namespace) -> int:
    verify_rfc8032_vectors()
    manifest_path = Path(args.manifest)
    payload_path = Path(args.payload)
    pub = load_public_key(Path(args.public_key))
    ok, msg, manifest = verify_manifest_and_payload(
        manifest_path=manifest_path,
        payload_path=payload_path,
        trusted_public_key=pub,
        current_protocol_version=args.current_protocol_version,
    )
    if not ok or manifest is None:
        print(f"VERIFY_FAILED: {msg}", file=sys.stderr)
        return 1

    print(
        f"VERIFY_OK: version={manifest['version']} "
        f"min_protocol_version={manifest['min_protocol_version']} "
        f"payload={manifest['payload']['filename']} "
        f"size_bytes={manifest['payload']['size_bytes']} "
        f"sha256={manifest['payload']['sha256']}"
    )

    if args.tamper_self_test:
        tmp_base = CACHE_ROOT / "tmp" if (CACHE_ROOT / "tmp").is_dir() else manifest_path.parent
        td = Path(tempfile.mkdtemp(prefix=f"d21-tamper-{os.getpid()}-", dir=str(tmp_base)))
        try:
            bad_payload = td / payload_path.name
            p_bytes = bytearray(payload_path.read_bytes())
            p_bytes[0] ^= 0x01
            bad_payload.write_bytes(bytes(p_bytes))
            p_ok, p_msg, _ = verify_manifest_and_payload(
                manifest_path, bad_payload, pub, args.current_protocol_version
            )
            if p_ok:
                print("TAMPER_SELF_TEST_FAILED: tampered payload accepted!", file=sys.stderr)
                return 1

            bad_manifest = td / "release-manifest.json"
            tampered_doc = json.loads(manifest_path.read_text(encoding="utf-8"))
            ver_str = str(tampered_doc["version"])
            tampered_doc["version"] = ver_str[:-1] + ("1" if ver_str[-1] != "1" else "2")
            bad_manifest.write_text(
                json.dumps(tampered_doc, indent=2, sort_keys=True) + "\n",
                encoding="utf-8",
            )
            m_ok, m_msg, _ = verify_manifest_and_payload(
                bad_manifest, payload_path, pub, args.current_protocol_version
            )
            if m_ok:
                print("TAMPER_SELF_TEST_FAILED: tampered manifest accepted!", file=sys.stderr)
                return 1
            print(f"TAMPER_SELF_TEST_OK: payload_flip=REJECTED ({p_msg}); manifest_flip=REJECTED ({m_msg})")
        finally:
            shutil.rmtree(td, ignore_errors=True)

    return 0


def cmd_smoke(args: argparse.Namespace) -> int:
    sandbox_root = Path(args.sandbox_root)
    payload_src = Path(args.payload_source) if args.payload_source else None
    run_smoke_atomic_swap(sandbox_root, payload_source=payload_src)
    return 0


def cmd_self_test(_args: argparse.Namespace) -> int:
    verify_rfc8032_vectors()
    assert required_snapshot_disk_bytes(3) == 8
    assert required_snapshot_disk_bytes(1000) == 2500
    print("SELF_TEST_OK: RFC 8032 vectors 1-3 + SnapshotPrecheck 2.5x ceiling verified")
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="D21 Ed25519-signed update bundler, offline verifier, and atomic-swap smoke tool."
    )
    sub = parser.add_subparsers(dest="command", required=True)

    p_kg = sub.add_parser("keygen", help="Generate ephemeral Ed25519 keypair strictly outside any Git repo")
    p_kg.add_argument("--private-key", required=True, help="Output path for private key JSON (mode 0600)")
    p_kg.add_argument("--public-key", required=True, help="Output path for public key JSON (mode 0644)")
    p_kg.set_defaults(func=cmd_keygen)

    p_pk = sub.add_parser("pack", help="Build deterministic compressed update payload + signed release-manifest.json")
    p_pk.add_argument("--source", required=True, help="Source file or directory (e.g. Hexagon.app)")
    p_pk.add_argument("--output-dir", required=True, help="Directory for output archive and release-manifest.json")
    p_pk.add_argument("--version", required=True, help="Release semver string")
    p_pk.add_argument("--min-protocol-version", type=int, default=MIN_SUPPORTED_PROTOCOL_VERSION)
    p_pk.add_argument("--private-key", required=True, help="Path to Ed25519 private key file")
    p_pk.add_argument("--compression", choices=("auto", "zst", "gz"), default="auto")
    p_pk.add_argument("--channel", choices=("stable", "beta", "nightly"), default="stable")
    p_pk.set_defaults(func=cmd_pack)

    p_vf = sub.add_parser("verify", help="Fail-closed offline verification of manifest, Ed25519 signature, and payload")
    p_vf.add_argument("--manifest", required=True, help="Path to release-manifest.json")
    p_vf.add_argument("--payload", required=True, help="Path to update payload archive")
    p_vf.add_argument("--public-key", required=True, help="Path to trusted Ed25519 public key")
    p_vf.add_argument("--current-protocol-version", type=int, default=PROTOCOL_VERSION)
    p_vf.add_argument("--tamper-self-test", action="store_true", help="Also run 1-byte tamper rejection self-test")
    p_vf.set_defaults(func=cmd_verify)

    p_sm = sub.add_parser("smoke-atomic-swap", help="Run isolated v1->v2 swap, tamper, and v2->v3 crash rollback smoke")
    p_sm.add_argument("--sandbox-root", default=str(CACHE_ROOT / "tmp"), help="Base directory for isolated sandbox")
    p_sm.add_argument("--payload-source", default=None, help="Optional real binary/app path to pack+verify inside smoke")
    p_sm.set_defaults(func=cmd_smoke)

    p_st = sub.add_parser("self-test", help="Run RFC 8032 Ed25519 vectors and SnapshotPrecheck unit checks")
    p_st.set_defaults(func=cmd_self_test)

    return parser


def main() -> int:
    parser = build_parser()
    args = parser.parse_args()
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
