#[path = "harness/acp.rs"]
mod acp;
#[path = "harness/evidence.rs"]
mod evidence;
use super::*;
use CliVersion::*;
use ToolDetail::*;

fn synthetic(path: &str, new: &str) -> Value {
    json!({"type":"diff","path":path,"oldText":"old","newText":new})
}

fn update(parts: Vec<Value>) -> Value {
    json!({"sessionUpdate":"tool_call_update","toolCallId":"a","content":parts})
}

fn finish() -> Value {
    json!({"sessionUpdate":"tool_call_update","toolCallId":"a","status":"completed"})
}

fn replay(version: Option<CliVersion>, frames: Vec<Value>) -> Check<Host> {
    let mut h = Host::default();
    h.redactor.register_canary("sensitive-marker");
    let mut session = if let Some(v) = version {
        CliBackend(v).open(cli_spec("A", 0), &mut h)?
    } else {
        let mut s = AcpBackend {
            initialize_id: 1,
            load_session: None,
        }
        .open(acp_spec("A", 0), &mut h)?;
        line(
            &mut s,
            &mut h,
            json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}),
        )?;
        line(
            &mut s,
            &mut h,
            json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}),
        )?;
        s
    };
    for frame in frames {
        let v = if version.is_some() {
            frame
        } else {
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":frame}})
        };
        for bytes in format!("{v}\r\n").as_bytes().chunks(3) {
            session.feed(&mut h, bytes)?
        }
    }
    assert_eq!(h.decisions + h.writes, 0);
    assert!(h.events.iter().all(|p| matches!(
        p,
        Payload::ThinkingDelta(_) | Payload::ToolRichEvent(_) | Payload::ToolObserved(_)
    )));
    assert!(!format!("{:?}", h.events).contains("sensitive-marker"));
    Ok(h)
}

#[test]
fn streamed_thoughts_dedup_public_snapshots_only() -> Check {
    let claude = replay(
        Some(ClaudeStreamV1),
        vec![
            json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"m"}}}),
            json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"one"}}}),
            json!({"type":"assistant","message":{"id":"m","content":[{"type":"thinking","thinking":"one two","signature":"sensitive-marker"},{"type":"redacted_thinking","data":"sensitive-marker"}]}}),
            json!({"type":"assistant","message":{"id":"m","content":[{"type":"thinking","thinking":"one two"}]}}),
        ],
    )?;
    let codex = replay(
        Some(CodexExecV1),
        vec![
            json!({"type":"item.updated","item":{"id":"r","type":"reasoning","text":"one","encrypted_content":"sensitive-marker"}}),
            json!({"type":"item.completed","item":{"id":"r","type":"reasoning","text":"one two"}}),
            json!({"type":"item.completed","item":{"id":"r","type":"reasoning","text":"one two"}}),
        ],
    )?;
    for h in [claude, codex] {
        assert_eq!(
            h.events,
            [
                Payload::ThinkingDelta("one".into()),
                Payload::ThinkingDelta(" two".into())
            ]
        );
        assert!(h.visible().is_empty());
    }
    Ok(())
}

fn rich(h: &Host, index: usize) -> Check<&ToolRichEvent> {
    match &h.events[index] {
        Payload::ToolRichEvent(t) => Ok(t),
        _ => Err("expected a structured tool observation".into()),
    }
}

