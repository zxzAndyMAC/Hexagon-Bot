//! Demo v3.8 Wave 1B (`item:692`) desktop bridge validation, pairing, timeline,
//! reply-budget, and stream topic tests for Room × ContextEpoch session rotation.

use super::*;
use hex_protocol::*;
use std::time::Duration;

fn v7_str(seed: u16) -> String {
    format!("01960000-0000-7000-8000-{seed:012x}")
}

fn sample_digest() -> EpochCapsuleDigest {
    EpochCapsuleDigest {
        goal: "Refactor file:src/auth.rs and verify api_key header parsing".into(),
        approved_plan_ref: "plan-v38".into(),
        architecture_decisions: vec!["Preserve session_id and append-only ledger".into()],
        touched_files: vec!["crates/hex-protocol/src/v38_session_rotation.rs".into()],
        verified_tests: vec!["cargo test -p hex-desktop --locked".into()],
        open_issues: vec!["Wire Wave 2 daemon runtime".into()],
        receipts: vec![EpochCapsuleReceipt {
            tool_name: "apply_patch".into(),
            summary: "Updated token= parser without changing public ABI".into(),
            affected_target: Some("crates/hex-desktop/src/rpc.rs".into()),
            digest: Some(Sha256Hex::new("a".repeat(64))),
        }],
    }
}

fn sample_summary(
    sid: &SessionId,
    context_epoch_id: &UuidV7,
    epoch_no: u32,
) -> BotContextEpochSummary {
    BotContextEpochSummary {
        context_epoch_id: context_epoch_id.clone(),
        session_id: sid.clone(),
        bot_id: BotId::new(v7_str(10)),
        epoch_no,
        rotation_id: Some(UuidV7::new(v7_str(20))),
        parent_context_epoch_id: Some(UuidV7::new(v7_str(21))),
        boundary_seq: SafeU64::from_u32(43),
        inherit_mode: EpochInheritMode::HandoffCapsule,
        capsule_id: Some(UuidV7::new(v7_str(30))),
        inject_memory: true,
        status: ContextEpochStatus::Active,
        title: Some("Phase 2: file:rpc.rs checks".into()),
        archived_in_ui: false,
        created_at_ms: SafeU64::from_u32(1_700_000_000),
        compaction_count: 0,
    }
}

fn sample_capsule(sid: &SessionId, capsule_id: &UuidV7, revision: u32) -> EpochCapsuleView {
    EpochCapsuleView {
        capsule_id: capsule_id.clone(),
        session_id: sid.clone(),
        bot_id: BotId::new(v7_str(10)),
        context_epoch_id: UuidV7::new(v7_str(40)),
        source_through_seq: SafeU64::from_u32(42),
        generation_source: CapsuleGenerationSource::SpeculativeReuse,
        focus_hint: Some("Keep file:bridge.rs timeout alignment".into()),
        digest: sample_digest(),
        capsule_sha256: Sha256Hex::new("b".repeat(64)),
        user_edited: true,
        revision: SafeU64::from_u32(revision),
        updated_at_ms: SafeU64::from_u32(1_700_000_100),
    }
}

