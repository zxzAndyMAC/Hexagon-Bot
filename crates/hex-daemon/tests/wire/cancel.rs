use super::*;
fn cancel(id: &DraftId) -> C {
    C::CancelComposerDraft {
        draft_id: id.clone(),
    }
}
fn ack(id: &DraftId) -> A {
    A::ComposerDraftCancelled {
        draft_id: id.clone(),
    }
}
fn confirm(d: AssemblyDraft) -> C {
    C::ConfirmComposeDraft {
        request: ConfirmDraftRequest {
            draft_id: d.draft_id.clone(),
            edited_draft: d,
            start_session: true,
        },
    }
}
fn cancelled(p: &mut Peer, id: &DraftId, n: u32) -> Test {
    let label = next_id();
    p.sub(&label, draft_topic(id), Some((n - 1).into()))?;
    assert!(
        matches!(p.event(&label,n.into())?,StreamPayload::ComposeDraft {
        event:ComposeDraftStreamEvent::DraftFailed{draft_id,seq,error}
    } if draft_id==*id && seq.get()==u64::from(n) && error.code==ErrorCode::UserCancelled)
    );
    p.unsub(&label)?;
    assert_draft_head(p, id, n)
}
#[test]
fn cancel_ready_draft_survives_restart_and_cannot_be_edited_or_confirmed() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let mut other = d.client()?;
    let mut ready = c.draft(ComposeDraftKind::Bot)?;
    let id = ready.draft_id.clone();
    assert_eq!(other.cmd(cancel(&id))?, ack(&id));
    assert_eq!(c.cmd(cancel(&id))?, ack(&id));
    cancelled(&mut c, &id, 3)?;
    ready.bots[0].display_name = "edited".into();
    assert_eq!(
        other.call(confirm(ready.clone()))?,
        Err(ErrorCode::Conflict)
    );
    drop(d);
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    assert_eq!(c.cmd(cancel(&id))?, ack(&id));
    cancelled(&mut c, &id, 3)?;
    assert_eq!(c.call(confirm(ready))?, Err(ErrorCode::Conflict));
    assert_eq!(c.call(cancel(&next_id().into()))?, Err(ErrorCode::NotFound));
    let saved = c.draft(ComposeDraftKind::Bot)?;
    c.cmd(confirm(saved.clone()))?;
    assert_eq!(c.call(cancel(&saved.draft_id))?, Err(ErrorCode::Conflict));
    assert_draft_head(&mut c, &saved.draft_id, 2)?;
    d.stop()
}

fn start(c: &mut Peer, label: &str) -> Test<DraftId> {
    let A::ComposeDraftStarted { draft_id } = c.cmd(compose_request(label))? else {
        return Err("start".into());
    };
    Ok(draft_id)
}
fn answer(id: &DraftId, stage: &str) -> serde_json::Value {
    serde_json::json!({"type":stage,"draft_id":id,"members":[{"name":"Writer","soul":"work"}],"rationale":"fixture"})
}
#[test]
fn cancel_blocked_and_queued_interrupts_host_before_next_job_even_mid_frame() -> Test {
    let h = home()?;
    let (d, mut host) = composer_daemon(h.path())?;
    let mut c = d.client()?;
    let mut other = d.client()?;
    let a = start(&mut c, "busy")?;
    assert_eq!(host.read::<serde_json::Value>()?["draft_id"], a.as_str());
    host.send(&answer(&a, "delta"))?;
    let mut p = d.client()?;
    p.sub("active", draft_topic(&a), None)?;
    p.event("active", 1)?;
    let b = start(&mut c, "queued")?;
    assert_eq!(other.cmd(cancel(&b))?, ack(&b));
    cancelled(&mut c, &b, 1)?;
    let late = serde_json::to_vec(&answer(&a, "ready"))?;
    let len = (late.len() as u32).to_be_bytes();
    host.0.write_all(&len[..1])?;
    let t = Instant::now();
    assert_eq!(other.cmd(cancel(&a))?, ack(&a));
    assert_eq!(c.cmd(cancel(&a))?, ack(&a));
    assert_eq!(
        host.read::<serde_json::Value>()?,
        serde_json::json!({"type":"cancel","draft_id":a})
    );
    assert!(
        matches!(p.event("active",2)?,StreamPayload::ComposeDraft{event:ComposeDraftStreamEvent::DraftFailed{error,..}} if error.code==ErrorCode::UserCancelled)
    );
    let next = start(&mut c, "next")?;
    assert_eq!(host.read::<serde_json::Value>()?["draft_id"], next.as_str());
    assert!(t.elapsed() < Duration::from_secs(2));
    host.0.write_all(&len[1..])?;
    host.0.write_all(&late)?;
    host.send(&answer(&next, "ready"))?;
    c.sub("next", draft_topic(&next), None)?;
    assert!(
        matches!(c.event("next",1)?,StreamPayload::ComposeDraft{event:ComposeDraftStreamEvent::DraftReady{draft_id,..}} if draft_id==next)
    );
    cancelled(&mut c, &a, 2)?;
    cancelled(&mut c, &b, 1)?;
    d.stop()?;
    assert_eq!(host.0.read(&mut [0])?, 0);
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    cancelled(&mut c, &a, 2)?;
    cancelled(&mut c, &b, 1)?;
    d.stop()
}

