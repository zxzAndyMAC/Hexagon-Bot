//! D65 `SelectTurnModel` desktop pairing regression tests (`INV-D65-01`).
use super::*;

fn select_cmd(
    policy: MidTurnSwitchPolicy,
    effort: Option<&str>,
    expected_rev: u64,
) -> CommandRequest {
    CommandRequest::SelectTurnModel {
        session_id: SessionId::new("sess-d65"),
        bot_id: BotId::new("bot-d65"),
        backend_id: BackendId::new("agy"),
        model_id: "gemini-4-neon".into(),
        effort: effort.map(str::to_owned),
        expected_rev: SafeU64::new(expected_rev).unwrap_or(SafeU64::ZERO),
        policy,
    }
}

fn resolved(
    policy: MidTurnSwitchPolicy,
    effort: Option<&str>,
    rev: u64,
    backend_id: &str,
    model_id: &str,
) -> ResolvedModelSelection {
    ResolvedModelSelection {
        session_id: SessionId::new("sess-d65"),
        bot_id: BotId::new("bot-d65"),
        rev: SafeU64::new(rev).unwrap_or(SafeU64::ZERO),
        saved_backend_id: BackendId::new("codex"),
        saved_model_id: "gpt-5.4-codex".into(),
        saved_effort: Some("high".into()),
        next_turn_backend_id: BackendId::new(backend_id),
        next_turn_model_id: model_id.into(),
        next_turn_effort: effort.map(str::to_owned),
        active_backend_id: (policy == MidTurnSwitchPolicy::AbortAndHandoff)
            .then(|| BackendId::new(backend_id)),
        active_model_id: (policy == MidTurnSwitchPolicy::AbortAndHandoff)
            .then(|| model_id.to_owned()),
        active_effort: None,
        applied_policy: policy,
        resolved_at_ms: SafeU64::from_u32(1_700_000_001),
    }
}

fn handoff_capsule(backend_id: &str, model_id: &str, effort: Option<&str>) -> HandoffCapsule {
    HandoffCapsule {
        from_backend_id: BackendId::new("codex"),
        from_model_id: "gpt-5.4-codex".into(),
        to_backend_id: BackendId::new(backend_id),
        to_model_id: model_id.into(),
        to_effort: effort.map(str::to_owned),
        goal_summary: "Continue task".into(),
        modified_files: Vec::new(),
        verified_checks: Vec::new(),
        open_constraints: Vec::new(),
        synced_through_seq: SafeU64::from_u32(4),
        created_at_ms: SafeU64::from_u32(1_700_000_001),
    }
}

async fn roundtrip(cmd: CommandRequest, ack: CommandResponse) -> Test<Result<ServerFrame>> {
    let m = mock()?;
    let request_id = RequestId::from("d65-select");
    let frame = ClientFrame::Command {
        request_id: request_id.clone(),
        command: cmd,
    };
    let (res, server) = tokio::join!(Lane::Command.call(&m.peer, &frame), async {
        let mut io = m.accept(true).await?;
        let got = read(&mut io).await?;
        assert_eq!(got, frame);
        send(
            &mut io,
            &ServerFrame::CommandAck {
                request_id,
                result: ack,
            },
        )
        .await?;
        Test::Ok(())
    });
    server?;
    Ok(res)
}

#[tokio::test]
async fn select_turn_model_accepts_pinned_chain_rev_for_both_policies() -> Test {
    let rev = 1_700_000_000;
    for (policy, effort, handoff) in [
        (MidTurnSwitchPolicy::NextTurnOnly, Some("low"), None),
        (MidTurnSwitchPolicy::NextTurnOnly, None, None),
        (
            MidTurnSwitchPolicy::AbortAndHandoff,
            Some("low"),
            Some(Box::new(handoff_capsule(
                "agy",
                "gemini-4-neon",
                Some("low"),
            ))),
        ),
        (
            MidTurnSwitchPolicy::AbortAndHandoff,
            None,
            Some(Box::new(handoff_capsule("agy", "gemini-4-neon", None))),
        ),
    ] {
        let cmd = select_cmd(policy, effort, rev);
        let ack = CommandResponse::TurnModelSelected {
            resolution: Box::new(resolved(policy, effort, rev, "agy", "gemini-4-neon")),
            handoff,
        };
        assert!(pair::command(&cmd, &ack));
        let reply = roundtrip(cmd, ack.clone()).await?;
        assert!(matches!(
            reply,
            Ok(ServerFrame::CommandAck {
                result: CommandResponse::TurnModelSelected { .. },
                ..
            })
        ));
    }
    Ok(())
}

