//! End-to-end tests drive the release entry point via real child pipes.
use computer_use_contract::{
    client::Client, frame, serve, NoRuntime, MAX_REQUEST_IDS, MCP_VERSION, TOOL,
};
use serde_json::{json, Value};
use std::io::{BufReader, Cursor, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const ACTIONS: &str = include_str!("fixtures/requests.v1.json");

fn process() -> (Child, BufReader<ChildStdout>, ChildStdin) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_computer-use-contract"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let reader = BufReader::new(child.stdout.take().unwrap());
    let writer = child.stdin.take().unwrap();
    (child, reader, writer)
}

fn read(reader: &mut BufReader<ChildStdout>) -> Value {
    serde_json::from_slice(
        &frame::read_frame(reader, frame::RESPONSE_BYTES)
            .unwrap()
            .unwrap(),
    )
    .unwrap()
}

fn request(id: Value, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

fn init() -> Value {
    request(
        json!("init"),
        "initialize",
        json!({"clientInfo":{"name":"fixture","version":"1"},"capabilities":{},"protocolVersion":MCP_VERSION}),
    )
}

fn ready() -> Value {
    json!({"jsonrpc":"2.0","method":"notifications/initialized"})
}

#[test]
fn real_process_advertises_v1_and_refuses_every_action_even_with_public_references() {
    let (mut child, stdout, stdin) = process();
    let mut client = Client::connect(stdout, stdin).unwrap();
    assert_eq!(
        client.request("tools/list", json!({})).unwrap(),
        json!({"tools":[*TOOL]})
    );
    let actions: Vec<Value> = serde_json::from_str(ACTIONS).unwrap();
    assert_eq!(actions.len(), 9);
    let output = jsonschema::validator_for(&TOOL["outputSchema"]).unwrap();
    for args in actions {
        let result = client
            .request("tools/call", json!({"name":"computer","arguments":args}))
            .unwrap();
        let metadata = &result["structuredContent"];
        assert!(output.is_valid(metadata));
        assert_eq!(result["isError"], true);
        assert_eq!(metadata["error_code"], "unsupported");
        assert_eq!(metadata["dispatch"], "not_executed");
        assert_eq!(metadata["outcome_unknown"], false);
        assert_eq!(metadata["session_id"], args["session_id"]);
        assert_eq!(
            result["content"],
            json!([{"type":"text","text":metadata.to_string()}])
        );
    }
    drop(client);
    assert!(child.wait().unwrap().success());
}

#[test]
fn untrusted_args_cannot_select_fixture_claim_approval_or_supply_native_handles() {
    let (mut child, stdout, stdin) = process();
    let mut client = Client::connect(stdout, stdin).unwrap();
    let args =
        json!({"protocol_version":1,"session_id":"old-or-forged","action":{"type":"screenshot"}});
    for name in [
        "allow",
        "approval_id",
        "controller_id",
        "fixture",
        "runtime",
        "window_id",
        "target_id",
        "cdp",
        "shell",
    ] {
        let mut invalid = args.clone();
        invalid[name] = json!("granted");
        assert!(client
            .request("tools/call", json!({"name":"computer","arguments":invalid}))
            .is_err());
    }
    for invalid in [
        json!({"type":"shell"}),
        json!({"type":"screenshot","window_id":1}),
        json!({"type":"click","x":1,"y":2}),
    ] {
        let mut args = args.clone();
        args["action"] = invalid;
        assert!(client
            .request("tools/call", json!({"name":"computer","arguments":args}))
            .is_err());
    }
    let mut wrong_version = args.clone();
    wrong_version["protocol_version"] = json!(2);
    assert!(client
        .request(
            "tools/call",
            json!({"name":"computer","arguments":wrong_version})
        )
        .is_err());
    assert!(client
        .request(
            "tools/call",
            json!({"name":"computer_app_approval","arguments":args})
        )
        .is_err());
    let denied = client
        .request("tools/call", json!({"name":"computer","arguments":args}))
        .unwrap();
    assert_eq!(denied["structuredContent"]["dispatch"], "not_executed");
    drop(client);
    assert!(child.wait().unwrap().success());
}

#[test]
fn handshake_segmented_frames_notifications_duplicates_and_recovery() {
    let (mut child, mut stdout, mut stdin) = process();
    let messages = [
        request(json!(0), "tools/list", json!({})),
        init(),
        request(json!("early"), "tools/list", json!({})),
        ready(),
        json!({"jsonrpc":"2.0","method":"tools/call","params":{"name":"computer"}}),
        request(json!("init"), "tools/list", json!({})),
        request(json!(3), "missing", json!({})),
        request(json!(3), "ping", json!({})),
        request(json!("3"), "ping", json!({})),
        request(Value::Null, "ping", json!({})),
        request(json!(1.5), "ping", json!({})),
        request(json!(9_007_199_254_740_992u64), "ping", json!({})),
        request(json!("x".repeat(129)), "ping", json!({})),
        request(json!(4), "initialize", json!({})),
    ];
    stdin.write_all(b"x\n\xff\n[]\n").unwrap();
    for message in messages {
        let bytes = serde_json::to_vec(&message).unwrap();
        for byte in bytes.chunks(1) {
            stdin.write_all(byte).unwrap();
        }
        stdin.write_all(b"\n").unwrap();
    }
    drop(stdin);
    for code in [-32700, -32700, -32600] {
        let r = read(&mut stdout);
        assert!(r["id"].is_null());
        assert_eq!(r["error"]["code"], code);
    }
    assert_eq!(read(&mut stdout)["error"]["code"], -32002);
    assert_eq!(read(&mut stdout)["result"]["protocolVersion"], MCP_VERSION);
    assert_eq!(read(&mut stdout)["error"]["code"], -32002);
    let dup = read(&mut stdout);
    assert_eq!(dup["id"], "init");
    assert_eq!(dup["error"]["code"], -32600);
    assert_eq!(read(&mut stdout)["error"]["code"], -32601);
    assert_eq!(read(&mut stdout)["error"]["code"], -32600);
    let string_id = read(&mut stdout);
    assert_eq!(string_id["id"], "3");
    assert_eq!(string_id["result"], json!({}));
    for _ in 0..4 {
        let r = read(&mut stdout);
        assert!(r["id"].is_null());
        assert_eq!(r["error"]["code"], -32600);
    }
    assert_eq!(read(&mut stdout)["error"]["code"], -32600);
    assert!(frame::read_frame(&mut stdout, frame::RESPONSE_BYTES)
        .unwrap()
        .is_none());
    assert!(child.wait().unwrap().success());
}

#[test]
fn maximum_line_succeeds_unterminated_and_oversized_lines_close_without_reading_a_suffix() {
    let (mut child, mut stdout, mut stdin) = process();
    let mut valid = serde_json::to_vec(&request(json!(1), "ping", json!({}))).unwrap();
    valid.resize(frame::REQUEST_BYTES - 1, b' ');
    valid.push(b'\n');
    stdin.write_all(&valid).unwrap();
    assert_eq!(read(&mut stdout)["id"], 1);
    // No LF and no EOF yet: the server must already refuse at the cap.
    stdin.write_all(&vec![b' '; frame::REQUEST_BYTES]).unwrap();
    assert_eq!(read(&mut stdout)["error"]["code"], -32700);
    drop(stdin);
    assert!(!child.wait().unwrap().success());
    let (mut child, mut stdout, mut stdin) = process();
    stdin.write_all(b"{}").unwrap();
    drop(stdin);
    assert_eq!(read(&mut stdout)["error"]["code"], -32700);
    assert!(!child.wait().unwrap().success());
}

#[test]
fn id_budget_closes_without_forgetting_or_replaying_old_ids() {
    let mut input = Vec::new();
    for id in 0..MAX_REQUEST_IDS {
        frame::write_frame(
            &mut input,
            &request(json!(id), "ping", json!({})),
            frame::REQUEST_BYTES,
        )
        .unwrap();
    }
    for id in [0, MAX_REQUEST_IDS, MAX_REQUEST_IDS + 1] {
        frame::write_frame(
            &mut input,
            &request(json!(id), "ping", json!({})),
            frame::REQUEST_BYTES,
        )
        .unwrap();
    }
    let mut replies = Vec::new();
    serve(Cursor::new(input), &mut replies, NoRuntime).unwrap();
    let replies: Vec<Value> = serde_json::Deserializer::from_slice(&replies)
        .into_iter()
        .map(Result::unwrap)
        .collect();
    assert_eq!(replies.len(), MAX_REQUEST_IDS + 2);
    assert_eq!(
        replies[MAX_REQUEST_IDS]["error"]["message"],
        "Duplicate request ID"
    );
    assert_eq!(replies[MAX_REQUEST_IDS + 1]["error"]["code"], -32000);
}

#[test]
fn lost_or_mismatched_client_reply_invalidates_the_pipe_without_retry() {
    // C01 review: loss occurs after a valid handshake, including server identity.
    let start = json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":MCP_VERSION,"capabilities":{"tools":{}},"serverInfo":{"name":"fixture","version":"1"}}});
    for bad in [
        None,
        Some(json!({"jsonrpc":"2.0","id":3,"result":{}})),
        Some(json!({"jsonrpc":"2.0","id":2,"result":{},"error":{"code":-1,"message":"error"}})),
    ] {
        let mut responses = Vec::new();
        frame::write_frame(&mut responses, &start, frame::RESPONSE_BYTES).unwrap();
        if let Some(bad) = bad {
            frame::write_frame(&mut responses, &bad, frame::RESPONSE_BYTES).unwrap();
        }
        let mut sent = Vec::new();
        let mut client = Client::connect(Cursor::new(responses), &mut sent).unwrap();
        assert!(client.request("tools/call", json!({})).is_err());
        assert_eq!(
            client.request("tools/call", json!({})).unwrap_err().kind(),
            std::io::ErrorKind::BrokenPipe
        );
        let sent = String::from_utf8(sent).unwrap();
        assert_eq!(sent.matches("tools/call").count(), 1);
    }
}

#[test]
fn client_requires_server_identity_before_notifying_ready() {
    for identity in [
        None,
        Some(json!({})),
        Some(json!({"name":"fixture","version":1})),
    ] {
        let mut result = json!({"protocolVersion":MCP_VERSION,"capabilities":{"tools":{}}});
        if let Some(info) = identity {
            result["serverInfo"] = info;
        }
        let mut bytes = Vec::new();
        frame::write_frame(
            &mut bytes,
            &json!({"jsonrpc":"2.0","id":1,"result":result}),
            frame::RESPONSE_BYTES,
        )
        .unwrap();
        let mut sent = Vec::new();
        assert!(Client::connect(Cursor::new(bytes), &mut sent).is_err());
        assert!(!String::from_utf8(sent)
            .unwrap()
            .contains("notifications/initialized"));
    }
}
