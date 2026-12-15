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
import time
import uuid

# This fixture only reports protocol status to a private loopback collector.
PROBE = """
const {invoke, transformCallback} = window.__TAURI_INTERNALS__;
const send = data => fetch('COLLECT/report', {
  method:'POST', body:JSON.stringify(data), mode:'no-cors'
});
const blocked = async (cmd,args) => {
  try {await invoke(cmd,args)} catch {return true}
  return false
};
const wait = () => new Promise(resolve=>setTimeout(resolve,300));
(async()=>{
  await invoke('hex_connection_status');
  await wait();
  const status = await invoke('hex_connection_status');
  await send({state:status.state,code:status.error?.code,key:status.shortcut_registered});
  if (status.state === 'connected') {
    if (NATIVE) {
      document.documentElement.dataset.hexDrop="workspace";
      let leaks=0, grants=0, grant, shape=false;
      for(const name of ['dragenter','dragover','drop']){
        window.addEventListener(name,e=>{if(e.isTrusted) leaks++},true);
      }
      const listen=(event,cb)=>invoke('plugin:event|listen',{event,target:{kind:'Any'},handler:transformCallback(cb)});
      for(const event of ['tauri://drag-enter','tauri://drag-drop']){
        if(!await blocked('plugin:event|listen',{event,target:{kind:'Any'},handler:transformCallback(()=>leaks++)})) throw Error();
      }
      for(const cmd of ['plugin:fs|read_file','plugin:fs|read_dir','plugin:event|emit','plugin:dialog|open','pick_and_bind_workspace']){
        if(!await blocked(cmd,{path:'/tmp',event:'tauri://drag-drop',payload:{paths:['/tmp']}})) throw Error();
      }
      if(!await blocked('hex_command',{frame:{type:'command',request_id:'forged',command:{op:'bind_workspace_path',raw_path:'/tmp'}}}))throw Error();
      const id=await listen('hex://workspace-bound',e=>{
        shape=Object.keys(e.payload).join(',')==='scope';
        grant=e.payload.scope;
        if(JSON.stringify(e).includes('unique-parent-')) leaks+=2;
        grants++;
      });
      const list=async()=> {
        const r=await invoke('hex_query',{frame:{type:'query',request_id:crypto.randomUUID(),query:{op:'list_bound_workspaces'}}});
        if(JSON.stringify(r).includes('unique-parent-')) leaks++;
        if(grant && !r.result.workspaces.some(s=>s.scope_id===grant.scope_id && s.dir_hash===grant.dir_hash && s.display_name===grant.display_name)) leaks++;
        return r.result.workspaces.length;
      };
      const fake=new DataTransfer();
      fake.setData('text/uri-list','file:///tmp');
      window.dispatchEvent(new DragEvent('drop',{dataTransfer:fake}));
      await send({step:'panel'});
      const cancel=await invoke('pick_and_bind_workspace');
      if(JSON.stringify(cancel)!=='{"status":"cancelled"}'||await list()!==0)throw Error();
      await send({panel:'cancelled'});
      for(const step of ['leave','empty','multiple','mixed','url','file','single']){
        await send({step});
        await wait();
        for(let n=0; step==='single' && !grants && n<12; n++) await wait();
        await send({phase:step,items:await list(),leaks,grants,shape});
      }
      if(!await blocked('plugin:fs|read_dir',{path:'/tmp'}))throw Error();
      window.__TAURI_EVENT_PLUGIN_INTERNALS__.unregisterListener('hex://workspace-bound',id);
      await invoke('plugin:event|unlisten',{event:'hex://workspace-bound',eventId:id});
      await send({step:'again'});
      await wait();
      for(let n=0; n<12 && await list()<2; n++) await wait();
      await send({phase:'again',items:await list(),leaks,grants,shape});
    }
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


def assert_gestures(rows, calls):
    expected = {
        "leave": ["directory"], "empty": [], "multiple": ["directory", "file"],
        "mixed": ["directory", "url"], "url": ["url"], "file": ["file"],
        "single": ["directory"], "again": ["directory"],
    }
    receipts = {row["step"]: row for row in rows if "action" in row}
    actual = {row["phase"]: row for row in rows if "phase" in row}
    assert list(receipts) == list(expected) == list(actual), rows
    assert len({r["token"] for r in receipts.values()}) == len(expected)
    previous_items = previous_grants = 0
    for step, kinds in expected.items():
        receipt, state = receipts[step], actual[step]
        bindings = calls.count(receipt["token"])
        delta = state["items"] - previous_items
        callbacks = state["grants"] - previous_grants
        print(json.dumps(dict(receipt, binds=bindings, list_delta=delta,
                              callbacks=callbacks, leaks=state["leaks"])), flush=True)
        assert receipt["types"] == kinds and receipt["count"] == len(kinds)
        assert receipt["action"] == ("leave" if step == "leave" else "drop")
        assert (bindings, delta, callbacks) == (
            int(step in ("single", "again")), int(step in ("single", "again")), int(step == "single")
        ), rows
        assert state["leaks"] == 0 and state["shape"] == bool(state["grants"])
        previous_items, previous_grants = state["items"], state["grants"]
    assert calls == [receipts[s]["token"] for s in ("single", "again")], calls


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
        if "step" in data:
            home = self.server.home
            token = str(uuid.uuid4())
            directory = self.server.marker / token
            (directory / "Selected").mkdir(parents=True, mode=0o700)
            (directory / "plain").write_bytes(b"fixture-only")
            data["token"] = token
            # AppKit may poll between create and write. Publish only complete gestures.
            (home / "pending").write_text(json.dumps(data))
            (home / "pending").replace(home / "step")
            if data["step"] != "panel":
                until = time.monotonic() + 3
                while not (home / "served").exists() and time.monotonic() < until:
                    time.sleep(0.02)
                receipt = json.loads((home / "served").read_text())
                assert receipt["token"] == token and receipt["step"] == data["step"]
                data.update(receipt)
                (home / "served").unlink()
        self.send_response(204)
        self.end_headers()
        if "done" in data or "failed" in data:
            self.server.done.set()


def launch(server, binary, home):
    home.mkdir(mode=0o700)
    server.results = []
    server.done = threading.Event()
    server.home = home
    marker = Path(tempfile.mkdtemp(prefix="unique-parent-", dir=home))
    server.marker = marker
    env = dict(HOME=str(home), CFFIXED_USER_HOME=str(home), FIXTURE_ROOT=str(marker),
               TMPDIR=os.environ["TMPDIR"], PATH="/usr/bin:/bin")
    with subprocess.Popen([binary], cwd=home, env=env) as child:
        try:
            assert server.done.wait(30), server.results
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
    native = os.environ.get("HEX_NATIVE_TEST") == "1"
    (assets / "probe.js").write_text(PROBE.replace("COLLECT", collector).replace("NATIVE", json.dumps(native)))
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
    command = ["cargo", "rustc", "-p", "hex-desktop", "--locked", "--features", "custom-protocol", "--bin", "hex-desktop"]
    if native:
        features = subprocess.check_output(
            ["cargo", "tree", "--locked", "-p", "hex-desktop", "--features",
             "custom-protocol", "-e", "features", "-i", "tauri"], text=True)
        assert 'tauri feature "protocol-asset"' not in features
        obj = root / "native.o"
        subprocess.run(["/usr/bin/clang", "-fobjc-arc", "-Wall", "-Werror", "-c",
                        "crates/hex-desktop/tests/native.m", "-o", obj], check=True)
        command += ["--", "--cfg", "hex_native_fixture", "-C", f"link-arg={obj}"]
    subprocess.run(command,
                   env=dict(os.environ, TAURI_CONFIG=json.dumps(overlay)), check=True)
    desktop = app / "hex-desktop"
    metadata = subprocess.check_output(["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"])
    shutil.copy2(Path(json.loads(metadata)["target_directory"]) / "debug/hex-desktop", desktop)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        for number in range(3 if native else 1):
            home = root / f"a{number}"
            valid = launch(server, desktop, home)
            if native:
                assert {"panel": "cancelled"} in valid, valid
                binds = home / "binds"
                calls = binds.read_text().splitlines() if binds.is_file() else []
                assert_gestures(valid, calls)
            print(json.dumps(valid))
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
