#!/usr/bin/env bash
# Assemble, code-sign, optionally notarize, and manifest a macOS arm64 Hexagon.app bundle.
# Enforces D08 external build-cache isolation (/Volumes/HexagonBuildCache).
set -euo pipefail
umask 022

readonly CACHE_ROOT="/Volumes/HexagonBuildCache"
readonly SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
readonly REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd -P)"
readonly TCC_PLIST_HELPER="$SCRIPT_DIR/tcc-plist.py"
readonly NOTICES_HELPER="$SCRIPT_DIR/generate-notices.py"

OUTPUT_DIR=""
VERSION=""
BUNDLE_ID=""
MIN_MACOS_VERSION="13.0"
TCC_SOURCE_PLIST="$REPO_ROOT/crates/hex-desktop/Info.plist"
DRY_RUN=0
PREBUILT_APP=""
PREBUILT_DESKTOP=""
PREBUILT_DAEMON=""
PREBUILT_CLI=""
ICON_PATH=""
DO_NOTARIZE=0
ALLOW_NON_CACHE_OUTPUT=0
STAGE_DIR=""

usage() {
  cat <<'EOF'
Usage: scripts/release/build-macos-app.sh [options]

Build and package macOS arm64 Hexagon.app with inside-out codesigning and deterministic manifest.json.

Options:
  --output-dir <dir>           Output directory (default: /Volumes/HexagonBuildCache/releases/<ver>-<shortsha>)
  --version <ver>              Release version (default: tauri.conf.json)
  --bundle-id <id>             CFBundleIdentifier (default: identifier in crates/hex-desktop/tauri.conf.json)
  --min-macos-version <ver>    LSMinimumSystemVersion (default: 13.0)
  --tcc-source-plist <path>    Single-source TCC Info.plist (default: crates/hex-desktop/Info.plist)
  --dry-run                    Validate D08 mount, toolchain, paths, TCC source plist, and signing config without mutating outputs
  --prebuilt-app <dir>         Assembly-only mode reusing binaries/resources from an existing Hexagon.app (read-only)
  --prebuilt-desktop <path>    Assembly-only mode specifying prebuilt hex-desktop Mach-O binary
  --prebuilt-daemon <path>     Assembly-only mode specifying prebuilt hex-daemon Mach-O binary
  --prebuilt-cli <path>        Assembly-only mode specifying prebuilt hex CLI Mach-O binary
  --icon <path>                Override .icns icon file path
  --notarize                   Submit signed bundle to Apple notarytool & staple (requires APPLE_SIGNING_IDENTITY + notary creds)
  --allow-non-cache-output     Permit --output-dir outside /Volumes/HexagonBuildCache/
  -h, --help                   Show this help message

Environment (optional signing & notarization):
  APPLE_SIGNING_IDENTITY        Developer ID Application identity (unset -> ad-hoc local build)
  APPLE_ENTITLEMENTS_PATH       Optional entitlements plist path for Developer ID signing
  APPLE_NOTARY_KEYCHAIN_PROFILE Keychain profile for xcrun notarytool submit
  APPLE_API_KEY_PATH            App Store Connect API key .p8 path (alternative to keychain profile)
  APPLE_API_KEY_ID              App Store Connect API key ID
  APPLE_API_ISSUER              App Store Connect API issuer UUID
EOF
}

die() {
  echo "[build-macos-app] ERROR: $*" >&2
  exit 1
}