#[tokio::test]
async fn select_turn_model_rejects_rev_or_field_mismatch_fail_closed() -> Test {
    let rev = 1_700_000_000;
    let base_cmd = select_cmd(MidTurnSwitchPolicy::NextTurnOnly, Some("low"), rev);
    let cases = [
        (
            "rev_less",
            base_cmd.clone(),
            CommandResponse::TurnModelSelected {
                resolution: Box::new(resolved(
                    MidTurnSwitchPolicy::NextTurnOnly,
                    Some("low"),
                    rev - 1,
                    "agy",
                    "gemini-4-neon",
                )),
                handoff: None,
            },
        ),
        (
            "rev_greater",
            base_cmd.clone(),
            CommandResponse::TurnModelSelected {
                resolution: Box::new(resolved(
                    MidTurnSwitchPolicy::NextTurnOnly,
                    Some("low"),
                    rev + 1,
                    "agy",
                    "gemini-4-neon",
                )),
                handoff: None,
            },
        ),
        (
            "effort_mismatch",
            base_cmd.clone(),
            CommandResponse::TurnModelSelected {
                resolution: Box::new(resolved(
                    MidTurnSwitchPolicy::NextTurnOnly,
                    Some("high"),
                    rev,
                    "agy",
                    "gemini-4-neon",
                )),
                handoff: None,
            },
        ),
        (
            "effort_missing",
            base_cmd.clone(),
            CommandResponse::TurnModelSelected {
                resolution: Box::new(resolved(
                    MidTurnSwitchPolicy::NextTurnOnly,
                    None,
                    rev,
                    "agy",
                    "gemini-4-neon",
                )),
                handoff: None,
            },
        ),
        (
            "backend_mismatch",
            base_cmd.clone(),
            CommandResponse::TurnModelSelected {
                resolution: Box::new(resolved(
                    MidTurnSwitchPolicy::NextTurnOnly,
                    Some("low"),
                    rev,
                    "codex",
                    "gemini-4-neon",
                )),
                handoff: None,
            },
        ),
        (
            "model_mismatch",
            base_cmd.clone(),
            CommandResponse::TurnModelSelected {
                resolution: Box::new(resolved(
                    MidTurnSwitchPolicy::NextTurnOnly,
                    Some("low"),
                    rev,
                    "agy",
                    "gemini-4-carbon",
                )),
                handoff: None,
            },
        ),
        (
            "policy_mismatch",
            base_cmd,
            CommandResponse::TurnModelSelected {
                resolution: Box::new(resolved(
                    MidTurnSwitchPolicy::AbortAndHandoff,
                    Some("low"),
                    rev,
                    "agy",
                    "gemini-4-neon",
                )),
                handoff: None,
            },
        ),
        (
            "handoff_effort_mismatch",
            select_cmd(MidTurnSwitchPolicy::AbortAndHandoff, Some("low"), rev),
            CommandResponse::TurnModelSelected {
                resolution: Box::new(resolved(
                    MidTurnSwitchPolicy::AbortAndHandoff,
                    Some("low"),
                    rev,
                    "agy",
                    "gemini-4-neon",
                )),
                handoff: Some(Box::new(handoff_capsule(
                    "agy",
                    "gemini-4-neon",
                    Some("high"),
                ))),
            },
        ),
    ];

    for (label, cmd, ack) in cases {
        assert!(!pair::command(&cmd, &ack), "pair accepted {label}");
        let reply = roundtrip(cmd, ack).await?;
        assert_eq!(
            reply,
            Err(bridge::unconfirmed()),
            "bridge must fail-closed unconfirmed for {label}"
        );
    }
    Ok(())
}
