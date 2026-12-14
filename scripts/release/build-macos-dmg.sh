#!/usr/bin/env bash
# Package an existing macOS arm64 Hexagon.app into a compressed, verified read-only .dmg.
# Zero recompilation. Strictly stages under /Volumes/HexagonBuildCache/tmp/.
set -euo pipefail
umask 022

readonly CACHE_ROOT="/Volumes/HexagonBuildCache"

APP_PATH=""
OUTPUT_DIR="$CACHE_ROOT/releases"
VERSION=""
VOLUME_NAME=""
DMG_FORMAT="UDZO"
ALLOW_NON_CACHE_OUTPUT=0
STAGE_DIR=""

usage() {
  cat <<'EOF'
Usage: scripts/release/build-macos-dmg.sh --app-path <Hexagon.app> [options]

Package an existing Hexagon.app into Hexagon-<version>-arm64.dmg with zero recompilation.

Options:
  --app-path <path>          Path to existing Hexagon.app bundle (required, read-only)
  --output-dir <dir>         Output directory (default: /Volumes/HexagonBuildCache/releases)
  --version <ver>            Release version (default: CFBundleShortVersionString in Info.plist)
  --volume-name <name>       Mounted DMG volume name (default: Hexagon)
  --format <hdiutil-format>  hdiutil format (default: UDZO with zlib-level=9)
  --allow-non-cache-output   Permit --output-dir outside /Volumes/HexagonBuildCache/
  -h, --help                 Show this help message

Environment:
  APPLE_SIGNING_IDENTITY     Optional Developer ID identity to sign the output .dmg
EOF
}

die() {
  echo "[build-macos-dmg] ERROR: $*" >&2
  exit 1
}

log() {
  echo "[build-macos-dmg] $*"
}

cleanup() {
  if [[ -n "$STAGE_DIR" && -d "$STAGE_DIR" ]]; then
    chmod -R u+w "$STAGE_DIR" 2>/dev/null || true
    rm -rf "$STAGE_DIR"
  fi
}
trap cleanup EXIT