#[test]
fn all_harnesses_correlate_tools_and_failed_results() -> Check {
    let patch = "--- a\n+++ b\n@@ -1 +1,2 @@\n-removed\n+new\n+sensitive-marker\n";
    let inputs = [
        ("Read", json!({"file_path":"src/lib.rs"})),
        ("Glob", json!({"pattern":"*.rs"})),
        ("Grep", json!({"query":"abc"})),
        ("Patch", json!({"path":"x","diff":patch})),
        (
            "Bash",
            json!({"command":"echo sensitive-marker","cwd":"work"}),
        ),
        ("mcp__server__list", json!({})),
        ("unknown", json!({"command":"sensitive-marker"})),
    ];
    for version in [
        None,
        Some(ClaudeStreamV1),
        Some(CodexExecV1),
        Some(GeminiStreamV1),
    ] {
        let mut frames = vec![];
        for (id, (name, input)) in inputs.iter().enumerate() {
            let id = id.to_string();
            frames.push(match version{
                None=>json!({"sessionUpdate":"tool_call","title":name,"toolCallId":id,"rawInput":input}),
                Some(ClaudeStreamV1)=>json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":id,"name":name,"input":input}]}}),
                Some(GeminiStreamV1)=>json!({"type":"tool_use","tool_id":id,"tool_name":name,"parameters":input}),
                Some(CodexExecV1)=>json!({"type":"item.started","item":{"id":id,"type":"tool_call","name":name,"arguments":input}}),
            });
        }
        let output =
            json!({"exit_code":2,"duration_ms":7,"stdout":"sensitive-marker","stderr":"failed"});
        frames.push(match version{
            None=>json!({"sessionUpdate":"tool_call_update","toolCallId":"4","status":"failed","rawOutput":output}),
            Some(ClaudeStreamV1)=>json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"4","is_error":true}]},"tool_use_result":output}),
            Some(GeminiStreamV1)=>json!({"type":"tool_result","tool_id":"4","status":"error","exit_code":2,"duration_ms":7,"output":"sensitive-marker","stderr":"failed"}),
            Some(CodexExecV1)=>json!({"type":"item.completed","item":{"id":"4","type":"command_execution","status":"failed","result":output}}),
        });
        let h = replay(version, frames)?;
        for (i, expected) in ["read", "glob", "grep"].iter().enumerate() {
            assert!(matches!(&rich(&h,i)?.detail,Explore{op,..} if op==expected));
        }
        assert!(
            matches!(&rich(&h,3)?.detail,FileEdit{diff:Some(d),..} if (d.added,d.removed)==(2,1)&&d.excerpt=="[redacted]")
        );
        assert!(
            matches!(&rich(&h,5)?.detail,Mcp{server,tool,..} if server=="server" && tool=="list")
        );
        assert_eq!(h.events[6], Payload::ToolObserved("6".into()));
        let t = rich(&h, 7)?;
        assert_eq!(t.call, rich(&h, 4)?.call);
        assert_eq!(t.phase, ToolPhase::Failed);
        assert!(
            matches!(&t.detail,Bash{command,cwd:Some(dir),exit_code:Some(2),duration_ms:Some(7),stdout_tail:Some(out),stderr_tail:Some(err)} if command=="[redacted]" && dir=="work" && out=="[redacted]" && err=="failed")
        );
    }
    Ok(())
}

#[test]
fn native_item_shapes_and_unicode_limits() -> Check {
    let h = replay(
        Some(CodexExecV1),
        vec![
            json!({"type":"item.completed","item":{"id":"c","type":"command_execution","command":"pwd","exit_code":0,"aggregated_output":"验".repeat(900)}}),
            json!({"type":"item.completed","item":{"id":"f","type":"file_change","changes":[{"path":"x","kind":"update"},{"path":"y","kind":"add"}]}}),
            json!({"type":"item.completed","item":{"id":"m","type":"mcp_tool_call","server":"s","tool":"t","result":{"content":[{"type":"text","text":"result"}]}}}),
        ],
    )?;
    assert!(matches!(&rich(&h,0)?.detail,Bash{stdout_tail:Some(text),..} if text.len()==1023));
    assert!(matches!(&rich(&h, 1)?.detail, FileEdit { diff: None, .. }));
    assert_ne!(rich(&h, 1)?.call, rich(&h, 2)?.call);
    assert!(matches!(&rich(&h,3)?.detail,Mcp{output_summary:Some(s),..} if s=="result"));
    Ok(())
}

#[test]
fn secret_ids_thoughts_and_oversize_are_blocked() {
    for (v, frame) in [
        (
            Some(CodexExecV1),
            json!({"type":"item.completed","item":{"type":"reasoning","id":"x","text":"sensitive-marker"}}),
        ),
        (
            Some(ClaudeStreamV1),
            json!({"type":"assistant","message":{"content":[{"type":"thinking","thinking":"x".repeat(32769)}]}}),
        ),
        (
            Some(GeminiStreamV1),
            json!({"type":"tool_use","tool_id":"sensitive-marker","tool_name":"Read"}),
        ),
        (
            None,
            json!({"sessionUpdate":"tool_call","toolCallId":"bad\nkey","title":"Write"}),
        ),
    ] {
        assert!(replay(v, vec![frame]).is_err())
    }
}

