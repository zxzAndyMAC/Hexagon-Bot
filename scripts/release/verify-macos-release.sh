#!/usr/bin/env bash
# Read-only end-to-end verification of a macOS arm64 Hexagon.app (and optional .dmg & manifest.json).
# Strictly isolates scratch/mountpoints/runtime HOME under /Volumes/HexagonBuildCache/tmp/.
set -euo pipefail

readonly CACHE_ROOT="/Volumes/HexagonBuildCache"

APP_PATH=""
DMG_PATH=""
MANIFEST_PATH=""
TIMEOUT_SEC=15

SANDBOX_DIR=""
DMG_MOUNT=""
DMG_ACTUAL_MOUNT=""
DMG_DEV_ENTRY=""
DMG_ATTACHED=0
FAILURES=0

usage() {
  cat <<'EOF'
Usage: scripts/release/verify-macos-release.sh --app-path <Hexagon.app> [options]

Read-only end-to-end verification for macOS arm64 Hexagon.app and optional .dmg.

Options:
  --app-path <path>     Path to Hexagon.app bundle (required, never mutated)
  --dmg-path <path>     Optional path to Hexagon-<ver>-arm64.dmg (never mutated)
  --manifest <path>     Optional path to build manifest.json for parity checks
  --timeout <sec>       Runtime daemon readiness timeout in seconds (default: 15)
  -h, --help            Show this help message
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

cleanup() {
  local rc=$?
  # Guarantee any lingering smoke child process referencing our sandbox is terminated.
  if [[ -n "$SANDBOX_DIR" ]]; then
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
  if [[ "$DMG_ATTACHED" -eq 1 ]]; then
    local detach_target="${DMG_DEV_ENTRY:-$DMG_ACTUAL_MOUNT}"
    if [[ -n "$detach_target" ]]; then
      hdiutil detach "$detach_target" >/dev/null 2>&1 || hdiutil detach "$detach_target" -force >/dev/null 2>&1 || true
    fi
    DMG_ATTACHED=0
  fi
  if [[ -n "$SANDBOX_DIR" && -d "$SANDBOX_DIR" ]]; then
    chmod -R u+w "$SANDBOX_DIR" 2>/dev/null || true
    rm -rf "$SANDBOX_DIR"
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

# D08 external cache check.
[[ -d "$CACHE_ROOT" && -w "$CACHE_ROOT" ]] || die "D08 external disk not mounted or writable: $CACHE_ROOT"
mkdir -p "$CACHE_ROOT/tmp"
export TMPDIR="$CACHE_ROOT/tmp"

for cmd in python3 plutil lipo otool codesign shasum hdiutil; do
  command -v "$cmd" >/dev/null 2>&1 || die "Required tool not found: $cmd"
done

APP_PATH="$(cd "$APP_PATH" && pwd -P)"
if [[ -n "$DMG_PATH" ]]; then
  DMG_PATH="$(cd "$(dirname "$DMG_PATH")" && pwd -P)/$(basename "$DMG_PATH")"
fi

# Keep sandbox path short so macOS AF_UNIX sun_path (<104 bytes) always fits cleanly.
SANDBOX_DIR="$CACHE_ROOT/tmp/vmr-$$"
mkdir -p "$SANDBOX_DIR"
chmod 0700 "$SANDBOX_DIR"
DMG_MOUNT="$SANDBOX_DIR/mnt"

echo "=== Hexagon macOS Release Verification ==="
echo "APP_PATH=$APP_PATH"
[[ -n "$DMG_PATH" ]] && echo "DMG_PATH=$DMG_PATH"
[[ -n "$MANIFEST_PATH" ]] && echo "MANIFEST_PATH=$MANIFEST_PATH"

# ---------------------------------------------------------------------------
# 1. Bundle structure & Info.plist
# ---------------------------------------------------------------------------
PLIST_PATH="$APP_PATH/Contents/Info.plist"
DESKTOP_BIN="$APP_PATH/Contents/MacOS/hex-desktop"
DAEMON_BIN="$APP_PATH/Contents/MacOS/hex-daemon"

if [[ -f "$PLIST_PATH" && -f "$DESKTOP_BIN" && -f "$DAEMON_BIN" && -d "$APP_PATH/Contents/Resources" ]]; then
  if plutil -lint "$PLIST_PATH" >/dev/null 2>&1; then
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
            if "arm64" not in archs:
                errors.append(f"{rel} lacks arm64 ({archs})")
if not found:
    raise SystemExit("No Mach-O binaries found inside app bundle")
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
  pass "3. codesign --verify --deep --strict OK ($CS_SUMMARY)"
else
  fail "3. codesign --verify --deep --strict FAILED: $CS_VERIFY_OUT"
fi

# ---------------------------------------------------------------------------
# 4. Embedded hex-daemon checks & otool -L system-only dylib audit
# ---------------------------------------------------------------------------
if DYLIB_REPORT="$(python3 - "$APP_PATH" <<'PY'
import os, stat, subprocess, sys
from pathlib import Path

app = Path(sys.argv[1])
daemon = app / "Contents/MacOS/hex-daemon"
if not daemon.exists() or daemon.is_symlink() or not daemon.is_file():
    raise SystemExit("Embedded Contents/MacOS/hex-daemon missing or symlink")
st = daemon.lstat()
mode = stat.S_IMODE(st.st_mode)
if mode & 0o111 == 0:
    raise SystemExit(f"Embedded hex-daemon is not executable (mode={oct(mode)})")
if mode & 0o6022 != 0:
    raise SystemExit(f"Embedded hex-daemon has unsafe permissions for trusted_binary (mode={oct(mode)})")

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
audited = 0
leaks = []
for root, dirs, files in os.walk(app):
    dirs.sort()
    files.sort()
    for name in files:
        p = Path(root) / name
        if p.is_symlink() or not p.is_file():
            continue
        with p.open("rb") as fh:
            head = fh.read(4)
        if head not in magics:
            continue
        audited += 1
        out = subprocess.check_output(["otool", "-L", str(p)], text=True)
        for line in out.splitlines()[1:]:
            dep = line.strip().split(" (", 1)[0].strip()
            if dep and not dep.startswith(allowed_prefixes):
                leaks.append(f"{p.relative_to(app).as_posix()} -> {dep}")
if leaks:
    raise SystemExit(f"Non-system dylib leaks found: {leaks}")
print(f"hex-daemon mode={oct(mode)}, audited_macho={audited}, non_system_dylibs=0")
PY
)"; then
  pass "4. Embedded hex-daemon & otool -L audit CLEAN ($DYLIB_REPORT)"
else
  fail "4. Embedded hex-daemon / otool -L audit failed"
fi

# ---------------------------------------------------------------------------
# 5. Optional manifest.json parity check
# ---------------------------------------------------------------------------
if [[ -n "$MANIFEST_PATH" ]]; then
  if MANIFEST_REPORT="$(python3 - "$APP_PATH" "$MANIFEST_PATH" <<'PY'
import hashlib, json, plistlib, sys
from pathlib import Path

app = Path(sys.argv[1])
manifest = json.loads(Path(sys.argv[2]).read_text(encoding="utf-8"))
with (app / "Contents/Info.plist").open("rb") as fh:
    plist = plistlib.load(fh)
if manifest.get("version") != plist.get("CFBundleShortVersionString"):
    raise SystemExit("manifest version does not match Info.plist")
if manifest.get("bundle_identifier") != plist.get("CFBundleIdentifier"):
    raise SystemExit("manifest bundle_identifier does not match Info.plist")
for entry in manifest.get("macho_binaries", []):
    p = app / entry["path"]
    if not p.is_file():
        raise SystemExit(f"manifest Mach-O missing: {entry['path']}")
    digest = hashlib.sha256(p.read_bytes()).hexdigest()
    if digest != entry["sha256"] or p.stat().st_size != entry["size_bytes"]:
        raise SystemExit(f"manifest digest/size mismatch for {entry['path']}")
daemon_sha = hashlib.sha256((app / "Contents/MacOS/hex-daemon").read_bytes()).hexdigest()
if manifest.get("bundled_daemon_sha256") != daemon_sha:
    raise SystemExit("manifest bundled_daemon_sha256 mismatch")
print(f"version={manifest['version']} macho_checked={len(manifest.get('macho_binaries', []))}")
PY
)"; then
    pass "5. Manifest parity verified ($MANIFEST_REPORT)"
  else
    fail "5. Manifest parity check failed"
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
    mkdir -p "$DMG_MOUNT"
    ATTACH_PLIST=""
    if ATTACH_PLIST="$(hdiutil attach -readonly -nobrowse -noautoopen -plist -mountpoint "$DMG_MOUNT" "$DMG_PATH" 2>/dev/null)"; then
      :
    elif ATTACH_PLIST="$(hdiutil attach -readonly -nobrowse -noautoopen -plist "$DMG_PATH" 2>/dev/null)"; then
      # Fallback for noowners/sparseimage TMPDIR volumes where macOS disallows nested mountpoints;
      # read-only virtual mount under /Volumes/ writes zero files to internal disk.
      :
    else
      ATTACH_PLIST=""
    fi

    if [[ -n "$ATTACH_PLIST" ]]; then
      PARSED_MOUNT="$(python3 - "$ATTACH_PLIST" <<'PY'
