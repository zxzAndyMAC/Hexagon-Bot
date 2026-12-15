use super::*;
use hex_daemon::{
    auth::{AppKey, AuthGate, Op},
    platform::Agent,
    transport::{NativeProfile, serve_native},
};

#[test]
fn claude_and_gemini_cannot_fall_back_to_another_launcher() -> Test {
    for agent in [Agent::Claude, Agent::Gemini] {
        let home = tempfile::tempdir()?;
        let bin = home.path().join(".local/bin");
        std::fs::create_dir_all(&bin)?;
        let path = bin.join(agent.binary());
        std::fs::copy("/usr/bin/true", &path)?;
        let id = uuid::Uuid::now_v7();
        let pin = hex_daemon::platform::inspect(
            agent,
            home.path(),
            std::ffi::OsStr::new(""),
            id.try_into()?,
            1,
            None,
        )?
        .selected()?
        .pin();
        let gate = AuthGate::new([9; 32]);
        let c = gate.challenge()?;
        let proof = AppKey::new([9; 32]).prove(c.bytes());
        let s = gate.accept(c, &proof)?;
        let permit = gate.issue(&s, id, Op::Run, Duration::from_secs(10))?;
        let profile = NativeProfile {
            id,
            agent,
            pin,
            approved_version: "1.0.0".into(),
            probe: std::sync::Arc::new(|| Err(hex_daemon::Error::Denied)),
        };
        assert!(matches!(
            serve_native(home.path(), [42; 32], &gate, &s, permit, profile),
            Err(hex_daemon::Error::Rpc(ErrorCode::Unsupported))
        ));
    }
    Ok(())
}

#[test]
fn rich_native_observations_are_never_execution_receipts() -> Test {
    let h = tempfile::tempdir()?;
    std::fs::write(h.path().join("observe-native"), [])?;
    let (d, route) = live::native(h.path(), Agent::Codex)?;
    let mut c = d.client()?;
    live::configure(&mut c, &[route])?;
    for (kind, item) in [
        (
            "explore",
            json!({"type":"web_search","id":"shared","query":"key"}),
        ),
        (
            "file_edit",
            json!({"type":"file_change","id":"shared","path":"src/main.rs"}),
        ),
        (
            "bash",
            json!({"type":"command_execution","id":"shared","command":"echo demo","result":{"exit_code":0,"stdout":"line x ".repeat(120)}}),
        ),
        (
            "mcp",
            json!({"type":"mcp_tool_call","id":"shared","server":"docs","tool":"read"}),
        ),
    ] {
        let id = c.direct()?;
        let mut stream = d.client()?;
        stream.sub("native", timeline(&id), None)?;
        let event = json!({"type":"item.completed","item":item});
        std::fs::write(h.path().join("native-events"), event.to_string())?;
        c.chat(&id, "inspect")?;
        let events = stream.turn("native", 1)?;
        let card = events
            .iter()
            .find_map(|e| {
                if let StreamDeltaEvent::ToolEvent { receipt, .. } = e {
                    Some(receipt)
                } else {
                    None
                }
            })
            .ok_or("no card")?;
        assert_eq!(serde_json::to_value(&card.payload)?["kind"], kind);
        assert!(card.digest.is_none() && card.status != ToolExecutionStatus::Committed);
        assert!(c.load(&id)?.entries.iter().any(|e|matches!(&e.kind,TimelineEntryKind::AssistantMessage{tool_receipts,..} if tool_receipts.contains(card))));
        if kind == "explore" {
            assert_eq!(card.tier, ToolExecutionTier::ReadChip);
        }
        if kind == "bash" {
            assert!(
                matches!(&card.payload,Some(ToolReceiptPayload::Bash{stdout_tail:Some(tail),..}) if tail.starts_with("blob:sha256:"))
            );
        }
        {
            assert_eq!(card.status, ToolExecutionStatus::OutcomeUnknown);
            assert!(matches!(
                events.last(),
                Some(StreamDeltaEvent::TurnFailed {
                    failure: SwitchoverFailureKind::UnknownSideEffectInFlight,
                    ..
                })
            ));
        }
    }
    d.stop()
}

#[test]
fn trusted_native_pool_subscription_is_exempt_from_usd_caps() -> Test {
    let h = tempfile::tempdir()?;
    std::fs::write(h.path().join("observe-native"), [])?;
    let (d, route) = live::native(h.path(), Agent::Codex)?;
    let pool = uuid::Uuid::parse_str(route["id"].as_str().ok_or("id")?)?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &[route])?;
    limits(
        &mut c,
        SpendGuardrails {
            daily_hard_cap_micro_usd: Some(1.into()),
            ..Default::default()
        },
    )?;
    let ledger = hex_daemon::telemetry_store::Telemetry::open(&h.path().join(".hexagon/v2/run"))?;
    let gate = AuthGate::new([3; 32]);
    let challenge = gate.challenge()?;
    let proof = AppKey::new([3; 32]).prove(challenge.bytes());
    let s = gate.accept(challenge, &proof)?;
    let token = gate.issue(&s, pool, Op::Write, Duration::from_secs(1))?;
    assert!(ledger.observe_subscription(
        &gate,
        &s,
        token,
        pool,
        hex_telemetry::quota::Source::AppServer,
        &json!({"primary":{"usedPercent":20}})
    )?);
    let mut stream = d.client()?;
    stream.sub("subscription", timeline(&id), None)?;
    c.chat(&id, "hello")?;
    assert!(matches!(
        stream.turn("subscription", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    let R::UsageReport { report } = c.query(Q::GetUsageReport {
        window: UsageWindow::OneHour,
        dimension: UsageAttributionDimension::BackendModel,
    })?
    else {
        return Err("report".into());
    };
    assert!(
        report
            .attribution
            .iter()
            .any(|r| matches!(r.billing, BillingMode::SubscriptionIncluded { .. }))
    );
    d.stop()
}
