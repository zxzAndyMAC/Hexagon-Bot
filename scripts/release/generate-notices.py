#!/usr/bin/env python3
"""Deterministic third-party open-source notices generator and verifier.

Standard library only (zero external pip dependencies). Parses repository root
`Cargo.lock` and `ui/package-lock.json` and emits UTF-8 JSON matching
`crates/hex-desktop/src/notices.rs` (`ThirdPartyNotices` / `NoticePackage`).
"""

from __future__ import annotations

import argparse
import errno
import hashlib
import hmac
import json
import os
from pathlib import Path
import re
import stat
import sys
import tempfile
from typing import Any

try:
    import tomllib  # type: ignore[import-not-found]
except ModuleNotFoundError:  # pragma: no cover - Python < 3.11 fallback
    tomllib = None  # type: ignore[assignment]

SCHEMA_VERSION = 1
MAX_NOTICES_BYTES = 1024 * 1024  # 1 MiB (matches notices.rs::MAX_NOTICES_BYTES)
BUNDLED_SOURCE = "bundled"
_HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
_WIN_ABS_RE = re.compile(r"^[A-Za-z]:[\\/]")


class NoticesError(Exception):
    """Raised when lockfile parsing, notice generation, or verification fails."""


def _open_regular_readonly(path: Path, *, role: str, reject_symlink: bool = True) -> tuple[int, os.stat_result]:
    if reject_symlink and path.is_symlink():
        raise NoticesError(f"{role} must not be a symlink: {path}")

    flags = os.O_RDONLY
    for attr in ("O_CLOEXEC", "O_NONBLOCK"):
        flags |= getattr(os, attr, 0)
    if reject_symlink and hasattr(os, "O_NOFOLLOW"):
        flags |= os.O_NOFOLLOW

    try:
        fd = os.open(str(path), flags)
    except OSError as exc:
        if reject_symlink and exc.errno == errno.ELOOP:
            raise NoticesError(f"{role} must not be a symlink: {path}") from exc
        if exc.errno == errno.ENOENT:
            raise NoticesError(f"{role} not found: {path}") from exc
        raise NoticesError(f"failed to open {role} ({path}): {exc}") from exc

    try:
        st = os.fstat(fd)
    except OSError as exc:
        os.close(fd)
        raise NoticesError(f"failed to stat {role} ({path}): {exc}") from exc

    if not stat.S_ISREG(st.st_mode):
        os.close(fd)
        raise NoticesError(f"{role} is not a regular file: {path}")

    return fd, st


def _read_regular_bytes(
    path: Path,
    *,
    role: str,
    max_bytes: int | None = None,
    require_single_link: bool = False,
) -> bytes:
    fd, st = _open_regular_readonly(path, role=role, reject_symlink=True)
    fd_owned = True
    try:
        if require_single_link and st.st_nlink != 1:
            raise NoticesError(f"{role} must have nlink == 1 (got {st.st_nlink}): {path}")
        if max_bytes is not None and st.st_size > max_bytes:
            raise NoticesError(
                f"{role} exceeds maximum size of {max_bytes} bytes (got {st.st_size} bytes): {path}"
            )
        fd_owned = False
        with os.fdopen(fd, "rb") as fh:
            if max_bytes is not None:
                data = fh.read(max_bytes + 1)
                if len(data) > max_bytes:
                    raise NoticesError(
                        f"{role} exceeds maximum size of {max_bytes} bytes: {path}"
                    )
                return data
            return fh.read()
    finally:
        if fd_owned:
            try:
                os.close(fd)
            except OSError:
                pass


def _validate_clean_field(value: str, *, field_name: str, allow_empty: bool = False) -> str:
    if not isinstance(value, str):
        raise NoticesError(f"{field_name} must be a string")
    cleaned = value.strip()
    if not allow_empty and not cleaned:
        raise NoticesError(f"{field_name} must be a non-empty string")
    if "\x00" in cleaned:
        raise NoticesError(f"{field_name} contains NUL byte")
    if cleaned.startswith("/") or _WIN_ABS_RE.match(cleaned):
        raise NoticesError(f"{field_name} must not contain local filesystem paths: {cleaned!r}")
    return cleaned


