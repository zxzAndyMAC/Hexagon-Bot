use super::*;

fn settings(p: &mut Peer) -> Test<AppSettings> {
    let R::AppSettings { settings } = p.query(Q::GetAppSettings)? else {
        return Err("expected settings".into());
    };
    Ok(settings)
}

fn update(patch: AppSettingsPatch) -> C {
    C::UpdateAppSettings {
        patch,
        host_approval_receipt_id: None,
    }
}

#[test]
fn settings_survive_restart_and_reject_unsafe_changes_atomically() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    // D59 normalizes the daemon setting on creation, update and restart.
    let defaults = AppSettings {
        native_execution_mode: NativeExecutionMode::Tier2LocalLoginDirect,
        ..Default::default()
    };
    assert_eq!(settings(&mut p)?, defaults);
    let caps = SpendGuardrails {
        daily_warn_micro_usd: Some(1.into()),
        daily_hard_cap_micro_usd: Some(2.into()),
        monthly_hard_cap_micro_usd: Some(3.into()),
        max_tool_steps_per_turn: 1,
        group_loop_breaker_enabled: true,
    };
    let patch = AppSettingsPatch {
        default_autonomy_tier: Some(AutonomyTier::L0),
        apfs_external_cache_enabled: Some(true),
        update_check_cadence: Some(UpdateCheckCadence::Manual),
        low_battery_guard_enabled: Some(false),
        completion_sound_enabled: Some(false),
        default_auto_compact_threshold_pct: Some(50),
        send_shortcut_mode: Some(SendShortcutMode::CmdEnter),
        spend_guardrails: Some(caps),
        close_to_tray: Some(false),
        launch_at_login: Some(true),
        preferred_editor: Some(OptionalStringPatch::Set {
            value: "zed".into(),
        }),
        preferred_terminal: Some(OptionalStringPatch::Set {
            value: "iterm2".into(),
        }),
        ..Default::default()
    };
    let expected = AppSettings {
        default_autonomy_tier: AutonomyTier::L0,
        apfs_external_cache_enabled: true,
        update_check_cadence: UpdateCheckCadence::Manual,
        low_battery_guard_enabled: false,
        completion_sound_enabled: false,
        default_auto_compact_threshold_pct: 50,
        send_shortcut_mode: SendShortcutMode::CmdEnter,
        spend_guardrails: caps,
        close_to_tray: false,
        launch_at_login: true,
        preferred_editor: Some("zed".into()),
        preferred_terminal: Some("iterm2".into()),
        ..defaults
    };
    assert_eq!(
        p.cmd(update(patch))?,
        A::AppSettingsUpdated {
            settings: expected.clone()
        }
    );
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    assert_eq!(settings(&mut p)?, expected);
    for guard in [
        SpendGuardrails {
            daily_hard_cap_micro_usd: None,
            ..caps
        },
        SpendGuardrails {
            monthly_hard_cap_micro_usd: Some(4.into()),
            ..caps
        },
        SpendGuardrails {
            max_tool_steps_per_turn: 2,
            ..caps
        },
        SpendGuardrails {
            group_loop_breaker_enabled: false,
            ..caps
        },
    ] {
        assert_eq!(
            p.call(update(AppSettingsPatch {
                spend_guardrails: Some(guard),
                close_to_tray: Some(true),
                ..Default::default()
            }))?,
            Err(ErrorCode::Unauthorized)
        );
    }
    for bad in [
        AppSettingsPatch {
            preferred_editor: Some(OptionalStringPatch::Set {
                value: "/bin/sh".into(),
            }),
            ..Default::default()
        },
        AppSettingsPatch {
            preferred_terminal: Some(OptionalStringPatch::Set {
                value: "zed".into(),
            }),
            ..Default::default()
        },
        AppSettingsPatch {
            default_auto_compact_threshold_pct: Some(91),
            ..Default::default()
        },
        AppSettingsPatch {
            spend_guardrails: Some(SpendGuardrails {
                max_tool_steps_per_turn: 0,
                ..caps
            }),
            ..Default::default()
        },
        AppSettingsPatch {
            spend_guardrails: Some(SpendGuardrails {
                daily_warn_micro_usd: Some(3.into()),
                ..caps
            }),
            ..Default::default()
        },
    ] {
        assert_eq!(p.call(update(bad))?, Err(ErrorCode::ValidationFailed));
    }
    assert_eq!(settings(&mut p)?, expected);
    d.stop()
}

