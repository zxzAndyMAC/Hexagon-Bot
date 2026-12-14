"""macOS process-level benchmark. Optional HEX_BENCH_RAW contains numeric samples only."""
import fcntl
import termios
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


def rss_mb(raw):
    value = raw.strip()
    if not value.isdigit():
        raise ValueError("invalid RSS sample")
    return int(value) * 1024 / 1e6


def gates(cold_ms, ping_ms, rss):
    """Compare unrounded observations, never drop a slow first launch."""
    def valid(values):
        return bool(values) and all(math.isfinite(x) and x >= 0 for x in values)

    ready = valid(cold_ms) and max(cold_ms) < 100
    ping = valid(ping_ms) and sorted(ping_ms)[math.ceil(.99 * len(ping_ms)) - 1] < 1
    memory = valid(rss) and min(rss) >= 10 and max(rss) <= 25
    return ready, ping, memory


def stats(label, data):
    data = sorted(data)
    ranks = [0, *(math.ceil(len(data) * p / 100) - 1 for p in (50, 95, 99, 100))]
    print(label, len(data), *(round(data[i], 4) for i in ranks), flush=True)


def run(binary, n=30, pings=10000, idle=60, samples=480):
    if min(n, pings, samples) <= 0 or idle < 0:
        print("missing_measurements FAIL")
        return False
    binary = str(Path(binary).resolve())
    cold, rtt, rss = [], [], []
    spawn, connect, handshake = [], [], []
    consumed, exits = [], []
    print("metric count min p50 p95 p99 max", flush=True)
    for index in range(n):
        with tempfile.TemporaryDirectory(prefix="hx", dir="/tmp") as tmp:
            root = Path(tmp) / "run"
            key = os.urandom(32)
            reader, writer = os.pipe()
            # Observe the first stdin read without reading the key or changing
            # the executable. This includes process launch through early main.
            env = dict(HOME=tmp)
            start = time.monotonic_ns()
            p = subprocess.Popen([binary, root], stdin=reader, cwd=tmp, env=env,
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            launched = time.monotonic_ns()
            try:
                with os.fdopen(writer, "wb") as pipe:
                    pipe.write(key)
                with os.fdopen(reader, "rb") as probe:
                    while struct.unpack("I", fcntl.ioctl(probe, termios.FIONREAD, bytes(4)))[0]:
                        if p.poll() is not None or time.monotonic_ns() - start > 15_000_000_000:
                            raise TimeoutError
                        time.sleep(0.0001)
                    consumed.append((time.monotonic_ns() - start) / 1e6)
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
                    connected = time.monotonic_ns()
                    nonce = exact(sock, 32)
                    proof = hmac.digest(key, nonce, hashlib.sha256)
                    client = os.urandom(32)
                    sock.sendall(proof + client)
                    if not hmac.compare_digest(exact(sock, 32), hmac.digest(key, b"ready" + client + nonce, "sha256")):
                        raise ValueError("handshake")
                    verified = time.monotonic_ns()
                    cold.append((verified - start) / 1e6)
                    spawn.append((launched - start) / 1e6)
                    connect.append((connected - launched) / 1e6)
                    handshake.append((verified - connected) / 1e6)
                    if index == n - 1:
                        stats("cold_ms", cold)
                        stats("popen_ms", spawn)
                        stats("after_popen_to_connect_ms", connect)
                        stats("connect_to_verified_ms", handshake)
                        print("first_segments_ms", spawn[0], connect[0], handshake[0], flush=True)
                        print("cold_in_order_ms", *cold, flush=True)
                        epoch = None
                        for seq in range(pings):
                            t = time.monotonic_ns()
                            pong = request(sock, {"type": "ping", "seq": seq})
                            if epoch is None:
                                epoch = pong["daemon_instance_epoch"]
                                if type(epoch) is not int or not 0 < epoch <= 2**53 - 1:
                                    raise ValueError("invalid epoch")
                            if pong != {"daemon_instance_epoch": epoch, "type": "pong", "seq": seq, "protocol_version": 1,
                                        "host": {"kind": "local_host"}}:
                                raise ValueError("invalid response")
                            rtt.append((time.monotonic_ns() - t) / 1e6)
                        stats("ping_ms", rtt)
                        time.sleep(idle)
                        t = time.monotonic()
                        for i in range(samples):
                            time.sleep(max(0, t + i / 4 - time.monotonic()))
                            kib = subprocess.check_output(["/bin/ps", "-p", str(p.pid), "-o", "rss="])
                            rss.append(rss_mb(kib))
                        stats("idle_MB", rss)
                    if request(sock, "Shutdown") != "Ok" or p.wait(timeout=3):
                        raise RuntimeError("shutdown")
                    exits.append(p.returncode)
            finally:
                if p.poll() is None:
                    p.kill()
                    p.wait()

    if path := os.getenv("HEX_BENCH_RAW"):
        with open(path, "x", encoding="utf-8") as output:
            json.dump(dict(cold_ms=cold, popen_ms=spawn, after_popen_to_connect_ms=connect,
                           to_stdin_consumed_ms=consumed, connect_to_verified_ms=handshake,
                           ping_ms=rtt, idle_MB=rss, idle_seconds=idle, exits=exits), output,
                      separators=(",", ":"))
            output.write("\n")
    ready, ping, memory = gates(cold, rtt, rss)
    print("all_ready_below_100_ms", "PASS" if ready else "FAIL")
    print("ping_p99_below_1_ms", "PASS" if ping else "FAIL")
    print("rss_target_MB_10_to_25_inclusive", "PASS" if memory else "FAIL")
    return ready and ping and memory


if __name__ == "__main__":
    sys.exit(0 if run(sys.argv[1], *map(int, sys.argv[2:])) else 1)
