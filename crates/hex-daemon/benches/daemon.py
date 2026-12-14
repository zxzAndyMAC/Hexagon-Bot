"""macOS process-level benchmark. Prints numeric aggregates only."""
import hashlib
import hmac
import json
import math
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile
import time


def exact(sock, count):
    data = bytearray()
    while len(data) < count:
        packet = sock.recv(count - len(data))
        if not packet:
            raise EOFError
        data.extend(packet)
    return data


def request(sock, payload):
    body = json.dumps(payload, separators=(",", ":")).encode()
    sock.sendall(struct.pack(">I", len(body)) + body)
    size, = struct.unpack(">I", exact(sock, 4))
    return json.loads(exact(sock, size))


def stats(label, data):
    data = sorted(data)
    ranks = [0, *(math.ceil(len(data) * p / 100) - 1 for p in (50, 95, 99, 100))]
    print(label, len(data), *(round(data[i], 4) for i in ranks), flush=True)


def run(binary, n=30, pings=10000, idle=60, samples=480):
    cold, rtt, rss = [], [], []
    print("metric count min p50 p95 p99 max", flush=True)
    for index in range(n):
        with tempfile.TemporaryDirectory(prefix="hx", dir="/tmp") as tmp:
            root = Path(tmp) / "run"
            key = os.urandom(32)
            start = time.monotonic_ns()
            p = subprocess.Popen([binary, root], stdin=subprocess.PIPE,
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            try:
                p.stdin.write(key)
                p.stdin.close()
                with socket.socket(socket.AF_UNIX) as sock:
                    sock.settimeout(3)
                    while True:
                        try:
                            sock.connect(str(root / "daemon.sock"))
                            break
                        except (FileNotFoundError, ConnectionRefusedError):
                            if p.poll() is not None or time.monotonic_ns() - start > 15_000_000_000:
                                raise TimeoutError
                            time.sleep(0.0001)
                    nonce = exact(sock, 32)
                    proof = hmac.digest(key, nonce, hashlib.sha256)
                    client = os.urandom(32)
                    sock.sendall(proof + client)
                    if not hmac.compare_digest(exact(sock, 32), hmac.digest(key, b"ready" + client + nonce, "sha256")):
                        raise ValueError("handshake")
                    cold.append((time.monotonic_ns() - start) / 1e6)
                    if index == n - 1:
                        stats("cold_ms", cold)
                        print("cold_in_order_ms", *cold, flush=True)
                        for seq in range(pings):
                            t = time.monotonic_ns()
                            pong = request(sock, {"type": "ping", "seq": seq})
                            if pong != {"type": "pong", "seq": seq, "protocol_version": 1,
                                        "host": {"kind": "local_host"}}:
                                raise ValueError("invalid response")
                            rtt.append((time.monotonic_ns() - t) / 1e6)
                        stats("ping_ms", rtt)
                        time.sleep(idle)
                        t = time.monotonic()
                        for i in range(samples):
                            time.sleep(max(0, t + i / 4 - time.monotonic()))
                            kib = subprocess.check_output(["/bin/ps", "-p", str(p.pid), "-o", "rss="])
                            rss.append(int(kib) * 1024 / 1e6)
                        stats("idle_MB", rss)
                    if request(sock, "Shutdown") != "Ok" or p.wait(timeout=3):
                        raise RuntimeError("shutdown")
            finally:
                if p.poll() is None:
                    p.kill()
                    p.wait()


if __name__ == "__main__":
    run(sys.argv[1], *map(int, sys.argv[2:]))