pub(super) fn digest(v: &impl serde::Serialize) -> Test<hex_core::ContentDigest> {
    Ok(hex_core::sha256(&serde_json::to_vec(v)?))
}
pub(super) fn attest(
    p: &mut Peer,
    kind: &str,
    target: &str,
    expected: String,
    resource: hex_core::ContentDigest,
    decision: hex_core::ContentDigest,
) -> Test<ApprovalReceiptId> {
    p.send(&serde_json::json!({"AttestHumanApproval":{
        "kind":kind,"target_id":target,"expected_rev_or_pin":expected,
        "resource_digest":resource.as_bytes(),"decision_digest":decision.as_bytes()
    }}))?;
    let v: serde_json::Value = p.read()?;
    Ok(v["ApprovalAttested"].as_str().ok_or("no receipt")?.into())
}

#[test]
fn instant_archive_and_permission_boundaries() -> Test {
    use SessionPermissionMode::*;
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let bot_id = p.bots()?.remove(0).bot_id;
    let A::SessionCreated { session } = p.cmd(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: WorkspaceScope::Unbound,
        title: None,
        is_instant: true,
    })?
    else {
        return Err("session".into());
    };
    assert!(session.is_instant);
    let id = session.session_id;
    let set = |mode, host_approval_receipt_id| C::SetSessionPermissionMode {
        session_id: id.clone(),
        mode,
        host_approval_receipt_id,
    };
    p.cmd(set(ReadOnlyPlan, None))?;
    p.cmd(set(ControlledApproval, None))?;
    assert_eq!(
        p.call(set(WorkspaceAuto, None))?,
        Err(ErrorCode::Unauthorized)
    );
    let R::SessionLoaded { snapshot } = p.query(Q::LoadSession {
        session_id: id.clone(),
        since_seq: None,
        limit: Some(0),
    })?
    else {
        return Err("summary".into());
    };
    let s = &snapshot.summary;
    let kind = "SetSessionPermissionMode";
    let proof = attest(
        &mut d.client()?,
        kind,
        id.as_str(),
        s.updated_at_ms.get().to_string(),
        digest(&(&id, &s.target, &s.workspace, s.permission_mode))?,
        digest(&(kind, &id, FullAutonomy))?,
    )?;
    let high = set(FullAutonomy, Some(proof));
    p.cmd(high.clone())?;
    assert_eq!(p.call(high)?, Err(ErrorCode::Unauthorized));
    p.cmd(set(WorkspaceAuto, None))?;
    p.cmd(set(WorkspaceAuto, None))?;
    let change = |archived| C::UpdateSessionMeta {
        session_id: id.clone(),
        title: Some("Archive".into()),
        pinned: Some(true),
        archived: Some(archived),
    };
    p.cmd(change(true))?;
    assert!(p.call(set(ReadOnlyPlan, None))?.is_err());
    for include_archived in [true, false] {
        let R::SessionList { sessions } = p.query(Q::ListSessions {
            search: Some("Archive".into()),
            limit: None,
            include_archived,
        })?
        else {
            return Err("list".into());
        };
        assert_eq!(sessions.len(), usize::from(include_archived));
        if include_archived {
            assert!(sessions[0].pinned && sessions[0].archived && sessions[0].is_instant);
        }
    }
    p.cmd(change(false))?;
    assert!(!p.load(&id)?.summary.archived);
    d.stop()
}

#[path = "p2_b/crud.rs"]
mod crud;

#[path = "p2_b/regressions.rs"]
mod regressions;

#[path = "p2_b/avatars.rs"]
mod avatars;

