use super::host::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use computer_use_contract::{client::Client, frame, TOOL};
use computer_use_runtime::facade::{serve_session, BindingMode};
use serde_json::{json, Value};
use std::{
    io::{self, BufRead, BufReader, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

pub fn child() {
    // A broken fixture or delayed sender must not strand the test runner.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(20));
        std::process::exit(124)
    });
    let dir = tempfile::tempdir().unwrap();
    let world = Fixture::default();
    let (s, h) = if std::env::args().nth(2).as_deref() == Some("--short-lease") {
        world.create_with_ttl(dir.path(), Duration::from_secs(2))
    } else {
        world.create(dir.path())
    };
    let owner_io = UnixStream::from(io::stderr().as_fd().try_clone_to_owned().unwrap());
    let owner = world.clone();
    let (session, host) = (s.clone(), h.clone());
    let private = std::thread::spawn(move || {
        let mut reader = BufReader::new(owner_io.try_clone().unwrap());
        let mut writer = owner_io;
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap_or(0) > 0 {
            let command = line.trim_end();
            if command == "quit" {
                break;
            }
            let reply = owner.owner(&session, &host, command);
            if writeln!(writer, "{reply}").is_err() {
                break;
            }
            line.clear();
        }
    });
    let _ = serve_session(io::stdin(), io::stdout(), s, h, world, BindingMode::New);
    private.join().unwrap();
}
type Wire = Client<BufReader<ChildStdout>, ChildStdin>;
struct Peer {
    child: Child,
    owner: BufReader<UnixStream>,
}
impl Peer {
    fn open() -> (Self, ChildStdin, BufReader<ChildStdout>) {
        Self::open_with(&[])
    }
    fn open_with(options: &[&str]) -> (Self, ChildStdin, BufReader<ChildStdout>) {
        let (a, b) = UnixStream::pair().unwrap();
        a.set_read_timeout(Some(Duration::from_secs(7))).unwrap();
        a.set_write_timeout(Some(Duration::from_secs(7))).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("--fixture")
            .args(options)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(OwnedFd::from(b)))
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        (
            Self {
                child,
                owner: BufReader::new(a),
            },
            input,
            output,
        )
    }
    fn connect() -> (Self, Wire) {
        let (p, i, o) = Self::open();
        (p, Client::connect(o, i).unwrap())
    }
    fn private(&mut self, cmd: &str) -> Value {
        writeln!(self.owner.get_mut(), "{cmd}").unwrap();
        let mut line = String::new();
        self.owner.read_line(&mut line).unwrap();
        serde_json::from_str(&line).expect("private fixture receipt")
    }
    fn wait_close(&mut self) -> Value {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let s = self.private("stats");
            if !s["disconnect"].is_null() {
                return s;
            }
            assert!(Instant::now() < end, "missing disconnect");
            std::thread::sleep(Duration::from_millis(3));
        }
    }
    fn finish(&mut self) {
        writeln!(self.owner.get_mut(), "quit").unwrap();
        assert!(self.child.wait().unwrap().success());
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
fn call<R: BufRead, W: Write>(c: &mut Client<R, W>, name: &str, args: Value) -> Value {
    let out = c
        .request("tools/call", json!({"name":name,"arguments":args}))
        .unwrap();
    assert_eq!(
        out["content"][0]["text"]
            .as_str()
            .map(|s| serde_json::from_str::<Value>(s).unwrap()),
        Some(out["structuredContent"].clone())
    );
    out["structuredContent"].clone()
}
fn lifecycle<R: BufRead, W: Write>(c: &mut Client<R, W>, name: &str, s: &Value) -> Value {
    call(
        c,
        &format!("computer_session_{name}"),
        json!({"protocol_version":1,"session_id":s}),
    )
}
fn fixture(n: usize) -> Value {
    serde_json::from_str::<Vec<Value>>(include_str!(
        "../../../computer-use-contract/tests/fixtures/requests.v1.json"
    ))
    .unwrap()[n]
        .clone()
}
fn start<R: BufRead, W: Write>(c: &mut Client<R, W>) -> Value {
    let out = call(c, "computer_session_start", json!({"protocol_version":1}));
    assert_eq!(out["phase"], "waiting_app_approval");
    out["session_id"].clone()
}
fn shot(id: &Value) -> Value {
    let mut a = fixture(0);
    a["session_id"] = id.clone();
    a
}
fn approve(p: &mut Peer, c: &mut Wire, id: &Value) {
    let approval = call(
        c,
        "computer_app_approval",
        json!({"protocol_version":1,"session_id":id,"request":shot(id)}),
    );
    assert_eq!(approval["status"], "needs_user");
    assert_eq!(p.private("allow"), true);
    let query = call(
        c,
        "computer_app_approval",
        json!({"protocol_version":1,"session_id":id,"approval_id":approval["approval_id"]}),
    );
    assert_eq!(query["decision"], "allow_session");
}
fn observe<R: BufRead, W: Write>(c: &mut Client<R, W>, id: &Value) -> Value {
    observe_at(c, id, None)
}
fn observe_at<R: BufRead, W: Write>(
    c: &mut Client<R, W>,
    id: &Value,
    marker: Option<[u8; 4]>,
) -> Value {
    let out = c.computer(shot(id)).unwrap();
    let data = &out["structuredContent"];
    assert_eq!(data["status"], "completed", "{out}");
    assert_eq!(out["content"].as_array().unwrap().len(), 2);
    assert_eq!(out["content"][1]["mimeType"], "image/png");
    assert!(!data.to_string().contains("base64"));
    assert!(data.get("app").is_none());
    let bytes = STANDARD
        .decode(out["content"][1]["data"].as_str().unwrap())
        .unwrap();
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(u32::from_be_bytes(bytes[16..20].try_into().unwrap()), 64);
    assert_eq!(u32::from_be_bytes(bytes[20..24].try_into().unwrap()), 40);
    let mut offset = 8;
    while offset < bytes.len() {
        let size = u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
        assert!(matches!(
            &bytes[offset + 4..offset + 8],
            b"IHDR" | b"IDAT" | b"IEND"
        ));
        offset += 12 + size;
    }
    assert_eq!(offset, bytes.len());
    let mut image = png::Decoder::new(io::Cursor::new(bytes))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; image.output_buffer_size().unwrap()];
    let info = image.next_frame(&mut pixels).unwrap();
    assert_eq!(
        (info.color_type, info.bit_depth),
        (png::ColorType::Rgba, png::BitDepth::Eight)
    );
    assert_eq!(info.buffer_size(), 64 * 40 * 4);
    if let Some(expected) = marker {
        assert_eq!(&pixels[..4], expected);
    }
    for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate().skip(1) {
        assert_eq!(*pixel, [(i % 64) as u8, (i / 64) as u8, 56, 255]);
    }
    let mut click = fixture(1);
    click["session_id"] = id.clone();
    click["observation_id"] = data["observation_id"].clone();
    click["target_generation"] = data["target_generation"].clone();
    click
}
fn finish_peer(mut p: Peer, c: Wire) {
    drop(c);
    p.wait_close();
    p.finish();
}
fn catalog_and_shipping_entry() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_computer-use-mcp"))
        .arg("--fixture")
        .env("HEXAGON_COMPUTER_APPROVAL", "allow")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut client = Client::connect(
        BufReader::new(child.stdout.take().unwrap()),
        child.stdin.take().unwrap(),
    )
    .unwrap();
    let list = client.request("tools/list", json!({})).unwrap();
    let tools = list["tools"].as_array().unwrap();
    assert_eq!(tools[0], *TOOL);
    let names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    let expected: Vec<String> = serde_json::from_str(include_str!("catalog.v1.json")).unwrap();
    assert_eq!(names, expected);
    for t in tools {
        for k in ["inputSchema", "outputSchema"] {
            jsonschema::validator_for(&t[k]).unwrap();
        }
    }
    for name in [
        "shell",
        "cdp",
        "computer_app_allow",
        "computer_session_bind",
        "computer_session_restore",
        "resources/list",
    ] {
        assert!(client
            .request("tools/call", json!({"name":name,"arguments":{}}))
            .is_err());
    }
    let start = call(
        &mut client,
        "computer_session_start",
        json!({"protocol_version":1}),
    );
    assert_eq!(start["status"], "needs_user");
    assert!(start["session_id"].is_null());
    for a in serde_json::from_str::<Vec<Value>>(include_str!(
        "../../../computer-use-contract/tests/fixtures/requests.v1.json"
    ))
    .unwrap()
    {
        let r = client.computer(a).unwrap();
        assert_eq!(r["structuredContent"]["error_code"], "unsupported");
        assert_eq!(r["content"].as_array().unwrap().len(), 1);
    }
    drop(client);
    assert!(child.wait().unwrap().success());
}
fn normal_loop() {
    let (mut p, mut c) = Peer::connect();
    let id = start(&mut c);
    let gate = c.computer(shot(&id)).unwrap();
    assert_eq!(gate["structuredContent"]["status"], "needs_user");
    assert_eq!(p.private("stats")["captures"], 0);
    approve(&mut p, &mut c, &id);
    let markers = [
        [0, 0, 0, 255],
        [0, 39, 1, 255],
        [1, 0, 3, 255],
        [0, 2, 3, 255],
        [12, 23, 3, 255],
        [12, 23, 3, 255],
        [12, 23, 3, 255],
        [12, 23, 3, 255],
    ];
    for index in 1..=7 {
        let mut a = observe_at(&mut c, &id, Some(markers[index - 1]));
        a["action"] = fixture(index)["action"].clone();
        if a["action"]["type"] == "type" {
            assert_eq!(
                c.computer(a.clone()).unwrap()["structuredContent"]["status"],
                "needs_user"
            );
            assert_eq!(p.private("stats")["starts"], index - 1);
            assert_eq!(p.private("once"), true);
        }
        assert_eq!(
            c.computer(a.clone()).unwrap()["structuredContent"]["status"],
            "in_progress"
        );
        assert_eq!(lifecycle(&mut c, "status", &id)["phase"], "acting");
        assert_eq!(
            c.computer(a.clone()).unwrap()["structuredContent"]["status"],
            "paused"
        );
        assert_eq!(p.private("finish"), true);
        assert_eq!(lifecycle(&mut c, "status", &id)["status"], "completed");
        let scene = &p.private("stats")["scene"];
        assert_eq!(
            scene,
            &json!({"x":markers[index][0],"y":markers[index][1],"clicks":markers[index][2],
            "scroll":if index>=5 {-32} else {0}, "keys":if index>=6 {vec!["CTRL","L"]} else {vec![]},
            "text":if index>=7 {"合成 fixture"} else {""}})
        );
        assert_eq!(p.private("stats")["last"], a);
        assert_eq!(
            c.computer(a).unwrap()["structuredContent"]["error_code"],
            "stale_observation"
        );
    }
    observe_at(&mut c, &id, Some(markers[7]));
    let mut wait = fixture(8);
    wait["session_id"] = id.clone();
    assert_eq!(
        c.computer(wait).unwrap()["structuredContent"]["status"],
        "in_progress"
    );
    std::thread::sleep(Duration::from_millis(35));
    assert_eq!(lifecycle(&mut c, "status", &id)["status"], "completed");
    assert_eq!(p.private("stats")["starts"], 7);
    assert_eq!(p.private("stats")["frees"], 7);
    assert_eq!(lifecycle(&mut c, "end", &id)["phase"], "ended");
    finish_peer(p, c);
}
fn scope_and_approvals() {
    let (mut p, mut c) = Peer::connect();
    let id = start(&mut c);
    let s = json!({"protocol_version":1,"session_id":id});
    let good = shot(&id);
    for key in [
        "allow",
        "allow_once",
        "decision",
        "source",
        "controller_id",
        "owner",
        "endpoint",
        "profile",
        "app",
        "credential",
        "url",
        "cdp",
        "shell",
        "AppleScript",
        "model",
        "launch",
        "host_generation",
    ] {
        for (name, mut args) in [
            ("computer_session_start", json!({"protocol_version":1})),
            ("computer_session_status", s.clone()),
            (
                "computer_app_approval",
                json!({"protocol_version":1,"session_id":id,"request":good}),
            ),
            ("computer", good.clone()),
        ] {
            args[key] = json!("forged");
            assert!(
                c.request("tools/call", json!({"name":name,"arguments":args}))
                    .is_err(),
                "{name}/{key}"
            );
        }
    }
    for op in [
        "shell",
        "applescript",
        "goto",
        "cdp",
        "launch_app",
        "configure_model",
        "bridge",
    ] {
        let mut a = good.clone();
        a["action"] = json!({"type":op});
        assert!(c
            .request("tools/call", json!({"name":"computer","arguments":a}))
            .is_err());
    }
    let a = call(
        &mut c,
        "computer_app_approval",
        json!({"protocol_version":1,"session_id":id,"request":good}),
    );
    let query = json!({"protocol_version":1,"session_id":id,"approval_id":a["approval_id"]});
    assert_eq!(
        call(&mut c, "computer_app_approval", query.clone())["status"],
        "needs_user"
    );
    let mut both = query.clone();
    both["request"] = good.clone();
    assert!(c
        .request(
            "tools/call",
            json!({"name":"computer_app_approval","arguments":both})
        )
        .is_err());
    let other = json!("unrelated");
    assert_eq!(
        lifecycle(&mut c, "cancel", &other)["error_code"],
        "stale_session"
    );
    assert!(c.request("tools/call",json!({"name":"computer_app_approval","arguments":{"protocol_version":1,"session_id":other,"request":good}})).is_err());
    assert_eq!(lifecycle(&mut c, "cancel", &id)["status"], "cancelled");
    assert_eq!(p.private("allow"), false);
    assert_eq!(p.private("stats")["starts"], 0);
    assert_eq!(p.private("stats")["captures"], 0);
    approve(&mut p, &mut c, &id);
    assert_eq!(
        lifecycle(&mut c, "takeover", &id)["error_code"],
        "permission_denied"
    );
    let old = observe(&mut c, &id);
    assert_eq!(lifecycle(&mut c, "pause", &id)["phase"], "paused");
    assert_eq!(
        c.computer(old.clone()).unwrap()["structuredContent"]["status"],
        "paused"
    );
    assert_eq!(
        lifecycle(&mut c, "resume", &id)["phase"],
        "waiting_app_approval"
    );
    approve(&mut p, &mut c, &id);
    assert_eq!(
        c.computer(old).unwrap()["structuredContent"]["error_code"],
        "stale_observation"
    );
    let revoke = call(&mut c, "computer_app_revoke", s);
    assert_eq!(revoke["status"], "needs_user");
    assert_eq!(
        c.computer(good).unwrap()["structuredContent"]["status"],
        "needs_user"
    );
    finish_peer(p, c)
}
fn cancellation_and_unknown() {
    for (command, outcome) in [
        ("cancelled", "cancelled"),
        ("late", "unknown"),
        ("bad", "unknown"),
        ("uncertain", "unknown"),
        ("unverified", "unknown"),
        ("wrong-effect", "unknown"),
    ] {
        let (mut p, mut c) = Peer::connect();
        let id = start(&mut c);
        approve(&mut p, &mut c, &id);
        let a = observe(&mut c, &id);
        assert_eq!(
            c.computer(a.clone()).unwrap()["structuredContent"]["status"],
            "in_progress"
        );
        if matches!(command, "cancelled" | "late") {
            let cut = lifecycle(&mut c, "cancel", &id);
            assert_eq!(cut["phase"], "cancelling");
            assert_eq!(cut["outcome_unknown"], true);
            assert_eq!(lifecycle(&mut c, "status", &id)["status"], "unknown");
            assert_eq!(
                c.computer(a.clone()).unwrap()["structuredContent"]["status"],
                "paused"
            );
        }
        assert_eq!(p.private(command), true);
        assert_eq!(lifecycle(&mut c, "status", &id)["status"], outcome);
        assert_ne!(
            c.computer(a).unwrap()["structuredContent"]["status"],
            "in_progress"
        );
        assert_eq!(p.private("stats")["starts"], 1);
        finish_peer(p, c);
    }
    for stop in ["pause", "end"] {
        let (mut p, mut c) = Peer::connect();
        let id = start(&mut c);
        approve(&mut p, &mut c, &id);
        let a = observe(&mut c, &id);
        c.computer(a).unwrap();
        assert_eq!(lifecycle(&mut c, stop, &id)["status"], "unknown");
        assert_eq!(lifecycle(&mut c, "status", &id)["phase"], "cancelling");
        p.private("cancelled");
        let drained = lifecycle(&mut c, "status", &id);
        assert_eq!(drained["status"], "cancelled");
        assert_eq!(
            drained["phase"],
            if stop == "end" { "ended" } else { "paused" }
        );
        assert_eq!(p.private("stats")["cancels"], 1);
        finish_peer(p, c);
    }
}
fn takeover_and_disconnect() {
    for mode in ["takeover", "crash", "close-input", "close-output"] {
        let (mut p, mut c) = Peer::connect();
        let id = start(&mut c);
        approve(&mut p, &mut c, &id);
        let a = observe(&mut c, &id);
        c.computer(a).unwrap();
        if mode == "takeover" || mode == "crash" {
            p.private(mode);
            assert_eq!(lifecycle(&mut c, "status", &id)["outcome_unknown"], true);
            assert_eq!(
                lifecycle(&mut c, "resume", &id)["error_code"],
                "stale_session"
            );
        }
        let (r, w) = c.into_parts();
        if mode == "close-output" {
            drop(r);
            assert_eq!(p.wait_close()["disconnect"], "PossiblyDispatched");
            drop(w);
        } else {
            drop(w);
            assert_eq!(p.wait_close()["disconnect"], "PossiblyDispatched");
            drop(r);
        }
        if mode != "crash" {
            assert_eq!(p.private("stats")["cancels"], 1);
            assert_eq!(p.private("phase"), "Cancelling");
            assert_eq!(p.private("drain"), "Ok(None)");
            p.private("cancelled");
            assert_eq!(p.private("drain"), "Ok(Some(CancelledBeforeDispatch))");
            assert_eq!(p.private("phase"), "Paused");
        }
        p.finish();
    }
}
fn raw(w: &mut impl Write, id: &str, name: &str, args: Value) {
    frame::write_frame(w,&json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}}),frame::REQUEST_BYTES).unwrap()
}
fn next(r: &mut impl BufRead) -> Value {
    serde_json::from_slice(
        &frame::read_frame(r, frame::RESPONSE_BYTES)
            .unwrap()
            .unwrap(),
    )
    .unwrap()
}
fn notify(w: &mut impl Write, id: &str) {
    frame::write_frame(
        w,
        &json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}}),
        frame::REQUEST_BYTES,
    )
    .unwrap()
}
fn notifications_and_replay() {
    for (mode, expect, starts) in [
        ("hold-before", "cancelled", 0),
        ("hold-after", "unknown", 1),
    ] {
        let (mut p, mut c) = Peer::connect();
        let id = start(&mut c);
        approve(&mut p, &mut c, &id);
        let a = observe(&mut c, &id);
        assert_eq!(p.private(mode), true);
        let (mut r, mut w) = c.into_parts();
        raw(&mut w, "active", "computer", a.clone());
        assert_eq!(p.private("entered"), true);
        notify(&mut w, "foreign");
        notify(&mut w, "active");
        let reply = next(&mut r);
        assert_eq!(reply["id"], "active");
        assert_eq!(reply["result"]["structuredContent"]["status"], expect);
        assert_eq!(p.private("stats")["starts"], starts);
        raw(&mut w, "active", "computer", a);
        assert_eq!(next(&mut r)["error"]["code"], -32600);
        if starts == 1 {
            assert_eq!(p.private("stats")["cancels"], 1);
            p.private("cancelled");
            raw(
                &mut w,
                "poll",
                "computer_session_status",
                json!({"protocol_version":1,"session_id":id}),
            );
            assert_eq!(
                next(&mut r)["result"]["structuredContent"]["status"],
                "cancelled"
            );
        }
        drop(w);
        drop(r);
        p.wait_close();
        p.finish();
    }
    let (mut p, mut c) = Peer::connect();
    let id = start(&mut c);
    approve(&mut p, &mut c, &id);
    let a = observe(&mut c, &id);
    let (mut r, mut w) = c.into_parts();
    raw(&mut w, "done", "computer", a);
    assert_eq!(
        next(&mut r)["result"]["structuredContent"]["status"],
        "in_progress"
    );
    notify(&mut w, "done");
    raw(
        &mut w,
        "later",
        "computer_session_status",
        json!({"protocol_version":1,"session_id":id}),
    );
    assert_eq!(
        next(&mut r)["result"]["structuredContent"]["status"],
        "in_progress"
    );
    assert_eq!(p.private("stats")["cancels"], 0);
    drop(w);
    drop(r);
    p.wait_close();
    p.finish();
}
fn lifecycle_stops_before_abi_returns() {
    for (mode, method) in [
        ("hold-before", "cancel"),
        ("hold-before", "pause"),
        ("hold-before", "end"),
        ("hold-after", "cancel"),
    ] {
        let (mut p, mut c) = Peer::connect();
        let id = start(&mut c);
        approve(&mut p, &mut c, &id);
        let a = observe(&mut c, &id);
        p.private(mode);
        let (mut r, mut w) = c.into_parts();
        raw(&mut w, "acting", "computer", a);
        assert_eq!(p.private("entered"), true);
        raw(
            &mut w,
            "stop",
            &format!("computer_session_{method}"),
            json!({"protocol_version":1,"session_id":id}),
        );
        let action = next(&mut r);
        assert_eq!(action["id"], "acting");
        let before = mode == "hold-before";
        assert_eq!(
            action["result"]["structuredContent"]["status"],
            if before { "cancelled" } else { "unknown" }
        );
        let stopped = next(&mut r);
        assert_eq!(stopped["id"], "stop");
        assert_eq!(p.private("stats")["starts"], usize::from(!before));
        if !before {
            assert_eq!(
                stopped["result"]["structuredContent"]["phase"],
                "cancelling"
            );
            assert_eq!(p.private("stats")["cancels"], 1);
        }
        drop(w);
        drop(r);
        p.wait_close();
        p.finish();
    }
}
fn queued_cancel_and_overload() {
    for overflow in [false, true] {
        let (mut p, mut c) = Peer::connect();
        let id = start(&mut c);
        approve(&mut p, &mut c, &id);
        let action = observe(&mut c, &id);
        p.private("hold-before");
        let (mut r, mut w) = c.into_parts();
        raw(&mut w, "pending", "computer", action);
        assert_eq!(p.private("entered"), true);
        let count = if overflow { 12 } else { 4 };
        for n in 0..count {
            frame::write_frame(
                &mut w,
                &json!({"jsonrpc":"2.0","id":format!("ping-{n}"),"method":"ping"}),
                frame::REQUEST_BYTES,
            )
            .unwrap();
        }
        if !overflow {
            notify(&mut w, "pending");
            let result = next(&mut r);
            assert_eq!(result["id"], "pending");
            assert_eq!(result["result"]["structuredContent"]["status"], "cancelled");
            for n in 0..count {
                assert_eq!(next(&mut r)["id"], format!("ping-{n}"));
            }
        } else {
            // Crossing the finite queue cap breaks the carrier even while
            // the adapter is paused before commit. Neither endpoint was closed by the peer.
            assert_eq!(p.wait_close()["disconnect"], "Idle");
        }
        assert_eq!(p.private("stats")["starts"], 0);
        drop(w);
        drop(r);
        p.wait_close();
        p.finish();
    }
}
fn wait_refusal_and_probe_guard() {
    let (mut p, mut c) = Peer::connect();
    let id = start(&mut c);
    approve(&mut p, &mut c, &id);
    let old = observe(&mut c, &id);
    let mut wait = fixture(8);
    wait["session_id"] = id.clone();
    c.computer(wait.clone()).unwrap();
    assert_eq!(
        c.computer(old.clone()).unwrap()["structuredContent"]["status"],
        "paused"
    );
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(lifecycle(&mut c, "status", &id)["status"], "completed");
    assert_eq!(
        c.computer(old).unwrap()["structuredContent"]["error_code"],
        "stale_observation"
    );
    c.computer(wait).unwrap();
    p.private("hold-probe");
    std::thread::scope(|scope| {
        let poll = scope.spawn(|| lifecycle(&mut c, "status", &id));
        assert_eq!(p.private("entered"), true);
        assert_eq!(p.private("policy-changed"), true);
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(p.private("release-probe"), true);
        assert_eq!(poll.join().unwrap()["status"], "needs_user");
    });
    assert_eq!(p.private("stats")["starts"], 0);
    finish_peer(p, c);
}
fn stop_during_wait_poll() {
    let (mut p, mut c) = Peer::connect();
    let id = start(&mut c);
    approve(&mut p, &mut c, &id);
    let mut wait = fixture(8);
    wait["session_id"] = id.clone();
    c.computer(wait).unwrap();
    p.private("hold-probe");
    let (mut r, mut w) = c.into_parts();
    let args = json!({"protocol_version":1,"session_id":id});
    raw(&mut w, "poll", "computer_session_status", args.clone());
    assert_eq!(p.private("entered"), true);
    raw(&mut w, "stop", "computer_session_cancel", args);
    assert_eq!(p.private("stop-seen"), true);
    p.private("release-probe");
    let poll = next(&mut r);
    assert_eq!(poll["id"], "poll");
    assert_eq!(poll["result"]["structuredContent"]["status"], "cancelled");
    let stop = next(&mut r);
    assert_eq!(stop["id"], "stop");
    assert_eq!(stop["result"]["structuredContent"]["status"], "cancelled");
    assert_eq!(p.private("stats")["starts"], 0);
    drop(r);
    drop(w);
    p.wait_close();
    p.finish();
}
fn initial_probe_cannot_start_another_read_or_wait_after_stop() {
    for mode in ["capture", "effect", "wait-stop", "wait-permission"] {
        let (mut p, mut c) = Peer::connect();
        let id = start(&mut c);
        approve(&mut p, &mut c, &id);
        if mode == "effect" {
            let mutation = observe(&mut c, &id);
            c.computer(mutation).unwrap();
            p.private("finish");
        }
        let (mut r, mut w) = c.into_parts();
        let lifecycle_args = json!({"protocol_version":1,"session_id":id});
        p.private("hold-probe");
        if mode == "effect" {
            raw(
                &mut w,
                "slow",
                "computer_session_status",
                lifecycle_args.clone(),
            );
        } else if mode == "capture" {
            raw(&mut w, "slow", "computer", shot(&id));
        } else {
            let mut wait = fixture(8);
            wait["session_id"] = id.clone();
            raw(&mut w, "slow", "computer", wait);
        }
        assert_eq!(p.private("entered"), true);
        if mode == "wait-permission" {
            assert_eq!(p.private("policy-changed"), true);
        } else {
            notify(&mut w, "slow");
            assert_eq!(p.private("stop-seen"), true);
        }
        assert_eq!(p.private("release-probe"), true);
        let reply = next(&mut r);
        assert_eq!(reply["id"], "slow");
        assert_eq!(
            reply["result"]["structuredContent"]["status"],
            match mode {
                "wait-permission" => "needs_user",
                "effect" => "unknown",
                _ => "cancelled",
            }
        );
        let stats = p.private("stats");
        assert_eq!(stats["effect_reads"], 0);
        assert_eq!(stats["captures"], usize::from(mode == "effect"));
        if mode == "wait-permission" {
            raw(&mut w, "status", "computer_session_status", lifecycle_args);
            assert_eq!(
                next(&mut r)["result"]["structuredContent"]["status"],
                "completed"
            );
        }
        drop(w);
        drop(r);
        p.wait_close();
        p.finish();
    }
}
fn cancelled_queued_mutation_spends_only_its_observation() {
    let (mut p, mut c) = Peer::connect();
    let id = start(&mut c);
    approve(&mut p, &mut c, &id);
    let mutation = observe(&mut c, &id);
    let mut wait = fixture(8);
    wait["session_id"] = id.clone();
    c.computer(wait).unwrap();
    let (mut r, mut w) = c.into_parts();
    p.private("hold-probe");
    let args = json!({"protocol_version":1,"session_id":id});
    raw(&mut w, "poll", "computer_session_status", args.clone());
    assert_eq!(p.private("entered"), true);
    raw(&mut w, "queued", "computer", mutation.clone());
    notify(&mut w, "queued");
    // Receipt of the later cancellation witnesses that intake has already
    // marked the queued mutation, while the earlier poll is still blocked.
    notify(&mut w, "poll");
    assert_eq!(p.private("stop-seen"), true);
    p.private("release-probe");
    for id in ["poll", "queued"] {
        let reply = next(&mut r);
        assert_eq!(reply["id"], id);
        assert_eq!(reply["result"]["structuredContent"]["status"], "cancelled");
    }
    std::thread::sleep(Duration::from_millis(25));
    raw(&mut w, "finish-wait", "computer_session_status", args);
    assert_eq!(
        next(&mut r)["result"]["structuredContent"]["status"],
        "completed"
    );
    raw(&mut w, "again", "computer", mutation);
    assert_eq!(
        next(&mut r)["result"]["structuredContent"]["error_code"],
        "stale_observation"
    );
    assert_eq!(p.private("stats")["starts"], 0);
    drop(w);
    drop(r);
    p.wait_close();
    p.finish();
}
fn lease_expiring_inside_final_evidence_read_refuses_wait() {
    let (mut peer, input, output) = Peer::open_with(&["--short-lease"]);
    let mut client = Client::connect(output, input).unwrap();
    let id = start(&mut client);
    approve(&mut peer, &mut client, &id);
    let mut wait = fixture(8);
    wait["session_id"] = id.clone();
    peer.private("hold-probe");
    std::thread::scope(|scope| {
        let action = scope.spawn(|| client.computer(wait).unwrap());
        assert_eq!(peer.private("entered"), true);
        peer.private("hold-evidence");
        peer.private("release-probe");
        assert_eq!(peer.private("at-evidence"), true);
        std::thread::sleep(Duration::from_millis(2050));
        peer.private("release-evidence");
        assert_eq!(
            action.join().unwrap()["structuredContent"]["status"],
            "needs_user"
        );
    });
    assert_eq!(lifecycle(&mut client, "status", &id)["status"], "completed");
    assert_eq!(peer.private("stats")["starts"], 0);
    finish_peer(peer, client);
}
fn exhausted_ids_close_without_dispatch() {
    let (mut p, mut c) = Peer::connect();
    let id = start(&mut c);
    // initialize and session_start have already used two IDs on this carrier.
    for _ in 2..computer_use_contract::MAX_REQUEST_IDS {
        assert_eq!(c.request("ping", json!({})).unwrap(), json!({}));
    }
    let error = c
        .request(
            "tools/call",
            json!({"name":"computer","arguments":shot(&id)}),
        )
        .unwrap_err();
    assert_eq!(error.to_string(), "RPC error -32000");
    assert_eq!(p.wait_close()["captures"], 0);
    assert_eq!(p.private("stats")["starts"], 0);
    finish_peer(p, c);
}
fn bounded_transport() {
    let (mut p, mut c) = Peer::connect();
    let id = start(&mut c);
    let (mut r, mut w) = c.into_parts();
    w.write_all(b"{invalid\n").unwrap();
    w.flush().unwrap();
    assert_eq!(next(&mut r)["error"]["code"], -32700);
    let request = json!({"jsonrpc":"2.0","id":"segmented","method":"tools/call","params":{"name":"computer_session_status","arguments":{"protocol_version":1,"session_id":id}}});
    let bytes = request.to_string();
    for b in bytes.as_bytes().chunks(3) {
        w.write_all(b).unwrap();
        w.flush().unwrap();
    }
    w.write_all(b"\n").unwrap();
    w.flush().unwrap();
    let reply = next(&mut r);
    assert_eq!(reply["id"], "segmented");
    assert_eq!(
        reply["result"]["structuredContent"]["phase"],
        "waiting_app_approval"
    );
    w.write_all(&vec![b'x'; frame::REQUEST_BYTES]).unwrap();
    w.flush().unwrap();
    assert_eq!(next(&mut r)["error"]["code"], -32700);
    assert_eq!(p.wait_close()["starts"], 0);
    drop(w);
    p.finish();
    assert!(frame::read_frame(&mut r, frame::RESPONSE_BYTES)
        .unwrap()
        .is_none());
}
fn malformed_capture_and_client_loss() {
    let (mut p, mut c) = Peer::connect();
    let id = start(&mut c);
    approve(&mut p, &mut c, &id);
    let a = observe(&mut c, &id);
    let mut outside = a.clone();
    outside["action"]["x"] = json!(64);
    assert_eq!(
        c.computer(outside).unwrap()["structuredContent"]["error_code"],
        "permission_denied"
    );
    assert_eq!(
        c.computer(a).unwrap()["structuredContent"]["error_code"],
        "stale_observation"
    );
    let prior = observe(&mut c, &id);
    let captures = p.private("stats")["captures"].clone();
    p.private("oversize");
    assert_ne!(
        c.computer(shot(&id)).unwrap()["structuredContent"]["status"],
        "completed"
    );
    assert_eq!(p.private("stats")["captures"], captures);
    assert_eq!(
        c.computer(prior).unwrap()["structuredContent"]["error_code"],
        "stale_observation"
    );
    p.private("retarget");
    let switched = c.computer(shot(&id)).unwrap();
    assert_ne!(switched["structuredContent"]["status"], "completed");
    assert_eq!(switched["content"].as_array().unwrap().len(), 1);
    let old = observe(&mut c, &id);
    p.private("bad-pixels");
    let invalid = c.computer(shot(&id)).unwrap();
    assert_eq!(invalid["content"].as_array().unwrap().len(), 1);
    assert_ne!(invalid["structuredContent"]["status"], "completed");
    assert!(invalid["structuredContent"].get("observation_id").is_none());
    assert_eq!(
        c.computer(old).unwrap()["structuredContent"]["error_code"],
        "stale_observation"
    );
    let captures = p.private("stats")["captures"].clone();
    let mut wait = fixture(8);
    wait["session_id"] = id.clone();
    assert_eq!(
        c.computer(wait).unwrap()["structuredContent"]["status"],
        "in_progress"
    );
    p.private("incapable");
    assert_eq!(lifecycle(&mut c, "status", &id)["status"], "needs_user");
    assert_ne!(
        c.computer(shot(&id)).unwrap()["structuredContent"]["status"],
        "completed"
    );
    assert_eq!(p.private("stats")["captures"], captures);
    assert_eq!(p.private("stats")["starts"], 0);
    finish_peer(p, c);

    let (mut p, mut c) = Peer::connect();
    let id = start(&mut c);
    approve(&mut p, &mut c, &id);
    let a = observe(&mut c, &id);
    p.private("hold-after");
    std::thread::scope(|scope| {
        let task = scope.spawn(|| {
            let lost = c.computer(a.clone()).unwrap();
            assert_eq!(lost["structuredContent"]["outcome_unknown"], true);
            assert_eq!(lost["structuredContent"]["dispatch"], "possibly_dispatched");
            assert_eq!(c.computer(a).unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        });
        assert_eq!(p.private("entered"), true);
        assert_eq!(p.private("stats")["starts"], 1);
        p.child.kill().unwrap();
        p.child.wait().unwrap();
        task.join().unwrap();
    });
}
fn precommit_disconnect() {
    let (mut p, mut c) = Peer::connect();
    let id = start(&mut c);
    approve(&mut p, &mut c, &id);
    let a = observe(&mut c, &id);
    p.private("hold-before");
    let (r, mut w) = c.into_parts();
    raw(&mut w, "cut", "computer", a);
    assert_eq!(p.private("entered"), true);
    drop(w);
    let stats = p.wait_close();
    assert_eq!(stats["starts"], 0);
    assert_eq!(stats["disconnect"], "Idle");
    drop(r);
    p.finish();
}
fn restored_carrier() {
    let dir = tempfile::tempdir().unwrap();
    let world = Fixture::default();
    let (s, h) = world.create(dir.path());
    std::thread::scope(|scope| {
        let (rx, tx) = io::pipe().unwrap();
        let (rx_out, tx_out) = io::pipe().unwrap();
        let (ss, hh, events) = (s.clone(), h.clone(), world.clone());
        let first =
            scope.spawn(move || serve_session(rx, tx_out, ss, hh, events, BindingMode::New));
        let mut old = Client::connect(BufReader::new(rx_out), tx).unwrap();
        let id = start(&mut old);
        let _ = call(
            &mut old,
            "computer_app_approval",
            json!({"protocol_version":1,"session_id":id,"request":shot(&id)}),
        );
        assert_eq!(world.owner(&s, &h, "allow"), true);
        let stale = observe(&mut old, &id);
        assert_eq!(world.owner(&s, &h, "takeover"), true);
        assert_eq!(
            lifecycle(&mut old, "resume", &id)["error_code"],
            "stale_session"
        );
        let (rx, tx) = io::pipe().unwrap();
        let (rx_out, tx_out) = io::pipe().unwrap();
        let (ss, hh, e) = (s.clone(), h.clone(), world.clone());
        let restored =
            scope.spawn(move || serve_session(rx, tx_out, ss, hh, e, BindingMode::Restored));
        let mut new = Client::connect(BufReader::new(rx_out), tx).unwrap();
        assert_eq!(lifecycle(&mut new, "status", &id)["status"], "needs_user");
        let a = new.computer(shot(&id)).unwrap();
        assert_eq!(a["structuredContent"]["status"], "needs_user");
        assert_eq!(world.owner(&s, &h, "allow"), true);
        assert_eq!(
            new.computer(stale).unwrap()["structuredContent"]["error_code"],
            "stale_observation"
        );
        drop(old);
        first.join().unwrap().unwrap();
        let fresh = observe(&mut new, &id);
        assert_eq!(
            new.computer(fresh).unwrap()["structuredContent"]["status"],
            "in_progress"
        );
        assert_eq!(world.stats()["starts"], 1);
        drop(new);
        restored.join().unwrap().unwrap();
        assert_eq!(world.stats()["disconnect"], "PossiblyDispatched");
    });
}
fn old_controller_releases_pipe_ends() {
    use rustix::event::{poll, PollFd, PollFlags, Timespec};
    let dir = tempfile::tempdir().unwrap();
    let world = Fixture::default();
    let (s, h) = world.create(dir.path());
    std::thread::scope(|scope| {
        let (rx, tx) = io::pipe().unwrap();
        let (out, emit) = io::pipe().unwrap();
        let events = world.clone();
        let serve = scope.spawn(move || serve_session(rx, emit, s, h, events, BindingMode::New));
        let mut client = Client::connect(BufReader::new(out), tx).unwrap();
        let _ = start(&mut client);
        let (mut reader, writer) = client.into_parts();
        drop(writer);
        serve.join().unwrap().unwrap();
        // The host fixture deliberately retains the old Controller here.
        let mut fds = [PollFd::new(reader.get_ref(), PollFlags::IN)];
        assert_eq!(
            poll(
                &mut fds,
                Some(&Timespec {
                    tv_sec: 1,
                    tv_nsec: 0
                })
            )
            .unwrap(),
            1
        );
        assert!(fds[0].revents().contains(PollFlags::HUP));
        assert!(frame::read_frame(&mut reader, frame::RESPONSE_BYTES)
            .unwrap()
            .is_none());
        assert_eq!(world.stats()["disconnect"], "Idle");
    });
}
fn reject_other_carriers() {
    let dir = tempfile::tempdir().unwrap();
    let world = Fixture::default();
    let (s, h) = world.create(dir.path());
    let (rx, tx) = io::pipe().unwrap();
    let (socket, _other) = UnixStream::pair().unwrap();
    let file = tempfile::tempfile_in(dir.path()).unwrap();
    let fifo_name = dir.path().join("synthetic-fifo");
    assert!(Command::new("mkfifo")
        .arg(&fifo_name)
        .status()
        .unwrap()
        .success());
    let fifo = rustix::fs::open(
        &fifo_name,
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NONBLOCK,
        rustix::fs::Mode::empty(),
    )
    .unwrap();
    for (input, output) in [
        (socket.as_fd(), tx.as_fd()),
        (fifo.as_fd(), tx.as_fd()),
        (rx.as_fd(), file.as_fd()),
        (tx.as_fd(), rx.as_fd()),
    ] {
        let error = serve_session(
            input,
            output,
            s.clone(),
            h.clone(),
            world.clone(),
            BindingMode::New,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
    assert_eq!(world.owner(&s, &h, "phase"), "New");
    assert_eq!(world.stats()["starts"], 0);
}

fn malformed_computer_reply() {
    let handshake = json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":computer_use_contract::MCP_VERSION,"capabilities":{"tools":{}},"serverInfo":{"name":"synthetic","version":"1"}}});
    for (code, guaranteed_refusal) in [(-32602, true), (-32603, false)] {
        let mut input = Vec::new();
        frame::write_frame(&mut input, &handshake, frame::RESPONSE_BYTES).unwrap();
        frame::write_frame(
            &mut input,
            &json!({"jsonrpc":"2.0","id":2,
            "error":{"code":code,"message":"synthetic"}}),
            frame::RESPONSE_BYTES,
        )
        .unwrap();
        let mut client = Client::connect(io::Cursor::new(input), Vec::new()).unwrap();
        let result = client.computer(fixture(1));
        if guaranteed_refusal {
            assert_eq!(result.unwrap_err().to_string(), "RPC error -32602");
        } else {
            assert_eq!(
                result.unwrap()["structuredContent"]["outcome_unknown"],
                true
            );
            assert_eq!(
                client.computer(fixture(1)).unwrap_err().kind(),
                io::ErrorKind::BrokenPipe
            );
        }
    }
    for (args, uncertain) in [(fixture(1), true), (fixture(0), false)] {
        let mut input = Vec::new();
        frame::write_frame(&mut input, &handshake, frame::RESPONSE_BYTES).unwrap();
        let wrong = json!({"jsonrpc":"2.0","id":2,"result":{"content":[],"structuredContent":{"status":"completed"}}});
        frame::write_frame(&mut input, &wrong, frame::RESPONSE_BYTES).unwrap();
        let mut client = Client::connect(io::Cursor::new(input), Vec::new()).unwrap();
        let result = client.computer(args.clone());
        if uncertain {
            assert_eq!(
                result.unwrap()["structuredContent"]["outcome_unknown"],
                true
            );
        } else {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        }
        assert_eq!(
            client.computer(args).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }
}

pub fn run() {
    for (name, case) in [
        (
            "catalog_and_shipping_entry",
            catalog_and_shipping_entry as fn(),
        ),
        ("normal_loop", normal_loop),
        (
            "lease_expiring_inside_final_evidence_read_refuses_wait",
            lease_expiring_inside_final_evidence_read_refuses_wait,
        ),
        (
            "initial_probe_cannot_start_another_read_or_wait_after_stop",
            initial_probe_cannot_start_another_read_or_wait_after_stop,
        ),
        (
            "cancelled_queued_mutation_spends_only_its_observation",
            cancelled_queued_mutation_spends_only_its_observation,
        ),
        ("stop_during_wait_poll", stop_during_wait_poll),
        ("wait_refusal_and_probe_guard", wait_refusal_and_probe_guard),
        ("queued_cancel_and_overload", queued_cancel_and_overload),
        ("scope_and_approvals", scope_and_approvals),
        ("cancellation_and_unknown", cancellation_and_unknown),
        ("takeover_and_disconnect", takeover_and_disconnect),
        ("notifications_and_replay", notifications_and_replay),
        ("bounded_transport", bounded_transport),
        (
            "lifecycle_stops_before_abi_returns",
            lifecycle_stops_before_abi_returns,
        ),
        (
            "exhausted_ids_close_without_dispatch",
            exhausted_ids_close_without_dispatch,
        ),
        ("reject_other_carriers", reject_other_carriers),
        (
            "old_controller_releases_pipe_ends",
            old_controller_releases_pipe_ends,
        ),
        ("malformed_computer_reply", malformed_computer_reply),
        (
            "malformed_capture_and_client_loss",
            malformed_capture_and_client_loss,
        ),
        ("precommit_disconnect", precommit_disconnect),
        ("restored_carrier", restored_carrier),
    ] {
        case();
        println!("C05 PASS {name}");
    }
}