#[test]
fn saturated_host_cannot_block_writer_or_reuse_a_poisoned_stream() -> Test {
    let h = home()?;
    let (host, mut child) = UnixStream::pair()?;
    // Fill only the daemon-to-host direction before handing off the FD.
    // The host never drains it until after the failure and the next request.
    child.set_nonblocking(true)?;
    let mut filled = 0;
    loop {
        match child.write(&[0; 4096]) {
            Ok(0) => return Err("closed pair".into()),
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(e) => return Err(e.into()),
        }
    }
    assert!(filled > 0);
    child.set_nonblocking(false)?;
    let ready = serde_json::json!({"type":"ready","version":1,"offline_fallback":true});
    let (d, mut host) = composer_pair(h.path(), Some(ready), (host, child))?;
    let mut c = d.client()?;
    let mut other = d.client()?;
    let at = Instant::now();
    let id = start(&mut c, "blocked")?;
    c.sub("blocked", draft_topic(&id), None)?;
    other.query(Q::ListBoundWorkspaces)?;
    assert!(matches!(c.event("blocked",1)?,StreamPayload::ComposeDraft{
        event:ComposeDraftStreamEvent::DraftFailed{draft_id,error,..}
    } if draft_id==id && error.code==ErrorCode::BackendUnavailable));
    assert!(at.elapsed() < Duration::from_secs(2));
    let draft = other.draft(ComposeDraftKind::Bot)?;
    assert_eq!(draft.rationale, "Offline template · no model connected");
    let mut remaining = Vec::new();
    host.0.read_to_end(&mut remaining)?;
    assert!(remaining.len() <= filled + 65540);
    assert!(
        !remaining
            .windows(draft.draft_id.as_str().len())
            .any(|w| w == draft.draft_id.as_str().as_bytes())
    );
    assert_draft_head(&mut c, &id, 1)?;
    d.stop()
}

#[test]
fn opt_in_disconnect_or_framing_loss_fails_current_then_labels_offline() -> Test {
    let h = home()?;
    for disconnect in [false, true] {
        let (d, mut host) = composer_ready(
            h.path(),
            Some(serde_json::json!({"type":"ready","version":1,"offline_fallback":true})),
        )?;
        let mut c = d.client()?;
        let a = start(&mut c, "first")?;
        assert_eq!(host.read::<serde_json::Value>()?["draft_id"], a.as_str());
        if disconnect {
            host.0.shutdown(std::net::Shutdown::Both)?;
        } else {
            host.0.write_all(&65537_u32.to_be_bytes())?;
            assert_eq!(host.0.read(&mut [0])?, 0);
        }
        c.sub("lost", draft_topic(&a), None)?;
        assert!(
            matches!(c.event("lost",1)?,StreamPayload::ComposeDraft{event:ComposeDraftStreamEvent::DraftFailed{error,..}} if error.code==ErrorCode::BackendUnavailable)
        );
        c.draft(ComposeDraftKind::Bot)?;
        d.stop()?;
    }
    Ok(())
}

#[test]
fn missing_or_truncated_host_ready_is_bounded_and_offline() -> Test {
    let h = home()?;
    for bad in [false, true] {
        let (d, mut host) = composer_ready(h.path(), None)?;
        if bad {
            host.0.write_all(&[0, 0])?;
            host.0.shutdown(std::net::Shutdown::Write)?;
        }
        d.client()?
            .draft(ComposeDraftKind::Group)
            .map_err(|e| format!("offline {bad} {e}"))?;
        assert_eq!(
            host.0
                .read(&mut [0])
                .map_err(|e| format!("EOF {bad} {e}"))?,
            0
        );
        d.stop()?;
    }
    Ok(())
}

