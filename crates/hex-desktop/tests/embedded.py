"""Opt-in local WKWebView smoke. Run from the workspace root under D08."""
import hashlib
import http.server
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading

# This fixture only reports protocol status to a private loopback collector.
PROBE = """
const {invoke, transformCallback} = window.__TAURI_INTERNALS__;
const send = data => fetch('COLLECT/report', {
  method:'POST', body:JSON.stringify(data), mode:'no-cors'
});
const wait = () => new Promise(resolve=>setTimeout(resolve,300));
(async()=>{
  await invoke('hex_connection_status');
  await wait();
  const status = await invoke('hex_connection_status');
  await send({state:status.state,code:status.error?.code,key:status.shortcut_registered});
  if (status.state === 'connected') {
    await invoke('plugin:event|listen', {event:'hex://server-frame',target:{kind:'Any'},
      handler:transformCallback(e=>send({stream:e.payload.payload?.channel ?? e.payload.error?.code,id:e.payload.subscription_id}))});
    await invoke('hex_stream_subscribe',{subscriptionId:'fixture',topic:{kind:'cua_global_status'}});
    try {await invoke('hex_stream_subscribe',{topic:{kind:'unknown'}})}
    catch {await send({unknown:'rejected'})}
    try {
      const reply = await invoke('hex_command',{frame:{type:'command',request_id:'probe',
        command:{op:'emergency_stop_cua',session_id:null}}});
      await send({command:reply.result.ack.outcome});
    }
    catch(e){await send({command:e.code})}
    await wait();
    await invoke('hex_stream_unsubscribe',{subscriptionId:'fixture'});
  }
  location.href='COLLECT/forbidden';
  await wait();
  await send({done:true,version:await invoke('protocol_version')});
})().catch(()=>send({failed:true}));
"""


class Collector(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        self.server.results.append({"navigated": True})
        self.send_error(403)

    def do_POST(self):
        size = int(self.headers["Content-Length"])
        if self.path != "/report" or not 0 < size < 1024:
            self.send_error(400)
            return
        data = json.loads(self.rfile.read(size))
        self.server.results.append(data)
        self.send_response(204)
        self.end_headers()
        if "done" in data or "failed" in data:
            self.server.done.set()


def launch(server, binary, home):
    home.mkdir(mode=0o700)
    server.results = []
    server.done = threading.Event()
    env = dict(os.environ, HOME=str(home), CFFIXED_USER_HOME=str(home))
    with subprocess.Popen([binary], cwd=home, env=env) as child:
        try:
            assert server.done.wait(15), server.results
        finally:
            if child.poll() is None:
                script = ('ObjC.import("AppKit"); '
                          f'$.NSRunningApplication.runningApplicationWithProcessIdentifier({child.pid}).terminate')
                subprocess.run(["osascript", "-l", "JavaScript", "-e", script], check=True)
            assert child.wait(timeout=10) == 0
    assert not (home / ".hexagon/v2/run/daemon.sock").exists()
    assert {"navigated": True} not in server.results
    assert {"done": True, "version": 1} in server.results, server.results
    return server.results


def run(root, server):
    assets = root / "assets"
    assets.mkdir()
    collector = f"http://127.0.0.1:{server.server_port}"
    (assets / "index.html").write_text('<!doctype html><script src="/probe.js"></script>')
    (assets / "probe.js").write_text(PROBE.replace("COLLECT", collector))
    config = json.loads(Path("crates/hex-desktop/tauri.conf.json").read_text())
    csp = config["app"]["security"]["csp"].replace("connect-src ", f"connect-src {collector} ")
    overlay = {"identifier": "dev.hexagon.w1bfixture",
               "build": {"frontendDist": str(assets)},
               "app": {"security": {"csp": csp}}}
    app = root / "Probe.app/Contents/MacOS"
    app.mkdir(parents=True)
    daemon = app / "hex-daemon"
    shutil.copy2(os.environ["HEX_TEST_DAEMON"], daemon)
    assert hashlib.sha256(daemon.read_bytes()).hexdigest() == os.environ["HEX_BUNDLED_DAEMON_SHA256"]
    subprocess.run(["cargo", "build", "-p", "hex-desktop", "--locked", "--features", "custom-protocol"],
                   env=dict(os.environ, TAURI_CONFIG=json.dumps(overlay)), check=True)
    desktop = app / "hex-desktop"
    metadata = subprocess.check_output(["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"])
    shutil.copy2(Path(json.loads(metadata)["target_directory"]) / "debug/hex-desktop", desktop)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        valid = launch(server, desktop, root / "a")
        assert {"state": "connected", "key": False} in valid, valid
        assert {"stream": "cua_global_status", "id": "fixture"} in valid, valid
        assert {"unknown": "rejected"} in valid, valid
        assert any(row.get("command") in {"draining", "stopped", "quarantined", "rejected"} for row in valid), valid
        daemon.unlink()
        shutil.copyfile("/usr/bin/false", daemon)
        daemon.chmod(0o700)
        invalid = launch(server, desktop, root / "b")
        assert {"state": "disconnected", "code": "unauthorized", "key": False} in invalid, invalid
    finally:
        server.shutdown()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work, http.server.HTTPServer(("127.0.0.1", 0), Collector) as httpd:
        run(Path(work).resolve(), httpd)
