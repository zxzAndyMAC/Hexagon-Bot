"""Run only a disposable QA bundle in a private HOME, never the user's app."""
import hashlib
import os
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile
import time


def jxa(code):
    return subprocess.check_output(
        ["/usr/bin/osascript", "-l", "JavaScript", "-e", code], text=True
    ).strip()


def smoke(app, home):
    contents = app / "Contents"
    info = plistlib.loads((contents / "Info.plist").read_bytes())
    assert info["CFBundleIdentifier"] == "dev.hexagon.scopesmoke"
    folder = contents / "MacOS"
    desktop = folder / "hex-desktop"
    daemon = folder / "hex-daemon"
    assert desktop.is_file() and daemon.is_file()
    for binary in [desktop, daemon]:
        digest = hashlib.sha256(binary.read_bytes()).hexdigest()
        print(binary.name, digest, binary.stat().st_size)
    assert digest == os.environ["HEX_BUNDLED_DAEMON_SHA256"]
    env = dict(HOME=str(home), CFFIXED_USER_HOME=str(home), TMPDIR=os.environ["TMPDIR"],
               PATH="/usr/bin:/bin")
    socket = home / ".hexagon/v2/run/daemon.sock"
    with subprocess.Popen([desktop], env=env, cwd=home, stdout=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL) as process:
        try:
            deadline = time.monotonic() + 20
            while not socket.is_socket() and time.monotonic() < deadline:
                assert process.poll() is None
                time.sleep(0.1)
            assert socket.is_socket()
            time.sleep(3)
            pid = process.pid
            child = subprocess.check_output(
                ["/usr/bin/pgrep", "-P", str(pid), "-x", "hex-daemon"], text=True).strip()
            assert child.isdecimal()
            windows = jxa('ObjC.import("CoreGraphics"); '
                          'ObjC.deepUnwrap(ObjC.castRefToObject($.CGWindowListCopyWindowInfo(1,0)))'
                          f'.filter(w=>w.kCGWindowOwnerPID==={pid}&&w.kCGWindowLayer===0'
                          '&&w.kCGWindowBounds.Width>=1080).length')
            assert int(windows) >= 1
            socks = subprocess.check_output(
                ["/usr/sbin/lsof", "-nP", "-a", "-p", str(pid), "-U", "-Fn"], text=True)
            connections = sum(line.startswith("n->") for line in socks.splitlines())
            assert connections >= 2, connections
            print(f"visible={windows} child={child} desktop_unix_connections={connections}")
        finally:
            if process.poll() is None:
                jxa('ObjC.import("AppKit"); '
                    f'$.NSRunningApplication.runningApplicationWithProcessIdentifier({process.pid}).terminate')
            assert process.wait(timeout=10) == 0
    assert not socket.exists()
    print("shutdown=clean")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as root:
        smoke(Path(sys.argv[1]).resolve(), Path(root).resolve())