#[test]
fn unbind_cancels_scoped_proposals_and_stops_generator() -> Test {
    let h = home()?;
    let (d, mut host) = composer_daemon(h.path())?;
    let mut c = d.client()?;
    let scope = c.bind(&project(&h)?)?;
    let request = || {
        let mut cmd = compose_request("project");
        if let C::StartComposeDraft { request } = &mut cmd {
            request.workspace_scope_id = scope.scope_id().cloned();
        }
        cmd
    };
    let A::ComposeDraftStarted { draft_id: a } = c.cmd(request())? else {
        return Err("start".into());
    };
    let _: serde_json::Value = host.read()?;
    host.send(&answer(&a, "ready"))?;
    c.sub("a", draft_topic(&a), None)?;
    let StreamPayload::ComposeDraft {
        event: ComposeDraftStreamEvent::DraftReady { draft, .. },
    } = c.event("a", 1)?
    else {
        return Err("draft".into());
    };
    c.unsub("a")?;
    let A::ComposeDraftStarted { draft_id: b } = c.cmd(request())? else {
        return Err("start".into());
    };
    assert_eq!(host.read::<serde_json::Value>()?["draft_id"], b.as_str());
    let t = Instant::now();
    d.client()?.unbind(&scope)?;
    assert_eq!(
        host.read::<serde_json::Value>()?,
        serde_json::json!({"type":"cancel","draft_id":b})
    );
    assert!(t.elapsed() < Duration::from_secs(2));
    host.send(&serde_json::json!({"type":"cancelled","draft_id":b}))?;
    host.send(&answer(&b, "delta"))?;
    host.send(&answer(&b, "ready"))?;
    let next = start(&mut c, "unrelated")?;
    assert_eq!(host.read::<serde_json::Value>()?["draft_id"], next.as_str());
    host.send(&answer(&next, "ready"))?;
    c.sub("next", draft_topic(&next), None)?;
    assert!(
        matches!(c.event("next",1)?,StreamPayload::ComposeDraft{event:ComposeDraftStreamEvent::DraftReady{draft_id,..}} if draft_id==next)
    );
    c.unsub("next")?;
    cancelled(&mut c, &a, 2)?;
    cancelled(&mut c, &b, 1)?;
    assert_eq!(
        c.call(request())?,
        Err(ErrorCode::UnboundWorkspaceMemoryDenied)
    );
    c.bind(&project(&h)?)?;
    assert_eq!(c.call(confirm(draft))?, Err(ErrorCode::Conflict));
    d.stop()
}

#[test]
fn concurrent_confirm_and_cancel_have_a_single_durable_winner() -> Test {
    use proptest::{prelude::*, test_runner::*};
    let mut runner = TestRunner::new(Config {
        cases: 12,
        rng_seed: RngSeed::Fixed(0xca11ce1),
        ..Config::default()
    });
    let race = |delays: Vec<u8>| -> Test {
        let h = home()?;
        let d = Daemon::launch(h.path(), false)?;
        let mut c = d.client()?;
        let baseline = c.bots()?.len();
        let ready = c.draft(ComposeDraftKind::Bot)?;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(delays.len()));
        let mut workers = vec![];
        for (i, delay) in delays.into_iter().enumerate() {
            let cmd = if i == 0 {
                confirm(ready.clone())
            } else {
                cancel(&ready.draft_id)
            };
            let mut p = d.client()?;
            let go = barrier.clone();
            workers.push(std::thread::spawn(move || {
                go.wait();
                std::thread::sleep(Duration::from_micros(u64::from(delay)));
                p.call(cmd).map_err(|e| e.to_string())
            }));
        }
        let mut results = vec![];
        for worker in workers {
            results.push(worker.join().map_err(|_| "worker")??);
        }
        let confirmed = results.remove(0);
        let saved = confirmed.is_ok();
        if !saved && confirmed != Err(ErrorCode::Conflict) {
            return Err("confirm".into());
        }
        for result in results {
            if result
                != if saved {
                    Err(ErrorCode::Conflict)
                } else {
                    Ok(ack(&ready.draft_id))
                }
            {
                return Err("conflicting outcomes".into());
            }
        }
        drop(d);
        let d = Daemon::launch(h.path(), false)?;
        let mut c = d.client()?;
        if c.bots()?.len() != baseline + usize::from(saved)
            || c.call(confirm(ready.clone()))? != confirmed
        {
            return Err("durability".into());
        }
        assert_draft_head(&mut c, &ready.draft_id, if saved { 2 } else { 3 })?;
        d.stop()
    };
    runner.run(&prop::collection::vec(0..=255u8, 2..6), |delays| {
        race(delays).map_err(|e| TestCaseError::fail(e.to_string()))
    })?;
    Ok(())
}

