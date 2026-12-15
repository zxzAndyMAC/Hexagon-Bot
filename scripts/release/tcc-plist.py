#!/usr/bin/env python3
"""Single-source TCC Info.plist validation, merge, and exact UTF-8 verification.

Reads the 4 mandatory macOS TCC usage description keys strictly from the
repository single source of truth (crates/hex-desktop/Info.plist) without
hardcoding any description text.
"""

from __future__ import annotations

import argparse
import errno
import os
import plistlib
import stat
import sys
import tempfile
from pathlib import Path
from typing import Any
from xml.parsers.expat import ExpatError

REQUIRED_TCC_KEYS: tuple[str, ...] = (
    "NSMicrophoneUsageDescription",
    "NSCameraUsageDescription",
    "NSAppleEventsUsageDescription",
    "NSScreenCaptureUsageDescription",
)


class TccPlistError(Exception):
    """Raised when a source or target plist fails strict TCC validation."""


def _open_plist_fd(
    path: Path,
    *,
    role: str,
    reject_symlink: bool = False,
) -> tuple[int, int]:
    """Open a plist file safely (O_NOFOLLOW when rejecting symlinks) and return (fd, mode)."""
    if reject_symlink and path.is_symlink():
        raise TccPlistError(f"{role} must not be a symlink: {path}")

    flags = os.O_RDONLY
    if reject_symlink and hasattr(os, "O_NOFOLLOW"):
        flags |= os.O_NOFOLLOW

    try:
        fd = os.open(str(path), flags)
    except OSError as exc:
        if reject_symlink and exc.errno == errno.ELOOP:
            raise TccPlistError(f"{role} must not be a symlink: {path}") from exc
        if exc.errno == errno.ENOENT:
            raise TccPlistError(f"{role} not found: {path}") from exc
        raise TccPlistError(f"failed to open {role} ({path}): {exc}") from exc

    try:
        st = os.fstat(fd)
    except OSError as exc:
        os.close(fd)
        raise TccPlistError(f"failed to stat {role} ({path}): {exc}") from exc

    if not stat.S_ISREG(st.st_mode):
        os.close(fd)
        raise TccPlistError(f"{role} is not a regular file: {path}")

    return fd, stat.S_IMODE(st.st_mode)


def load_plist_dict_and_mode(
    path: Path,
    *,
    role: str,
    reject_symlink: bool = False,
) -> tuple[dict[str, Any], int]:
    """Load a plist file, enforce a dict root, and return (data, exact_file_mode)."""
    fd, file_mode = _open_plist_fd(path, role=role, reject_symlink=reject_symlink)
    try:
        with os.fdopen(fd, "rb") as fh:
            data = plistlib.load(fh)
    except (OSError, plistlib.InvalidFileException, ValueError, ExpatError) as exc:
        raise TccPlistError(f"failed to parse {role} as plist ({path}): {exc}") from exc

    if type(data) is not dict:
        raise TccPlistError(
            f"{role} root must be a plist dict, got {type(data).__name__}: {path}"
        )
    return data, file_mode


def load_plist_dict(
    path: Path,
    *,
    role: str,
    reject_symlink: bool = False,
) -> dict[str, Any]:
    """Load a plist file and enforce a dict root (fail-closed)."""
    data, _ = load_plist_dict_and_mode(path, role=role, reject_symlink=reject_symlink)
    return data


def _validate_tcc_value(key: str, data: dict[str, Any]) -> tuple[str | None, str | None]:
    """Validate a single TCC key in a loaded plist dictionary."""
    if key not in data:
        return None, f"{key}: missing"
    value = data[key]
    if type(value) is not str:
        return None, f"{key}: expected str, got {type(value).__name__}"
    if "\x00" in value:
        return None, f"{key}: contains NUL byte"
    if not value.strip():
        return None, f"{key}: empty or whitespace-only string"
    return value, None


def load_validated_source(source_path: Path) -> dict[str, str]:
    """Load and strictly validate all required TCC keys from the source plist."""
    data = load_plist_dict(source_path, role="TCC source plist")
    entries: dict[str, str] = {}
    errors: list[str] = []

    for key in REQUIRED_TCC_KEYS:
        value, err = _validate_tcc_value(key, data)
        if err is not None:
            errors.append(err)
        else:
            assert value is not None
            entries[key] = value

    if errors:
        raise TccPlistError(
            f"TCC source plist validation failed ({source_path}): " + "; ".join(errors)
        )
    return entries


def _verify_tcc_entries(
    expected_entries: dict[str, str],
    target_data: dict[str, Any],
    *,
    target_path: Path,
    label: str,
) -> None:
    """Verify all required TCC keys in target_data match expected_entries byte-for-byte in UTF-8."""
    errors: list[str] = []

    for key in REQUIRED_TCC_KEYS:
        actual, err = _validate_tcc_value(key, target_data)
        if err is not None:
            errors.append(err)
            continue
        assert actual is not None
        expected = expected_entries[key]
        actual_bytes = actual.encode("utf-8")
        expected_bytes = expected.encode("utf-8")
        if actual_bytes != expected_bytes:
            errors.append(
                f"{key}: UTF-8 byte mismatch "
                f"(expected {len(expected_bytes)} bytes, got {len(actual_bytes)} bytes)"
            )

    if errors:
        raise TccPlistError(
            f"[{label}] TCC Info.plist verification failed ({target_path}): "
            + "; ".join(errors)
        )


