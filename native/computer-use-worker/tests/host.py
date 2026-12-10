"""No-input macOS host checks. Supply the probe client, candidate directory and trusted pins."""
import json
import os
from pathlib import Path
import secrets
import select
import subprocess
import sys
import tempfile


def read_line(stream):
    assert select.select([stream], [], [], 12)[0], "host response deadline"
    return stream.readline()


def stalled_heartbeat(root):
    source = Path(__file__).resolve().parent
    peer = root / "synthetic-host"
    subprocess.run(["/usr/bin/xcrun", "clang", "-fobjc-arc", "-framework", "AppKit",
                    "-framework", "CoreFoundation", source.parent / "host.m",
                    source / "stalled-abi.m", "-o", peer], check=True)
    read_fd, release = os.pipe()
    token = secrets.token_hex(32)
    try:
        with subprocess.Popen([peer], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, pass_fds=(read_fd,),
                              env={**os.environ, "C02_TEST_RELEASE_FD": str(read_fd)}) as child:
            def send(seq, method):
                msg = dict(protocol=1, seq=seq, challenge=token, method=method)
                child.stdin.write(json.dumps(msg).encode() + b"\n")
                child.stdin.flush()
            try:
                send(1, "hello")
                assert json.loads(read_line(child.stdout))["facts"]["main_loop"]
                assert read_line(child.stderr) == b"main-stalled\n"
                send(2, "ping")
                assert not select.select([child.stdout], [], [], 0.35)[0], "stalled main reported healthy"
                os.write(release, b"x")
                assert json.loads(read_line(child.stdout))["method"] == "ping"
                send(3, "close")
                assert json.loads(read_line(child.stdout))["method"] == "close"
                assert child.wait(timeout=12) == 0
            finally:
                if child.poll() is None:
                    child.kill()
    finally:
        os.close(release)
        os.close(read_fd)


def cleanup_failure(root, argv):
    scratch = root / "private-scratch"
    scratch.mkdir(mode=0o700)
    with subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, env={**os.environ, "TMPDIR": str(scratch)}) as client:
        try:
            probe = json.loads(read_line(client.stdout))
            stage = Path(probe["probe"]["image"]).parent
            assert stage.parent == scratch
            scratch.chmod(0o500)
            _, error = client.communicate(input=b"\n", timeout=12)
            assert client.returncode != 0 and b"Cleanup" in error
            assert stage.exists(), "expected a retained directory for recovery"
            try:
                os.kill(probe["pid"], 0)
            except ProcessLookupError:
                pass
            else:
                raise AssertionError("worker still running after close")
        finally:
            scratch.chmod(0o700)
            if client.poll() is None:
                client.kill()


if __name__ == "__main__":
    if len(sys.argv) != 5:
        raise SystemExit("expected probe client, candidate directory, host SHA-256 and library SHA-256")
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        stalled_heartbeat(root)
        print("stalled main blocked ping until released")
        cleanup_failure(root, sys.argv[1:])
        print("close reported cleanup failure after reaping the child")