def _parse_cargo_lock_fallback(text: str) -> dict[str, Any]:
    """Minimal deterministic stdlib parser for Cargo.lock `[[package]]` entries."""
    packages: list[dict[str, Any]] = []
    current: dict[str, Any] | None = None
    in_array = False
    for line_no, raw_line in enumerate(text.splitlines(), start=1):
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        if in_array:
            if line.endswith("]"):
                in_array = False
            continue
        if line == "[[package]]":
            if current is not None:
                packages.append(current)
            current = {}
            continue
        if line.startswith("["):
            if current is not None:
                packages.append(current)
                current = None
            continue
        if "=" not in line:
            raise NoticesError(f"Cargo.lock syntax error at line {line_no}")
        key, val = (part.strip() for part in line.split("=", 1))
        if val.startswith("[") and not val.endswith("]"):
            in_array = True
            continue
        if current is None:
            continue
        if key in ("name", "version", "source"):
            if not (len(val) >= 2 and val[0] == '"' and val[-1] == '"'):
                raise NoticesError(f"Cargo.lock invalid string value for {key} at line {line_no}")
            try:
                current[key] = json.loads(val)
            except json.JSONDecodeError as exc:
                raise NoticesError(f"Cargo.lock invalid escaped string at line {line_no}: {exc}") from exc
    if current is not None:
        packages.append(current)
    return {"package": packages}


def parse_cargo_lock(cargo_lock_bytes: bytes) -> list[dict[str, Any]]:
    try:
        text = cargo_lock_bytes.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise NoticesError(f"Cargo.lock is not valid UTF-8: {exc}") from exc

    if tomllib is not None:
        try:
            doc = tomllib.loads(text)
        except Exception as exc:
            raise NoticesError(f"Failed to parse Cargo.lock: {exc}") from exc
    else:
        doc = _parse_cargo_lock_fallback(text)

    if not isinstance(doc, dict) or not isinstance(doc.get("package"), list):
        raise NoticesError("Cargo.lock missing [[package]] array")

    dedup: dict[tuple[str, str], dict[str, Any]] = {}
    for entry in doc["package"]:
        if not isinstance(entry, dict):
            raise NoticesError("Cargo.lock contains non-table [[package]] entry")
        source = entry.get("source")
        # Exclude internal workspace crates (no external source in Cargo.lock).
        if not isinstance(source, str) or not source.strip():
            continue
        name = _validate_clean_field(entry.get("name", ""), field_name="rust_crates[].name")
        version = _validate_clean_field(entry.get("version", ""), field_name="rust_crates[].version")
        key = (name, version)
        if key not in dedup:
            dedup[key] = {
                "license": "",
                "name": name,
                "version": version,
            }

    if not dedup:
        raise NoticesError("Cargo.lock yielded zero third-party rust_crates")
    return [dedup[k] for k in sorted(dedup)]


def _extract_npm_package_name(pkg_key: str, meta: dict[str, Any]) -> str:
    explicit = meta.get("name")
    if isinstance(explicit, str) and explicit.strip():
        return explicit.strip()
    marker = "node_modules/"
    idx = pkg_key.rfind(marker)
    if idx != -1:
        return pkg_key[idx + len(marker) :].strip()
    return pkg_key.strip()


def _normalize_npm_license(raw_license: Any) -> str:
    if raw_license is None:
        return ""
    if isinstance(raw_license, str):
        return _validate_clean_field(raw_license, field_name="npm_packages[].license", allow_empty=True)
    if isinstance(raw_license, dict):
        lic_type = raw_license.get("type")
        if isinstance(lic_type, str):
            return _validate_clean_field(lic_type, field_name="npm_packages[].license", allow_empty=True)
    if isinstance(raw_license, list):
        parts = [
            _validate_clean_field(item, field_name="npm_packages[].license", allow_empty=True)
            for item in raw_license
            if isinstance(item, str) and item.strip()
        ]
        return " OR ".join(sorted(set(parts)))
    raise NoticesError(f"Unsupported license type in package-lock.json: {type(raw_license).__name__}")