#[test]
fn v38_context_epoch_divider_timeline_validation() {
    let sid = SessionId::new(v7_str(1));
    let valid_entry = TimelineEntry {
        seq: SafeU64::from_u32(43),
        session_id: sid.clone(),
        timestamp_ms: SafeU64::from_u32(1_700_000_000),
        kind: TimelineEntryKind::ContextEpochDivider {
            rotation_id: v7_str(2),
            scope: EpochRotationScope::SelectedBots {
                bot_ids: vec![BotId::new(v7_str(10)), BotId::new(v7_str(11))],
            },
            inherit_mode: EpochInheritMode::HandoffCapsule,
            epoch_no: 2,
            capsule_id: Some(v7_str(3)),
            tokens_before: Some(SafeU64::from_u32(172_000)),
            tokens_after: Some(SafeU64::from_u32(14_000)),
            measurement_source: "provider_usage".into(),
            trigger_source: EpochTriggerSource::ManualUi,
            undo_state: EpochUndoState::Available,
        },
    };
    assert!(rpc::timeline(&valid_entry));

    // Non-UUIDv7 rotation_id rejected.
    let mut bad_rotation = valid_entry.clone();
    if let TimelineEntryKind::ContextEpochDivider { rotation_id, .. } = &mut bad_rotation.kind {
        *rotation_id = "not-a-uuid-v7".into();
    }
    assert!(!rpc::timeline(&bad_rotation));

    // epoch_no == 0 rejected.
    let mut zero_epoch_no = valid_entry.clone();
    if let TimelineEntryKind::ContextEpochDivider { epoch_no, .. } = &mut zero_epoch_no.kind {
        *epoch_no = 0;
    }
    assert!(!rpc::timeline(&zero_epoch_no));

    // Non-UUIDv7 capsule_id rejected.
    let mut bad_capsule = valid_entry.clone();
    if let TimelineEntryKind::ContextEpochDivider { capsule_id, .. } = &mut bad_capsule.kind {
        *capsule_id = Some("bad-capsule".into());
    }
    assert!(!rpc::timeline(&bad_capsule));

    // Duplicate SelectedBots rejected.
    let mut dup_scope = valid_entry.clone();
    if let TimelineEntryKind::ContextEpochDivider { scope, .. } = &mut dup_scope.kind {
        *scope = EpochRotationScope::SelectedBots {
            bot_ids: vec![BotId::new(v7_str(10)), BotId::new(v7_str(10))],
        };
    }
    assert!(!rpc::timeline(&dup_scope));

    // Oversized divider entry (> 32_768 B) rejected.
    let mut oversized = valid_entry;
    if let TimelineEntryKind::ContextEpochDivider { scope, .. } = &mut oversized.kind {
        *scope = EpochRotationScope::SingleBot {
            bot_id: BotId::new("b".repeat(33_000)),
        };
    }
    assert!(!rpc::timeline(&oversized));
}