#[test]
fn legacy_projection_keeps_write_barrier_and_rejects_replay() -> Check {
    use hex_core::{DecisionInput, SwitchoverState};
    let mut host = Host::default();
    let init = state("A", 0, &["p1", "p2"]);
    let mut lane = TurnRuntime::new(SwitchoverState::new(
        init.session_id(),
        init.bot_id(),
        init.turn_id(),
        init.epoch(),
        init.chain().clone(),
        Mode::Opaque,
    ));
    lane.control(&mut host, DecisionInput::Start)?;
    let spec = cli_spec("A", 0);
    let fence = spec.fence.clone();
    let mut session = lane.open(
        &mut host,
        &CliBackend(CodexExecV1),
        spec,
        attribution(&fence, "p1"),
    )?;
    session.feed(&mut lane.port(&mut host),b"{\"type\":\"item.started\",\"item\":{\"type\":\"command_execution\",\"id\":\"t\",\"command\":\"pwd\"}}\n")?;
    let done =
        json!({"type":"item.completed","item":{"type":"command_execution","id":"t","exit_code":0}});
    let multi = json!({"type":"item.completed","item":{"type":"file_change","id":"f","changes":[{"path":"a"},{"path":"b"}]}});
    let frames = vec![
        done,
        json!({"type":"item.started","item":{"type":"file_change","id":"f"}}),
        multi.clone(),
        json!({"type":"item.completed","item":{"type":"file_change","id":"f:1","changes":[{"path":"c"}]}}),
    ];
    let rich_events = replay(Some(CodexExecV1), frames.clone())?;
    lane.port(&mut host).emit(Event {
        fence: fence.clone(),
        seq: 99,
        origin: Origin::Replay,
        payload: rich_events.events[2].clone(),
    })?;
    for frame in frames {
        session.feed(&mut lane.port(&mut host), format!("{frame}\n").as_bytes())?;
    }
    let observations = |h: &Host| {
        h.events
            .iter()
            .filter_map(|e| {
                if let Payload::ToolObserved(id) = e {
                    Some(id.clone())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(observations(&host), ["t", "f", "f:1"]);
    assert_eq!(
        lane.execute_once(&mut host, &fence, action(1, "same")),
        Err(AgentError::Denied)
    );
    lane.control(
        &mut host,
        DecisionInput::ManualSwitch {
            target_slot_index: 1,
            expected_epoch: Some(epoch(0)),
            capsule_required_tokens: 10,
            target_input_budget: 100,
        },
    )?;
    session.cancel(&mut lane.port(&mut host))?;
    session.eof(&mut lane.port(&mut host))?;
    lane.control(
        &mut host,
        DecisionInput::CleanupConfirmed {
            partial_opaque_cleanup: false,
        },
    )?;
    lane.control(&mut host, DecisionInput::Activate)?;
    let spec = cli_spec("A", 1);
    let attr = attribution(&spec.fence, "p2");
    let mut next = lane.open(&mut host, &CliBackend(CodexExecV1), spec, attr)?;
    assert_ne!(next.dispatch().attempt, fence.attempt);
    next.feed(&mut lane.port(&mut host), format!("{multi}\n").as_bytes())?;
    assert_eq!(observations(&host), ["t", "f", "f:1", "f"]);
    assert_eq!(host.decisions + host.writes, 0);
    Ok(())
}

#[test]
fn native_diff_shapes_keep_real_change_counts() -> Check {
    let acp = replay(
        None,
        vec![json!({
            "sessionUpdate":"tool_call","toolCallId":"a","kind":"edit","status":"completed",
            "content":[{"type":"diff","path":"x","oldText":"keep\nold\ntail","newText":"keep\nnew\nmore\ntail"}]
        })],
    )?;
    let claude = replay(
        Some(ClaudeStreamV1),
        vec![
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"c","name":"Edit","input":{"file_path":"x"}}]}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"c"}]},"tool_use_result":{"structuredPatch":[{"lines":[" keep","-old","+new","+more"," tail"]}]}}),
        ],
    )?;
    for event in [rich(&acp, 0)?, rich(&claude, 1)?] {
        assert!(matches!(&event.detail,FileEdit{diff:Some(d),..} if (d.added,d.removed)==(2,1)));
    }
    Ok(())
}

#[test]
fn acp_keeps_each_patch_and_original_counts() -> Check {
    let h = replay(
        None,
        vec![json!({
          "sessionUpdate":"tool_call","toolCallId":"a","kind":"edit","status":"completed",
          "rawInput":{"file_path":"x"},
          "content":[
            {"type":"diff","path":"x","diff":"@@\n-a\n+b\n+c","oldText":"a","newText":"b"},
            {"type":"diff","path":"y","oldText":"d\ne","newText":"f"}
          ]
        })],
    )?;
    assert_eq!(h.events.len(), 2);
    assert_ne!(rich(&h, 0)?.call, rich(&h, 1)?.call);
    for (i, p, n) in [(0, "x", (2, 1)), (1, "y", (1, 2))] {
        assert!(
            matches!(&rich(&h,i)?.detail,FileEdit{path,diff:Some(d)} if path==p && (d.added,d.removed)==n)
        );
    }
    Ok(())
}

