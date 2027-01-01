#!/usr/bin/env bash
# Read-only end-to-end verification of a macOS arm64 Hexagon.app (and optional .dmg & manifest.json).
# Strictly isolates scratch/mountpoints/runtime HOME under /Volumes/HexagonBuildCache/tmp/.
set -euo pipefail

readonly CACHE_ROOT="/Volumes/HexagonBuildCache"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
readonly SCRIPT_DIR
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd -P)"
readonly REPO_ROOT
readonly TCC_PLIST_HELPER="$SCRIPT_DIR/tcc-plist.py"
readonly NOTICES_HELPER="$SCRIPT_DIR/generate-notices.py"

APP_PATH=""
BUILD_LOG=""
DMG_PATH=""
MANIFEST_PATH=""
TCC_SOURCE_PLIST="$REPO_ROOT/crates/hex-desktop/Info.plist"
TMP_ROOT=""
SKIP_RUNTIME_SMOKE=0
TIMEOUT_SEC=15

SANDBOX_DIR=""
DMG_PRIVATE_MOUNT=""
DMG_FALLBACK_MOUNT=""
DMG_ACTUAL_MOUNT=""
DMG_OWNED_DEVS=""
DMG_ATTACH_PENDING=0
DMG_ATTACH_PARSED=0
DMG_CLEANUP_FAILED=0
SMOKE_STARTED=0
CLI_SMOKE_STATUS="SKIPPED"
FAILURES=0

usage() {
  cat <<'EOF'
Usage: scripts/release/verify-macos-release.sh --app-path <Hexagon.app> [options]

Read-only end-to-end verification for macOS arm64 Hexagon.app and optional .dmg.

Options:
  --app-path <path>          Path to Hexagon.app bundle (required, never mutated)
  --build-log <path>         Optional build log to check for strip warnings
  --dmg-path <path>          Optional path to Hexagon-<ver>-arm64.dmg (never mutated)
  --manifest <path>          Optional path to build manifest.json for parity checks
  --tcc-source-plist <path>  Single-source TCC Info.plist (default: crates/hex-desktop/Info.plist)
  --tmp-dir <dir>            Override scratch/mount root (default: /Volumes/HexagonBuildCache/tmp)
  --skip-runtime-smoke       Skip Stage 7 daemon runtime smoke test (offline mock-bundle testing only)
  --timeout <sec>            Runtime daemon readiness timeout in seconds (default: 15)
  -h, --help                 Show this help message
EOF
}

die() {
  echo "[verify-macos-release] ERROR: $*" >&2
  exit 1
}

pass() {
  echo "[PASS] $*"
}

fail() {
  echo "[FAIL] $*" >&2
  FAILURES=$((FAILURES + 1))
}

verify_tcc_info_plist() {
  local target_plist="$1"
  local label="$2"
  local skip_lint="${3:-0}"
  if [[ ! -f "$target_plist" || -L "$target_plist" ]]; then
    echo "missing or symlink Info.plist: $target_plist" >&2
    return 1
  fi
  if [[ "$skip_lint" -eq 0 ]] && ! plutil -lint "$target_plist" >/dev/null 2>&1; then
    echo "plutil -lint failed on $target_plist" >&2
    return 1
  fi
  python3 "$TCC_PLIST_HELPER" verify \
    --source "$TCC_SOURCE_PLIST" \
    --target "$target_plist" \
    --label "$label"
}

verify_third_party_notices() {
  local target_notices="$1"
  local expected_sha="${2:-}"
  if [[ -n "$expected_sha" ]]; then
    python3 "$NOTICES_HELPER" --verify "$target_notices" --expected-sha256 "$expected_sha"
  else
    python3 "$NOTICES_HELPER" --verify "$target_notices"
  fi
}

verify_embedded_binaries_and_hygiene() {
  local target_app="$1"
  python3 - "$target_app" "$BUILD_LOG" <<'PY'
import os, stat, subprocess, sys
from pathlib import Path

app = Path(sys.argv[1])
daemon = app / "Contents/MacOS/hex-daemon"
if not daemon.exists() or daemon.is_symlink() or not daemon.is_file():
    raise SystemExit("Embedded Contents/MacOS/hex-daemon missing or symlink")
st_daemon = daemon.lstat()
if st_daemon.st_nlink != 1:
    raise SystemExit(f"Embedded hex-daemon must have nlink==1 (got {st_daemon.st_nlink})")
daemon_mode = stat.S_IMODE(st_daemon.st_mode)
if daemon_mode & 0o111 == 0:
    raise SystemExit(f"Embedded hex-daemon is not executable (mode={oct(daemon_mode)})")
if daemon_mode & 0o6022 != 0:
    raise SystemExit(f"Embedded hex-daemon has unsafe permissions for trusted_binary (mode={oct(daemon_mode)})")

cli = app / "Contents/MacOS/hex"
if not cli.exists() or cli.is_symlink() or not cli.is_file():
    raise SystemExit("Embedded Contents/MacOS/hex missing or symlink")
st_cli = cli.lstat()
if st_cli.st_nlink != 1:
    raise SystemExit(f"Embedded hex CLI must have nlink==1 (got {st_cli.st_nlink})")
cli_mode = stat.S_IMODE(st_cli.st_mode)
if cli_mode & 0o111 == 0 or cli_mode & 0o400 == 0:
    raise SystemExit(f"Embedded hex CLI must be executable and readable (mode={oct(cli_mode)})")
if cli_mode & 0o6222 != 0:
    raise SystemExit(f"Embedded hex CLI must not be writable or setuid/setgid (mode={oct(cli_mode)})")

allowed_prefixes = (
    "/System/Library/",
    "/usr/lib/",
    "@executable_path/",
    "@loader_path/",
    "@rpath/",
)
magics = {
    b"\xcf\xfa\xed\xfe",
    b"\xfe\xed\xfa\xcf",
    b"\xce\xfa\xed\xfe",
    b"\xfe\xed\xfa\xce",
    b"\xca\xfe\xba\xbe",
    b"\xbe\xba\xfe\xca",
}
audited_paths = set()
leaks = []
arch_errors = []
wasm_files = []
for root, dirs, files in os.walk(app):
    dirs.sort()
    files.sort()
    for name in files:
        p = Path(root) / name
        rel = p.relative_to(app).as_posix()
        if name.endswith(".wasm"):
            wasm_files.append(rel)
        if p.is_symlink() or not p.is_file():
            continue
        with p.open("rb") as fh:
            head = fh.read(4)
        if head not in magics:
            continue
        audited_paths.add(rel)
        archs = subprocess.check_output(["lipo", "-archs", str(p)], text=True).strip().split()
        if "arm64" not in archs:
            arch_errors.append(f"{rel} lacks arm64 ({archs})")
        out = subprocess.check_output(["otool", "-L", str(p)], text=True)
        for line in out.splitlines()[1:]:
            dep = line.strip().split(" (", 1)[0].strip()
            if dep and not dep.startswith(allowed_prefixes):
                leaks.append(f"{rel} -> {dep}")

limits = {"hex-desktop": 2000, "hex-daemon": 2000, "hex": 1000}
required_macho = {f"Contents/MacOS/{name}" for name in limits}
missing_macho = sorted(required_macho - audited_paths)
if missing_macho:
    raise SystemExit(f"Required arm64 Mach-O binaries missing or not Mach-O: {missing_macho}")
if sys.argv[2]:
    with open(sys.argv[2], encoding="utf-8") as build:
        for line in build:
            line = line.lower()
            if "rust-objcopy" in line or ("strip" in line and any(
                word in line for word in ("warning", "failed", "failure", "error")
            )):
                raise SystemExit("Build log contains a stripping diagnostic")
for name, limit in limits.items():
    path = str(app / "Contents/MacOS" / name)
    count = len(subprocess.check_output(["nm", "-a", path]).splitlines())
    commands = subprocess.check_output(["otool", "-l", path])
    if not commands.strip() or b"__DWARF" in commands or not 0 < count <= limit:
        raise SystemExit(f"Strip verification failed for {name}: nm -a {count}/{limit}, check DWARF")
    print(f"{name}: nm -a {count}/{limit}, no DWARF")
if arch_errors:
    raise SystemExit(f"Mach-O arm64 check failed: {arch_errors}")
if leaks:
    raise SystemExit(f"Non-system dylib leaks found: {leaks}")
if wasm_files:
    raise SystemExit(f"Forbidden .wasm files found in bundle: {wasm_files}")
print(
    f"hex-daemon mode={oct(daemon_mode)}, hex mode={oct(cli_mode)}, "
    f"audited_macho={len(audited_paths)}, non_system_dylibs=0, wasm_files=0"
)
PY
}