#[test]
fn v38_session_rotation_commands_validation_pairing_and_budgets() {
    let sid = SessionId::new(v7_str(100));
    let other_sid = SessionId::new(v7_str(101));
    let cmd_id = CommandId::new(v7_str(102));
    let rot_id = UuidV7::new(v7_str(103));
    let cap_id = UuidV7::new(v7_str(104));
    let ctx_epoch_id = UuidV7::new(v7_str(105));
    let req_id = RequestId::new("req-v38-cmd");

    // 1. RotateContextEpoch: allows normal code tokens, blocks secret prefixes, 30s execution budget.
    let rotate_cmd = CommandRequest::RotateContextEpoch {
        command_id: cmd_id.clone(),
        session_id: sid.clone(),
        scope: EpochRotationScope::WholeRoom,
        inherit_mode: EpochInheritMode::HandoffCapsule,
        focus_hint: Some("Check file:src/main.rs and api_key parsing".into()),
        trigger_source: EpochTriggerSource::SlashCommand,
        carry_over_prompt: Some("Continue with token= parser tests".into()),
    };
    let rotate_frame = ClientFrame::Command {
        request_id: req_id.clone(),
        command: rotate_cmd.clone(),
    };
    assert!(bridge::renderer_command(&rotate_cmd).is_ok());
    assert!(bridge::Lane::Command.validate(&rotate_frame).is_ok());
    assert!(bridge::execution(&rotate_frame));
    assert_eq!(bridge::reply_budget(&rotate_frame), Duration::from_secs(30));

    let rotate_ack = CommandResponse::ContextEpochRotated {
        rotation_id: rot_id.clone(),
        session_id: sid.clone(),
        divider_seq: SafeU64::from_u32(43),
        active_epochs: vec![sample_summary(&sid, &ctx_epoch_id, 2)],
        tokens_before: Some(SafeU64::from_u32(150_000)),
        tokens_after: Some(SafeU64::from_u32(12_000)),
    };
    assert!(pair::command(&rotate_cmd, &rotate_ack));

    // Reject secret prefix in focus_hint.
    let secret_rotate = CommandRequest::RotateContextEpoch {
        command_id: cmd_id.clone(),
        session_id: sid.clone(),
        scope: EpochRotationScope::WholeRoom,
        inherit_mode: EpochInheritMode::HandoffCapsule,
        focus_hint: Some("use sk-live-secret1234567890".into()),
        trigger_source: EpochTriggerSource::ManualUi,
        carry_over_prompt: None,
    };
    assert!(bridge::renderer_command(&secret_rotate).is_err());

    // Reject mismatched session_id in response.
    let bad_rotate_ack = CommandResponse::ContextEpochRotated {
        rotation_id: rot_id.clone(),
        session_id: other_sid.clone(),
        divider_seq: SafeU64::from_u32(43),
        active_epochs: vec![sample_summary(&other_sid, &ctx_epoch_id, 2)],
        tokens_before: None,
        tokens_after: None,
    };
    assert!(!pair::command(&rotate_cmd, &bad_rotate_ack));

    // 2. UndoEpochRotation: 15s reply budget (not 3s default), strict echo pairing.
    let undo_cmd = CommandRequest::UndoEpochRotation {
        command_id: cmd_id.clone(),
        session_id: sid.clone(),
        rotation_id: rot_id.clone(),
    };
    let undo_frame = ClientFrame::Command {
        request_id: req_id.clone(),
        command: undo_cmd.clone(),
    };
    assert!(bridge::renderer_command(&undo_cmd).is_ok());
    assert!(bridge::Lane::Command.validate(&undo_frame).is_ok());
    assert_eq!(bridge::reply_budget(&undo_frame), Duration::from_secs(15));

    let undo_ack = CommandResponse::ContextEpochReverted {
        session_id: sid.clone(),
        rotation_id: rot_id.clone(),
        restored_epochs: vec![sample_summary(&sid, &ctx_epoch_id, 1)],
        native_resume_status: "restored".into(),
    };
    assert!(pair::command(&undo_cmd, &undo_ack));

    let wrong_rot_ack = CommandResponse::ContextEpochReverted {
        session_id: sid.clone(),
        rotation_id: UuidV7::new(v7_str(199)),
        restored_epochs: vec![sample_summary(&sid, &ctx_epoch_id, 1)],
        native_resume_status: "restored".into(),
    };
    assert!(!pair::command(&undo_cmd, &wrong_rot_ack));

    // 3. UpdateEpochCapsule: strict revision increase + secret filtering.
    let update_cap = CommandRequest::UpdateEpochCapsule {
        session_id: sid.clone(),
        capsule_id: cap_id.clone(),
        expected_revision: SafeU64::from_u32(1),
        digest: sample_digest(),
    };
    let update_cap_frame = ClientFrame::Command {
        request_id: req_id.clone(),
        command: update_cap.clone(),
    };
    assert!(bridge::Lane::Command.validate(&update_cap_frame).is_ok());
    assert!(pair::command(
        &update_cap,
        &CommandResponse::EpochCapsuleUpdated {
            capsule: sample_capsule(&sid, &cap_id, 2),
        },
    ));
    // Stale/non-incremented revision must fail pairing.
    assert!(!pair::command(
        &update_cap,
        &CommandResponse::EpochCapsuleUpdated {
            capsule: sample_capsule(&sid, &cap_id, 1),
        },
    ));

    let mut bad_digest = sample_digest();
    bad_digest.open_issues.push("ghp_1234567890abcdef".into());
    let secret_cap = CommandRequest::UpdateEpochCapsule {
        session_id: sid.clone(),
        capsule_id: cap_id.clone(),
        expected_revision: SafeU64::from_u32(1),
        digest: bad_digest,
    };
    assert!(bridge::renderer_command(&secret_cap).is_err());

    // 4. SetEpochPolicy: global & room override, bounds enforced.
    let valid_policy = EpochRotationPolicy {
        compaction_limit: Some(3),
        threshold_pct: Some(75),
        turn_limit: Some(30),
        milestone_remind: true,
        action: EpochPolicyAction::Remind,
        default_inherit_mode: EpochInheritMode::HandoffCapsule,
    };
    let set_room_policy = CommandRequest::SetEpochPolicy {
        session_id: Some(sid.clone()),
        policy: valid_policy,
    };
    assert!(
        bridge::Lane::Command
            .validate(&ClientFrame::Command {
                request_id: req_id.clone(),
                command: set_room_policy.clone(),
            })
            .is_ok()
    );
    assert!(pair::command(
        &set_room_policy,
        &CommandResponse::EpochPolicyUpdated {
            session_id: Some(sid.clone()),
            policy: valid_policy,
        },
    ));
    assert!(!pair::command(
        &set_room_policy,
        &CommandResponse::EpochPolicyUpdated {
            session_id: None,
            policy: valid_policy,
        },
    ));

    let invalid_policy_cmd = CommandRequest::SetEpochPolicy {
        session_id: None,
        policy: EpochRotationPolicy {
            threshold_pct: Some(40),
            ..valid_policy
        },
    };
    assert!(bridge::renderer_command(&invalid_policy_cmd).is_err());

    let invalid_compaction_cmd = CommandRequest::SetEpochPolicy {
        session_id: None,
        policy: EpochRotationPolicy {
            compaction_limit: Some(0),
            ..valid_policy
        },
    };
    assert!(bridge::renderer_command(&invalid_compaction_cmd).is_err());

    // 5. ManageContextEpoch: rename (prose-safe, non-blank), archive, snooze.
    let manage_cmd = CommandRequest::ManageContextEpoch {
        session_id: sid.clone(),
        context_epoch_id: ctx_epoch_id.clone(),
        action: EpochManageAction::Rename {
            title: "Audit file:rpc.rs checks".into(),
        },
    };
    assert!(
        bridge::Lane::Command
            .validate(&ClientFrame::Command {
                request_id: req_id.clone(),
                command: manage_cmd.clone(),
            })
            .is_ok()
    );
    assert!(pair::command(
        &manage_cmd,
        &CommandResponse::ContextEpochManaged {
            session_id: sid.clone(),
            context_epoch: Some(sample_summary(&sid, &ctx_epoch_id, 2)),
        },
    ));
    // Mismatched context_epoch_id in response rejected.
    assert!(!pair::command(
        &manage_cmd,
        &CommandResponse::ContextEpochManaged {
            session_id: sid.clone(),
            context_epoch: Some(sample_summary(&sid, &UuidV7::new(v7_str(198)), 2)),
        },
    ));
    // Blank rename title rejected.
    let blank_rename = CommandRequest::ManageContextEpoch {
        session_id: sid,
        context_epoch_id: ctx_epoch_id,
        action: EpochManageAction::Rename {
            title: "   ".into(),
        },
    };
    assert!(bridge::renderer_command(&blank_rename).is_err());
}

