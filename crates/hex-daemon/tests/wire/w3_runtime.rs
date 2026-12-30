use super::*;

#[test]
fn w3_runtime_quota_snapshot_starts_unknown() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let QueryResponse::QuotaWindows {
        backend_id,
        windows,
        ..
    } = p.query(QueryRequest::GetQuotaWindows { backend_id: None })?
    else {
        return Err("expected quota windows".into());
    };
    assert!(backend_id.is_none() && windows.is_empty());
    p.sub(
        "quota",
        StreamTopic::QuotaWindows { backend_id: None },
        None,
    )?;
    assert!(
        matches!(p.event("quota", 1)?, StreamPayload::QuotaWindowsChanged { windows, .. } if windows.is_empty())
    );
    d.stop()
}

#[test]
fn w3_runtime_auto_idle() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let QueryResponse::KeepAwake { state } = d.client()?.query(QueryRequest::GetKeepAwake)? else {
        return Err("expected keep awake".into());
    };
    assert_eq!(state.mode, KeepAwakeMode::AutoWhileActive);
    assert!(!state.active_assertion && state.active_task_count == 0);
    d.stop()
}

#[test]
fn w3_runtime_check_installed_channels() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let QueryResponse::BackendUpdateList { updates } = d
        .client()?
        .query(QueryRequest::CheckBackendUpdate { backend_id: None })?
    else {
        return Err("expected backend updates".into());
    };
    assert!(!updates.is_empty());
    assert!(
        updates.iter().all(|info| info.latest_version.is_none()
            && info.status != BackendUpdateStatus::UpdateAvailable)
    );
    d.stop()
}

use hex_daemon::{
    auth::{AppKey, AuthGate, Op},
    telemetry_store::Telemetry,
};
use hex_telemetry::quota::Source;
use serde_json::json;
use std::net::TcpListener;

#[test]
fn w3_runtime_independent_windows_and_expiry() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&l)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    live::configure(&mut c, &list)?;
    let root = h.path().join(".hexagon/v2/run");
    let pool = uuid::Uuid::parse_str(list[0]["id"].as_str().ok_or("pool")?)?;
    let gate = AuthGate::new([5; 32]);
    let ch = gate.challenge()?;
    let proof = AppKey::new([5; 32]).prove(ch.bytes());
    let s = gate.accept(ch, &proof)?;
    let permit = |op| gate.issue(&s, pool, op, Duration::from_secs(2));
    let reset = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        + 3;
    for sample in [
        json!({"rate_limits":{"five_hour":{"used_percentage":80,"resets_at":reset}}}),
        json!({"rate_limits":{"seven_day":{"used_percentage":25}}}),
    ] {
        assert!(Telemetry::open(&root)?.observe_subscription(
            &gate,
            &s,
            permit(Op::Write)?,
            pool,
            Source::StatusLine,
            &sample
        )?);
    }
    let t = Telemetry::open(&root)?;
    let remaining = || -> Test<u16> {
        Ok(t.subscription(&gate, &s, permit(Op::Read)?, pool)?
            .ok_or("quota")?
            .remaining_bps)
    };
    assert_eq!(remaining()?, 2000);
    let backend_id = Some(BackendId::new(pool.to_string()));
    c.sub(
        "limits",
        StreamTopic::QuotaWindows {
            backend_id: backend_id.clone(),
        },
        None,
    )?;
    let StreamPayload::QuotaWindowsChanged { windows, .. } = c.event("limits", 1)? else {
        return Err("snapshot".into());
    };
    assert_eq!(windows.len(), 2);
    assert!(
        windows
            .iter()
            .all(|w| w.burn_rate_eta_s.is_none() && w.trust_tier == QuotaTrustTier::Authoritative)
    );
    let StreamPayload::QuotaWindowsChanged { windows, .. } = c.event("limits", 2)? else {
        return Err("expiry".into());
    };
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].window_id, "seven_day");
    assert_eq!(windows[0].reset_at_ms, None);
    assert_eq!(remaining()?, 7500);
    drop(t);
    d.stop()?;
    let d = live::boot(h.path(), json!(list))?;
    let QueryResponse::QuotaWindows {
        windows: recovered, ..
    } = d
        .client()?
        .query(QueryRequest::GetQuotaWindows { backend_id })?
    else {
        return Err("restart".into());
    };
    assert_eq!(windows, recovered);
    d.stop()
}