#[test]
fn acp_keeps_raw_patch_over_replacement() -> Check {
    let synthetic = json!({"type":"diff","path":"x","oldText":"a","newText":"b"});
    let h = replay(
        None,
        vec![
            json!({"sessionUpdate":"tool_call","toolCallId":"x","kind":"edit",
            "rawOutput":{"diff":"@@\n-a\n+b\n+c"},
            "content":[synthetic]}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"x","status":"completed",
            "content":[synthetic]}),
            json!({"sessionUpdate":"tool_call","toolCallId":"xy","kind":"edit",
            "rawInput":{"file_path":"x"},"rawOutput":{"diff":"@@\n-a\n+b\n+c"},
            "content":[synthetic,{"type":"diff","path":"y","oldText":"a","newText":"b"}]}),
        ],
    )?;
    for i in 0..3 {
        assert!(
            matches!(&rich(&h,i)?.detail,FileEdit{path,diff:Some(d)} if path=="x" && (d.added,d.removed)==(2,1))
        );
    }
    assert!(
        matches!(&rich(&h,3)?.detail,FileEdit{path,diff:Some(d)} if path=="y" && (d.added,d.removed)==(1,1))
    );
    Ok(())
}

#[test]
fn observed_native_tool_never_resolves_a_pending_write() -> Check {
    let mut h = Host {
        unknown: true,
        ..Default::default()
    };
    let (mut lane, f, _session) = start(&mut h, "A", &FakeAgentBackend::default())?;
    let native = replay(
        Some(CodexExecV1),
        vec![
            json!({"type":"item.completed","item":{"id":"x","type":"file_change","changes":[{"path":"x"}]}}),
        ],
    )?;
    let emit = |lane: &mut TurnRuntime, h: &mut Host, seq, origin| {
        lane.port(h).emit(Event {
            fence: f.clone(),
            seq,
            origin,
            payload: native.events[0].clone(),
        })
    };
    emit(&mut lane, &mut h, 1, Origin::Replay)?;
    assert!(h.events.is_empty());
    emit(&mut lane, &mut h, 1, Origin::Live)?;
    assert_eq!(h.events, [Payload::ToolObserved("x".into())]);
    assert_eq!(h.decisions + h.writes, 0);
    assert_eq!(
        lane.execute_once(&mut h, &f, action(1, "x")),
        Err(AgentError::UnknownWrite)
    );
    emit(&mut lane, &mut h, 2, Origin::Replay)?;
    emit(&mut lane, &mut h, 3, Origin::Live)?;
    assert!(lane.state().action_ledger().has_blocking_unknown_write());
    assert!(matches!(
        lane.state().action_ledger().state_of(&action(1, "x").key),
        Some(hex_core::ActionState::OutcomeUnknown(_))
    ));
    assert_eq!(lane.state().run_state(), &hex_core::RunState::Reconciling);
    assert_eq!(
        lane.execute_once(&mut h, &f, action(1, "x")),
        Err(AgentError::UnknownWrite)
    );
    assert_eq!((h.decisions, h.writes), (1, 1));
    Ok(())
}

#[test]
fn legacy_observations_stay_bounded_across_same_attempt_retry() -> Check {
    use hex_core::{DecisionInput, RunState};
    let mut h = Host::default();
    let driver = FakeAgentBackend::default();
    let (mut lane, f, _session) = start(&mut h, "A", &driver)?;
    let observe = |lane: &mut TurnRuntime, h: &mut Host, f: &TurnDispatch, seq, id: u64| {
        lane.port(h).emit(Event {
            fence: f.clone(),
            seq,
            origin: Origin::Live,
            payload: Payload::ToolObserved(id.to_string()),
        })
    };
    observe(&mut lane, &mut h, &f, 1, 0)?;
    lane.port(&mut h).emit(Event {
        fence: f.clone(),
        seq: 2,
        origin: Origin::Live,
        payload: Payload::Terminal(Stop::Failed(control_signal(
            Provider::Platform,
            0,
            "timeout",
            "",
            None,
        ))),
    })?;
    let RunState::Cooling(wake) = *lane.state().run_state() else {
        return Err("retry".into());
    };
    h.now = wake.as_u64();
    lane.control(&mut h, DecisionInput::Tick)?;
    let mut s = spec("A", 0);
    s.fence.request = request(99);
    let next = lane.open(&mut h, &driver, s, attribution(&f, "p1"))?;
    let current = next.dispatch();
    assert_eq!(current.attempt, f.attempt);
    for i in 0..64 {
        observe(&mut lane, &mut h, current, i + 1, i)?;
    }
    assert_eq!(
        observe(&mut lane, &mut h, current, 65, 64),
        Err(AgentError::TooLarge)
    );
    observe(&mut lane, &mut h, current, 66, 0)?;
    assert_eq!(
        h.events
            .iter()
            .filter(|p| matches!(p, Payload::ToolObserved(_)))
            .count(),
        64
    );
    Ok(())
}