#[test]
fn settings_proof_binds_live_snapshot_and_exact_patch() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let kind = "UpdateAppSettings";
    let patch = AppSettingsPatch {
        default_autonomy_tier: Some(AutonomyTier::L3),
        require_hook_sha256_verification: Some(false),
        anti_poisoning_guard_enabled: Some(false),
        spend_guardrails: Some(SpendGuardrails {
            group_loop_breaker_enabled: false,
            max_tool_steps_per_turn: 200,
            ..Default::default()
        }),
        ..Default::default()
    };
    let sign = |p: &mut Peer| -> Test<C> {
        let resource = digest(&settings(p)?)?;
        let proof = attest(
            p,
            kind,
            "global_app_settings",
            resource.to_hex(),
            resource,
            digest(&(kind, &patch))?,
        )?;
        Ok(C::UpdateAppSettings {
            patch: patch.clone(),
            host_approval_receipt_id: Some(proof),
        })
    };
    assert_eq!(p.call(update(patch.clone()))?, Err(ErrorCode::Unauthorized));
    let stale = sign(&mut p)?;
    p.cmd(update(AppSettingsPatch {
        launch_at_login: Some(true),
        ..Default::default()
    }))?;
    assert_eq!(p.call(stale)?, Err(ErrorCode::Unauthorized));
    let command = sign(&mut d.client()?)?;
    p.cmd(command.clone())?;
    assert_eq!(p.call(command)?, Err(ErrorCode::Unauthorized));
    assert_eq!(settings(&mut p)?.default_autonomy_tier, AutonomyTier::L3);
    d.stop()
}

#[test]
fn seeded_tier_transitions_require_a_receipt_only_for_auto_escalation() -> Test {
    use SessionPermissionMode::*;
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let id = p.direct()?;
    let modes = [
        ReadOnlyPlan,
        ControlledApproval,
        WorkspaceAuto,
        FullAutonomy,
    ];
    let mut seed = 0x277b_5eedu32;
    let mut current = 1;
    for _ in 0..48 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let next = (seed >> 30) as usize;
        let mode = modes[next];
        let command = |host_approval_receipt_id| C::SetSessionPermissionMode {
            session_id: id.clone(),
            mode,
            host_approval_receipt_id,
        };
        let applied = p.call(command(None))?;
        if next > current && next >= 2 {
            assert_eq!(applied, Err(ErrorCode::Unauthorized));
            let s = p.load(&id)?.summary;
            let kind = "SetSessionPermissionMode";
            let proof = attest(
                &mut p,
                kind,
                id.as_str(),
                s.updated_at_ms.get().to_string(),
                digest(&(&id, &s.target, &s.workspace, s.permission_mode))?,
                digest(&(kind, &id, mode))?,
            )?;
            p.cmd(command(Some(proof)))?;
        } else {
            assert!(applied.is_ok());
        }
        assert_eq!(p.load(&id)?.summary.permission_mode, mode);
        current = next;
    }
    d.stop()
}

#[path = "p2_b/ledger.rs"]
pub(super) mod ledger;