#[test]
fn cancelled_host_ack_followed_by_late_output_does_not_poison_peer() -> Test {
    let h = home()?;
    let (d, mut host) = composer_daemon(h.path())?;
    let mut c = d.client()?;
    let a = start(&mut c, "cancel me")?;
    let _: serde_json::Value = host.read()?;
    c.cmd(cancel(&a))?;
    assert_eq!(host.read::<serde_json::Value>()?["type"], "cancel");
    host.send(&serde_json::json!({"type":"cancelled","draft_id":a}))?;
    let b = start(&mut c, "preserve me")?;
    assert_eq!(host.read::<serde_json::Value>()?["draft_id"], b.as_str());
    for stage in ["delta", "ready"] {
        host.send(&answer(&a, stage))?;
    }
    host.send(&answer(&b, "ready"))?;
    c.sub("b", draft_topic(&b), None)?;
    assert!(
        matches!(c.event("b",1)?,StreamPayload::ComposeDraft{event:ComposeDraftStreamEvent::DraftReady{draft_id,..}} if draft_id==b)
    );
    cancelled(&mut c, &a, 1)?;
    d.stop()
}

#[test]
fn long_lived_peer_idle_reconnect_and_socketpair_teardown_are_bounded() -> Test {
    fn fd_count(d: &Daemon) -> Test<usize> {
        let listing = Command::new("/usr/sbin/lsof")
            .env_clear()
            .args(["-nP", "-a", "-p", &d.0.id().to_string(), "-Ff"])
            .output()?;
        assert!(listing.status.success());
        let count = std::str::from_utf8(&listing.stdout)?
            .lines()
            .filter(|line| {
                line.strip_prefix('f')
                    .is_some_and(|fd| fd.parse::<usize>().is_ok())
            })
            .count();
        assert!(count > 3);
        Ok(count)
    }
    let h = home()?;
    for round in 0..3 {
        let (d, mut host) = composer_daemon(h.path())?;
        let mut p = d.client()?;
        let epoch = p.epoch()?;
        if round == 0 {
            let before = fd_count(&d)?;
            std::thread::sleep(Duration::from_millis(3100));
            assert_eq!(p.epoch()?, epoch);
            for _ in 0..48 {
                assert_eq!(d.client()?.epoch()?, epoch);
            }
            let after = fd_count(&d)?;
            // The accept loop retains the last finished peer until the next accept.
            assert!(after <= before + 4, "file descriptors {before} -> {after}");
        }
        let id = start(&mut p, "shutdown")?;
        assert_eq!(host.read::<serde_json::Value>()?["draft_id"], id.as_str());
        let t = Instant::now();
        if round == 1 {
            drop(d);
        } else {
            d.stop()?;
        }
        assert_eq!(host.0.read(&mut [0])?, 0);
        assert!(t.elapsed() < Duration::from_secs(3));
    }
    Ok(())
}

#[test]
fn incomplete_socketpair_key_exits_without_serving_an_unauthenticated_template() -> Test {
    use std::os::fd::OwnedFd;
    let h = home()?;
    let root = h.path().join("run");
    let (mut host, child) = UnixStream::pair()?;
    let child = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
        .arg(&root)
        .arg("--local-composer-v1")
        .current_dir(h.path())
        .env_clear()
        .env("HOME", h.path())
        .stdin(Stdio::from(OwnedFd::from(child)))
        .spawn()?;
    let mut daemon = Daemon(child, root.join("daemon.sock"));
    host.write_all(&[42; 31])?;
    host.set_read_timeout(Some(Duration::from_secs(6)))?;
    assert_eq!(host.read(&mut [0])?, 0);
    assert!(!daemon.0.wait()?.success());
    assert!(!daemon.1.exists());
    Ok(())
}
