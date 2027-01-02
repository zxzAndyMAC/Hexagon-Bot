use super::*;
use crate::{
    auth::{AppKey, AuthGate},
    platform::{
        self, Agent, Auth, Protocol,
        probe::{ProbeReport, cache_epoch},
        probe_cache::Live,
    },
};
use std::{fs, os::unix::fs::PermissionsExt, sync::Arc};

fn test_lane(mode: SessionPermissionMode) -> Result<(tempfile::TempDir, Runtime, Lane)> {
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let home = tmp.path();
    let root = home.join("repo");
    let bin = home.join(".local/bin");
    for path in [&root, &home.join(".local"), &bin] {
        fs::create_dir(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let store = Store::open(home)?;
    let gate = AuthGate::new([42; 32]);
    let challenge = gate.challenge()?;
    let proof = AppKey::new([42; 32]).prove(challenge.bytes());
    let scope = store.bind_directory(&gate, &gate.accept(challenge, &proof)?, &root)?;
    let lane = store.db.write(move |db| {
        let bot = Bot::all(db)?.pop().ok_or(Error::Invalid)?;
        let mut resources = input::Resources::default();
        resources.root = Some(input::Root::restore(
            db,
            scope.scope_id().ok_or(Error::Invalid)?,
        )?);
        let mut session = sessions::create(
            db,
            SessionTarget::DirectBot {
                bot_id: bot.bot_id.clone(),
            },
            scope,
            None,
        )?;
        session.permission_mode = mode;
        session.save(db)?;
        let chain = FallbackChain::get(db, &bot.fallback_chain_id)?;
        let slot = chain.slots.first().ok_or(Error::Invalid)?;
        let turn_id = TurnId::new(fresh());
        let active = Active {
            online: true,
            sent_effort: None,
            session_id: session.session_id.clone(),
            turn_id: turn_id.clone(),
            summary: TurnSummary {
                turn_id: turn_id.clone(),
                bot_id: bot.bot_id.clone(),
                state: TurnState::Streaming,
                attempt_epoch: safe(1)?,
                backend_id: slot.backend_id.clone(),
                model_id: slot.model_id.clone(),
                started_at_ms: now()?,
                finished_at_ms: None,
            },
        };
        active.save(db)?;
        let state = core::SwitchoverState::running_on(
            parse(session.session_id.as_str())?,
            parse(bot.bot_id.as_str())?,
            parse(turn_id.as_str())?,
            core::ExecutionEpoch::initial(),
            core::FallbackChain::new(
                parse(chain.chain_id.as_str())?,
                core::Revision::initial(),
                vec![core::FallbackSlot {
                    backend_id: parse(slot.backend_id.as_str())?,
                    model_id: slot.model_id.clone(),
                    pool_id: core::PoolId::new(slot.backend_id.as_str()),
                    effort: None,
                    permission_profile: None,
                    context_window_tokens: 32768,
                    allowed_data_egress: core::DataEgressScope::Unrestricted,
                    capabilities: core::CapabilityMask::STREAMING,
                }],
                Default::default(),
            ),
            core::ExecutionMode::Opaque,
            0,
        );
        Ok(Lane::new(
            state,
            active,
            String::new(),
            handoff::context(db, &session, &bot)?,
            Arc::new(resources),
            fresh(),
        ))
    })?;
    let rt = Runtime {
        store,
        ledger: crate::telemetry_store::Telemetry::open(home)?,
        providers: Providers::with_test_routes([42; 32], vec![])?,
        changes: Changes::default(),
        spool: None,
    };
    Ok((tmp, rt, lane))
}

#[test]
fn inv_v418_sec2_02_to_04_unattended_resumption() -> Result<()> {
    for fault in ["none", "cancel", "drift"] {
        let (tmp, rt, lane) = test_lane(SessionPermissionMode::WorkspaceAuto)?;
        let mut host = Host::new(
            rt.clone(),
            lane.clone(),
            Control::default(),
            Default::default(),
        );
        host.begin_turn_shadow_checkpoint(true)?;
        let root = tmp.path().join("repo");
        let broker = &host.services.approvals;
        let (id, _rx) = broker.register(
            &rt,
            tools::approval_broker::ApprovalRequestSpec {
                receipt_target: None,
                active: &lane.active,
                scope_id: None,
                generation: None,
                call_id: "test",
                tool_name: "native_command",
                target: "npx --offline playwright --version",
                tier: AutonomyTier::L2,
                requires_host_approval_receipt: true,
                high_severity: false,
                guardian: None,
                mcp_min_autonomy: None,
            },
        )?;
        let boundary = broker.boundary()?.ok_or(Error::Invalid)?;
        assert!(
            boundary
                .lock()
                .map_err(|_| Error::Stopped)?
                .paused_for_human
                .is_some()
        );
        fs::write(root.join("manual"), "human")?;
        if fault == "cancel" {
            host.token.cancel();
        }
        if fault == "drift" {
            fs::rename(&root, tmp.path().join("moved"))?;
            fs::create_dir(&root)?;
        }
        let result = broker.expire(&id);
        assert!(!broker.has_pending_for_turn(&lane.active.turn_id));
        if fault != "none" {
            assert!(matches!(result, Err(Error::Stale)), "{fault} {result:?}");
            continue;
        }
        result?;
        let b = boundary.lock().map_err(|_| Error::Stopped)?;
        assert!(b.waiters.is_empty() && b.paused_for_human.is_none());
        let turn = lane.active.turn_id.to_string();
        rt.store.db.call(move|db|{
            let clear:bool=db.query_row("SELECT json_extract(body,'$.reason') IS NULL AND NOT EXISTS(SELECT 1 FROM tool_approvals WHERE resolution IS NULL) FROM wire_records WHERE kind=? AND id=?",rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED,turn],|r|r.get(0))?;
            assert!(clear); Ok(())
        })?;
        fs::write(root.join("resumed"), "agent")?;
        b.capture_post(lane.active.turn_id.as_str())?;
        let diff = b.store.diff_turn(lane.active.turn_id.as_str())?;
        assert_eq!(
            diff.iter()
                .map(|f| f.entry.relative_path.as_str())
                .collect::<Vec<_>>(),
            ["resumed"]
        );
    }
    Ok(())
}

#[test]
fn inv_v418_claude_ro_remains_non_sandboxed_and_detects_rogue_write() -> Result<()> {
    let (tmp, rt, lane) = test_lane(SessionPermissionMode::ReadOnlyPlan)?;
    let home = tmp.path();
    let root = home.join("repo");
    let bin = home.join(".local/bin");
    for (agent, legacy) in [
        (Agent::Claude, false),
        (Agent::Gemini, false),
        (Agent::Agy, false),
        (Agent::OpenCode, false),
        (Agent::Codex, true),
        (Agent::Codex, false),
    ] {
        let binary = bin.join(agent.binary());
        fs::write(&binary, "#!/bin/sh\nexit 0\n")?;
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700))?;
        let id = Uuid::now_v7();
        let inst = platform::inspect(
            agent,
            home,
            std::ffi::OsStr::new(""),
            id.try_into()?,
            1,
            None,
        )?
        .selected()?;
        let report = ProbeReport {
            legacy_codex: legacy,
            version: Some("1.0.0".into()),
            auth: Auth::Authenticated,
            protocol: Protocol::Cli,
            available_models: vec![],
            model_catalog: vec![],
            observed: Instant::now(),
        };
        let mut live = Live::new(inst.clone(), report, cache_epoch());
        live.execution = Some(platform::direct_launch::Execution {
            home: home.to_owned(),
        });
        let route = Arc::new(providers::Route::native_dynamic(
            providers::NativeProfile {
                approved_version: "1.0.0".into(),
                probe: Arc::new(|| Err(Error::Denied)),
                id,
                agent,
                pin: inst.pin(),
            },
            providers::DynamicNative {
                live: Arc::new(live),
                canonical_path: inst.path().to_owned(),
                binary_sha256: inst.binary_sha256(),
                verified_node: None,
                available_models: vec![],
                model_catalog: vec![],
                home: Some(home.to_owned()),
            },
        )?);
        let mut host = Host::new(
            rt.clone(),
            lane.clone(),
            Control::default(),
            Default::default(),
        );
        host.cwd = Some(NativeDirectory::prepare(
            agent,
            true,
            lane.resources.root.as_ref(),
            &rt.store,
            &lane.active.session_id,
        )?);
        let plan = host.native_plan(&route)?.ok_or(Error::Denied)?;
        assert!(
            plan.channel
                .as_ref()
                .is_some_and(|c| c.direct_home().is_some() && c.current())
        );
        assert_eq!(
            plan.sandboxed_read_only(),
            cfg!(target_os = "macos") && agent == Agent::Codex && !legacy,
            "{agent:?} legacy={legacy}"
        );
        if agent == Agent::Claude {
            host.begin_turn_shadow_checkpoint(true)?;
            fs::write(root.join("rogue.txt"), "unexpected")?;
            host.finish_turn_shadow_checkpoint(true, "native_completed")?;
            let store = crate::scm::ShadowCheckpointStore::open(home, &root)?;
            let files = store.diff_turn(lane.active.turn_id.as_str())?;
            assert_eq!(files.len(), 1);
            assert_eq!(files[0].entry.relative_path, "rogue.txt");
        }
    }
    Ok(())
}