def atomic_write_verified_xml_plist(
    target_path: Path,
    data: dict[str, Any],
    *,
    orig_mode: int,
    expected_entries: dict[str, str],
) -> None:
    """Write XML plist to temp file, preserve exact mode, verify lossless round-trip, then replace."""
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
            plistlib.dump(data, tmp_fh, fmt=plistlib.FMT_XML, sort_keys=True)
            tmp_fh.flush()
            os.fchmod(tmp_fh.fileno(), orig_mode)
            os.fsync(tmp_fh.fileno())

        # Strictly before os.replace: read back XML temp file and assert exact mode + lossless UTF-8 round-trip.
        readback_data, readback_mode = load_plist_dict_and_mode(
            tmp_path,
            role="merged temp Info.plist",
            reject_symlink=True,
        )
        if readback_mode != orig_mode:
            raise TccPlistError(
                f"merged temp Info.plist mode mismatch ({tmp_path}): "
                f"expected {oct(orig_mode)}, got {oct(readback_mode)}"
            )
        _verify_tcc_entries(
            expected_entries,
            readback_data,
            target_path=tmp_path,
            label="merge-roundtrip",
        )

        os.replace(tmp_path, target_path)
        replaced = True
    finally:
        if not replaced and tmp_path is not None:
            try:
                os.unlink(tmp_path)
            except FileNotFoundError:
                pass
            except OSError as exc:
                print(
                    f"[tcc-plist] WARNING: failed to remove temporary plist file {tmp_path}: {exc}",
                    file=sys.stderr,
                )


def cmd_validate_source(source_path: Path) -> int:
    entries = load_validated_source(source_path)
    print(
        f"tcc-plist validate-source OK ({len(entries)}/{len(REQUIRED_TCC_KEYS)} keys): "
        f"{source_path}"
    )
    return 0


def cmd_merge(source_path: Path, target_path: Path) -> int:
    source_entries = load_validated_source(source_path)
    target_data, orig_mode = load_plist_dict_and_mode(
        target_path,
        role="target Info.plist",
        reject_symlink=True,
    )
    for key, value in source_entries.items():
        target_data[key] = value
    atomic_write_verified_xml_plist(
        target_path,
        target_data,
        orig_mode=orig_mode,
        expected_entries=source_entries,
    )
    print(
        f"tcc-plist merge OK ({len(source_entries)}/{len(REQUIRED_TCC_KEYS)} keys): "
        f"{source_path} -> {target_path}"
    )
    return 0


def cmd_verify(source_path: Path, target_path: Path, label: str) -> int:
    expected_entries = load_validated_source(source_path)
    target_data = load_plist_dict(
        target_path,
        role=f"{label} Info.plist",
        reject_symlink=True,
    )
    _verify_tcc_entries(
        expected_entries,
        target_data,
        target_path=target_path,
        label=label,
    )
    print(
        f"[{label}] TCC Info.plist OK "
        f"({len(REQUIRED_TCC_KEYS)}/{len(REQUIRED_TCC_KEYS)} keys exact UTF-8 match)"
    )
    return 0


def _add_common_plist_args(
    parser: argparse.ArgumentParser,
    *,
    include_target: bool = False,
) -> None:
    """Register shared --source (and optional --target) arguments."""
    parser.add_argument(
        "--source",
        required=True,
        type=Path,
        help="Path to the single-source TCC Info.plist.",
    )
    if include_target:
        parser.add_argument(
            "--target",
            required=True,
            type=Path,
            help="Path to the target app bundle Info.plist.",
        )


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Validate, merge, and verify macOS TCC Info.plist usage descriptions."
    )
    subparsers = parser.add_subparsers(dest="command", required=True)

    p_validate = subparsers.add_parser(
        "validate-source",
        help="Validate that the single-source TCC plist contains all required keys.",
    )
    _add_common_plist_args(p_validate, include_target=False)

    p_merge = subparsers.add_parser(
        "merge",
        help="Merge validated TCC keys verbatim into a target Info.plist (atomic XML write).",
    )
    _add_common_plist_args(p_merge, include_target=True)

    p_verify = subparsers.add_parser(
        "verify",
        help="Verify target Info.plist matches the single-source TCC keys byte-for-byte in UTF-8.",
    )
    _add_common_plist_args(p_verify, include_target=True)
    p_verify.add_argument(
        "--label",
        default="info-plist",
        help="Diagnostic label identifying the verified target (e.g. app-info-plist, dmg-info-plist).",
    )

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        if args.command == "validate-source":
            return cmd_validate_source(args.source)
        if args.command == "merge":
            return cmd_merge(args.source, args.target)
        if args.command == "verify":
            return cmd_verify(args.source, args.target, args.label)
        raise TccPlistError(f"unsupported command: {args.command}")
    except (TccPlistError, OSError) as exc:
        print(f"[tcc-plist] ERROR: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