fn power(p: &mut Peer) -> Test<KeepAwakeState> {
    let R::KeepAwake { state } = p.query(Q::GetKeepAwake)? else {
        return Err("power state".into());
    };
    Ok(state)
}

fn set_power(mode: KeepAwakeMode, ttl: Option<u32>) -> C {
    C::SetKeepAwakeMode {
        mode,
        ttl_ms: ttl.map(SafeU64::from_u32),
        reason: None,
    }
}

#[cfg(target_os = "macos")]
fn system_assertion(daemon: u32, expected: bool) -> Test {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let children = Command::new("/usr/bin/pgrep")
            .env_clear()
            .args(["-P", &daemon.to_string(), "-x", "caffeinate"])
            .output()?;
        let ids = String::from_utf8(children.stdout)?;
        if !expected && ids.is_empty() {
            return Ok(());
        }
        if expected && ids.lines().count() == 1 {
            let owner = format!("pid {}(caffeinate)", ids.trim());
            let out = Command::new("/usr/bin/pmset")
                .env_clear()
                .args(["-g", "assertions"])
                .output()?;
            let text = String::from_utf8(out.stdout)?;
            let mut lines = text.lines().filter(|l| l.contains(&owner));
            if lines.any(|l| l.contains("PreventUserIdleSystemSleep")) {
                assert!(
                    !text
                        .lines()
                        .any(|l| l.contains(&owner) && l.contains("DisplaySleep"))
                );
                return Ok(());
            }
        }
        if Instant::now() >= deadline {
            return Err("OS assertion state mismatch".into());
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn w3_runtime_power_tracks_each_turn_through_cancel_failure_and_normal_end() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&l)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let a = live::configure(&mut c, &list)?;
    let b = c.direct()?;
    let mut events = d.client()?;
    events.sub("power", StreamTopic::KeepAwake, None)?;
    let count = |p: &mut Peer, n, expected| -> Test {
        let StreamPayload::KeepAwakeChanged { state } = p.event("power", n)? else {
            return Err("power".into());
        };
        assert_eq!(state.active_task_count, expected);
        assert_eq!(state.active_assertion, expected > 0);
        Ok(())
    };
    count(&mut events, 1, 0)?;
    let id = c.chat(&a, "hold")?.remove(0);
    let first = live::accept(&l)?;
    count(&mut events, 2, 1)?;
    c.chat(&b, "concurrent")?;
    let mut second = live::accept(&l)?;
    count(&mut events, 3, 2)?;
    system_assertion(d.0.id(), true)?;
    c.cmd(C::CancelTurn {
        session_id: a.clone(),
        turn_id: id,
    })?;
    drop(first);
    count(&mut events, 4, 1)?;
    live::headers(&mut second)?;
    live::delta(&mut second, json!({"content":"answer"}))?;
    live::done(&mut second)?;
    count(&mut events, 5, 0)?;
    system_assertion(d.0.id(), false)?;
    c.chat(&a, "transport failure")?;
    let third = live::accept(&l)?;
    count(&mut events, 6, 1)?;
    drop(third);
    count(&mut events, 7, 0)?;
    system_assertion(d.0.id(), false)?;
    d.stop()
}

