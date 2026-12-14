"""Measure the offline chat timeline over authenticated UDS, without storing content."""
from contextlib import contextmanager
import hmac
import json
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile
import time
import uuid

from daemon import exact, request


def check(condition):
    if not condition:
        raise ValueError("unexpected chat frame")


@contextmanager
def connect(root, key):
    with socket.socket(socket.AF_UNIX) as sock:
        sock.settimeout(5)
        until = time.monotonic() + 5
        while True:
            try:
                sock.connect(str(root / "daemon.sock"))
                break
            except (FileNotFoundError, ConnectionRefusedError):
                if time.monotonic() >= until:
                    raise
                time.sleep(.001)
        nonce = exact(sock, 32)
        challenge = os.urandom(32)
        sock.sendall(hmac.digest(key, nonce, "sha256") + challenge)
        check(hmac.compare_digest(exact(sock, 32), hmac.digest(
            key, b"ready" + challenge + nonce, "sha256")))
        yield sock


def encode(value):
    body = json.dumps(value, separators=(",", ":")).encode()
    return struct.pack(">I", len(body)) + body


def read(sock):
    size, = struct.unpack(">I", exact(sock, 4))
    check(0 < size <= 65536)
    return json.loads(exact(sock, size)), size + 4


def measure(admin, bot, command, stream):
    sid = str(uuid.uuid4())
    created = request(admin, dict(type="command", request_id=sid, command=dict(
        op="create_session", target=dict(kind="direct_bot", bot_id=bot),
        workspace=dict(kind="unbound"), title="Demo")))
    check(created["type"] == "command_ack" and created["request_id"] == sid)
    session = created["result"]["session"]["session_id"]
    sub = str(uuid.uuid4())
    stream.sendall(encode(dict(type="subscribe", subscription_id=sub,
                               topic=dict(kind="session_timeline", session_id=session),
                               since_seq=None)))
    barrier = request(stream, dict(type="ping", seq=1))
    check(barrier["type"] == "pong" and barrier["seq"] == 1)
    rid = str(uuid.uuid4())
    message = encode(dict(type="command", request_id=rid, command=dict(
        op="send_message", session_id=session, text="check these words", attachments=[],
        mentions=[], override_backend_id=None, override_model_id=None)))
    events = []
    # Read timeline directly. The independent command socket holds one small
    # ACK, so a measurement of first delivery need not wait for its parsing.
    start = time.monotonic_ns()
    command.sendall(message)
    for seq in range(1, 31):
        frame, size = read(stream)
        elapsed = time.monotonic_ns() - start
        check(frame["type"] == "stream_event" and frame["subscription_id"] == sub
              and frame["daemon_instance_epoch"] == barrier["daemon_instance_epoch"]
              and frame["seq"] == seq and frame["payload"]["channel"] == "session_delta")
        delta = frame["payload"]["delta"]
        if seq == 1:
            check(delta["kind"] == "turn_started")
            turn = delta["turn_id"]
        check(delta["session_id"] == session and delta["turn_id"] == turn and delta["seq"] == seq)
        events.append([delta["kind"], elapsed, size])
        if delta["kind"] == "turn_completed":
            break
    check(events[-1][0] == "turn_completed" and any(e[0] == "text_delta" for e in events))
    ack, ack_size = read(command)
    check(ack["type"] == "command_ack" and ack["request_id"] == rid
          and ack["result"]["op"] == "message_accepted"
          and ack["result"]["dispatched_turn_ids"] == [turn])
    return dict(command_bytes=len(message), ack_bytes=ack_size, events=events)


def run(binary, samples):
    with tempfile.TemporaryDirectory(prefix="hx", dir="/tmp") as tmp:
        root = Path(tmp) / "run"
        key = os.urandom(32)
        child = subprocess.Popen([Path(binary).resolve(), root], cwd=tmp, env=dict(HOME=tmp),
                                 stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
                                 stderr=subprocess.DEVNULL)
        try:
            with child.stdin as pipe:
                pipe.write(key)
            with connect(root, key) as admin:
                bots = request(admin, dict(type="query", request_id=str(uuid.uuid4()),
                                           query=dict(op="list_bots")))
                bot = bots["result"]["bots"][0]["bot_id"]
                rows = []
                for _ in range(samples):
                    with connect(root, key) as command, connect(root, key) as stream:
                        rows.append(measure(admin, bot, command, stream))
                check(request(admin, "Shutdown") == "Ok" and child.wait(timeout=5) == 0)
                return dict(event_columns=["kind", "elapsed_ns", "bytes"], samples=rows,
                            exit_code=child.returncode)
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()


if __name__ == "__main__":
    print(json.dumps(run(sys.argv[1], 20), separators=(",", ":")))