#[test]
fn daily_spend_warning_follows_live_threshold_and_ledger_on_restart() -> Test {
    use ledger::{next, observe_provider, quota};
    let h = home()?;
    let path = h.path().join(".hexagon/v2/db/main.sqlite");
    let d = Daemon::launch(h.path(), false)?;
    let warn = |threshold| {
        update(AppSettingsPatch {
            spend_guardrails: Some(SpendGuardrails {
                daily_warn_micro_usd: threshold,
                ..Default::default()
            }),
            ..Default::default()
        })
    };
    d.client()?.cmd(warn(Some(10.into())))?;
    d.stop()?;
    // Seed only the stopped fixture's ledger. No price provider or credential is contacted.
    let db = rusqlite::Connection::open(&path)?;
    let day_ms: i64 = db.query_row("SELECT unixepoch('now','start of day')*1000", [], |r| {
        r.get(0)
    })?;
    db.execute(
        "INSERT INTO turn_spend VALUES
         ('expired',?1-1,'api',NULL,20), ('tomorrow',?1+86400000,'api',NULL,20),
         ('unknown',?1+3,'api',NULL,NULL), ('local',?1+4,'local',20,NULL)",
        [day_ms],
    )?;
    drop(db);
    let day = u64::try_from(day_ms)?;
    let empty = (Vec::<QuotaWindow>::new(), SafeU64::ZERO);
    let d = Daemon::launch(h.path(), false)?;
    assert_eq!(quota(&mut d.client()?, None)?, empty);
    d.stop()?;
    let db = rusqlite::Connection::open(&path)?;
    db.execute(
        "INSERT INTO turn_spend VALUES
         ('probe',?1,'api',100,4), ('image',?1+1,'api',6,NULL),
         ('another',?1+2,'api',1,NULL)",
        [day_ms],
    )?;
    drop(db);
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let mut stream = d.client()?;
    stream.sub(
        "budget",
        StreamTopic::QuotaWindows { backend_id: None },
        None,
    )?;
    let reserved = quota(&mut p, None)?;
    assert_eq!(reserved.0.len(), 1);
    let window = &reserved.0[0];
    assert_eq!(window.backend_id, None);
    assert_eq!(window.pool_ref, "local_spend_guard");
    assert_eq!(window.source, "local_turn_spend");
    assert_eq!(window.metric, "daily_spend_guardrail");
    assert_eq!(window.trust_tier, QuotaTrustTier::LocalLedger);
    assert_eq!(window.enforcement, QuotaEnforcement::SoftWarn);
    assert_eq!(window.window_id, "utc_day_reserved");
    assert_eq!(window.observed_at_ms.get(), day + 2);
    assert_eq!(reserved.1, window.observed_at_ms);
    assert_eq!(window.duration_s, Some(86400.into()));
    assert_eq!(window.reset_at_ms.map(|t| t.get()), Some(day + 86_400_000));
    assert_eq!(window.valid_until_ms, window.reset_at_ms);
    assert!(window.remaining_bps.is_none() && window.burn_rate_eta_s.is_none());
    assert_eq!(next(&mut stream, 1)?, reserved);
    assert_eq!(quota(&mut p, None)?, reserved);
    assert_eq!(quota(&mut p, Some(next_id().into()))?, empty);
    p.cmd(warn(Some(4.into())))?;
    let settled = quota(&mut p, None)?;
    assert_eq!(next(&mut stream, 2)?, settled);
    let mut actual = window.clone();
    actual.window_id = "utc_day_settled".into();
    actual.observed_at_ms = SafeU64::new(day)?;
    assert_eq!(settled, (vec![actual], SafeU64::new(day)?));
    p.cmd(warn(None))?;
    assert_eq!(next(&mut stream, 3)?, empty);
    p.cmd(warn(Some(10.into())))?;
    assert_eq!(next(&mut stream, 4)?, reserved);
    d.stop()?;

    let db = rusqlite::Connection::open(&path)?;
    db.execute("UPDATE turn_spend SET actual=0 WHERE request='image'", [])?;
    drop(db);
    let d = Daemon::launch(h.path(), false)?;
    assert_eq!(quota(&mut d.client()?, None)?, empty);
    d.client()?.cmd(warn(Some(5.into())))?;
    assert_eq!(quota(&mut d.client()?, None)?, reserved);
    d.stop()?;
    let db = rusqlite::Connection::open(&path)?;
    db.execute("UPDATE turn_spend SET actual=1 WHERE request='another'", [])?;
    drop(db);
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let provider = live::direct(&listener)?;
    let d = live::boot(h.path(), serde_json::json!([provider]))?;
    let mut p = d.client()?;
    let settled = quota(&mut p, None)?;
    assert_eq!(settled.0.len(), 1);
    assert_eq!(settled.0[0].window_id, "utc_day_settled");
    assert_eq!(settled.1.get(), day + 2);

    let backend = observe_provider(&h, &provider)?;
    let scoped = quota(&mut p, Some(backend.clone()))?;
    assert_eq!(scoped.0.len(), 2);
    assert!(
        scoped
            .0
            .iter()
            .all(|w| w.backend_id.as_ref() == Some(&backend))
    );
    let mut combined = scoped.0.clone();
    combined.extend(settled.0);
    assert_eq!(quota(&mut p, None)?, (combined, scoped.1.max(settled.1)));
    p.cmd(warn(None))?;
    assert_eq!(quota(&mut p, None)?, scoped);
    d.stop()
}

#[path = "p2_b/full_inbox.rs"]
mod full_inbox;