#[cfg(target_os = "macos")]
#[test]
fn w3_runtime_power_preference_ttl_and_exit() -> Test {
    use KeepAwakeMode::*;
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    c.cmd(set_power(Off, None))?;
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    assert_eq!(power(&mut c)?.mode, Off);
    assert!(c.call(set_power(AlwaysOn, Some(0)))?.is_err());
    for mode in [Off, AutoWhileActive] {
        let A::KeepAwakeUpdated { state } = c.cmd(set_power(mode, Some(1000)))? else {
            return Err("timed mode".into());
        };
        assert_eq!(state.mode, mode);
        assert!(state.expires_at_ms.is_some() && !state.active_assertion);
    }
    let A::KeepAwakeUpdated { state } = c.cmd(set_power(AlwaysOn, Some(800)))? else {
        return Err("power".into());
    };
    assert!(state.active_assertion && state.expires_at_ms.is_some());
    system_assertion(d.0.id(), true)?;
    system_assertion(d.0.id(), false)?;
    assert_eq!(power(&mut c)?.mode, Off);
    c.cmd(set_power(AlwaysOn, None))?;
    system_assertion(d.0.id(), true)?;
    let child = Command::new("/usr/bin/pgrep")
        .env_clear()
        .args(["-P", &d.0.id().to_string(), "-x", "caffeinate"])
        .output()?
        .stdout;
    let child = String::from_utf8(child)?;
    d.stop()?;
    assert!(
        !Command::new("/bin/ps")
            .env_clear()
            .args(["-p", child.trim()])
            .stdout(Stdio::null())
            .status()?
            .success()
    );
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn w3_runtime_power_dies_with_daemon_after_forced_exit() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    d.client()?.cmd(set_power(KeepAwakeMode::AlwaysOn, None))?;
    system_assertion(d.0.id(), true)?;
    let out = Command::new("/usr/bin/pgrep")
        .env_clear()
        .args(["-P", &d.0.id().to_string(), "-x", "caffeinate"])
        .output()?;
    let child = String::from_utf8(out.stdout)?;
    assert!(child.trim().parse::<u32>()? > 1);
    drop(d);
    let deadline = Instant::now() + Duration::from_secs(2);
    while Command::new("/bin/ps")
        .env_clear()
        .args(["-p", child.trim()])
        .stdout(Stdio::null())
        .status()?
        .success()
    {
        if Instant::now() >= deadline {
            return Err("orphaned assertion".into());
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    Ok(())
}

fn authorized_update(c: &mut Peer, plan: &BackendUpdatePlan) -> Test<ApprovalReceiptId> {
    let resource = serde_json::to_vec(&(
        &plan.plan_id,
        &plan.backend_id,
        &plan.expected_pin,
        &plan.display_command,
    ))?;
    let decision = serde_json::to_vec(&(
        &plan.plan_id,
        &plan.backend_id,
        &plan.expected_pin,
        hex_core::sha256(plan.display_command.as_bytes()).to_hex(),
    ))?;
    c.send(&json!({"AttestHumanApproval":{
        "kind":"BackendUpdateConfirm",
        "target_id":plan.plan_id,
        "resource_digest":hex_core::sha256(&resource).as_bytes(),
        "expected_rev_or_pin":plan.expected_pin,
        "decision_digest":hex_core::sha256(&decision).as_bytes()
    }}))?;
    let result: serde_json::Value = c.read()?;
    Ok(result["ApprovalAttested"]
        .as_str()
        .ok_or("no host proof")?
        .into())
}

fn deny_subscription(c: &mut Peer, id: BackendUpdatePlanId) -> Test {
    c.sub("unknown", StreamTopic::BackendUpdate { plan_id: id }, None)?;
    assert!(
        matches!(c.read::<ServerFrame>()?,ServerFrame::Error{subscription_id:Some(id),error,..} if id.as_str()=="unknown" && error.code==ErrorCode::Unauthorized)
    );
    Ok(())
}

#[test]
fn w3_runtime_cross_connection_update_proof_progress_rollback_and_replay() -> Test {
    use BackendUpdateStage::*;
    use hex_daemon::{
        platform::{Agent, Protocol},
        transport::{HostServices, UpdateRelease},
    };
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    let h = home()?;
    let root = h.path().join(".hexagon/v2/run");
    fs::create_dir_all(root.parent().ok_or("root")?)?;
    let bin = h.path().join(".local/bin");
    fs::create_dir_all(&bin)?;
    let destination = bin.join("agy");
    let staged = h.path().join("candidate");
    fs::copy("/usr/bin/true", &destination)?;
    fs::copy("/usr/bin/false", &staged)?;
    let current = fs::read(&destination)?;
    let target = fs::read(&staged)?;
    let old_inode = destination.metadata()?.ino();
    let mut prior = None;
    for rollback in [true, false] {
        let expected = target.clone();
        let release = UpdateRelease::new(
            Agent::Agy,
            h.path(),
            ("1.0.1", *hex_core::sha256(&current).as_bytes()),
            &staged,
            ("1.1.0", *hex_core::sha256(&target).as_bytes()),
            move |path| {
                assert_eq!(fs::read(path)?, expected);
                Ok((
                    "1.1.0".into(),
                    if rollback {
                        Protocol::Cli
                    } else {
                        Protocol::Acp
                    },
                ))
            },
        )?;
        let mut d = wave::Host::start(&root, HostServices::default().with_update(release))?;
        let mut p = d.client()?;
        let R::BackendUpdateList { updates } =
            p.query(Q::CheckBackendUpdate { backend_id: None })?
        else {
            return Err("check".into());
        };
        let item = updates
            .iter()
            .find(|i| i.install_path_kind == BackendInstallPathKind::Managed)
            .ok_or("missing managed")?;
        assert_eq!(item.status, BackendUpdateStatus::UpdateAvailable);
        let A::BackendUpdatePrepared { plan } = p.cmd(C::PrepareBackendUpdate {
            backend_id: item.backend_id.clone(),
        })?
        else {
            return Err("plan".into());
        };
        assert!(plan.runnable);
        drop(p);
        let mut stream = d.client()?;
        deny_subscription(
            &mut stream,
            prior
                .take()
                .unwrap_or_else(|| uuid::Uuid::now_v7().to_string().into()),
        )?;
        let topic = StreamTopic::BackendUpdate {
            plan_id: plan.plan_id.clone(),
        };
        stream.sub("progress", topic.clone(), Some(SafeU64::ZERO))?;
        let confirm = |approval_receipt_id, expected_pin| C::ConfirmBackendUpdate {
            plan_id: plan.plan_id.clone(),
            expected_pin,
            approval_receipt_id,
        };
        let mut gate = d.client()?;
        assert_eq!(
            gate.call(confirm(
                uuid::Uuid::now_v7().to_string().into(),
                plan.expected_pin.clone()
            ))?,
            Err(ErrorCode::Unauthorized)
        );
        let mut forged = plan.clone();
        forged.display_command.push(' ');
        assert!(authorized_update(&mut d.client()?, &forged).is_err());
        let lost = authorized_update(&mut d.client()?, &plan)?;
        assert!(
            gate.call(confirm(lost.clone(), Sha256Hex::new("0".repeat(64))))?
                .is_err()
        );
        assert!(
            gate.call(confirm(lost, plan.expected_pin.clone()))?
                .is_err()
        );
        // Bytes alone cannot authorize replacing a different install at the same path.
        let displaced = h.path().join("displaced");
        let stale = authorized_update(&mut d.client()?, &plan)?;
        fs::rename(&destination, &displaced)?;
        fs::copy(&displaced, &destination)?;
        let replacement = destination.metadata()?.ino();
        assert_ne!(replacement, old_inode);
        assert!(authorized_update(&mut d.client()?, &plan).is_err());
        assert!(
            gate.call(confirm(stale.clone(), plan.expected_pin.clone()))?
                .is_err()
        );
        assert_eq!(destination.metadata()?.ino(), replacement);
        fs::rename(&displaced, &destination)?;
        assert!(
            gate.call(confirm(stale, plan.expected_pin.clone()))?
                .is_err()
        );
        let receipt = authorized_update(&mut d.client()?, &plan)?;
        let request = confirm(receipt, plan.expected_pin.clone());
        let result = gate.call(request.clone())?;
        if rollback {
            assert!(result.is_err());
            assert_eq!(destination.metadata()?.ino(), old_inode);
            assert_eq!(fs::read(&destination)?, current);
        } else {
            assert!(
                matches!(result,Ok(A::BackendUpdateConfirmed{plan_id,backend_id,..}) if plan_id==plan.plan_id && backend_id==plan.backend_id)
            );
            assert_eq!(fs::read(&destination)?, target);
        }
        assert!(gate.call(request)?.is_err());
        let R::BackendUpdateList { updates } = gate.query(Q::CheckBackendUpdate {
            backend_id: Some(plan.backend_id.clone()),
        })?
        else {
            return Err("post-update state".into());
        };
        assert_eq!(updates.len(), 1);
        assert_eq!(
            updates[0].status,
            if rollback {
                BackendUpdateStatus::UpdateAvailable
            } else {
                BackendUpdateStatus::UpToDate
            }
        );
        for (n, expected) in [
            Preflight,
            Draining,
            Verifying,
            Installing,
            Reprobing,
            if rollback { RolledBack } else { Completed },
        ]
        .into_iter()
        .enumerate()
        {
            let seq = n as u64 + 1;
            let StreamPayload::BackendUpdateProgress { event } = stream.event("progress", seq)?
            else {
                return Err("progress".into());
            };
            assert_eq!(event.plan_id, plan.plan_id);
            assert_eq!(event.backend_id, plan.backend_id);
            assert_eq!(event.stage, expected);
            assert_eq!(event.seq.get(), seq);
            assert_eq!(event.done, seq == 6);
            assert_eq!(event.error.is_some(), rollback && seq == 6);
        }
        let mut resumed = d.client()?;
        resumed.sub("resume", topic, Some(5.into()))?;
        assert!(
            matches!(resumed.event("resume",6)?,StreamPayload::BackendUpdateProgress{event} if event.done && event.seq.get()==6)
        );
        prior = Some(plan.plan_id);
        d.stop()?;
    }
    Ok(())
}

#[test]
fn w3_runtime_canonical_channels_cannot_execute_package_managers() -> Test {
    use BackendInstallPathKind::*;
    use std::{fs, os::unix::fs::symlink};
    let h = home()?;
    let bin = h.path().join(".local/bin");
    fs::create_dir_all(&bin)?;
    let cases = [
        ("agy", "Vendor.app/Contents/MacOS", AppBundleReadOnly),
        ("devin", "mise/installs", NixOrMiseReadOnly),
        ("opencode", "Cellar/engine", Homebrew),
        ("gemini", "node_modules/tool", Npm),
        ("claude", "unowned", Unknown),
    ];
    for (name, dir, _) in cases {
        let dir = h.path().join(dir);
        fs::create_dir_all(&dir)?;
        fs::copy("/usr/bin/true", dir.join(name))?;
        symlink(dir.join(name), bin.join(name))?;
    }
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let R::BackendList { backends } = p.query(Q::ListBackends { kind_filter: None })? else {
        return Err("backends".into());
    };
    let R::BackendUpdateList { updates } = p.query(Q::CheckBackendUpdate { backend_id: None })?
    else {
        return Err("updates".into());
    };
    for (name, _, kind) in cases {
        let b = backends
            .iter()
            .find(|b| b.display_name == name)
            .ok_or("no driver")?;
        let info = updates
            .iter()
            .find(|i| i.backend_id == b.backend_id)
            .ok_or("no update status")?;
        assert_eq!(info.install_path_kind, kind, "{name}");
        assert!(
            p.call(C::PrepareBackendUpdate {
                backend_id: b.backend_id.clone()
            })?
            .is_err()
        );
        assert!(bin.join(name).is_symlink());
    }
    d.stop()
}

#[test]
fn w3_runtime_legacy_migration_and_independent_forecasts() -> Test {
    use hex_telemetry::quota::QuotaTrustTier as Tier;
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&l)?, live::direct(&l)?];
    let root = h.path().join(".hexagon/v2/run");
    std::fs::create_dir_all(&root)?;
    std::fs::set_permissions(
        &root,
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
    )?;
    drop(Telemetry::open(&root)?);
    let pool = uuid::Uuid::parse_str(list[0]["id"].as_str().ok_or("pool")?)?;
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/telemetry.sqlite"))?;
    db.execute_batch("CREATE TABLE subscription_samples(pool BLOB PRIMARY KEY, observed INTEGER NOT NULL, remaining INTEGER NOT NULL, reset INTEGER, hard_skip INTEGER NOT NULL)")?;
    db.execute(
        "INSERT INTO subscription_samples VALUES(?,?,1250,NULL,0)",
        rusqlite::params![pool, at],
    )?;
    drop(db);
    let d = live::boot(h.path(), json!(list))?;
    let mut p = d.client()?;
    live::configure(&mut p, &list)?;
    let ledger = Telemetry::open(&root)?;
    let read = |p: &mut Peer, id: BackendId| -> Test<Vec<QuotaWindow>> {
        let R::QuotaWindows { windows, .. } = p.query(Q::GetQuotaWindows {
            backend_id: Some(id),
        })?
        else {
            return Err("windows".into());
        };
        Ok(windows)
    };
    let id = BackendId::new(pool.to_string());
    let legacy = read(&mut p, id.clone())?;
    assert_eq!(legacy.len(), 1);
    assert_eq!(legacy[0].window_id, "legacy");
    assert!(legacy[0].duration_s.is_none() && legacy[0].reset_at_ms.is_none());
    let gate = AuthGate::new([5; 32]);
    let ch = gate.challenge()?;
    let proof = AppKey::new([5; 32]).prove(ch.bytes());
    let session = gate.accept(ch, &proof)?;
    let observe = |tier, used| -> Test {
        let token = gate.issue(&session, pool, Op::Write, Duration::from_secs(1))?;
        assert!(ledger.observe_tiered_subscription(&gate,&session,token,pool,(Source::AppServer,tier),
            &json!({"primary":{"usedPercent":used,"windowDurationMins":300},"secondary":{"usedPercent":15,"windowDurationMins":10080}}))?);
        Ok(())
    };
    observe(Tier::Authoritative, 10)?;
    std::thread::sleep(Duration::from_millis(5));
    observe(Tier::Authoritative, 30)?;
    observe(Tier::Estimated, 100)?;
    observe(Tier::LocalLedger, 100)?;
    let windows = read(&mut p, id)?;
    assert_eq!(windows.len(), 6);
    let primary = windows
        .iter()
        .find(|w| w.trust_tier == QuotaTrustTier::Authoritative && w.window_id == "five_hour")
        .ok_or("primary")?;
    assert_eq!(primary.remaining_bps, Some(7000));
    assert!(primary.burn_rate_eta_s.is_some());
    assert!(
        windows
            .iter()
            .filter(|w| *w != primary)
            .all(|w| w.burn_rate_eta_s.is_none())
    );
    assert!(
        windows
            .iter()
            .all(|w| w.enforcement != QuotaEnforcement::HardStop)
    );
    assert!(read(&mut p, BackendId::new(list[1]["id"].as_str().ok_or("id")?))?.is_empty());
    let mut card = d.client()?;
    card.sub("card", StreamTopic::UsageMicroCard, None)?;
    assert!(
        matches!(card.event("card",1)?,StreamPayload::UsageMicroCard{tick} if tick.primary_remaining_percent==Some(70.0))
    );
    d.stop()
}