def parse_npm_lock(npm_lock_bytes: bytes) -> list[dict[str, Any]]:
    try:
        doc = json.loads(npm_lock_bytes.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise NoticesError(f"Failed to parse ui/package-lock.json: {exc}") from exc

    if not isinstance(doc, dict):
        raise NoticesError("ui/package-lock.json root must be a JSON object")

    packages = doc.get("packages")
    if not isinstance(packages, dict):
        raise NoticesError("ui/package-lock.json missing 'packages' object (lockfileVersion >= 2 required)")

    dedup: dict[tuple[str, str], dict[str, Any]] = {}
    for pkg_key, meta in packages.items():
        if pkg_key == "":
            continue
        if not isinstance(pkg_key, str) or not isinstance(meta, dict):
            raise NoticesError("ui/package-lock.json contains invalid package entry")
        if meta.get("link") is True:
            continue
        raw_name = _extract_npm_package_name(pkg_key, meta)
        name = _validate_clean_field(raw_name, field_name="npm_packages[].name")
        version = _validate_clean_field(meta.get("version", ""), field_name="npm_packages[].version")
        lic = _normalize_npm_license(meta.get("license"))
        key = (name, version)
        existing = dedup.get(key)
        if existing is None:
            dedup[key] = {
                "license": lic,
                "name": name,
                "version": version,
            }
        elif lic and (not existing["license"] or lic < existing["license"]):
            existing["license"] = lic

    if not dedup:
        raise NoticesError("ui/package-lock.json yielded zero third-party npm_packages")
    return [dedup[k] for k in sorted(dedup)]


def build_notices_document(repo_root: Path) -> tuple[dict[str, Any], bytes, str]:
    cargo_lock_path = repo_root / "Cargo.lock"
    npm_lock_path = repo_root / "ui" / "package-lock.json"

    cargo_lock_bytes = _read_regular_bytes(cargo_lock_path, role="Cargo.lock")
    npm_lock_bytes = _read_regular_bytes(npm_lock_path, role="ui/package-lock.json")

    rust_crates = parse_cargo_lock(cargo_lock_bytes)
    npm_packages = parse_npm_lock(npm_lock_bytes)

    lock_hasher = hashlib.sha256()
    lock_hasher.update(b"Cargo.lock\0")
    lock_hasher.update(cargo_lock_bytes)
    lock_hasher.update(b"\0ui/package-lock.json\0")
    lock_hasher.update(npm_lock_bytes)

    document: dict[str, Any] = {
        "generated_from_lock_sha256": lock_hasher.hexdigest(),
        "npm_packages": npm_packages,
        "rust_crates": rust_crates,
        "schema_version": SCHEMA_VERSION,
        "source": BUNDLED_SOURCE,
    }
    encoded = (json.dumps(document, indent=2, sort_keys=True, ensure_ascii=True) + "\n").encode("utf-8")
    if len(encoded) > MAX_NOTICES_BYTES:
        raise NoticesError(
            f"Generated THIRD-PARTY-NOTICES.json is {len(encoded)} bytes, exceeding {MAX_NOTICES_BYTES} byte (1 MiB) cap"
        )
    digest = hashlib.sha256(encoded).hexdigest()
    return document, encoded, digest


def _reject_symlink_target(target_path: Path) -> None:
    if target_path.is_symlink():
        raise NoticesError(f"Output target must not be a symlink: {target_path}")
    flags = os.O_RDONLY
    for attr in ("O_CLOEXEC", "O_NONBLOCK", "O_NOFOLLOW"):
        flags |= getattr(os, attr, 0)
    try:
        fd = os.open(str(target_path), flags)
    except OSError as exc:
        if exc.errno == errno.ENOENT:
            return
        if exc.errno == errno.ELOOP:
            raise NoticesError(f"Output target must not be a symlink: {target_path}") from exc
        raise NoticesError(f"Failed to inspect output target ({target_path}): {exc}") from exc
    try:
        st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode):
            raise NoticesError(f"Output target exists and is not a regular file: {target_path}")
    finally:
        os.close(fd)