import plistlib, sys
data = plistlib.loads(sys.argv[1].encode("utf-8"))
entities = data.get("system-entities", [])
mp = ""
dev = ""
for ent in entities:
    if not dev and ent.get("dev-entry"):
        dev = str(ent["dev-entry"])
    if ent.get("mount-point"):
        mp = str(ent["mount-point"])
print(f"{dev}\t{mp}")
PY
)"
      DMG_DEV_ENTRY="${PARSED_MOUNT%%$'\t'*}"
      DMG_ACTUAL_MOUNT="${PARSED_MOUNT#*$'\t'}"
      DMG_ATTACHED=1
      if [[ -z "$DMG_ACTUAL_MOUNT" || ! -d "$DMG_ACTUAL_MOUNT" ]]; then
        fail "6. DMG attached without a valid mount point"
        DMG_OK=0
      fi
      # Verify Applications symlink
      if [[ "$DMG_OK" -eq 1 ]] && { [[ ! -L "$DMG_ACTUAL_MOUNT/Applications" ]] || [[ "$(readlink "$DMG_ACTUAL_MOUNT/Applications")" != "/Applications" ]]; }; then
        fail "6. DMG missing valid Applications -> /Applications symlink"
        DMG_OK=0
      fi
      # Verify Hexagon.app presence & clean DMG root
      if [[ "$DMG_OK" -eq 1 && ! -d "$DMG_ACTUAL_MOUNT/Hexagon.app" ]]; then
        fail "6. DMG missing Hexagon.app at root"
        DMG_OK=0
      fi
      if [[ "$DMG_OK" -eq 1 && -e "$DMG_ACTUAL_MOUNT/.DS_Store" ]]; then
        fail "6. DMG root contains unwanted .DS_Store"
        DMG_OK=0
      fi
      # Verify codesign on mounted .app
      if [[ "$DMG_OK" -eq 1 ]]; then
        if ! MNT_CS="$(codesign --verify --deep --strict --verbose=2 "$DMG_ACTUAL_MOUNT/Hexagon.app" 2>&1)"; then
          fail "6. Mounted DMG Hexagon.app codesign verification failed: $MNT_CS"
          DMG_OK=0
        fi
      fi
      # Verify SHA-256 parity for hex-desktop & hex-daemon
      if [[ "$DMG_OK" -eq 1 ]]; then
        for bin in "Contents/MacOS/hex-desktop" "Contents/MacOS/hex-daemon"; do
          src_sha="$(shasum -a 256 "$APP_PATH/$bin" | awk '{print $1}')"
          mnt_sha="$(shasum -a 256 "$DMG_ACTUAL_MOUNT/Hexagon.app/$bin" | awk '{print $1}')"
          if [[ "$src_sha" != "$mnt_sha" ]]; then
            fail "6. DMG binary parity mismatch for $bin ($mnt_sha != $src_sha)"
            DMG_OK=0
          fi
        done
      fi
      # Detach cleanly
      DETACH_TARGET="${DMG_DEV_ENTRY:-$DMG_ACTUAL_MOUNT}"
      if ! hdiutil detach "$DETACH_TARGET" >/dev/null 2>&1; then
        hdiutil detach "$DETACH_TARGET" -force >/dev/null 2>&1 || true
      fi
      DMG_ATTACHED=0

      # Assert 0 residual mounts for our exact mountpoint or DMG path via plist parsing
      # (avoids substring collisions like /Volumes/Hexagon vs /Volumes/HexagonBuildCache).
      RESIDUAL_MOUNTS="$(python3 - "$DMG_ACTUAL_MOUNT" "$DMG_PATH" <<'PY'
