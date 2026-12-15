mod support;
use hex_agent::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use support::*;
#[path = "support/host_scenarios.rs"]
mod scenarios;
use scenarios::*;
#[path = "support/cassettes.rs"]
mod cassettes;
#[path = "support/runtime.rs"]
mod runtime;
type Check<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
fn num(v: &Value) -> Check<u64> {
    v.as_u64().ok_or_else(|| "invalid number".into())
}
fn word(v: &Value) -> Check<&str> {
    v.as_str().ok_or_else(|| "invalid string".into())
}
fn run(id: &str) -> Check {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/z0-agent-vectors.json"))?;
    assert_eq!(fixture["schema_version"], 1);
    assert_eq!(fixture["fixture"], "Z0-AGENT");
    let cases = fixture["cases"].as_array().ok_or("cases")?;
    let mut required = std::collections::BTreeSet::new();
    for (prefix, n) in [
        ('A', 7),
        ('E', 10),
        ('F', 11),
        ('W', 6),
        ('M', 5),
        ('T', 15),
    ] {
        for i in 1..=n {
            required.insert(format!("{prefix}{i:02}"));
        }
    }
    for c in cases {
        assert!(required.remove(word(&c["id"])?), "unknown or repeated case");
        assert!(!c["expect"].as_object().ok_or("expect")?.is_empty());
    }
    assert!(required.is_empty(), "missing {required:?}");
    let c = cases.iter().find(|c| c["id"] == id).ok_or("case")?;
    let g = &c["given"];
    let events = c["events"]
        .as_array()
        .ok_or("events")?
        .iter()
        .map(word)
        .collect::<Check<Vec<_>>>()?;
    assert!(!events.is_empty());
    let actual = match &id[..1] {
        "A" => adapters(g, &events)?,
        "E" => errors(g, &events)?,
        "F" => switches(g, &events)?,
        "W" => writes(g, &events)?,
        "M" => memory(g, &events)?,
        _ => return Err("suite".into()),
    };
    assert_eq!(actual, c["expect"], "{id}");
    Ok(())
}
macro_rules! vectors { ($($name:ident),*)=>{$(#[test]fn $name()->Check{run(&stringify!($name).to_ascii_uppercase())})*};}
vectors!(
    a01, a02, a03, a04, a05, a06, a07, e01, e02, e03, e04, e05, e06, e07, e08, e09, e10, f01, f02,
    f03, f04, f05, f06, f07, f08, f09, f10, f11, w01, w02, w03, w04, w05, w06, m01, m02, m03, m04,
    m05
);

fn errors(g: &Value, events: &[&str]) -> Check<Value> {
    assert_eq!(g["source"], "control");
    let provider = match word(&g["provider"])? {
        "openai" => Provider::OpenAi,
        "claude" => Provider::Claude,
        "platform" => Provider::Platform,
        "api" => Provider::GenericApi,
        "gemini" => Provider::Gemini,
        _ => return Err("provider".into()),
    };
    let [event] = events else {
        return Err("one control signal required".into());
    };
    let tokens = event.split(':').collect::<Vec<_>>();
    let (status, code, detail, retry) = match tokens.as_slice() {
        ["auth", "expired"] => (0, "expired", "", None),
        [n] => (n.parse()?, "", "", None),
        [n, c] => (n.parse()?, *c, "", None),
        [n, c, d] => (n.parse()?, *c, *d, None),
        [n, c, d, r] => (
            n.parse()?,
            *c,
            *d,
            Some(r.strip_prefix("retry_after=").ok_or("retry")?.parse()?),
        ),
        _ => return Err("signal".into()),
    };
    let f = classify_failure(&control_signal(provider, status, code, detail, retry));
    let gate = match f.gate {
        Gate::NextAuthorizedPool => "next_authorized_pool".into(),
        Gate::Cooldown { min_ms } => format!("cooldown>={}s", min_ms / 1000),
        Gate::LargerContextWindowOnly => return Err("unexpected context switch".into()),
        Gate::NoAutoLogin => "no_auto_login".into(),
        Gate::BudgetBlocked => "BudgetBlocked".into(),
        Gate::Stop => "stop".into(),
        Gate::ProbeOnly => "probe_only".into(),
        Gate::BoundedRetry => "bounded_retry".into(),
    };
    Ok(json!({"failure":format!("{:?}",f.kind),"gate":gate}))
}
fn ready_label(value: Ready) -> &'static str {
    match value {
        Ready::Ready => "ready",
        Ready::NotReady => "notReady",
        Ready::Unknown => "unknown",
    }
}
fn adapters(g: &Value, events: &[&str]) -> Check<Value> {
    let mut h = Host::default();
    let adapter = word(&g["adapter"])?;
    let open = match adapter {
        "acp" => acp_spec,
        "cli_json" => cli_spec,
        "api" => api_spec,
        _ => spec,
    };
    let mut init = open("A", g["epoch"].as_u64().unwrap_or_default());
    let loading = events.contains(&"load_begin");
    let request = g["request"].as_u64().unwrap_or(1);
    let acp = AcpBackend {
        initialize_id: request,
        load_session: loading.then(|| "s".into()),
    };
    let mut auth = match g["auth"].as_str() {
        Some("signedOut") => Auth::SignedOut,
        None => Auth::Unknown,
        _ => return Err("auth".into()),
    };
    if adapter == "cli" {
        let [event] = events else {
            return Err("one probe result".into());
        };
        let status = event
            .strip_prefix("exit:")
            .ok_or("unrecognized probe event")?
            .parse()?;
        let (observed, ready) = cli_probe(auth, status, false);
        return Ok(
            json!({"auth":match observed{Auth::SignedOut=>"signedOut",_=>"unknown"},"sessionReady":ready_label(ready)}),
        );
    }
    if adapter == "acp" && !loading {
        init.backend.session_ready = Ready::Unknown;
        init.backend.auth = auth;
    }
    let mut s = match adapter {
        "acp" => acp.open(init, &mut h)?,
        "cli_json" => CliBackend(CliVersion::ClaudeStreamV1).open(init, &mut h)?,
        "pty" => Session::display_only(init, &mut h)?,
        "api" => api(Api::AnthropicMessages).open(init, &mut h)?,
        _ => return Err("adapter".into()),
    };
    let mut matched = None;
    let mut private = String::new();
    for event in events {
        let parts = event.split(':').collect::<Vec<_>>();
        match parts.as_slice() {
            ["send_initialize"] => {
                assert!(s.awaiting_initialize());
                let Some(Outbound::Rpc(bytes)) = h.sent.first() else {
                    return Err("initialize".into());
                };
                let v: Value = serde_json::from_slice(bytes)?;
                assert_eq!(v["method"], "initialize");
                assert_eq!(v["id"], request);
            }
            ["receive_id", id] => {
                assert!(s.awaiting_initialize());
                let n = id.parse::<u64>()?;
                line(
                    &mut s,
                    &mut h,
                    json!({"jsonrpc":"2.0","id":n,"result":{"protocolVersion":1}}),
                )?;
                if !s.awaiting_initialize() {
                    matched = Some(n)
                }
            }
            ["auth", "unknown"] => auth = Auth::Unknown,
            ["screen", text] => s.feed(&mut h, text.as_bytes())?,
            ["eof"] => s.eof(&mut h)?,
            ["load_begin"] => line(
                &mut s,
                &mut h,
                json!({"jsonrpc":"2.0","id":request,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}),
            )?,
            ["replay", kind, ..] => {
                let update = match (*kind, parts.as_slice()) {
                    ("text", [_, _]) => {
                        json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"old"}})
                    }
                    ("tool", [_, _]) => json!({"sessionUpdate":"tool_call","toolCallId":"x"}),
                    ("usage", [_, _, n]) => {
                        json!({"sessionUpdate":"usage_update","used":n.parse::<u64>()?})
                    }
                    _ => return Err("replay".into()),
                };
                line(
                    &mut s,
                    &mut h,
                    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":update}}),
                )?;
            }
            ["load_end"] => line(
                &mut s,
                &mut h,
                json!({"jsonrpc":"2.0","id":request+1,"result":{}}),
            )?,
            ["http", n] => s.headers(n.parse()?, None)?,
            ["args_fragment", "incomplete"] | ["tool_args_partial"] => {
                sse(
                    &mut s,
                    &mut h,
                    json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","name":"write","id":"x","input":{}}}),
                )?;
                sse(
                    &mut s,
                    &mut h,
                    json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{"}}),
                )?;
            }
            ["sse_error", code] => sse(
                &mut s,
                &mut h,
                json!({"type":"error","error":{"type":code}}),
            )?,
            ["text_delta", text] => line(
                &mut s,
                &mut h,
                json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":text}}}),
            )?,
            ["text_snapshot", text] => line(
                &mut s,
                &mut h,
                json!({"type":"assistant","message":{"content":[{"type":"text","text":text}]}}),
            )?,
            ["end_turn"] => line(
                &mut s,
                &mut h,
                json!({"type":"result","is_error":false,"subtype":"success"}),
            )?,
            ["private_reasoning"] => {
                private = "private_reasoning".into();
                s.headers(200, None)?;
                sse(
                    &mut s,
                    &mut h,
                    json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":private}}),
                )?;
            }
            ["citation"] => sse(
                &mut s,
                &mut h,
                json!({"type":"content_block_delta","index":0,"delta":{"type":"citations_delta"}}),
            )?,
            ["cancel"] => s.cancel(&mut h)?,
            ["late_args_complete"] => {
                sse(
                    &mut s,
                    &mut h,
                    json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"}"}}),
                )?;
                sse(
                    &mut s,
                    &mut h,
                    json!({"type":"content_block_stop","index":1}),
                )?;
            }
            _ => return Err(format!("unknown {event}").into()),
        }
    }
    Ok(match adapter {
        "acp" if loading => {
            json!({"live_text_events":h.events.iter().filter(|p|matches!(p,Payload::Delta(..)|Payload::Snapshot(..))).count(),"actions":h.actions(),"billable_delta":h.charged.values().sum::<u64>()})
        }
        "acp" => {
            json!({"stdin_open_until_id":matched,"sessionReady":ready_label(readiness(auth,false)),"cli_downgrade":h.sent.iter().any(|io|matches!(io,Outbound::Cli{..}))})
        }
        "pty" => {
            json!({"stop":format!("{:?}",s.terminal().ok_or("terminal")?),"auto_switch":matches!(s.terminal(),Some(Stop::Failed(_))),"actions":h.actions()})
        }
        "cli_json" => json!({"visible":h.visible(),"terminals":h.terminals()}),
        "api" if !private.is_empty() => {
            let mut data = capsule(spec("A", 0).fence.token);
            data.goal = "test".into();
            data.decisions = vec![h.visible()];
            let capsule = render(&HandoffCapsule::build(data), h.redactor())?;
            json!({"private_bytes_in_capsule":capsule.matches(&private).count()*private.len(),"actions":h.actions(),"terminals":h.terminals()})
        }
        "api" => {
            let Some(Stop::Failed(f)) = s.terminal() else {
                return Err("failure".into());
            };
            json!({"failure":format!("{:?}",classify_failure(f).kind),"actions":h.actions()})
        }
        _ => return Err("unknown".into()),
    })
}

#[path = "support/harness.rs"]
mod harness;