use proptest::prelude::*;
proptest! {
    #![proptest_config(ProptestConfig{cases:24,rng_seed:proptest::test_runner::RngSeed::Fixed(0x0023_303b),..Default::default()})]
    #[test]
    fn w3_runtime_lower_trust_never_replaces_or_exhausts_the_authoritative_pool(
        used in 0u8..=100, same in any::<bool>(), write in any::<bool>(), estimate_first in any::<bool>()
    ){
        use hex_telemetry::quota::QuotaTrustTier as Tier;
        let h=tempfile::tempdir()?;
        let _store=hex_daemon::store::Store::open(h.path())?;
        let ledger=Telemetry::open(h.path())?;
        let gate=AuthGate::new([7;32]);
        let ch=gate.challenge()?;
        let proof=AppKey::new([7;32]).prove(ch.bytes());
        let session=gate.accept(ch,&proof)?;
        let pool=uuid::Uuid::now_v7();
        let permit=|id,op|gate.issue(&session,id,op,Duration::from_secs(1));
        let mut tiers=[Tier::Authoritative,Tier::Estimated];
        if estimate_first{tiers.reverse();}
        for tier in tiers{
            let auth=tier==Tier::Authoritative;
            let token=permit(if auth||same {pool}else{uuid::Uuid::now_v7()},if auth||write{Op::Write}else{Op::Read})?;
            let observed=ledger.observe_tiered_subscription(&gate,&session,token,pool,(Source::StatusLine,tier),
                &json!({"rate_limits":{"five_hour":{"used_percentage":if auth{used}else{100},"hard_stop":true}}}));
            prop_assert_eq!(observed.is_ok(),auth||same&&write);
        }
        let view=ledger.subscription(&gate,&session,permit(pool,Op::Read)?,pool)?.ok_or_else(||TestCaseError::fail("missing"))?;
        prop_assert!(!view.hard_skip);
        prop_assert_eq!(view.remaining_bps,(100-u16::from(used))*100);
    }
}