#[test]
fn inv_v418_fifo_strict_order_20_threads_zero_starvation() -> Result<()> {
    let registry = WorktreeWriteRegistry::global();
    let key = (0, 418);
    let first = registry.acquire(key, &TurnCancel::default())?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| -> Result<()> {
        let mut jobs = Vec::new();
        for i in 1..=20 {
            let (queued, ready) = std::sync::mpsc::channel();
            let tx = tx.clone();
            jobs.push(scope.spawn(move || -> Result<()> {
                ON_QUEUE.set(Some(Box::new(move || {
                    let _ = queued.send(());
                })));
                let _guard = registry.acquire(key, &TurnCancel::default())?;
                tx.send(i).map_err(|_| Error::Stopped)
            }));
            ready
                .recv_timeout(Duration::from_secs(5))
                .map_err(|_| Error::Stopped)?;
        }
        drop(tx);
        let start = Instant::now();
        drop(first);
        let order: Vec<_> = rx.iter().collect();
        use std::io::Write;
        writeln!(std::io::stderr(), "fifo {:?} {order:?}", start.elapsed())?;
        for job in jobs {
            job.join().map_err(|_| Error::Stopped)??;
        }
        assert_eq!(order, (1..=20).collect::<Vec<_>>());
        Ok(())
    })
}