import plistlib, subprocess, sys
target_mp, target_dmg = sys.argv[1], sys.argv[2]
raw = subprocess.check_output(["hdiutil", "info", "-plist"])
info = plistlib.loads(raw)
hits = 0
for img in info.get("images", []):
    if img.get("image-path") == target_dmg or img.get("image-alias") == target_dmg:
        hits += 1
        continue
    for ent in img.get("system-entities", []):
        if ent.get("mount-point") == target_mp:
            hits += 1
            break
print(hits)
PY
)"
      if [[ "$RESIDUAL_MOUNTS" -ne 0 ]]; then
        fail "6. Residual DMG mounts detected after detach: $RESIDUAL_MOUNTS"
        DMG_OK=0
      fi
      if [[ "$DMG_OK" -eq 1 ]]; then
        pass "6. DMG verified (hdiutil verify, Applications symlink, clean root, mounted codesign, binary SHA-256 parity, residual_mounts=0)"
      fi
    else
      fail "6. Failed to attach DMG read-only: $DMG_PATH"
    fi
  fi
fi

# ---------------------------------------------------------------------------
# 7. Isolated runtime launch smoke test (real hex-daemon UDS auth Ping + Shutdown)
# ---------------------------------------------------------------------------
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

echo "=== Verification Summary: failures=$FAILURES ==="
if [[ "$FAILURES" -ne 0 ]]; then
  exit 1
fi
exit 0