#[test]
fn w3_runtime_native_exit_releases_only_its_own_lease_on_open_connection() -> Test {
    use hex_daemon::{
        ids::BackendId as NativeId,
        platform::{Agent, Mode},
        transport::{Client, Reply, Request},
    };
    let h = home()?;
    repo(h.path())?;
    let main = h.path().join("repo");
    let bin = h.path().join(".local/bin");
    std::fs::create_dir_all(&bin)?;
    let mut compiler = Command::new("rustc")
        .args(["--edition=2024", "-Cstrip=symbols", "-Copt-level=s", "-o"])
        .arg(bin.join("opencode"))
        .arg("-")
        .stdin(Stdio::piped())
        .spawn()?;
    compiler.stdin.take().ok_or("rustc stdin")?.write_all(
        br##"
        fn main() {
            let mut s=String::new();
            std::io::stdin().read_line(&mut s).unwrap();
            println!("{{\"id\":1,\"result\":{{\"protocolVersion\":1}}}}");
            if std::env::current_exe().unwrap().ends_with("agy") {
                std::io::stdin().read_line(&mut s).unwrap();
                return;
            }
            for _ in 0..600 {
                if std::path::Path::new("finish").exists() { return; }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    "##,
    )?;
    assert!(compiler.wait()?.success());
    std::fs::copy(bin.join("opencode"), bin.join("agy"))?;
    let d = Daemon::in_directory(h.path(), &main, false, false, None)?;
    let mut host = d.client()?;
    host.bind(&main)?;
    let mut c = Client::connect(&d.1, &AppKey::new([42; 32]))?;
    let mut start = |agent| -> Test<_> {
        let backend = NativeId::fresh();
        let Reply::Started(f) = c.request(&Request::Workspace {
            backends: vec![backend],
        })?
        else {
            return Err("workspace".into());
        };
        let Reply::Candidates(_, pins) = c.request(&Request::Inspect(agent, backend, false))?
        else {
            return Err("inspect".into());
        };
        assert!(matches!(
            c.request(&Request::Bind(backend, pins[0]))?,
            Reply::Ok
        ));
        assert!(
            matches!(c.request(&Request::Start(f, Mode::LocalUser))?, Reply::Ok),
            "{} start failed",
            agent.binary()
        );
        Ok(f)
    };
    let other = start(Agent::Agy)?;
    let short = start(Agent::OpenCode)?;
    assert_eq!(power(&mut host)?.active_task_count, 2);
    std::fs::write(main.join("finish"), b"")?;
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        let state = power(&mut host)?;
        if state.active_task_count == 1 {
            assert!(state.active_assertion);
            break;
        }
        assert!(
            Instant::now() < until,
            "native lease count {}",
            state.active_task_count
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(matches!(
        c.request(&Request::Running(short))?,
        Reply::Rejected
    ));
    assert!(matches!(c.request(&Request::Running(other))?, Reply::Ok));
    assert!(matches!(
        c.request(&Request::Cancel(other))?,
        Reply::Stopped(_)
    ));
    assert_eq!(power(&mut host)?.active_task_count, 0);
    d.stop()
}

#[test]
fn w3_runtime_same_quota_needs_a_new_collection_to_renew() -> Test {
    use hex_telemetry::quota::QuotaTrustTier as Tier;
    let h = home()?;
    let root = h.path().join(".hexagon/v2/run");
    std::fs::create_dir_all(&root)?;
    std::fs::set_permissions(
        &root,
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
    )?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&listener)?];
    let pool = uuid::Uuid::parse_str(list[0]["id"].as_str().ok_or("pool")?)?;
    let gate = AuthGate::new([9; 32]);
    let ch = gate.challenge()?;
    let proof = AppKey::new([9; 32]).prove(ch.bytes());
    let session = gate.accept(ch, &proof)?;
    let token = || gate.issue(&session, pool, Op::Write, Duration::from_secs(2));
    let raw = json!({"primary":{"usedPercent":20,"windowDurationMins":300}});
    let src = (Source::AppServer, Tier::Authoritative);
    let submit = |ledger: &Telemetry| {
        ledger.observe_tiered_subscription(&gate, &session, token()?, pool, src, &raw)
    };
    assert!(submit(&Telemetry::open(&root)?)?);
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/telemetry.sqlite"))?;
    db.execute(
        "UPDATE subscription_windows SET observed=observed-61000",
        [],
    )?;
    drop(db);
    let d = live::boot(h.path(), json!(list))?;
    let mut p = d.client()?;
    live::configure(&mut p, &list)?;
    let read = |p: &mut Peer| -> Test<Vec<QuotaWindow>> {
        let R::QuotaWindows { windows, .. } = p.query(Q::GetQuotaWindows {
            backend_id: Some(BackendId::new(pool.to_string())),
        })?
        else {
            return Err("quota".into());
        };
        Ok(windows)
    };
    let ledger = Telemetry::open(&root)?;
    let dispatch = || {
        let permit = gate.issue(&session, pool, Op::Read, Duration::from_secs(2))?;
        ledger.subscription(&gate, &session, permit, pool)
    };
    let stale = read(&mut p)?;
    assert_eq!(stale.len(), 1);
    assert_eq!(stale[0].window_id, "five_hour");
    assert_eq!(stale[0].source, "codex_app_server");
    assert_eq!(stale[0].trust_tier, QuotaTrustTier::Authoritative);
    assert_eq!(stale[0].remaining_bps, Some(8000));
    assert_ne!(stale[0].enforcement, QuotaEnforcement::HardStop);
    let observed = stale[0].observed_at_ms.get();
    assert_eq!(
        stale[0].valid_until_ms.map(SafeU64::get),
        Some(observed + 60_000)
    );
    assert!(dispatch()?.is_none());
    assert!(
        !submit(&ledger)?,
        "untimed replay extended an expired sample"
    );
    assert_eq!(read(&mut p)?, stale);
    assert!(dispatch()?.is_none());
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as u64;
    assert!(observed + 61_000 <= at);
    let collect_sample = |time, sample: &serde_json::Value| {
        ledger.observe_collected_subscription(
            &gate,
            &session,
            token()?,
            pool,
            (src.0, src.1, hex_core::TimestampMs::new(time)),
            sample,
        )
    };
    let exhausted = json!({"primary":{"usedPercent":100,"windowDurationMins":300}});
    assert!(collect_sample(at - 60_000, &exhausted)?);
    let historical = read(&mut p)?;
    assert_eq!(historical.len(), 1);
    assert_eq!(historical[0].remaining_bps, Some(0));
    assert_eq!(historical[0].observed_at_ms.get(), at - 60_000);
    assert_eq!(historical[0].valid_until_ms.map(SafeU64::get), Some(at));
    assert_ne!(historical[0].enforcement, QuotaEnforcement::HardStop);
    assert!(!collect_sample(at - 60_000, &exhausted)?);
    assert_eq!(read(&mut p)?, historical);
    assert!(dispatch()?.is_none());
    let collect = |time| collect_sample(time, &raw);
    assert!(collect(at + 60000).is_err());
    assert!(collect(at - 55000)?);
    let old = read(&mut p)?;
    assert_eq!(old[0].valid_until_ms.map(SafeU64::get), Some(at + 5000));
    assert!(
        collect(at)?,
        "new collection with unchanged usage must renew"
    );
    assert!(!collect(at)?);
    assert!(!collect(at - 1000)?);
    assert!(!submit(&ledger)?);
    let fresh = read(&mut p)?;
    assert_eq!(fresh.len(), 1);
    assert_eq!(fresh[0].source, "codex_app_server");
    assert_eq!(fresh[0].remaining_bps, Some(8000));
    assert_eq!(fresh[0].observed_at_ms.get(), at);
    assert_eq!(fresh[0].valid_until_ms.map(SafeU64::get), Some(at + 60000));
    assert!(fresh[0].burn_rate_eta_s.is_none());
    let current = dispatch()?.ok_or("fresh subscription missing")?;
    assert_eq!(current.observed_ms, at);
    assert_eq!(current.remaining_bps, 8000);
    assert!(!current.hard_skip);
    d.stop()
}

#[path = "w3_runtime/recovery.rs"]
mod recovery;

proptest! {
    #![proptest_config(ProptestConfig{cases:24,rng_seed:proptest::test_runner::RngSeed::Fixed(0x2290_3103),..Default::default()})]
    #[test]
    fn w3_runtime_collection_time_is_monotonic_per_source(
        ages in prop::collection::vec(0u64..=40_000,2..9), used in 0u8..=100
    ){
        use hex_telemetry::quota::QuotaTrustTier as Tier;
        let h=tempfile::tempdir()?;
        let ledger=Telemetry::open(h.path())?;
        let gate=AuthGate::new([8;32]);
        let ch=gate.challenge()?;
        let proof=AppKey::new([8;32]).prove(ch.bytes());
        let session=gate.accept(ch,&proof)?;
        let pool=uuid::Uuid::now_v7();
        let token=|op|gate.issue(&session,pool,op,Duration::from_secs(2));
        let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as u64;
        let mut newest=0;
        for age in ages {
            let time=now-age;
            let accepted=ledger.observe_collected_subscription(&gate,&session,token(Op::Write)?,pool,
               (Source::AppServer,Tier::Authoritative,hex_core::TimestampMs::new(time)),
               &json!({"primary":{"usedPercent":used,"windowDurationMins":300}}))?;
            prop_assert_eq!(accepted,time>newest);
            newest=newest.max(time);
        }
        let view=ledger.subscription(&gate,&session,token(Op::Read)?,pool)?.ok_or_else(||TestCaseError::fail("missing"))?;
        prop_assert_eq!(view.observed_ms,newest);
        prop_assert!(!view.hard_skip);
    }
}