log() {
  echo "[build-macos-app] $*"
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
    --bundle-id)
      [[ $# -ge 2 ]] || die "--bundle-id requires a value"
      BUNDLE_ID="$2"
      shift 2
      ;;
    --min-macos-version)
      [[ $# -ge 2 ]] || die "--min-macos-version requires a value"
      MIN_MACOS_VERSION="$2"
      shift 2
      ;;
    --tcc-source-plist)
      [[ $# -ge 2 ]] || die "--tcc-source-plist requires a value"
      TCC_SOURCE_PLIST="$2"
      shift 2
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    --prebuilt-app)
      [[ $# -ge 2 ]] || die "--prebuilt-app requires a value"
      PREBUILT_APP="$2"
      shift 2
      ;;
    --prebuilt-desktop)
      [[ $# -ge 2 ]] || die "--prebuilt-desktop requires a value"
      PREBUILT_DESKTOP="$2"
      shift 2
      ;;
    --prebuilt-daemon)
      [[ $# -ge 2 ]] || die "--prebuilt-daemon requires a value"
      PREBUILT_DAEMON="$2"
      shift 2
      ;;
    --prebuilt-cli)
      [[ $# -ge 2 ]] || die "--prebuilt-cli requires a value"
      PREBUILT_CLI="$2"
      shift 2
      ;;
    --icon)
      [[ $# -ge 2 ]] || die "--icon requires a value"
      ICON_PATH="$2"
      shift 2
      ;;
    --notarize)
      DO_NOTARIZE=1
      shift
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

# 1. Fail-fast D08 external build cache verification.
verify_cache_mount() {
  [[ -d "$CACHE_ROOT" ]] || die "D08 external disk not mounted: $CACHE_ROOT"
  [[ -w "$CACHE_ROOT" ]] || die "D08 external disk not writable: $CACHE_ROOT"
  if command -v mount >/dev/null 2>&1; then
    mount | grep -Fq "on $CACHE_ROOT " || die "$CACHE_ROOT is not an active mount point"
  fi
  if [[ "$DRY_RUN" -eq 0 ]]; then
    mkdir -p "$CACHE_ROOT/tmp" "$CACHE_ROOT/releases" "$CACHE_ROOT/frontend-cache"
  else
    [[ -d "$CACHE_ROOT/tmp" && -w "$CACHE_ROOT/tmp" ]] || die "D08 temp directory missing or not writable: $CACHE_ROOT/tmp"
  fi
}

verify_cache_mount

# Enforce D08 temp and frontend caches without clobbering existing sccache/.cargo locks.
export TMPDIR="$CACHE_ROOT/tmp"
export npm_config_cache="$CACHE_ROOT/frontend-cache"
export COPYFILE_DISABLE=1

# Resolve toolchain prerequisites.
require_cmd() {
  command -v "$1" >/dev/null 2>&1 || die "Required tool not found on PATH: $1"
}

require_cmd python3
require_cmd codesign
require_cmd plutil
require_cmd lipo
require_cmd otool
require_cmd ditto
require_cmd shasum
require_cmd git
[[ -f "$TCC_PLIST_HELPER" ]] || die "TCC plist helper not found: $TCC_PLIST_HELPER"
[[ -f "$NOTICES_HELPER" ]] || die "Third-party notices helper not found: $NOTICES_HELPER"

# Determine build mode.
BUILD_MODE="workspace"
if [[ -n "$PREBUILT_APP" || -n "$PREBUILT_DESKTOP" || -n "$PREBUILT_DAEMON" || -n "$PREBUILT_CLI" ]]; then
  BUILD_MODE="prebuilt"
  if [[ -n "$PREBUILT_APP" ]]; then
    [[ -d "$PREBUILT_APP" ]] || die "Prebuilt app not found: $PREBUILT_APP"
    [[ -z "$PREBUILT_DESKTOP" ]] && PREBUILT_DESKTOP="$PREBUILT_APP/Contents/MacOS/hex-desktop"
    [[ -z "$PREBUILT_DAEMON" ]] && PREBUILT_DAEMON="$PREBUILT_APP/Contents/MacOS/hex-daemon"
    [[ -z "$PREBUILT_CLI" ]] && PREBUILT_CLI="$PREBUILT_APP/Contents/MacOS/hex"
    if [[ -z "$ICON_PATH" && -f "$PREBUILT_APP/Contents/Resources/icon.icns" ]]; then
      ICON_PATH="$PREBUILT_APP/Contents/Resources/icon.icns"
    fi
  fi
  [[ -n "$PREBUILT_DESKTOP" && -f "$PREBUILT_DESKTOP" ]] || die "Prebuilt hex-desktop binary not found: ${PREBUILT_DESKTOP:-<unset>}"
  [[ -n "$PREBUILT_DAEMON" && -f "$PREBUILT_DAEMON" ]] || die "Prebuilt hex-daemon binary not found: ${PREBUILT_DAEMON:-<unset>}"
  [[ -n "$PREBUILT_CLI" && -f "$PREBUILT_CLI" ]] || die "Prebuilt hex CLI binary not found: ${PREBUILT_CLI:-<unset>}"
else
  require_cmd cargo
  require_cmd npm
fi

if [[ -z "$ICON_PATH" && -f "$REPO_ROOT/crates/hex-desktop/icons/icon.icns" ]]; then
  ICON_PATH="$REPO_ROOT/crates/hex-desktop/icons/icon.icns"
fi

# Release versions sort before the build count, independent of workspace crate versions.
if [[ -z "$VERSION" ]]; then
  VERSION="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["version"])' "$REPO_ROOT/crates/hex-desktop/tauri.conf.json")"
fi
export HEX_APP_VERSION="$VERSION" VITE_APP_VERSION="$VERSION"
GIT_COUNT="$(git -C "$REPO_ROOT" rev-list --count HEAD)"
BUILD_VERSION="$(python3 - "$VERSION" "$GIT_COUNT" <<'PY'
import re, sys
if not re.fullmatch(r"[1-9][0-9]*\.[0-9]{1,2}\.[0-9]{1,2}", sys.argv[1]):
    raise SystemExit("Expected a numeric major.minor.patch release version")
major, minor, patch = map(int, sys.argv[1].split("."))
if (major, minor, patch) < (4, 6, 0):
    raise SystemExit("Release version predates 4.6.0")
print(f"{major}{minor:02d}{patch:02d}.{int(sys.argv[2])}")
PY
)"

if [[ -z "$BUNDLE_ID" ]]; then
  if [[ -f "$REPO_ROOT/crates/hex-desktop/tauri.conf.json" ]]; then
    BUNDLE_ID="$(python3 - "$REPO_ROOT/crates/hex-desktop/tauri.conf.json" <<'PY'
import json, sys
from pathlib import Path
data = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
print(data.get("identifier", "dev.hexagon.app"))
PY
)"
  else
    BUNDLE_ID="dev.hexagon.app"
  fi
fi

GIT_SHA="$(git -C "$REPO_ROOT" rev-parse HEAD)"
GIT_SHORT_SHA="$(git -C "$REPO_ROOT" rev-parse --short=8 HEAD)"
if [[ -n "$(git -C "$REPO_ROOT" status --porcelain)" ]]; then
  GIT_DIRTY="true"
else
  GIT_DIRTY="false"
fi

if [[ -z "$OUTPUT_DIR" ]]; then
  OUTPUT_DIR="$CACHE_ROOT/releases/${VERSION}-${GIT_SHORT_SHA}"
fi

# Normalize OUTPUT_DIR and verify D08 confinement.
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

# Resolve Cargo D08 target-dir while preserving .cargo/config.toml sccache/[env] locks.
CARGO_CONFIG_FILE="$REPO_ROOT/.cargo/config.toml"
RESOLVED_CARGO_TARGET_DIR=""
if [[ -f "$CARGO_CONFIG_FILE" ]]; then
  RESOLVED_CARGO_TARGET_DIR="$(python3 - "$CARGO_CONFIG_FILE" <<'PY'
import sys, tomllib
from pathlib import Path
data = tomllib.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
td = data.get("build", {}).get("target-dir", "")
print(td)
PY
)"
fi
if [[ -n "${CARGO_TARGET_DIR:-}" ]]; then
  RESOLVED_CARGO_TARGET_DIR="$CARGO_TARGET_DIR"
elif [[ -z "$RESOLVED_CARGO_TARGET_DIR" ]]; then
  RESOLVED_CARGO_TARGET_DIR="$CACHE_ROOT/cargo-target"
  if [[ "$BUILD_MODE" == "workspace" ]]; then
    export CARGO_TARGET_DIR="$RESOLVED_CARGO_TARGET_DIR"
    export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-5}"
  fi
fi

if [[ "$BUILD_MODE" == "workspace" && "$ALLOW_NON_CACHE_OUTPUT" -eq 0 ]]; then
  python3 - "$RESOLVED_CARGO_TARGET_DIR" "$CACHE_ROOT" <<'PY'
import os, sys
from pathlib import Path
td = Path(os.path.abspath(sys.argv[1]))
cache = Path(os.path.realpath(sys.argv[2]))
try:
    td.relative_to(cache)
except ValueError:
    raise SystemExit(f"D08 violation: resolved Cargo target-dir is outside {cache}: {td}")
PY
fi

# Determine signing & notarization mode.
SIGNING_IDENTITY="${APPLE_SIGNING_IDENTITY:-}"
ENTITLEMENTS_PATH="${APPLE_ENTITLEMENTS_PATH:-}"
if [[ -n "$SIGNING_IDENTITY" ]]; then
  SIGNING_MODE="developer-id"
  SIGNING_LABEL="Developer ID ($SIGNING_IDENTITY)"
  if [[ -n "$ENTITLEMENTS_PATH" && ! -f "$ENTITLEMENTS_PATH" ]]; then
    die "APPLE_ENTITLEMENTS_PATH does not exist: $ENTITLEMENTS_PATH"
  fi
else
  SIGNING_MODE="ad-hoc local build"
  SIGNING_LABEL="ad-hoc local build (unsigned for distribution; notarized=false)"
fi

if [[ "$DO_NOTARIZE" -eq 1 ]]; then
  [[ -n "$SIGNING_IDENTITY" ]] || die "--notarize requires APPLE_SIGNING_IDENTITY to be set"
  require_cmd xcrun
  if [[ -z "${APPLE_NOTARY_KEYCHAIN_PROFILE:-}" ]]; then
    if [[ -z "${APPLE_API_KEY_PATH:-}" || -z "${APPLE_API_KEY_ID:-}" || -z "${APPLE_API_ISSUER:-}" ]]; then
      die "--notarize requires APPLE_NOTARY_KEYCHAIN_PROFILE or (APPLE_API_KEY_PATH + APPLE_API_KEY_ID + APPLE_API_ISSUER)"
    fi
    [[ -f "$APPLE_API_KEY_PATH" ]] || die "APPLE_API_KEY_PATH does not exist: $APPLE_API_KEY_PATH"
  fi
fi

HOST_ARCH="$(uname -m)"
if [[ "$HOST_ARCH" == "arm64" ]]; then
  CARGO_TARGET_ARGS=()
  CARGO_RELEASE_SUBDIR="release"
else
  CARGO_TARGET_ARGS=(--target aarch64-apple-darwin)
  CARGO_RELEASE_SUBDIR="aarch64-apple-darwin/release"
fi

log "Mode:              $BUILD_MODE"
log "Version:           $VERSION (git $GIT_SHORT_SHA, dirty=$GIT_DIRTY)"
log "Bundle ID:         $BUNDLE_ID"
log "Min macOS:         $MIN_MACOS_VERSION"
log "TCC source plist:  $TCC_SOURCE_PLIST"
log "Output dir:        $OUTPUT_DIR"
log "Cargo target dir:  $RESOLVED_CARGO_TARGET_DIR (.cargo/config.toml present: $([[ -f "$CARGO_CONFIG_FILE" ]] && echo yes || echo no))"
log "Signing mode:      $SIGNING_LABEL"
log "Notarize:          $([[ "$DO_NOTARIZE" -eq 1 ]] && echo enabled || echo disabled)"
log "Icon:              ${ICON_PATH:-<none>}"
if [[ "$BUILD_MODE" == "prebuilt" ]]; then
  log "Prebuilt desktop:  $PREBUILT_DESKTOP"
  log "Prebuilt daemon:   $PREBUILT_DAEMON"
  log "Prebuilt CLI:      $PREBUILT_CLI"
fi

# Fail-closed validation of lockfiles and single-source TCC Info.plist (runs in --dry-run too).
[[ -f "$REPO_ROOT/Cargo.lock" && ! -L "$REPO_ROOT/Cargo.lock" ]] || die "Missing or symlinked Cargo.lock: $REPO_ROOT/Cargo.lock"
[[ -f "$REPO_ROOT/ui/package-lock.json" && ! -L "$REPO_ROOT/ui/package-lock.json" ]] || die "Missing or symlinked ui/package-lock.json: $REPO_ROOT/ui/package-lock.json"
python3 "$TCC_PLIST_HELPER" validate-source --source "$TCC_SOURCE_PLIST"

if [[ "$DRY_RUN" -eq 1 ]]; then
  log "DRY-RUN OK: D08 cache, toolchain, paths, TCC source plist, and signing config validated (no files modified)."
  exit 0
fi

# Helper: verify Mach-O arm64 architecture and Apple-system-only dylib hygiene.
check_macho_hygiene() {
  local bin_path="$1"
  local archs
  archs="$(lipo -archs "$bin_path" 2>/dev/null || true)"
  [[ " $archs " == *" arm64 "* ]] || die "Mach-O binary does not contain arm64 ($archs): $bin_path"

  python3 - "$bin_path" <<'PY'
import subprocess, sys
bin_path = sys.argv[1]
out = subprocess.check_output(["otool", "-L", bin_path], text=True)
lines = [line.strip() for line in out.splitlines()[1:] if line.strip()]
bad = []
allowed_prefixes = (
    "/System/Library/",
    "/usr/lib/",
    "@executable_path/",
    "@loader_path/",
    "@rpath/",
)
for line in lines:
    dep = line.split(" (", 1)[0].strip()
    if not dep:
        continue
    if not dep.startswith(allowed_prefixes):
        bad.append(dep)
if bad:
    raise SystemExit(f"Non-system dylib dependencies detected in {bin_path}: {bad}")
PY
}

# Helper: sign a single nested Mach-O binary.
sign_macho_binary() {
  local target="$1"
  local identifier="$2"
  local args=(--force)
  if [[ -n "$SIGNING_IDENTITY" ]]; then
    args+=(--options runtime --timestamp --sign "$SIGNING_IDENTITY" --identifier "$identifier")
    if [[ -n "$ENTITLEMENTS_PATH" ]]; then
      args+=(--entitlements "$ENTITLEMENTS_PATH")
    fi
  else
    args+=(--sign - --identifier "$identifier")
  fi
  codesign "${args[@]}" "$target"
}

# Helper: sign outer .app bundle WITHOUT --deep so nested hex-daemon and hex CLI stay byte-identical.
sign_app_bundle() {
  local app_path="$1"
  local args=(--force)
  if [[ -n "$SIGNING_IDENTITY" ]]; then
    args+=(--options runtime --timestamp --sign "$SIGNING_IDENTITY" --identifier "$BUNDLE_ID")
    if [[ -n "$ENTITLEMENTS_PATH" ]]; then
      args+=(--entitlements "$ENTITLEMENTS_PATH")
    fi
  else
    args+=(--sign - --identifier "$BUNDLE_ID")
  fi
  codesign "${args[@]}" "$app_path"
}

STAGE_DIR="$(mktemp -d "$TMPDIR/build-macos-app-XXXXXX")"
STAGED_APP="$STAGE_DIR/Hexagon.app"
mkdir -p "$STAGED_APP/Contents/MacOS" "$STAGED_APP/Contents/Resources"

if [[ -n "$ICON_PATH" ]]; then
  ditto "$ICON_PATH" "$STAGED_APP/Contents/Resources/icon.icns"
  chmod 0644 "$STAGED_APP/Contents/Resources/icon.icns"
fi

# Generate base Contents/Info.plist, merge single-source TCC keys verbatim, lint,
# and verify strictly BEFORE inside-out codesign so all 4 TCC keys are signed.
INFO_PLIST="$STAGED_APP/Contents/Info.plist"
python3 - "$INFO_PLIST" "$VERSION" "$BUNDLE_ID" "$MIN_MACOS_VERSION" "${ICON_PATH:+icon.icns}" "$BUILD_VERSION" <<'PY'
import plistlib, sys
from pathlib import Path

plist_path, version, bundle_id, min_macos, icon_file, build_version = sys.argv[1:7]
info = {
    "CFBundleDevelopmentRegion": "English",
    "CFBundleDisplayName": "Hexagon",
    "CFBundleExecutable": "hex-desktop",
    "CFBundleIdentifier": bundle_id,
    "CFBundleInfoDictionaryVersion": "6.0",
    "CFBundleName": "Hexagon",
    "CFBundlePackageType": "APPL",
    "CFBundleShortVersionString": version,
    "CFBundleVersion": build_version,
    "CSResourcesFileMapped": True,
    "LSArchitecturePriority": ["arm64"],
    "LSMinimumSystemVersion": min_macos,
    "NSHighResolutionCapable": True,
}
if icon_file:
    info["CFBundleIconFile"] = icon_file

with Path(plist_path).open("wb") as fh:
    plistlib.dump(info, fh, fmt=plistlib.FMT_XML, sort_keys=True)
PY
log "Merging TCC usage descriptions from $TCC_SOURCE_PLIST into Contents/Info.plist..."
python3 "$TCC_PLIST_HELPER" merge --source "$TCC_SOURCE_PLIST" --target "$INFO_PLIST"
plutil -lint "$INFO_PLIST" >/dev/null
python3 "$TCC_PLIST_HELPER" verify --source "$TCC_SOURCE_PLIST" --target "$INFO_PLIST" --label "staged-info-plist"

APP_RESOURCES_DIR="$STAGED_APP/Contents/Resources"
STAGED_DAEMON="$STAGED_APP/Contents/MacOS/hex-daemon"
STAGED_CLI="$STAGED_APP/Contents/MacOS/hex"
STAGED_DESKTOP="$STAGED_APP/Contents/MacOS/hex-desktop"
STAGED_NOTICES="$APP_RESOURCES_DIR/THIRD-PARTY-NOTICES.json"

if [[ "$BUILD_MODE" == "workspace" ]]; then
  log "Building embedded production frontend (ui/dist)..."
  (
    cd "$REPO_ROOT/ui"
    nice -n 15 npm run build
  )
  [[ -f "$REPO_ROOT/ui/dist/index.html" ]] || die "Frontend build did not produce ui/dist/index.html"

  log "Building release hex-daemon & hex CLI binaries (arm64)..."
  (
    cd "$REPO_ROOT"
    nice -n 15 cargo build -p hex-daemon --bins --release --locked ${CARGO_TARGET_ARGS[@]+"${CARGO_TARGET_ARGS[@]}"}
  )
  BUILT_DAEMON="$RESOLVED_CARGO_TARGET_DIR/$CARGO_RELEASE_SUBDIR/hex-daemon"
  BUILT_CLI="$RESOLVED_CARGO_TARGET_DIR/$CARGO_RELEASE_SUBDIR/hex"
  [[ -f "$BUILT_DAEMON" ]] || die "Built hex-daemon not found at: $BUILT_DAEMON"
  [[ -f "$BUILT_CLI" ]] || die "Built hex CLI not found at: $BUILT_CLI"

  cp -f "$BUILT_DAEMON" "$STAGED_DAEMON"
  chmod 0755 "$STAGED_DAEMON"
  check_macho_hygiene "$STAGED_DAEMON"

  cp -f "$BUILT_CLI" "$STAGED_CLI"
  chmod 0755 "$STAGED_CLI"
  check_macho_hygiene "$STAGED_CLI"

  log "Inside-out step 1: signing nested hex-daemon and hex CLI before pinning compile-time SHA-256..."
  sign_macho_binary "$STAGED_DAEMON" "${BUNDLE_ID}.daemon"
  chmod 0500 "$STAGED_DAEMON"
  sign_macho_binary "$STAGED_CLI" "${BUNDLE_ID}.cli"
  chmod 0555 "$STAGED_CLI"

  DAEMON_SHA256="$(shasum -a 256 "$STAGED_DAEMON" | awk '{print $1}')"
  CLI_SHA256="$(shasum -a 256 "$STAGED_CLI" | awk '{print $1}')"
  log "Pinned HEX_BUNDLED_DAEMON_SHA256=$DAEMON_SHA256"
  log "Pinned HEX_BUNDLED_CLI_SHA256=$CLI_SHA256"

  log "Building release hex-desktop (arm64, --features custom-protocol)..."
  (
    cd "$REPO_ROOT"
    nice -n 15 env \
      HEX_BUNDLED_DAEMON_SHA256="$DAEMON_SHA256" \
      HEX_BUNDLED_CLI_SHA256="$CLI_SHA256" \
      cargo build -p hex-desktop --release --features custom-protocol --locked ${CARGO_TARGET_ARGS[@]+"${CARGO_TARGET_ARGS[@]}"}
  )
  BUILT_DESKTOP="$RESOLVED_CARGO_TARGET_DIR/$CARGO_RELEASE_SUBDIR/hex-desktop"
  [[ -f "$BUILT_DESKTOP" ]] || die "Built hex-desktop not found at: $BUILT_DESKTOP"

  cp -f "$BUILT_DESKTOP" "$STAGED_DESKTOP"
  chmod 0755 "$STAGED_DESKTOP"
  check_macho_hygiene "$STAGED_DESKTOP"
else
  log "Assembly-only mode: copying prebuilt Mach-O binaries..."
  cp -f "$PREBUILT_DAEMON" "$STAGED_DAEMON"
  chmod 0755 "$STAGED_DAEMON"
  check_macho_hygiene "$STAGED_DAEMON"

  cp -f "$PREBUILT_CLI" "$STAGED_CLI"
  chmod 0755 "$STAGED_CLI"
  check_macho_hygiene "$STAGED_CLI"

  cp -f "$PREBUILT_DESKTOP" "$STAGED_DESKTOP"
  chmod 0755 "$STAGED_DESKTOP"
  check_macho_hygiene "$STAGED_DESKTOP"

  log "Inside-out step 1: signing nested hex-daemon and hex CLI..."
  sign_macho_binary "$STAGED_DAEMON" "${BUNDLE_ID}.daemon"
  chmod 0500 "$STAGED_DAEMON"
  sign_macho_binary "$STAGED_CLI" "${BUNDLE_ID}.cli"
  chmod 0555 "$STAGED_CLI"
  DAEMON_SHA256="$(shasum -a 256 "$STAGED_DAEMON" | awk '{print $1}')"
  CLI_SHA256="$(shasum -a 256 "$STAGED_CLI" | awk '{print $1}')"
fi

log "Generating deterministic THIRD-PARTY-NOTICES.json before outer bundle signing..."
python3 "$NOTICES_HELPER" --repo-root "$REPO_ROOT" --output "$STAGED_NOTICES"
chmod 0444 "$STAGED_NOTICES"
python3 "$NOTICES_HELPER" --verify "$STAGED_NOTICES"
THIRD_PARTY_NOTICES_SHA256="$(shasum -a 256 "$STAGED_NOTICES" | awk '{print $1}')"
log "Sealed THIRD_PARTY_NOTICES_SHA256=$THIRD_PARTY_NOTICES_SHA256"

# Enforce zero .wasm artifacts inside the staged app bundle before outer signing.
WASM_FOUND="$(find "$STAGED_APP" -type f -name '*.wasm' 2>/dev/null || true)"
[[ -z "$WASM_FOUND" ]] || die "Forbidden .wasm file(s) found inside staged app bundle: $WASM_FOUND"

log "Inside-out step 2: signing outer Hexagon.app bundle ($SIGNING_MODE)..."
sign_app_bundle "$STAGED_APP"

# Verify nested hex-daemon, hex CLI, and THIRD-PARTY-NOTICES.json were not mutated by outer bundle signing.
POST_DAEMON_SHA256="$(shasum -a 256 "$STAGED_DAEMON" | awk '{print $1}')"
[[ "$POST_DAEMON_SHA256" == "$DAEMON_SHA256" ]] || die "hex-daemon digest changed during outer bundle signing!"
[[ "$("$STAGED_CLI" --version)" == "hex $VERSION" ]] || die "Bundled hex version mismatch"
POST_CLI_SHA256="$(shasum -a 256 "$STAGED_CLI" | awk '{print $1}')"
[[ "$POST_CLI_SHA256" == "$CLI_SHA256" ]] || die "hex CLI digest changed during outer bundle signing!"
POST_NOTICES_SHA256="$(shasum -a 256 "$STAGED_NOTICES" | awk '{print $1}')"
[[ "$POST_NOTICES_SHA256" == "$THIRD_PARTY_NOTICES_SHA256" ]] || die "THIRD-PARTY-NOTICES.json digest changed during outer bundle signing!"

log "Verifying bundle signature (codesign --verify --deep --strict)..."
codesign --verify --deep --strict --verbose=2 "$STAGED_APP"

NOTARIZED="false"
if [[ "$DO_NOTARIZE" -eq 1 ]]; then
  NOTARY_ZIP="$STAGE_DIR/Hexagon-notary.zip"
  log "Creating notarization archive..."
  nice -n 15 ditto -c -k --keepParent "$STAGED_APP" "$NOTARY_ZIP"
  NOTARY_ARGS=(submit "$NOTARY_ZIP" --wait)
  if [[ -n "${APPLE_NOTARY_KEYCHAIN_PROFILE:-}" ]]; then
    NOTARY_ARGS+=(--keychain-profile "$APPLE_NOTARY_KEYCHAIN_PROFILE")
  else
    NOTARY_ARGS+=(--key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER")
  fi
  log "Submitting to Apple notarization service..."
  xcrun notarytool "${NOTARY_ARGS[@]}"
  log "Stapling notarization ticket..."
  xcrun stapler staple "$STAGED_APP"
  xcrun stapler validate "$STAGED_APP"
  NOTARIZED="true"
fi

# Publish assembled bundle into OUTPUT_DIR.
mkdir -p "$OUTPUT_DIR"
FINAL_APP="$OUTPUT_DIR/Hexagon.app"
if [[ -e "$FINAL_APP" ]]; then
  chmod -R u+w "$FINAL_APP" 2>/dev/null || true
  rm -rf "$FINAL_APP"
fi
mv "$STAGED_APP" "$FINAL_APP"

# Emit deterministic manifest.json (sorted keys, relative paths, zero volatile timestamps).
MANIFEST_PATH="$OUTPUT_DIR/manifest.json"
python3 - "$FINAL_APP" "$MANIFEST_PATH" "$VERSION" "$GIT_SHA" "$GIT_SHORT_SHA" "$GIT_DIRTY" "$BUNDLE_ID" "$BUILD_MODE" "$SIGNING_MODE" "${SIGNING_IDENTITY:--}" "$NOTARIZED" "$DAEMON_SHA256" "$CLI_SHA256" "$THIRD_PARTY_NOTICES_SHA256" <<'PY'
import hashlib, json, os, subprocess, sys
from pathlib import Path

(
    app_dir_str,
    manifest_path_str,
    version,
    git_sha,
    git_short_sha,
    git_dirty_str,
    bundle_id,
    build_mode,
    signing_mode,
    signing_identity,
    notarized_str,
    daemon_sha256,
    cli_sha256,
    notices_sha256,
) = sys.argv[1:15]

app_dir = Path(app_dir_str)
allowed_prefixes = (
    "/System/Library/",
    "/usr/lib/",
    "@executable_path/",
    "@loader_path/",
    "@rpath/",
)

def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()

def is_macho(path: Path) -> bool:
    if path.is_symlink() or not path.is_file():
        return False
    try:
        with path.open("rb") as fh:
            magic = fh.read(4)
    except OSError:
        return False
    return magic in (
        b"\xcf\xfa\xed\xfe",  # MH_MAGIC_64
        b"\xfe\xed\xfa\xcf",  # MH_CIGAM_64
        b"\xce\xfa\xed\xfe",  # MH_MAGIC
        b"\xfe\xed\xfa\xce",  # MH_CIGAM
        b"\xca\xfe\xba\xbe",  # FAT_MAGIC
        b"\xbe\xba\xfe\xca",  # FAT_CIGAM
    )

total_size_bytes = 0
macho_binaries = []
for root, dirs, files in os.walk(app_dir):
    dirs.sort()
    files.sort()
    for name in files:
        p = Path(root) / name
        if p.is_symlink():
            continue
        st = p.stat()
        total_size_bytes += st.st_size
        if is_macho(p):
            rel = p.relative_to(app_dir).as_posix()
            archs = subprocess.check_output(["lipo", "-archs", str(p)], text=True).strip().split()
            otool_out = subprocess.check_output(["otool", "-L", str(p)], text=True)
            non_sys = []
            for line in otool_out.splitlines()[1:]:
                dep = line.strip().split(" (", 1)[0].strip()
                if dep and not dep.startswith(allowed_prefixes):
                    non_sys.append(dep)
            macho_binaries.append({
                "arch": sorted(archs),
                "non_system_dylibs": sorted(non_sys),
                "path": rel,
                "sha256": sha256_file(p),
                "size_bytes": st.st_size,
            })

macho_binaries.sort(key=lambda item: item["path"])
required_macho = {
    "Contents/MacOS/hex",
    "Contents/MacOS/hex-daemon",
    "Contents/MacOS/hex-desktop",
}
present_macho = {item["path"] for item in macho_binaries}
missing_macho = sorted(required_macho - present_macho)
if missing_macho:
    raise SystemExit(f"Required Mach-O binaries missing from manifest: {missing_macho}")

cs_proc = subprocess.run(
    ["codesign", "-dvvv", str(app_dir)],
    stdout=subprocess.PIPE,
    stderr=subprocess.STDOUT,
    text=True,
    check=True,
)
cdhash = None
team_id = None
info_plist_bound = False
for line in cs_proc.stdout.splitlines():
    if line.startswith("CDHash="):
        cdhash = line.split("=", 1)[1].strip()
    elif line.startswith("TeamIdentifier="):
        val = line.split("=", 1)[1].strip()
        team_id = None if val == "not set" else val
    elif line.startswith("Info.plist"):
        info_plist_bound = "not bound" not in line

manifest = {
    "arch": "arm64",
    "build_mode": build_mode,
    "bundle_identifier": bundle_id,
    "bundle_path": "Hexagon.app",
    "bundled_cli_sha256": cli_sha256,
    "bundled_daemon_sha256": daemon_sha256,
    "git_dirty": git_dirty_str == "true",
    "git_sha": git_sha,
    "git_short_sha": git_short_sha,
    "macho_binaries": macho_binaries,
    "product": "Hexagon",
    "schema_version": 1,
    "signing": {
        "cdhash": cdhash,
        "identity": signing_identity,
        "info_plist_bound": info_plist_bound,
        "mode": signing_mode,
        "notarized": notarized_str == "true",
        "team_identifier": team_id,
    },
    "third_party_notices_sha256": notices_sha256,
    "total_size_bytes": total_size_bytes,
    "version": version,
}

tmp_manifest = Path(manifest_path_str + ".tmp")
tmp_manifest.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8")
os.replace(tmp_manifest, manifest_path_str)
PY

log "DONE: $FINAL_APP"
log "MANIFEST: $MANIFEST_PATH"