#[test]
fn v38_session_rotation_queries_validation_and_pairing() {
    let sid = SessionId::new(v7_str(200));
    let other_sid = SessionId::new(v7_str(201));
    let cap_id = UuidV7::new(v7_str(202));
    let ctx_epoch_id = UuidV7::new(v7_str(203));
    let req_id = RequestId::new("req-v38-q");

    // 1. ListContextEpochs
    let list_q = QueryRequest::ListContextEpochs {
        session_id: sid.clone(),
        include_archived: true,
    };
    assert!(
        bridge::Lane::Query
            .validate(&ClientFrame::Query {
                request_id: req_id.clone(),
                query: list_q.clone(),
            })
            .is_ok()
    );
    let list_ok = QueryResponse::ContextEpochList {
        session_id: sid.clone(),
        room_boundary_seq: SafeU64::from_u32(43),
        epochs: vec![sample_summary(&sid, &ctx_epoch_id, 2)],
        member_usage: vec![BotContextUsageEntry {
            bot_id: BotId::new(v7_str(10)),
            context_epoch_id: Some(ctx_epoch_id.clone()),
            epoch_no: 2,
            used_tokens: SafeU64::from_u32(12_000),
            window_tokens: SafeU64::from_u32(200_000),
            used_pct: 6,
            turns_in_context_epoch: 2,
            measurement_source: "provider_usage".into(),
            compaction_count: 1,
        }],
    };
    assert!(pair::query(&list_q, &list_ok));
    // Reject used_pct > 100.
    let mut bad_pct = list_ok;
    if let QueryResponse::ContextEpochList { member_usage, .. } = &mut bad_pct {
        member_usage[0].used_pct = 101;
    }
    assert!(!pair::query(&list_q, &bad_pct));
    // Reject non-UUIDv7 query session_id.
    assert!(
        bridge::Lane::Query
            .validate(&ClientFrame::Query {
                request_id: req_id.clone(),
                query: QueryRequest::ListContextEpochs {
                    session_id: SessionId::new("not-v7"),
                    include_archived: false,
                },
            })
            .is_err()
    );

    // 2. GetEpochCapsule
    let cap_q = QueryRequest::GetEpochCapsule {
        session_id: sid.clone(),
        capsule_id: cap_id.clone(),
    };
    assert!(
        bridge::Lane::Query
            .validate(&ClientFrame::Query {
                request_id: req_id.clone(),
                query: cap_q.clone(),
            })
            .is_ok()
    );
    assert!(pair::query(
        &cap_q,
        &QueryResponse::EpochCapsuleDetail {
            capsule: sample_capsule(&sid, &cap_id, 1),
        },
    ));
    assert!(!pair::query(
        &cap_q,
        &QueryResponse::EpochCapsuleDetail {
            capsule: sample_capsule(&other_sid, &cap_id, 1),
        },
    ));

    // 3. GetEpochPolicy
    let global_q = QueryRequest::GetEpochPolicy { session_id: None };
    assert!(
        bridge::Lane::Query
            .validate(&ClientFrame::Query {
                request_id: req_id.clone(),
                query: global_q.clone(),
            })
            .is_ok()
    );
    let default_policy = EpochRotationPolicy::default();
    assert!(pair::query(
        &global_q,
        &QueryResponse::EpochPolicyDetail {
            effective: default_policy,
            room_override: None,
            global_default: default_policy,
        },
    ));
    // Global query must not carry a room_override.
    assert!(!pair::query(
        &global_q,
        &QueryResponse::EpochPolicyDetail {
            effective: default_policy,
            room_override: Some(default_policy),
            global_default: default_policy,
        },
    ));
    // Room query accepts room_override.
    let room_q = QueryRequest::GetEpochPolicy {
        session_id: Some(sid),
    };
    assert!(
        bridge::Lane::Query
            .validate(&ClientFrame::Query {
                request_id: req_id,
                query: room_q.clone(),
            })
            .is_ok()
    );
    assert!(pair::query(
        &room_q,
        &QueryResponse::EpochPolicyDetail {
            effective: default_policy,
            room_override: Some(default_policy),
            global_default: default_policy,
        },
    ));
}