while [[ $# -gt 0 ]]; do
  case "$1" in
    --app-path)
      [[ $# -ge 2 ]] || die "--app-path requires a value"
      APP_PATH="$2"
      shift 2
      ;;
    --output-dir)
      [[ $# -ge 2 ]] || die "--output-dir requires a value"
      OUTPUT_DIR="$2"
      shift 2
      ;;
    --version)
      [[ $# -ge 2 ]] || die "--version requires a value"
      VERSION="$2"
      shift 2
      ;;
    --volume-name)
      [[ $# -ge 2 ]] || die "--volume-name requires a value"
      VOLUME_NAME="$2"
      shift 2
      ;;
    --format)
      [[ $# -ge 2 ]] || die "--format requires a value"
      DMG_FORMAT="$2"
      shift 2
      ;;
    --allow-non-cache-output)
      ALLOW_NON_CACHE_OUTPUT=1
      shift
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
[[ -d "$APP_PATH" ]] || die "App bundle directory not found: $APP_PATH"
[[ -f "$APP_PATH/Contents/Info.plist" ]] || die "Missing Contents/Info.plist in $APP_PATH"

# Fail-fast D08 external cache check.
[[ -d "$CACHE_ROOT" && -w "$CACHE_ROOT" ]] || die "D08 external disk not mounted or writable: $CACHE_ROOT"
if command -v mount >/dev/null 2>&1; then
  mount | grep -Fq "on $CACHE_ROOT " || die "$CACHE_ROOT is not an active mount point"
fi

for cmd in hdiutil ditto python3 shasum; do
  command -v "$cmd" >/dev/null 2>&1 || die "Required tool not found on PATH: $cmd"
done

export TMPDIR="$CACHE_ROOT/tmp"
export COPYFILE_DISABLE=1
mkdir -p "$TMPDIR"

# Verify OUTPUT_DIR confinement under D08 cache unless explicitly overridden.
OUTPUT_DIR="$(python3 - "$OUTPUT_DIR" "$CACHE_ROOT" "$ALLOW_NON_CACHE_OUTPUT" <<'PY'
import os, sys
from pathlib import Path
out = Path(os.path.abspath(sys.argv[1]))
cache = Path(os.path.realpath(sys.argv[2]))
allow = sys.argv[3] == "1"
resolved = Path(os.path.realpath(out.parent)) / out.name if out.parent.exists() else out
if not allow:
    try:
        resolved.relative_to(cache)
    except ValueError:
        raise SystemExit(
            f"Refusing --output-dir outside {cache}: {out} "
            "(pass --allow-non-cache-output to override)"
        )
print(str(out))
PY
)"

if [[ -z "$VERSION" ]]; then
  VERSION="$(python3 - "$APP_PATH/Contents/Info.plist" <<'PY'
import plistlib, sys
from pathlib import Path
with Path(sys.argv[1]).open("rb") as fh:
    info = plistlib.load(fh)
v = str(info.get("CFBundleShortVersionString", "")).strip()
if not v:
    raise SystemExit("CFBundleShortVersionString missing or empty in Info.plist")
print(v)
PY
)"
fi

if [[ -z "$VOLUME_NAME" ]]; then
  VOLUME_NAME="Hexagon"
fi

START_NS="$(python3 -c 'import time; print(time.monotonic_ns())')"

STAGE_DIR="$(mktemp -d "$TMPDIR/build-macos-dmg-XXXXXX")"
STAGING_ROOT="$STAGE_DIR/root"
mkdir -p "$STAGING_ROOT"

log "Staging $APP_PATH into $STAGING_ROOT/Hexagon.app (via ditto, read-only source)..."
nice -n 15 ditto "$APP_PATH" "$STAGING_ROOT/Hexagon.app"
ln -s /Applications "$STAGING_ROOT/Applications"

# Remove any Finder/resource-fork junk at DMG root without mutating sealed .app resources.
find "$STAGING_ROOT" -maxdepth 1 \( -name '.DS_Store' -o -name '._*' \) -delete

DMG_NAME="Hexagon-${VERSION}-arm64.dmg"
TMP_DMG="$STAGE_DIR/$DMG_NAME"
mkdir -p "$OUTPUT_DIR"
OUT_DMG="$OUTPUT_DIR/$DMG_NAME"
OUT_SHA="${OUT_DMG}.sha256"

HDIUTIL_ARGS=(create -volname "$VOLUME_NAME" -srcfolder "$STAGING_ROOT" -ov -format "$DMG_FORMAT")
if [[ "$DMG_FORMAT" == "UDZO" ]]; then
  HDIUTIL_ARGS+=(-imagekey zlib-level=9)
fi

log "Creating compressed DMG ($DMG_FORMAT): $DMG_NAME..."
nice -n 15 hdiutil "${HDIUTIL_ARGS[@]}" "$TMP_DMG" >/dev/null

log "Verifying DMG integrity (hdiutil verify)..."
hdiutil verify "$TMP_DMG" >/dev/null

if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  command -v codesign >/dev/null 2>&1 || die "codesign not found for DMG signing"
  log "Signing DMG with Developer ID: $APPLE_SIGNING_IDENTITY..."
  codesign --force --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$TMP_DMG"
  codesign --verify --verbose=2 "$TMP_DMG"
fi

mv -f "$TMP_DMG" "$OUT_DMG"

DMG_SHA256="$(shasum -a 256 "$OUT_DMG" | awk '{print $1}')"
printf '%s  %s\n' "$DMG_SHA256" "$DMG_NAME" > "$OUT_SHA"

DMG_SIZE_BYTES="$(stat -f%z "$OUT_DMG")"
METRICS="$(python3 - "$DMG_SIZE_BYTES" "$START_NS" <<'PY'
import sys, time
size_bytes = int(sys.argv[1])
start_ns = int(sys.argv[2])
elapsed = (time.monotonic_ns() - start_ns) / 1e9
mib = size_bytes / (1024.0 * 1024.0)
print(f"{mib:.2f} {elapsed:.2f}")
PY
)"
DMG_SIZE_MIB="${METRICS%% *}"
ELAPSED_SEC="${METRICS##* }"

log "DMG_PATH=$OUT_DMG"
log "DMG_SHA256_FILE=$OUT_SHA"
log "DMG_SHA256=$DMG_SHA256"
log "DMG_SIZE_BYTES=$DMG_SIZE_BYTES"
log "DMG_SIZE_MIB=$DMG_SIZE_MIB"
log "ELAPSED_SEC=$ELAPSED_SEC"