def _fsync_dir(directory: Path) -> None:
    fd = os.open(str(directory), os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def atomic_write_notices(target_path: Path, data: bytes) -> None:
    if len(data) == 0 or len(data) > MAX_NOTICES_BYTES:
        raise NoticesError(
            f"Refusing to write invalid notices payload size: {len(data)} bytes (limit {MAX_NOTICES_BYTES})"
        )
    target_path.parent.mkdir(parents=True, exist_ok=True)
    _reject_symlink_target(target_path)

    tmp_path: Path | None = None
    replaced = False
    try:
        with tempfile.NamedTemporaryFile(
            mode="wb",
            dir=target_path.parent,
            prefix=f".{target_path.name}.",
            suffix=".tmp",
            delete=False,
        ) as tmp_fh:
            tmp_path = Path(tmp_fh.name)
            tmp_fh.write(data)
            tmp_fh.flush()
            os.fchmod(tmp_fh.fileno(), 0o644)
            os.fsync(tmp_fh.fileno())

        _reject_symlink_target(target_path)
        os.replace(tmp_path, target_path)
        replaced = True
        _fsync_dir(target_path.parent)
    finally:
        if not replaced and tmp_path is not None:
            try:
                os.unlink(tmp_path)
            except FileNotFoundError:
                pass
            except OSError as exc:
                print(
                    f"[generate-notices] WARNING: failed to remove temporary file {tmp_path}: {exc}",
                    file=sys.stderr,
                )


def _validate_package_list(items: Any, *, field_name: str) -> int:
    if not isinstance(items, list) or not items:
        raise NoticesError(f"{field_name} must be a non-empty array")
    seen: set[tuple[str, str]] = set()
    allowed_keys = {"name", "version", "license", "repository"}
    for idx, item in enumerate(items):
        if not isinstance(item, dict):
            raise NoticesError(f"{field_name}[{idx}] must be an object")
        extra = set(item.keys()) - allowed_keys
        if extra:
            raise NoticesError(f"{field_name}[{idx}] has unexpected fields: {sorted(extra)}")
        name = _validate_clean_field(item.get("name"), field_name=f"{field_name}[{idx}].name")
        version = _validate_clean_field(item.get("version"), field_name=f"{field_name}[{idx}].version")
        lic = item.get("license", "")
        if not isinstance(lic, str):
            raise NoticesError(f"{field_name}[{idx}].license must be a string")
        _validate_clean_field(lic, field_name=f"{field_name}[{idx}].license", allow_empty=True)
        if "repository" in item and item["repository"] is not None:
            _validate_clean_field(item["repository"], field_name=f"{field_name}[{idx}].repository")
        key = (name, version)
        if key in seen:
            raise NoticesError(f"{field_name} contains duplicate entry: {name}@{version}")
        seen.add(key)
    return len(items)


def verify_notices_file(path: Path, expected_sha256: str | None = None) -> dict[str, Any]:
    raw = _read_regular_bytes(
        path,
        role="THIRD-PARTY-NOTICES.json",
        max_bytes=MAX_NOTICES_BYTES,
        require_single_link=True,
    )
    if not raw:
        raise NoticesError(f"THIRD-PARTY-NOTICES.json is empty: {path}")

    actual_sha = hashlib.sha256(raw).hexdigest()
    if expected_sha256 is not None:
        want = expected_sha256.strip().lower()
        if not _HEX64_RE.match(want):
            raise NoticesError(f"Invalid --expected-sha256 format: {expected_sha256!r}")
        if not hmac.compare_digest(actual_sha, want):
            raise NoticesError(
                f"THIRD-PARTY-NOTICES.json SHA-256 mismatch: expected={want} actual={actual_sha}"
            )

    try:
        doc = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise NoticesError(f"THIRD-PARTY-NOTICES.json is not valid UTF-8 JSON: {exc}") from exc

    if not isinstance(doc, dict):
        raise NoticesError("THIRD-PARTY-NOTICES.json root must be a JSON object")

    schema_ver = doc.get("schema_version")
    if type(schema_ver) is not int or schema_ver != SCHEMA_VERSION:
        raise NoticesError(
            f"THIRD-PARTY-NOTICES.json schema_version must be {SCHEMA_VERSION}, got {schema_ver!r}"
        )

    lock_sha = doc.get("generated_from_lock_sha256")
    if not isinstance(lock_sha, str) or not _HEX64_RE.match(lock_sha):
        raise NoticesError("THIRD-PARTY-NOTICES.json generated_from_lock_sha256 must be 64-char lowercase hex")

    source = doc.get("source")
    if not isinstance(source, str) or source != BUNDLED_SOURCE:
        raise NoticesError(f"THIRD-PARTY-NOTICES.json source must be {BUNDLED_SOURCE!r}, got {source!r}")

    rust_count = _validate_package_list(doc.get("rust_crates"), field_name="rust_crates")
    npm_count = _validate_package_list(doc.get("npm_packages"), field_name="npm_packages")

    return {
        "bytes": len(raw),
        "generated_from_lock_sha256": lock_sha,
        "npm_packages": npm_count,
        "rust_crates": rust_count,
        "schema_version": schema_ver,
        "sha256": actual_sha,
    }


def build_parser() -> argparse.ArgumentParser:
    default_repo_root = Path(__file__).resolve().parents[2]
    parser = argparse.ArgumentParser(
        description="Generate or verify deterministic THIRD-PARTY-NOTICES.json matching notices.rs."
    )
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=default_repo_root,
        help="Repository root containing Cargo.lock and ui/package-lock.json.",
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--output",
        type=Path,
        help="Target path for atomic generation of THIRD-PARTY-NOTICES.json.",
    )
    mode.add_argument(
        "--verify",
        type=Path,
        help="Verify an existing THIRD-PARTY-NOTICES.json against notices.rs schema and <= 1 MiB cap.",
    )
    parser.add_argument(
        "--expected-sha256",
        default=None,
        help="Optional expected 64-char lowercase SHA-256 digest when using --verify.",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        if args.verify is not None:
            summary = verify_notices_file(args.verify, expected_sha256=args.expected_sha256)
            print(
                f"notices verify OK: bytes={summary['bytes']} sha256={summary['sha256']} "
                f"rust_crates={summary['rust_crates']} npm_packages={summary['npm_packages']} "
                f"lock_sha256={summary['generated_from_lock_sha256']}"
            )
            return 0

        if args.expected_sha256 is not None:
            raise NoticesError("--expected-sha256 is only valid with --verify")

        doc, encoded, digest = build_notices_document(args.repo_root)
        atomic_write_notices(args.output, encoded)
        print(
            f"notices generate OK: bytes={len(encoded)} sha256={digest} "
            f"rust_crates={len(doc['rust_crates'])} npm_packages={len(doc['npm_packages'])} "
            f"lock_sha256={doc['generated_from_lock_sha256']}"
        )
        return 0
    except (NoticesError, OSError) as exc:
        print(f"[generate-notices] ERROR: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