# Single shared ownership query for this run's DMG attachment(s).
# Args: <known_owned_devs_newline_list> <allow_discover_by_private_mp: 0|1>
# Outputs one confirmed owned dev-entry per line on stdout.
# Returns 0 on verified query (0 lines => confirmed clean), or 2 on query/schema/ownership conflict.
query_owned_dmg_attachments() {
  local known_devs_arg="$1"
  local allow_discover_arg="$2"
  python3 - "$DMG_PRIVATE_MOUNT" "$DMG_FALLBACK_MOUNT" "$DMG_PATH" "$known_devs_arg" "$allow_discover_arg" <<'PY'
import os, plistlib, re, subprocess, sys
from xml.parsers.expat import ExpatError

dmg_private_mount, dmg_fallback_mount, dmg_path, known_devs_raw, allow_discover_flag = sys.argv[1:6]

private_mp = os.path.realpath(dmg_private_mount) if dmg_private_mount else ""
fallback_mp = os.path.realpath(dmg_fallback_mount) if dmg_fallback_mount else ""
expected_dmg_realpath = os.path.realpath(dmg_path) if dmg_path else ""
known_devs = {line.strip() for line in known_devs_raw.splitlines() if line.strip()}
allow_discover = allow_discover_flag == "1"

allowed_mps = set()
if private_mp:
    allowed_mps.add(private_mp)
if fallback_mp:
    allowed_mps.add(fallback_mp)

try:
    proc = subprocess.run(
        ["hdiutil", "info", "-plist"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
except OSError as exc:
    print(f"[verify-macos-release] ERROR: failed to invoke hdiutil info: {exc}", file=sys.stderr)
    raise SystemExit(2)

if proc.returncode != 0:
    err_detail = proc.stderr.decode("utf-8", errors="replace").strip()
    print(
        f"[verify-macos-release] ERROR: hdiutil info -plist exited {proc.returncode}"
        + (f": {err_detail}" if err_detail else ""),
        file=sys.stderr,
    )
    raise SystemExit(2)

try:
    doc = plistlib.loads(proc.stdout)
except (plistlib.InvalidFileException, ValueError, ExpatError) as exc:
    print(f"[verify-macos-release] ERROR: failed to parse hdiutil info -plist: {exc}", file=sys.stderr)
    raise SystemExit(2)

if type(doc) is not dict or "images" not in doc or not isinstance(doc["images"], list):
    print(
        "[verify-macos-release] ERROR: hdiutil info -plist has incomplete or invalid structure (missing 'images' list)",
        file=sys.stderr,
    )
    raise SystemExit(2)

def whole_disk_of(dev: str) -> str:
    return re.sub(r"s\d+$", "", dev)


targets = []
seen = set()
for img in doc["images"]:
    if not isinstance(img, dict):
        print(
            "[verify-macos-release] ERROR: hdiutil info -plist contains non-dict image entry",
            file=sys.stderr,
        )
        raise SystemExit(2)

    if "image-path" not in img or type(img["image-path"]) is not str or img["image-path"].strip() == "":
        print(
            "[verify-macos-release] ERROR: hdiutil info -plist image entry missing valid non-empty string 'image-path'",
            file=sys.stderr,
        )
        raise SystemExit(2)

    if "system-entities" not in img or not isinstance(img["system-entities"], list):
        print(
            "[verify-macos-release] ERROR: hdiutil info -plist image entry missing valid 'system-entities' list",
            file=sys.stderr,
        )
        raise SystemExit(2)

    entities = img["system-entities"]
    img_devs = set()
    img_mps = set()
    for ent in entities:
        if not isinstance(ent, dict):
            print(
                f"[verify-macos-release] ERROR: hdiutil info -plist contains non-dict system-entity ({type(ent).__name__})",
                file=sys.stderr,
            )
            raise SystemExit(2)
        if "dev-entry" in ent:
            if type(ent["dev-entry"]) is not str or ent["dev-entry"].strip() == "":
                print(
                    f"[verify-macos-release] ERROR: hdiutil info -plist system-entity has invalid 'dev-entry' ({type(ent['dev-entry']).__name__})",
                    file=sys.stderr,
                )
                raise SystemExit(2)
            img_devs.add(ent["dev-entry"])
        if "mount-point" in ent:
            if type(ent["mount-point"]) is not str or ent["mount-point"].strip() == "":
                print(
                    f"[verify-macos-release] ERROR: hdiutil info -plist system-entity has invalid 'mount-point' ({type(ent['mount-point']).__name__})",
                    file=sys.stderr,
                )
                raise SystemExit(2)
            img_mps.add(os.path.realpath(ent["mount-point"]))

    raw_img_path = img["image-path"]
    img_path_matches = bool(expected_dmg_realpath) and (os.path.realpath(raw_img_path) == expected_dmg_realpath)

    hits_known_dev = bool(known_devs and (img_devs & known_devs))
    hits_private_mp = bool(private_mp and (private_mp in img_mps))
    hits_fallback_mp = bool(fallback_mp and (fallback_mp in img_mps))

    if hits_private_mp or hits_fallback_mp:
        if not img_path_matches:
            print(
                f"[verify-macos-release] ERROR: Mount ownership conflict: foreign image {raw_img_path!r} at tracked mountpoint",
                file=sys.stderr,
            )
            raise SystemExit(2)
        if known_devs and not hits_known_dev:
            print(
                f"[verify-macos-release] ERROR: Mount ownership conflict: device replaced at tracked mountpoint (expected {sorted(known_devs)}, saw {sorted(img_devs)})",
                file=sys.stderr,
            )
            raise SystemExit(2)
        if not known_devs and hits_fallback_mp and not hits_private_mp:
            print(
                f"[verify-macos-release] ERROR: Ambiguous non-private fallback mountpoint ({fallback_mp}) without known device identity",
                file=sys.stderr,
            )
            raise SystemExit(2)
        if not known_devs and hits_private_mp:
            if not allow_discover:
                print(
                    f"[verify-macos-release] ERROR: Mount ownership conflict: newly appearing device {sorted(img_devs)} at private mountpoint during retry/post-detach",
                    file=sys.stderr,
                )
                raise SystemExit(2)
            extra_mps = img_mps - {private_mp}
            if extra_mps:
                print(
                    f"[verify-macos-release] ERROR: Mount location conflict: image at private mountpoint ({private_mp}) also mounted at extra location(s) {sorted(extra_mps)}",
                    file=sys.stderr,
                )
                raise SystemExit(2)
            if not img_devs:
                print(
                    f"[verify-macos-release] ERROR: Ambiguous mount at private mountpoint ({private_mp}) without dev-entry",
                    file=sys.stderr,
                )
                raise SystemExit(2)

    if hits_known_dev:
        if not img_path_matches:
            print(
                f"[verify-macos-release] ERROR: Mount ownership conflict: known device {sorted(img_devs & known_devs)} now belongs to foreign image {raw_img_path!r}",
                file=sys.stderr,
            )
            raise SystemExit(2)
        known_whole_disks = {whole_disk_of(d) for d in known_devs}
        foreign_devs = {
            d for d in img_devs
            if d not in known_devs and whole_disk_of(d) not in known_whole_disks
        }
        if foreign_devs:
            print(
                f"[verify-macos-release] ERROR: Mount identity ambiguity: image retains known device(s) {sorted(img_devs & known_devs)} alongside foreign device(s) {sorted(foreign_devs)}",
                file=sys.stderr,
            )
            raise SystemExit(2)
        unexpected_mps = img_mps - allowed_mps
        if unexpected_mps:
            print(
                f"[verify-macos-release] ERROR: Mount location conflict: known device {sorted(img_devs & known_devs)} mounted at unregistered location(s) {sorted(unexpected_mps)}",
                file=sys.stderr,
            )
            raise SystemExit(2)

    discovered_private = (
        not known_devs
        and allow_discover
        and hits_private_mp
        and img_path_matches
        and (img_mps - {private_mp}) == set()
    )
    if not (hits_known_dev or discovered_private):
        continue

    selectable_devs = (img_devs & known_devs) if known_devs else img_devs
    if not selectable_devs:
        print(
            "[verify-macos-release] ERROR: Owned DMG attachment has no selectable dev-entry in hdiutil info -plist",
            file=sys.stderr,
        )
        raise SystemExit(2)

    whole_disks = sorted(d for d in selectable_devs if re.fullmatch(r"disk\d+", os.path.basename(d)))
    detach_target = whole_disks[0] if whole_disks else sorted(selectable_devs)[0]
    if detach_target not in seen:
        seen.add(detach_target)
        targets.append(detach_target)

for t in targets:
    print(t)
PY
}

# Unified teardown for EVERY successful hdiutil attach path (normal, failure, empty/malformed plist, EXIT).
# Locks discovered devices before first detach, forbids device expansion on retry/post-detach,
# and clears DMG_ATTACH_PENDING=0 ONLY when confirmed owned residual count == 0.
finalize_dmg_mount() {
  if [[ "$DMG_ATTACH_PENDING" -eq 0 ]]; then
    return 0
  fi

  local allow_discover=0
  if [[ -z "$DMG_OWNED_DEVS" ]]; then
    allow_discover=1
  fi

  local owned_out=""
  if ! owned_out="$(query_owned_dmg_attachments "$DMG_OWNED_DEVS" "$allow_discover")"; then
    DMG_CLEANUP_FAILED=1
    echo "[verify-macos-release] ERROR: Cannot verify DMG mount ownership during teardown; refusing blind detach." >&2
    return 1
  fi

  if [[ -z "$owned_out" ]]; then
    if [[ "$DMG_ATTACH_PARSED" -eq 0 ]]; then
      DMG_CLEANUP_FAILED=1
      echo "[verify-macos-release] ERROR: hdiutil attach succeeded with empty/unparseable plist and no attachment matched private mountpoint ($DMG_PRIVATE_MOUNT); ownership unconfirmed, refusing to detach unrelated mounts." >&2
      return 1
    fi
    DMG_ATTACH_PENDING=0
    return 0
  fi

  # Lock discovered devices before the first detach so retries can NEVER expand to a new device.
  if [[ -z "$DMG_OWNED_DEVS" ]]; then
    DMG_OWNED_DEVS="$owned_out"
  fi

  local attempt target
  for attempt in normal force; do
    if [[ "$attempt" == "force" ]]; then
      if ! owned_out="$(query_owned_dmg_attachments "$DMG_OWNED_DEVS" 0)"; then
        DMG_CLEANUP_FAILED=1
        echo "[verify-macos-release] ERROR: Ownership re-verification failed before force detach; stopping without detaching unrelated mounts." >&2
        return 1
      fi
      if [[ -z "$owned_out" ]]; then
        break
      fi
    fi

    while IFS= read -r target; do
      [[ -n "$target" ]] || continue
      if [[ "$attempt" == "normal" ]]; then
        hdiutil detach "$target" >/dev/null 2>&1 || true
      else
        hdiutil detach "$target" -force >/dev/null 2>&1 || true
      fi
    done <<< "$owned_out"
  done

  if ! owned_out="$(query_owned_dmg_attachments "$DMG_OWNED_DEVS" 0)"; then
    DMG_CLEANUP_FAILED=1
    echo "[verify-macos-release] ERROR: Final residual DMG ownership query failed; cannot confirm clean unmount." >&2
    return 1
  fi

  if [[ -n "$owned_out" ]]; then
    DMG_CLEANUP_FAILED=1
    echo "[verify-macos-release] ERROR: Owned DMG attachment(s) remain mounted after teardown: $(printf '%s' "$owned_out" | tr '\n' ' ')" >&2
    return 1
  fi

  DMG_ATTACH_PENDING=0
  return 0
}

cleanup() {
  local rc=$?
  # Only sweep lingering smoke child processes if Stage 7 was actually started.
  if [[ "$SMOKE_STARTED" -eq 1 && -n "$SANDBOX_DIR" ]]; then
    local pids
    pids="$(pgrep -f "$SANDBOX_DIR" 2>/dev/null || true)"
    if [[ -n "$pids" ]]; then
      echo "$pids" | xargs kill -TERM 2>/dev/null || true
      sleep 0.2
      pids="$(pgrep -f "$SANDBOX_DIR" 2>/dev/null || true)"
      if [[ -n "$pids" ]]; then
        echo "$pids" | xargs kill -KILL 2>/dev/null || true
      fi
    fi
  fi
  if [[ "$DMG_ATTACH_PENDING" -eq 1 && "$DMG_CLEANUP_FAILED" -eq 0 ]]; then
    finalize_dmg_mount || true
  fi
  if [[ "$DMG_ATTACH_PENDING" -eq 0 && "$DMG_CLEANUP_FAILED" -eq 0 ]]; then
    if [[ -n "$SANDBOX_DIR" && -d "$SANDBOX_DIR" ]]; then
      chmod -R u+w "$SANDBOX_DIR" 2>/dev/null || true
      rm -rf "$SANDBOX_DIR"
    fi
  else
    echo "[verify-macos-release] ERROR: Preserving sandbox directory on disk because DMG teardown did not confirm clean unmount (DMG_ATTACH_PENDING=$DMG_ATTACH_PENDING, DMG_CLEANUP_FAILED=$DMG_CLEANUP_FAILED): ${SANDBOX_DIR:-<unset>}" >&2
    if [[ "$rc" -eq 0 ]]; then
      rc=1
    fi
  fi
  exit "$rc"
}
trap cleanup EXIT

while [[ $# -gt 0 ]]; do
  case "$1" in
    --app-path)
      [[ $# -ge 2 ]] || die "--app-path requires a value"
      APP_PATH="$2"
      shift 2
      ;;
    --build-log)
      [[ $# -ge 2 && -n "$2" && -f "$2" && -r "$2" ]] || die "--build-log requires a readable file"
      BUILD_LOG="$2"
      shift 2
      ;;
    --dmg-path)
      [[ $# -ge 2 ]] || die "--dmg-path requires a value"
      DMG_PATH="$2"
      shift 2
      ;;
    --manifest)
      [[ $# -ge 2 ]] || die "--manifest requires a value"
      MANIFEST_PATH="$2"
      shift 2
      ;;
    --tcc-source-plist)
      [[ $# -ge 2 ]] || die "--tcc-source-plist requires a value"
      TCC_SOURCE_PLIST="$2"
      shift 2
      ;;
    --tmp-dir)
      [[ $# -ge 2 ]] || die "--tmp-dir requires a value"
      TMP_ROOT="$2"
      shift 2
      ;;
    --skip-runtime-smoke)
      SKIP_RUNTIME_SMOKE=1
      shift
      ;;
    --timeout)
      [[ $# -ge 2 ]] || die "--timeout requires a value"
      TIMEOUT_SEC="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      die "Unknown argument: $1 (use --help)"
      ;;
  esac
done

[[ -n "$APP_PATH" ]] || die "--app-path is required"
[[ -d "$APP_PATH" ]] || die "App bundle not found: $APP_PATH"
if [[ -n "$DMG_PATH" && ! -f "$DMG_PATH" ]]; then
  die "DMG file not found: $DMG_PATH"
fi
if [[ -n "$MANIFEST_PATH" && ! -f "$MANIFEST_PATH" ]]; then
  die "Manifest file not found: $MANIFEST_PATH"
fi

# Scratch/mount root: defaults to D08 external cache unless --tmp-dir is explicitly supplied.
if [[ -n "$TMP_ROOT" ]]; then
  [[ -d "$TMP_ROOT" && -w "$TMP_ROOT" ]] || die "Scratch directory not found or writable: $TMP_ROOT"
  TMP_ROOT="$(cd "$TMP_ROOT" && pwd -P)"
else
  [[ -d "$CACHE_ROOT" && -w "$CACHE_ROOT" ]] || die "D08 external disk not mounted or writable: $CACHE_ROOT"
  mkdir -p "$CACHE_ROOT/tmp"
  TMP_ROOT="$CACHE_ROOT/tmp"
fi
export TMPDIR="$TMP_ROOT"

for cmd in python3 plutil lipo otool nm codesign shasum hdiutil; do
  command -v "$cmd" >/dev/null 2>&1 || die "Required tool not found: $cmd"
done
[[ -f "$TCC_PLIST_HELPER" ]] || die "TCC plist helper not found: $TCC_PLIST_HELPER"
[[ -f "$NOTICES_HELPER" ]] || die "Third-party notices helper not found: $NOTICES_HELPER"

APP_PATH="$(cd "$APP_PATH" && pwd -P)"
if [[ -n "$DMG_PATH" ]]; then
  DMG_PATH="$(cd "$(dirname "$DMG_PATH")" && pwd -P)/$(basename "$DMG_PATH")"
fi

# Keep sandbox path short so macOS AF_UNIX sun_path (<104 bytes) always fits cleanly.
SANDBOX_DIR="$(mktemp -d "$TMP_ROOT/vmr-XXXXXX")"
chmod 0700 "$SANDBOX_DIR"
DMG_PRIVATE_MOUNT="$SANDBOX_DIR/mnt"

echo "=== Hexagon macOS Release Verification ==="
echo "APP_PATH=$APP_PATH"
echo "TCC_SOURCE_PLIST=$TCC_SOURCE_PLIST"
[[ -n "$DMG_PATH" ]] && echo "DMG_PATH=$DMG_PATH"
[[ -n "$MANIFEST_PATH" ]] && echo "MANIFEST_PATH=$MANIFEST_PATH"

# ---------------------------------------------------------------------------
# 1. Bundle structure & Info.plist
# ---------------------------------------------------------------------------
PLIST_PATH="$APP_PATH/Contents/Info.plist"
DESKTOP_BIN="$APP_PATH/Contents/MacOS/hex-desktop"
DAEMON_BIN="$APP_PATH/Contents/MacOS/hex-daemon"
CLI_BIN="$APP_PATH/Contents/MacOS/hex"
NOTICES_JSON="$APP_PATH/Contents/Resources/THIRD-PARTY-NOTICES.json"
APP_PLIST_LINTED=0

if [[ -f "$PLIST_PATH" && ! -L "$PLIST_PATH" && -f "$DESKTOP_BIN" && ! -L "$DESKTOP_BIN" && -f "$DAEMON_BIN" && ! -L "$DAEMON_BIN" && -f "$CLI_BIN" && ! -L "$CLI_BIN" && -d "$APP_PATH/Contents/Resources" ]]; then
  if plutil -lint "$PLIST_PATH" >/dev/null 2>&1; then
    APP_PLIST_LINTED=1
    if PLIST_SUMMARY="$(python3 - "$PLIST_PATH" <<'PY'
import plistlib, sys
from pathlib import Path
with Path(sys.argv[1]).open("rb") as fh:
    info = plistlib.load(fh)
required_str = [
    "CFBundleIdentifier",
    "CFBundleName",
    "CFBundleDisplayName",
    "CFBundleExecutable",
    "CFBundlePackageType",
    "CFBundleShortVersionString",
    "CFBundleVersion",
    "LSMinimumSystemVersion",
]
missing = [k for k in required_str if not isinstance(info.get(k), str) or not info[k].strip()]
if missing:
    raise SystemExit(f"Missing required Info.plist keys: {missing}")
if info["CFBundleExecutable"] != "hex-desktop":
    raise SystemExit(f"Unexpected CFBundleExecutable: {info['CFBundleExecutable']}")
if info["CFBundlePackageType"] != "APPL":
    raise SystemExit(f"Unexpected CFBundlePackageType: {info['CFBundlePackageType']}")
if info.get("NSHighResolutionCapable") is not True:
    raise SystemExit(f"NSHighResolutionCapable must be true, got {info.get('NSHighResolutionCapable')!r}")
print(
    f"bundle_id={info['CFBundleIdentifier']} version={info['CFBundleShortVersionString']} "
    f"exec={info['CFBundleExecutable']} min_macos={info['LSMinimumSystemVersion']}"
)
PY
)"; then
      pass "1. Bundle structure & Info.plist valid ($PLIST_SUMMARY)"
    else
      fail "1. Info.plist validation failed"
    fi
  else
    fail "1. plutil -lint failed on $PLIST_PATH"
  fi
else
  fail "1. Missing required Hexagon.app bundle files under $APP_PATH/Contents"
fi

# ---------------------------------------------------------------------------
# 1b. App Info.plist exact TCC usage descriptions verification
# ---------------------------------------------------------------------------
if TCC_APP_OUT="$(verify_tcc_info_plist "$PLIST_PATH" "app-info-plist" "$APP_PLIST_LINTED" 2>&1)"; then
  pass "1b. App Info.plist TCC usage descriptions verified ($TCC_APP_OUT)"
else
  fail "1b. App Info.plist TCC usage descriptions verification failed: $TCC_APP_OUT"
fi

# ---------------------------------------------------------------------------
# 2. Mach-O arm64 architecture check across all Mach-O binaries
# ---------------------------------------------------------------------------
if ARCH_REPORT="$(python3 - "$APP_PATH" <<'PY'
import os, subprocess, sys
from pathlib import Path

app = Path(sys.argv[1])
magics = {
    b"\xcf\xfa\xed\xfe",
    b"\xfe\xed\xfa\xcf",
    b"\xce\xfa\xed\xfe",
    b"\xfe\xed\xfa\xce",
    b"\xca\xfe\xba\xbe",
    b"\xbe\xba\xfe\xca",
}
found = []
found_paths = set()
errors = []
for root, dirs, files in os.walk(app):
    dirs.sort()
    files.sort()
    for name in files:
        p = Path(root) / name
        if p.is_symlink() or not p.is_file():
            continue
        try:
            with p.open("rb") as fh:
                head = fh.read(4)
        except OSError:
            continue
        if head in magics:
            rel = p.relative_to(app).as_posix()
            archs = subprocess.check_output(["lipo", "-archs", str(p)], text=True).strip().split()
            found.append(f"{rel}:{'+'.join(archs)}")
            found_paths.add(rel)
            if "arm64" not in archs:
                errors.append(f"{rel} lacks arm64 ({archs})")
if not found:
    raise SystemExit("No Mach-O binaries found inside app bundle")
missing_req = sorted({"Contents/MacOS/hex", "Contents/MacOS/hex-daemon", "Contents/MacOS/hex-desktop"} - found_paths)
if missing_req:
    errors.append(f"missing required Mach-O binaries: {missing_req}")
if errors:
    raise SystemExit("; ".join(errors))
print(", ".join(found))
PY
)"; then
  pass "2. Mach-O arm64 architecture verified ($ARCH_REPORT)"
else
  fail "2. Mach-O architecture check failed"
fi

# ---------------------------------------------------------------------------
# 3. Code signature verification
# ---------------------------------------------------------------------------
if CS_VERIFY_OUT="$(codesign --verify --deep --strict --verbose=2 "$APP_PATH" 2>&1)"; then
  CS_INFO_OUT="$(codesign -dvvv "$APP_PATH" 2>&1 || true)"
  CS_SUMMARY="$(python3 - "$CS_INFO_OUT" <<'PY'
import sys
text = sys.argv[1]
sig = "unknown"
cdhash = "unknown"
ident = "unknown"
team = "not set"
authority = None
for line in text.splitlines():
    if line.startswith("Signature="):
        sig = line.split("=", 1)[1].strip()
    elif line.startswith("Authority="):
        if authority is None:
            authority = line.split("=", 1)[1].strip()
    elif line.startswith("CDHash="):
        cdhash = line.split("=", 1)[1].strip()
    elif line.startswith("Identifier="):
        ident = line.split("=", 1)[1].strip()
    elif line.startswith("TeamIdentifier="):
        team = line.split("=", 1)[1].strip()
if authority:
    mode = f"Developer ID ({authority})"
elif sig == "adhoc":
    mode = "ad-hoc local build (notarized=false)"
else:
    mode = sig
print(f"mode={mode} identifier={ident} team={team} cdhash={cdhash}")
PY
)"
  if ! CS_DAEMON_OUT="$(codesign --verify --strict --verbose=2 "$DAEMON_BIN" 2>&1)"; then
    fail "3. Nested hex-daemon codesign --verify --strict FAILED: $CS_DAEMON_OUT"
  elif ! CS_CLI_OUT="$(codesign --verify --strict --verbose=2 "$CLI_BIN" 2>&1)"; then
    fail "3. Nested hex CLI codesign --verify --strict FAILED: $CS_CLI_OUT"
  else
    pass "3. codesign --verify --deep --strict OK (nested hex-daemon + hex verified; $CS_SUMMARY)"
  fi
else
  fail "3. codesign --verify --deep --strict FAILED: $CS_VERIFY_OUT"
fi

# ---------------------------------------------------------------------------
# 4. Embedded hex-daemon & hex CLI checks, otool -L audit, and 0 .wasm check
# ---------------------------------------------------------------------------
if DYLIB_REPORT="$(verify_embedded_binaries_and_hygiene "$APP_PATH" 2>&1)"; then
  pass "4. Embedded hex-daemon & hex CLI + otool -L audit CLEAN ($DYLIB_REPORT)"
else
  fail "4. Embedded hex-daemon / hex CLI / otool -L audit failed: $DYLIB_REPORT"
fi

# ---------------------------------------------------------------------------
# 4b. Contents/Resources/THIRD-PARTY-NOTICES.json verification
# ---------------------------------------------------------------------------
if NOTICES_APP_OUT="$(verify_third_party_notices "$NOTICES_JSON" 2>&1)"; then
  pass "4b. App THIRD-PARTY-NOTICES.json verified ($NOTICES_APP_OUT)"
else
  fail "4b. App THIRD-PARTY-NOTICES.json verification failed: $NOTICES_APP_OUT"
fi

# ---------------------------------------------------------------------------
# 5. Optional manifest.json parity check
# ---------------------------------------------------------------------------
if [[ -n "$MANIFEST_PATH" ]]; then
  if MANIFEST_REPORT="$(python3 - "$APP_PATH" "$MANIFEST_PATH" 2>&1 <<'PY'
import hashlib, hmac, json, plistlib, sys
from pathlib import Path

app = Path(sys.argv[1])
manifest = json.loads(Path(sys.argv[2]).read_text(encoding="utf-8"))
with (app / "Contents/Info.plist").open("rb") as fh:
    plist = plistlib.load(fh)
if manifest.get("version") != plist.get("CFBundleShortVersionString"):
    raise SystemExit("manifest version does not match Info.plist")
if manifest.get("bundle_identifier") != plist.get("CFBundleIdentifier"):
    raise SystemExit("manifest bundle_identifier does not match Info.plist")
macho_entries = manifest.get("macho_binaries", [])
if not isinstance(macho_entries, list) or not macho_entries:
    raise SystemExit("manifest macho_binaries missing or empty")
seen_paths = set()
for entry in macho_entries:
    rel = entry["path"]
    seen_paths.add(rel)
    p = app / rel
    if p.is_symlink() or not p.is_file():
        raise SystemExit(f"manifest Mach-O missing or symlink: {rel}")
    digest = hashlib.sha256(p.read_bytes()).hexdigest()
    if not hmac.compare_digest(digest, str(entry["sha256"]).lower()) or p.stat().st_size != entry["size_bytes"]:
        raise SystemExit(f"manifest digest/size mismatch for {rel}")
for req in ("Contents/MacOS/hex", "Contents/MacOS/hex-daemon", "Contents/MacOS/hex-desktop"):
    if req not in seen_paths:
        raise SystemExit(f"manifest macho_binaries missing required entry: {req}")

def check_pin(rel: str, field: str) -> None:
    p = app / rel
    if p.is_symlink() or not p.is_file():
        raise SystemExit(f"missing or symlink {rel} for manifest.{field}")
    expected = manifest.get(field)
    if not isinstance(expected, str) or len(expected) != 64:
        raise SystemExit(f"manifest missing valid 64-hex {field}")
    actual = hashlib.sha256(p.read_bytes()).hexdigest()
    if not hmac.compare_digest(actual, expected.lower()):
        raise SystemExit(f"manifest {field} mismatch (expected={expected} actual={actual})")

check_pin("Contents/MacOS/hex-daemon", "bundled_daemon_sha256")
check_pin("Contents/MacOS/hex", "bundled_cli_sha256")
check_pin("Contents/Resources/THIRD-PARTY-NOTICES.json", "third_party_notices_sha256")
print(f"version={manifest['version']} macho_checked={len(macho_entries)} daemon+cli+notices_sha256=OK")
PY
)"; then
    pass "5. Manifest parity verified ($MANIFEST_REPORT)"
  else
    fail "5. Manifest parity check failed: $MANIFEST_REPORT"
  fi
fi

# ---------------------------------------------------------------------------
# 6. Optional DMG verification (read-only private mount + parity + clean detach)
# ---------------------------------------------------------------------------
if [[ -n "$DMG_PATH" ]]; then
  DMG_OK=1
  if ! hdiutil verify "$DMG_PATH" >/dev/null 2>&1; then
    fail "6. hdiutil verify FAILED on $DMG_PATH"
    DMG_OK=0
  fi

  if [[ "$DMG_OK" -eq 1 && -f "${DMG_PATH}.sha256" ]]; then
    EXPECTED_DMG_SHA="$(awk '{print $1}' "${DMG_PATH}.sha256")"
    ACTUAL_DMG_SHA="$(shasum -a 256 "$DMG_PATH" | awk '{print $1}')"
    if [[ "$EXPECTED_DMG_SHA" != "$ACTUAL_DMG_SHA" ]]; then
      fail "6. DMG SHA-256 mismatch against ${DMG_PATH}.sha256"
      DMG_OK=0
    fi
  fi

  if [[ "$DMG_OK" -eq 1 ]]; then
    mkdir -p "$DMG_PRIVATE_MOUNT"
    if ATTACH_PLIST="$(hdiutil attach -readonly -nobrowse -noautoopen -plist -mountpoint "$DMG_PRIVATE_MOUNT" "$DMG_PATH" 2>/dev/null)"; then
      DMG_ATTACH_PENDING=1
    elif ATTACH_PLIST="$(hdiutil attach -readonly -nobrowse -noautoopen -plist "$DMG_PATH" 2>/dev/null)"; then
      # Fallback for noowners/sparseimage TMPDIR volumes where macOS disallows nested mountpoints;
      # read-only virtual mount under /Volumes/ writes zero files to internal disk.
      DMG_ATTACH_PENDING=1
    fi

    if [[ "$DMG_ATTACH_PENDING" -eq 1 ]]; then
      if [[ -z "$ATTACH_PLIST" ]]; then
        fail "6. hdiutil attach succeeded with empty plist output"
        DMG_OK=0
      elif PARSED_ATTACH="$(python3 - "$ATTACH_PLIST" "$DMG_PRIVATE_MOUNT" <<'PY'
import os, plistlib, sys
from xml.parsers.expat import ExpatError

try:
    data = plistlib.loads(sys.argv[1].encode("utf-8"))
except (plistlib.InvalidFileException, ValueError, ExpatError) as exc:
    raise SystemExit(f"invalid attach plist: {exc}")

if type(data) is not dict:
    raise SystemExit(f"attach plist root must be dict, got {type(data).__name__}")

entities = data.get("system-entities")
if not isinstance(entities, list) or not entities:
    raise SystemExit("attach plist missing system-entities")

private_mp_real = os.path.realpath(sys.argv[2]) if sys.argv[2] else ""
mp = ""
devs = []
seen = set()
for ent in entities:
    if type(ent) is not dict:
        continue
    dev = ent.get("dev-entry")
    if isinstance(dev, str) and dev:
        if dev not in seen:
            seen.add(dev)
            devs.append(dev)
    if not mp and isinstance(ent.get("mount-point"), str) and ent["mount-point"]:
        mp = ent["mount-point"]

if not devs and not mp:
    raise SystemExit("attach plist contained no dev-entry or mount-point")

fallback_mp = mp if (mp and os.path.realpath(mp) != private_mp_real) else ""
print(mp)
print(fallback_mp)
for d in devs:
    print(d)
PY
)"; then
        DMG_ACTUAL_MOUNT="$(printf '%s\n' "$PARSED_ATTACH" | sed -n '1p')"
        DMG_FALLBACK_MOUNT="$(printf '%s\n' "$PARSED_ATTACH" | sed -n '2p')"
        DMG_OWNED_DEVS="$(printf '%s\n' "$PARSED_ATTACH" | sed '1,2d')"
        if [[ -n "$DMG_OWNED_DEVS" ]]; then
          DMG_ATTACH_PARSED=1
        fi
        if [[ -z "$DMG_ACTUAL_MOUNT" || ! -d "$DMG_ACTUAL_MOUNT" ]]; then
          fail "6. DMG attached without a valid mount point"
          DMG_OK=0
        fi
      else
        fail "6. Failed to parse hdiutil attach plist output"
        DMG_OK=0
      fi
      # Verify Applications symlink
      if [[ "$DMG_OK" -eq 1 ]] && { [[ ! -L "$DMG_ACTUAL_MOUNT/Applications" ]] || [[ "$(readlink "$DMG_ACTUAL_MOUNT/Applications")" != "/Applications" ]]; }; then
        fail "6. DMG missing valid Applications -> /Applications symlink"
        DMG_OK=0
      fi
      # Verify Hexagon.app directory presence & clean DMG root
      DMG_APP_DIR=""
      if [[ -n "$DMG_ACTUAL_MOUNT" && ! -L "$DMG_ACTUAL_MOUNT/Hexagon.app" && -d "$DMG_ACTUAL_MOUNT/Hexagon.app" ]]; then
        DMG_APP_DIR="$DMG_ACTUAL_MOUNT/Hexagon.app"
      fi
      if [[ "$DMG_OK" -eq 1 && -z "$DMG_APP_DIR" ]]; then
        fail "6. DMG missing Hexagon.app directory at root"
        DMG_OK=0
      fi
      if [[ "$DMG_OK" -eq 1 && -e "$DMG_ACTUAL_MOUNT/.DS_Store" ]]; then
        fail "6. DMG root contains unwanted .DS_Store"
        DMG_OK=0
      fi
      # Verify mounted DMG inner Hexagon.app/Contents/Info.plist (plutil -lint + exact TCC match)
      if [[ -n "$DMG_APP_DIR" ]]; then
        DMG_APP_INFO_PLIST="$DMG_APP_DIR/Contents/Info.plist"
        if ! MNT_TCC_OUT="$(verify_tcc_info_plist "$DMG_APP_INFO_PLIST" "dmg-info-plist" 2>&1)"; then
          fail "6. Mounted DMG Hexagon.app/Contents/Info.plist TCC verification failed: $MNT_TCC_OUT"
          DMG_OK=0
        fi
      fi
      # Verify codesign on mounted .app and nested hex CLI
      if [[ "$DMG_OK" -eq 1 ]]; then
        if ! MNT_CS="$(codesign --verify --deep --strict --verbose=2 "$DMG_APP_DIR" 2>&1)"; then
          fail "6. Mounted DMG Hexagon.app codesign verification failed: $MNT_CS"
          DMG_OK=0
        elif ! MNT_CLI_CS="$(codesign --verify --strict --verbose=2 "$DMG_APP_DIR/Contents/MacOS/hex" 2>&1)"; then
          fail "6. Mounted DMG Hexagon.app/Contents/MacOS/hex codesign verification failed: $MNT_CLI_CS"
          DMG_OK=0
        fi
      fi
      # Verify mounted DMG embedded hex-daemon & hex CLI hygiene + 0 .wasm
      if [[ -n "$DMG_APP_DIR" ]]; then
        if ! MNT_HYGIENE="$(verify_embedded_binaries_and_hygiene "$DMG_APP_DIR" 2>&1)"; then
          fail "6. Mounted DMG embedded hex-daemon/hex CLI hygiene check failed: $MNT_HYGIENE"
          DMG_OK=0
        fi
      fi
      # Verify mounted DMG THIRD-PARTY-NOTICES.json
      if [[ -n "$DMG_APP_DIR" ]]; then
        if ! MNT_NOTICES_OUT="$(verify_third_party_notices "$DMG_APP_DIR/Contents/Resources/THIRD-PARTY-NOTICES.json" 2>&1)"; then
          fail "6. Mounted DMG THIRD-PARTY-NOTICES.json verification failed: $MNT_NOTICES_OUT"
          DMG_OK=0
        fi
      fi
      # Verify SHA-256 parity for hex-desktop, hex-daemon, hex CLI, and THIRD-PARTY-NOTICES.json
      if [[ -n "$DMG_APP_DIR" ]]; then
        for rel in \
          "Contents/MacOS/hex-desktop" \
          "Contents/MacOS/hex-daemon" \
          "Contents/MacOS/hex" \
          "Contents/Resources/THIRD-PARTY-NOTICES.json"; do
          if [[ ! -f "$APP_PATH/$rel" || -L "$APP_PATH/$rel" || ! -f "$DMG_APP_DIR/$rel" || -L "$DMG_APP_DIR/$rel" ]]; then
            fail "6. DMG parity artifact missing or symlink for $rel"
            DMG_OK=0
            continue
          fi
          src_sha="$(shasum -a 256 "$APP_PATH/$rel" | awk '{print $1}')"
          mnt_sha="$(shasum -a 256 "$DMG_APP_DIR/$rel" | awk '{print $1}')"
          if [[ "$src_sha" != "$mnt_sha" ]]; then
            fail "6. DMG artifact parity mismatch for $rel ($mnt_sha != $src_sha)"
            DMG_OK=0
          fi
        done
      fi
      # Cross-check mounted DMG digests against manifest.json when supplied
      if [[ -n "$DMG_APP_DIR" && -n "$MANIFEST_PATH" ]]; then
        if ! MNT_MAN_OUT="$(python3 - "$DMG_APP_DIR" "$MANIFEST_PATH" 2>&1 <<'PY'
import hashlib, hmac, json, sys
from pathlib import Path

dmg_app = Path(sys.argv[1])
manifest = json.loads(Path(sys.argv[2]).read_text(encoding="utf-8"))
for rel, field in (
    ("Contents/MacOS/hex-daemon", "bundled_daemon_sha256"),
    ("Contents/MacOS/hex", "bundled_cli_sha256"),
    ("Contents/Resources/THIRD-PARTY-NOTICES.json", "third_party_notices_sha256"),
):
    p = dmg_app / rel
    if p.is_symlink() or not p.is_file():
        raise SystemExit(f"mounted DMG missing or symlink {rel}")
    expected = manifest.get(field)
    if not isinstance(expected, str) or len(expected) != 64:
        raise SystemExit(f"manifest missing valid 64-hex {field}")
    actual = hashlib.sha256(p.read_bytes()).hexdigest()
    if not hmac.compare_digest(actual, expected.lower()):
        raise SystemExit(f"mounted DMG {rel} != manifest.{field} (expected={expected} actual={actual})")
PY
)"; then
          fail "6. Mounted DMG manifest digest parity failed: $MNT_MAN_OUT"
          DMG_OK=0
        fi
      fi
      # Unified teardown: re-verifies strict ownership before detach & retry and confirms residual_mounts=0.
      if ! finalize_dmg_mount; then
        fail "6. DMG teardown did not confirm clean unmount for this run's attachment"
        DMG_OK=0
      fi
      if [[ "$DMG_OK" -eq 1 ]]; then
        pass "6. DMG verified (hdiutil verify, Applications symlink, clean root, mounted Info.plist TCC exact match, mounted codesign, hex CLI + notices + binary SHA-256 parity, residual_mounts=0)"
      fi
    else
      fail "6. Failed to attach DMG read-only: $DMG_PATH"
    fi
  fi
fi

# ---------------------------------------------------------------------------
# 7. Isolated runtime launch smoke test (real hex-daemon UDS auth Ping + Shutdown)
# ---------------------------------------------------------------------------
if [[ "$SKIP_RUNTIME_SMOKE" -eq 1 ]]; then
  CLI_SMOKE_STATUS="SKIPPED"
  echo "[SKIP] 7. Isolated hex-daemon & hex CLI runtime smoke test skipped (--skip-runtime-smoke)"
else
SMOKE_STARTED=1
SMOKE_HOME="$SANDBOX_DIR/h"
SMOKE_TMP="$SANDBOX_DIR/t"
mkdir -p "$SMOKE_HOME/.hexagon/v2/run" "$SMOKE_TMP"
chmod 0700 "$SMOKE_HOME" "$SMOKE_HOME/.hexagon" "$SMOKE_HOME/.hexagon/v2" "$SMOKE_HOME/.hexagon/v2/run" "$SMOKE_TMP"

if RUNTIME_OUT="$(python3 - "$DAEMON_BIN" "$SMOKE_HOME" "$SMOKE_TMP" "$TIMEOUT_SEC" <<'PY'
import hashlib, hmac, json, os, secrets, signal, socket, stat, struct, subprocess, sys, time
from pathlib import Path

daemon_bin = Path(sys.argv[1])
home_dir = Path(sys.argv[2]).resolve()
tmp_dir = Path(sys.argv[3]).resolve()
timeout_sec = float(sys.argv[4])

run_dir = home_dir / ".hexagon" / "v2" / "run"
sock_path = run_dir / "daemon.sock"
if len(str(sock_path).encode("utf-8")) >= 100:
    raise SystemExit(f"Socket path too long for macOS AF_UNIX: {sock_path}")

app_key = secrets.token_bytes(32)
env = {
    "HOME": str(home_dir),
    "HEX_HOME": str(home_dir / ".hexagon" / "v2"),
    "TMPDIR": str(tmp_dir),
    "PATH": "/usr/bin:/bin",
}

def recv_exact(sock: socket.socket, n: int) -> bytes:
    buf = bytearray()
    while len(buf) < n:
        chunk = sock.recv(n - len(buf))
        if not chunk:
            raise RuntimeError("Unexpected EOF on daemon socket")
        buf.extend(chunk)
    return bytes(buf)

def send_frame(sock: socket.socket, obj) -> None:
    payload = json.dumps(obj, separators=(",", ":")).encode("utf-8")
    sock.sendall(struct.pack(">I", len(payload)) + payload)

def recv_frame(sock: socket.socket):
    length = struct.unpack(">I", recv_exact(sock, 4))[0]
    if not (1 <= length <= 65536):
        raise RuntimeError(f"Invalid frame length: {length}")
    return json.loads(recv_exact(sock, length).decode("utf-8"))

def connect_and_auth() -> socket.socket:
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(3.0)
    s.connect(str(sock_path))
    server_nonce = recv_exact(s, 32)
    proof = hmac.new(app_key, server_nonce, hashlib.sha256).digest()
    client_nonce = secrets.token_bytes(32)
    s.sendall(proof + client_nonce)
    server_ack = recv_exact(s, 32)
    expected_ack = hmac.new(app_key, b"ready" + client_nonce + server_nonce, hashlib.sha256).digest()
    if not hmac.compare_digest(server_ack, expected_ack):
        s.close()
        raise RuntimeError("Mutual HMAC-SHA256 server proof verification failed")
    return s

proc = subprocess.Popen(
    [str(daemon_bin), str(run_dir)],
    stdin=subprocess.PIPE,
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
    env=env,
    cwd=str(home_dir),
    start_new_session=True,
)
try:
    assert proc.stdin is not None
    proc.stdin.write(app_key)
    proc.stdin.flush()
    proc.stdin.close()

    deadline = time.monotonic() + timeout_sec
    while time.monotonic() < deadline:
        rc = proc.poll()
        if rc is not None:
            raise RuntimeError(f"hex-daemon exited prematurely with code {rc}")
        if sock_path.exists():
            st = sock_path.lstat()
            if stat.S_ISSOCK(st.st_mode) and stat.S_IMODE(st.st_mode) == 0o600:
                break
        time.sleep(0.05)
    else:
        raise RuntimeError(f"Timed out after {timeout_sec}s waiting for {sock_path}")

    # Verify authenticated Ping -> Pong readiness.
    with connect_and_auth() as s:
        send_frame(s, {"type": "ping", "seq": 42})
        pong = recv_frame(s)
        if pong.get("type") != "pong" or pong.get("seq") != 42:
            raise RuntimeError(f"Unexpected Pong frame: {pong}")
        proto = pong.get("protocol_version")
        epoch = pong.get("daemon_instance_epoch")
        # Graceful Shutdown on the same authenticated session.
        send_frame(s, "Shutdown")
        reply = recv_frame(s)
        if reply != "Ok":
            raise RuntimeError(f"Unexpected Shutdown reply: {reply}")

    exit_code = proc.wait(timeout=5.0)
    if exit_code != 0:
        raise RuntimeError(f"hex-daemon exited with non-zero code after Shutdown: {exit_code}")
    if sock_path.exists():
        raise RuntimeError(f"Residual daemon.sock remained after clean shutdown: {sock_path}")

    print(f"SOCKET_READY=yes protocol_version={proto} daemon_instance_epoch={epoch} daemon_pid={proc.pid} shutdown=clean")
finally:
    if proc.poll() is None:
        try:
            os.killpg(proc.pid, signal.SIGTERM)
        except OSError:
            pass
        try:
            proc.wait(timeout=2.0)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except OSError:
                pass
            proc.wait()
PY
)"; then
  ORPHAN_COUNT="$((pgrep -f "$SANDBOX_DIR" 2>/dev/null || true) | wc -l | tr -d ' ')"
  if [[ "$ORPHAN_COUNT" -eq 0 ]]; then
    pass "7. Isolated hex-daemon runtime smoke OK ($RUNTIME_OUT, orphan_processes=0)"
  else
    fail "7. Orphan processes left after smoke shutdown: $ORPHAN_COUNT"
  fi
else
  fail "7. Isolated hex-daemon runtime smoke test failed: $RUNTIME_OUT"
fi

if CLI_VER_OUT="$(env -i HOME="$SMOKE_HOME" HEX_HOME="$SMOKE_HOME/.hexagon/v2" TMPDIR="$SMOKE_TMP" PATH="/usr/bin:/bin" "$CLI_BIN" --version 2>&1)"; then
  CLI_VER_TRIM="$(printf '%s' "$CLI_VER_OUT" | tr -d '\r\n')"
  if [[ -n "$CLI_VER_TRIM" ]]; then
    CLI_SMOKE_STATUS="PASS"
    pass "7b. Isolated hex CLI --version smoke OK ($CLI_VER_TRIM)"
  else
    CLI_SMOKE_STATUS="FAIL"
    fail "7b. Isolated hex CLI --version returned empty output"
  fi
else
  CLI_SMOKE_STATUS="FAIL"
  fail "7b. Isolated hex CLI --version smoke failed: $CLI_VER_OUT"
fi
fi

if [[ "$SKIP_RUNTIME_SMOKE" -eq 1 ]]; then
  echo "=== Verification Summary: failures=$FAILURES runtime_smoke=SKIPPED cli_smoke=$CLI_SMOKE_STATUS (offline mode; NOT full release verification) ==="
else
  echo "=== Verification Summary: failures=$FAILURES runtime_smoke=EXECUTED cli_smoke=$CLI_SMOKE_STATUS ==="
fi
if [[ "$FAILURES" -ne 0 ]]; then
  exit 1
fi
exit 0