#[test]
fn v38_session_rotation_stream_events_match_topic() {
    let sid = SessionId::new(v7_str(300));
    let other_sid = SessionId::new(v7_str(301));
    let rot_id = UuidV7::new(v7_str(302));
    let topic = StreamTopic::SessionTimeline {
        session_id: sid.clone(),
    };
    let seq = SafeU64::from_u32(77);
    let wrong_seq = SafeU64::from_u32(78);

    // 1. ContextEpochRotated
    let rotated = StreamPayload::SessionDelta {
        delta: StreamDeltaEvent::ContextEpochRotated {
            session_id: sid.clone(),
            rotation_id: rot_id.clone(),
            divider_seq: SafeU64::from_u32(43),
            seq,
        },
    };
    assert!(streams::matches_topic(&topic, &rotated, seq));
    assert!(!streams::matches_topic(&topic, &rotated, wrong_seq));
    assert!(!streams::matches_topic(
        &StreamTopic::SessionTimeline {
            session_id: other_sid.clone(),
        },
        &rotated,
        seq,
    ));
    let bad_rot = StreamPayload::SessionDelta {
        delta: StreamDeltaEvent::ContextEpochRotated {
            session_id: sid.clone(),
            rotation_id: UuidV7::new("not-v7"),
            divider_seq: SafeU64::from_u32(43),
            seq,
        },
    };
    assert!(!streams::matches_topic(&topic, &bad_rot, seq));

    // 2. ContextEpochReverted
    let reverted = StreamPayload::SessionDelta {
        delta: StreamDeltaEvent::ContextEpochReverted {
            session_id: sid.clone(),
            rotation_id: rot_id,
            seq,
        },
    };
    assert!(streams::matches_topic(&topic, &reverted, seq));
    assert!(!streams::matches_topic(&topic, &reverted, wrong_seq));

    // 3. EpochReminderSuggested
    let reminder = StreamPayload::SessionDelta {
        delta: StreamDeltaEvent::EpochReminderSuggested {
            session_id: sid.clone(),
            bot_ids: vec![BotId::new(v7_str(10))],
            used_pct: 74,
            reason: "Context reached 74% threshold".into(),
            seq,
        },
    };
    assert!(streams::matches_topic(&topic, &reminder, seq));
    assert!(!streams::matches_topic(&topic, &reminder, wrong_seq));
    let bad_reminder = StreamPayload::SessionDelta {
        delta: StreamDeltaEvent::EpochReminderSuggested {
            session_id: sid.clone(),
            bot_ids: vec![BotId::new(v7_str(10))],
            used_pct: 105,
            reason: "Overflow".into(),
            seq,
        },
    };
    assert!(!streams::matches_topic(&topic, &bad_reminder, seq));

    // 4. RotationConfirmSuggested
    let confirm = StreamPayload::SessionDelta {
        delta: StreamDeltaEvent::RotationConfirmSuggested {
            session_id: sid.clone(),
            proposal_id: v7_str(303),
            scope: EpochRotationScope::WholeRoom,
            inherit_mode: EpochInheritMode::HandoffCapsule,
            focus_hint: Some("Keep file:streams.rs checks".into()),
            carry_over_prompt: Some("Continue audit".into()),
            confidence_bps: 7_900,
            reason: "Whole-room rotation requires inline confirmation".into(),
            seq,
        },
    };
    assert!(streams::matches_topic(&topic, &confirm, seq));
    assert!(!streams::matches_topic(&topic, &confirm, wrong_seq));
    assert!(!streams::matches_topic(
        &StreamTopic::SessionTimeline {
            session_id: other_sid,
        },
        &confirm,
        seq,
    ));

    let bad_confidence = StreamPayload::SessionDelta {
        delta: StreamDeltaEvent::RotationConfirmSuggested {
            session_id: sid,
            proposal_id: v7_str(303),
            scope: EpochRotationScope::WholeRoom,
            inherit_mode: EpochInheritMode::CleanSlate,
            focus_hint: None,
            carry_over_prompt: None,
            confidence_bps: 10_001,
            reason: "Invalid confidence".into(),
            seq,
        },
    };
    assert!(!streams::matches_topic(&topic, &bad_confidence, seq));
}