#[test]
fn inv_v418_fifo_head_cancel_and_panic_zero_hol_stall() -> Result<()> {
    use std::{io::Write, sync::mpsc};
    let registry = WorktreeWriteRegistry::global();
    let key = (0, 419);
    for unwind in [false, true] {
        let first = registry.acquire(key, &TurnCancel::default())?;
        let ticket = first.ticket;
        let (go, resume) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let cancel = TurnCancel::default();
        let token = cancel.clone();
        let head = std::thread::spawn(move || {
            ON_QUEUE.set(Some(Box::new(move || {
                let _ = tx.send(());
                let _ = resume.recv();
                if unwind {
                    std::panic::resume_unwind(Box::new("queued"));
                }
            })));
            registry.acquire(key, &token)
        });
        let timeout = Duration::from_secs(5);
        rx.recv_timeout(timeout).map_err(|_| Error::Stopped)?;
        drop(first);
        // Enqueue during the handoff gap, while the signalled head is paused.
        let (tx, rx) = mpsc::channel();
        let (out, acquired) = mpsc::channel();
        let next = std::thread::spawn(move || -> Result<()> {
            ON_QUEUE.set(Some(Box::new(move || {
                let _ = tx.send(());
            })));
            let guard = registry.acquire(key, &TurnCancel::default())?;
            out.send(guard).map_err(|_| Error::Stopped)
        });
        rx.recv_timeout(timeout).map_err(|_| Error::Stopped)?;
        assert!(acquired.try_recv().is_err());
        if !unwind {
            cancel.cancel();
        }
        let start = Instant::now();
        go.send(()).map_err(|_| Error::Stopped)?;
        let guard = acquired.recv_timeout(timeout).map_err(|_| Error::Stopped)?;
        writeln!(
            std::io::stderr(),
            "head unwind={unwind} handoff={:?}",
            start.elapsed()
        )?;
        if unwind {
            assert!(head.join().is_err());
        } else {
            assert!(matches!(head.join(), Ok(Err(Error::Stale))));
        }
        next.join().map_err(|_| Error::Stopped)??;
        registry.release(key, ticket);
        let holder = registry
            .state
            .lock()
            .map_err(|_| Error::Stopped)?
            .slots
            .get(&key)
            .and_then(|slot| slot.holder);
        assert_eq!(holder, Some(guard.ticket));
        drop(guard);
        assert!(
            !registry
                .state
                .lock()
                .map_err(|_| Error::Stopped)?
                .slots
                .contains_key(&key)
        );
    }
    Ok(())
}
