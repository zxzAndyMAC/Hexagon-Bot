use super::*;
use PtyStreamEvent as E;

fn terminal(
    c: &mut Peer,
    session_id: Option<SessionId>,
    workspace_scope_id: Option<WorkspaceScopeId>,
) -> Test<PtySessionId> {
    let A::PtySessionStarted { pty } = c.cmd(C::StartPtySession {
        session_id,
        workspace_scope_id,
        dimensions: PtyDimensions { cols: 80, rows: 24 },
        initial_label: None,
    })?
    else {
        return Err("pty".into());
    };
    Ok(pty.pty_session_id)
}
fn write(c: &mut Peer, id: &PtySessionId, data: &str) -> Test {
    let lane = PtyInputLane::Express;
    assert_eq!(
        c.cmd(C::WritePtyInput {
            pty_session_id: id.clone(),
            data: data.into(),
            lane
        })?,
        A::PtyInputAccepted {
            pty_session_id: id.clone(),
            accepted_bytes: SafeU64::new(data.len() as u64)?,
            lane
        }
    );
    Ok(())
}
#[test]
fn wave_terminal_cross_socket_utf8_and_untrusted_exit() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let session = d.client()?.direct()?;
    let id = terminal(&mut d.client()?, Some(session), None)?;
    let dimensions = PtyDimensions {
        cols: 123,
        rows: 37,
    };
    let mut peer = d.client()?;
    assert_eq!(
        peer.cmd(C::ResizePtySession {
            pty_session_id: id.clone(),
            dimensions
        })?,
        A::PtySessionResized {
            pty_session_id: id.clone(),
            dimensions
        }
    );
    let epoch = peer.epoch()?;
    let topic = StreamTopic::PtyOutput {
        pty_session_id: id.clone(),
    };
    let mut stream = d.client()?;
    stream.sub("first", topic.clone(), None)?;
    stream.unsub("first")?;
    drop(stream);
    // W2 makes state=done a completion (see qa_osc_done for the
    // original marker and message). Use working for status-only coverage.
    write(
        &mut peer,
        &id,
        r#"stty size; printf '\033]7501;state=working:msg=b2s=\007\033]133;D;17\007'; printf '%31417s' x | tr ' ' '"'; printf '中\n'; printf '%32000s' x | tr ' ' '\t'; printf '文\n'; exit 9
"#,
    )?;
    let mut stream = d.client()?;
    stream.sub("next", topic.clone(), None)?;
    let mut data = String::new();
    let mut status = false;
    let mut hint = false;
    let mut n = 0;
    let mut max = 0;
    loop {
        let frame: ServerFrame = stream.read()?;
        let bytes = serde_json::to_vec(&frame)?.len();
        max = max.max(bytes);
        assert!(bytes <= 60 * 1024);
        let ServerFrame::StreamEvent {
            seq,
            daemon_instance_epoch,
            payload: StreamPayload::PtyOutput { event },
            ..
        } = frame
        else {
            return Err(format!("{frame:?}").into());
        };
        n += 1;
        assert_eq!(seq.get(), n);
        assert_eq!(daemon_instance_epoch, epoch);
        let inner = match &event {
            E::OutputChunk { seq, .. } | E::Osc7501 { seq, .. } | E::Exited { seq, .. } => *seq,
        };
        assert_eq!(seq, inner);
        match event {
            E::OutputChunk {
                data: s,
                backpressure,
                ..
            } => {
                assert_eq!(backpressure, None);
                data.push_str(&s);
            }
            E::Osc7501 { event, .. } => match event.phase {
                Osc7501CommandPhase::StatusUpdate => {
                    assert!(
                        event.status_text.contains("working") && event.status_text.contains("ok")
                    );
                    assert_eq!(event.exit_code, None);
                    status = true;
                }
                Osc7501CommandPhase::CommandCompleted => {
                    assert_eq!(event.exit_code, Some(17));
                    hint = true;
                }
            },
            E::Exited {
                exit_code, cleanup, ..
            } => {
                assert_eq!(exit_code, Some(9));
                assert_eq!(cleanup, ProcessCleanupStatus::Confirmed);
                break;
            }
        }
    }
    assert!(status && hint);
    writeln!(
        std::io::stderr(),
        "pty max={max} frames={n} bytes={}",
        data.len()
    )?;
    let expected = format!(
        "37 123\r\n{}x中\r\n{}x文\r\n",
        "\"".repeat(31416),
        "\t".repeat(31999)
    );
    assert!(data == expected, "{} != {}", data.len(), expected.len());
    stream.sub("future", topic, Some(SafeU64::new(n + 1)?))?;
    assert!(
        matches!(stream.read()?,ServerFrame::ResyncRequired{current_head_seq,..} if current_head_seq.get()==n)
    );
    assert!(matches!(
        peer.cmd(C::TerminatePtySession {
            pty_session_id: id,
            force: false
        })?,
        A::PtySessionTerminated {
            cleanup: ProcessCleanupStatus::Confirmed,
            ..
        }
    ));
    d.stop()
}

use hex_daemon::{
    ids::{ActionId as Key, BackendId as Backend},
    store::{Store, Target},
};
pub(super) fn checkpoint(h: &Path) -> Test<(PathBuf, hex_daemon::store::Fence, Key)> {
    let root = h.join(".hexagon/v2/run");
    std::fs::create_dir_all(&root)?;
    std::fs::set_permissions(
        &root,
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
    )?;
    let db = Store::open(&root)?;
    let b = db.bot(&[Backend::fresh()])?;
    let f = db.begin(db.session(Target::Direct(b), None)?, b)?;
    let key = Key::fresh();
    db.intent(f, key)?;
    db.queue_note(f, Key::fresh(), "only local")?;
    let other = db.begin(db.session(Target::Direct(b), None)?, b)?;
    db.await_approval(other, Key::fresh())?;
    Ok((root, f, key))
}
fn queue(peer: &mut Peer, include_terminal: bool) -> Test<RecoveryQueueSnapshot> {
    let R::RecoveryCheckpointList { queue } =
        peer.query(Q::ListRecoveryCheckpoints { include_terminal })?
    else {
        return Err("queue".into());
    };
    Ok(queue)
}
fn resume(entry: &RecoveryCheckpointSummary) -> C {
    C::ResolveRecoveryCheckpoint {
        command_id: entry.command_id.clone(),
        action_id: entry.action_id.clone(),
        decision: RecoveryHumanDecision::ConfirmResume,
        new_command_id: Some("resume-123".into()),
    }
}
#[test]
fn wave_recovery_denies_self_approval() -> Test {
    let h = home()?;
    checkpoint(h.path())?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let R::UpgradeStatus { status } = c.query(Q::GetUpgradeStatus)? else {
        return Err("status".into());
    };
    assert!(matches!(status.phase, UpgradePhase::Committed { .. }));
    let q = queue(&mut c, false)?;
    let external = q
        .entries
        .iter()
        .find(|e| e.has_unknown_external_write)
        .ok_or("external")?;
    let pending = q
        .entries
        .iter()
        .find(|e| e.has_pending_human_approval)
        .ok_or("approval")?;
    assert_eq!(c.call(resume(external))?, Err(ErrorCode::Unauthorized));
    assert_eq!(
        c.call(C::ResolveRecoveryCheckpoint {
            command_id: pending.command_id.clone(),
            action_id: pending.action_id.clone(),
            decision: RecoveryHumanDecision::Abandon,
            new_command_id: None
        })?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(queue(&mut c, false)?, q);
    d.stop()
}

use hex_daemon::transport::{HostServices, HumanReview, serve_host};
pub(super) struct Host(
    PathBuf,
    Option<std::thread::JoinHandle<hex_daemon::Result<()>>>,
);
impl Host {
    pub(super) fn start(root: &Path, services: HostServices) -> Test<Self> {
        let socket = root.join("daemon.sock");
        let root = root.to_owned();
        let host = Self(
            socket,
            Some(std::thread::spawn(move || {
                serve_host(&root, [42; 32], services)
            })),
        );
        host.client()?.epoch()?;
        Ok(host)
    }
    pub(super) fn client(&self) -> Test<Peer> {
        Peer::connect(&self.0)
    }
    pub(super) fn stop(&mut self) -> Test {
        let mut p = self.client()?;
        p.send(&"Shutdown")?;
        assert_eq!(p.read::<String>()?, "Ok");
        self.1.take().ok_or("host")?.join().map_err(|_| "join")??;
        Ok(())
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        if self.1.is_some() {
            let _ = self.stop();
        }
    }
}
#[test]
fn wave_human_resolution_receipt_survives_restart() -> Test {
    let h = home()?;
    let (root, f, key) = checkpoint(h.path())?;
    let mut d = Host::start(
        &root,
        HostServices::default().with_review(move |r| {
            matches!(r,
        HumanReview::Recovery{fence,entry,decision:RecoveryHumanDecision::ConfirmResume,..}
        if *fence==f&&entry.action_id.as_str()==key.to_string())
        }),
    )?;
    let mut c = d.client()?;
    let list = queue(&mut c, false)?;
    let external = list
        .entries
        .iter()
        .find(|e| e.has_unknown_external_write)
        .ok_or("external")?;
    let pending = list
        .entries
        .iter()
        .find(|e| e.has_pending_human_approval)
        .ok_or("approval")?;
    assert_eq!(c.call(resume(pending))?, Err(ErrorCode::Unauthorized));
    let ack = c.cmd(resume(external))?;
    assert!(
        matches!(&ack,A::RecoveryCheckpointResolved{entry,..} if entry.status==RecoveryCheckpointStatus::Completed&&entry.has_unknown_external_write)
    );
    assert_eq!(d.client()?.cmd(resume(external))?, ack);
    assert_eq!(c.call(resume(pending))?, Err(ErrorCode::Conflict));
    let conflict = C::ResolveRecoveryCheckpoint {
        command_id: external.command_id.clone(),
        action_id: external.action_id.clone(),
        decision: RecoveryHumanDecision::Abandon,
        new_command_id: None,
    };
    assert_eq!(c.call(conflict)?, Err(ErrorCode::Conflict));
    d.stop()?;
    let mut d = Host::start(&root, HostServices::default())?;
    assert_eq!(d.client()?.cmd(resume(external))?, ack);
    d.stop()?;
    let db = Store::open(&root)?;
    assert!(db.intent(f, Key::fresh()).is_err());
    let events = db.since(f.session, 0)?;
    assert_eq!(events.iter().filter(|e| e.body == "only local").count(), 1);
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == "external_sealed")
            .count(),
        1
    );
    db.receipt(f, key, [8; 32])?;
    assert!(db.receipt(f, key, [9; 32]).is_err());
    Ok(())
}
fn children(parent: u32) -> Test<Vec<i32>> {
    let out = Command::new("/bin/ps")
        .args(["-axo", "pid=,ppid=,pgid="])
        .output()?;
    assert!(out.status.success());
    let rows = std::str::from_utf8(&out.stdout)?
        .lines()
        .filter_map(|s| {
            let mut n = s.split_whitespace().map(str::parse::<i32>);
            Some((n.next()?.ok()?, n.next()?.ok()?, n.next()?.ok()?))
        })
        .collect::<Vec<_>>();
    let groups = rows
        .iter()
        .filter(|(pid, p, g)| *p == parent as i32 && pid == g)
        .map(|r| r.0)
        .collect::<Vec<_>>();
    Ok(rows
        .iter()
        .filter(|r| groups.contains(&r.2))
        .map(|r| r.0)
        .collect())
}
fn gone(pids: &[i32], root: &Path) -> Test {
    for pid in pids {
        assert_eq!(
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(*pid), None),
            Err(nix::errno::Errno::ESRCH)
        );
    }
    assert!(
        !std::fs::read_dir(root)?
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("hex-cdp-"))
    );
    Ok(())
}
#[test]
fn wave_browser_lifecycle_and_csp() -> Test {
    let h = home()?;
    let root = h.path().join(".hexagon/v2/run");
    let d = Daemon::launch(h.path(), false)?;
    let session_id = d.client()?.direct()?;
    assert!(children(d.0.id())?.is_empty());
    gone(&[], &root)?;
    let open = C::OpenBrowserSession {
        session_id: session_id.clone(),
        viewport: None,
    };
    let query = Q::GetBrowserFrameSummary {
        session_id: session_id.clone(),
    };
    assert!(matches!(
        d.client()?.query(query.clone())?,
        R::BrowserFrameSummary {
            state: BrowserSessionLifecycleState::Closed,
            frame: None,
            ..
        }
    ));
    if hex_browser::BrowserDriver::discover(&h.path().join(".hexagon/v2"), &root).is_some() {
        assert_eq!(
            d.client()?.cmd(open.clone())?,
            A::BrowserSessionOpened {
                session_id: session_id.clone(),
                state: BrowserSessionLifecycleState::Ready,
                viewport: BrowserViewport::default(),
            }
        );
        let pids = children(d.0.id())?;
        assert!(!pids.is_empty());
        assert_eq!(
            d.client()?.cmd(C::CloseBrowserSession {
                session_id: session_id.clone()
            })?,
            A::BrowserSessionClosed {
                session_id: session_id.clone(),
                state: BrowserSessionLifecycleState::Closed,
                cleanup: ProcessCleanupStatus::Confirmed
            }
        );
        gone(&pids, &root)?;
    } else {
        assert_eq!(
            d.client()?.call(open.clone())?,
            Err(ErrorCode::BrowserUnavailable)
        );
    }
    let Some(app) = std::env::var_os("HEX_WAVE_BROWSER") else {
        return d.stop();
    };
    std::os::unix::fs::symlink(
        app,
        h.path().join(".hexagon/v2/Google Chrome for Testing.app"),
    )?;
    d.stop()?;
    let started = Instant::now();
    let d = Daemon::launch(h.path(), false)?;
    let mut stream = d.client()?;
    stream.epoch()?;
    let elapsed = started.elapsed();
    writeln!(
        std::io::stderr(),
        "HEX_WAVE_BROWSER authenticated boot {elapsed:?}"
    )?;
    // The desktop bootstrap budget includes authentication. Hashing the
    // optional browser installation must not withhold all other channels.
    assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
    assert!(children(d.0.id())?.is_empty());
    gone(&[], &root)?;
    stream.sub(
        "browser",
        StreamTopic::BrowserStatus {
            session_id: session_id.clone(),
        },
        None,
    )?;
    assert!(
        matches!(stream.event("browser",1)?,StreamPayload::BrowserStatus{event} if event.state==BrowserSessionLifecycleState::Closed)
    );
    let mut c = d.client()?;
    c.0.set_read_timeout(Some(Duration::from_secs(15)))?;
    c.cmd(open.clone())?;
    drop(c);
    let pids = children(d.0.id())?;
    assert!(!pids.is_empty());
    let profiles = std::fs::read_dir(&root)?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("hex-cdp-"))
        .count();
    assert_eq!(profiles, 1);
    writeln!(
        std::io::stderr(),
        "HEX_WAVE_BROWSER opened pids={pids:?} profiles={profiles}"
    )?;
    let ids = pids
        .iter()
        .map(i32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let listeners = Command::new("/usr/sbin/lsof")
        .args(["-nP", "-a", "-p", &ids, "-iTCP", "-sTCP:LISTEN"])
        .output()?;
    assert_eq!(listeners.status.code(), Some(1));
    assert!(listeners.stdout.is_empty() && listeners.stderr.is_empty());
    let mut b = d.client()?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/page", listener.local_addr()?);
    listener.set_nonblocking(true)?;
    let server = std::thread::spawn(move || -> std::io::Result<()> {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if let Ok((mut io, _)) = listener.accept() {
                io.set_nonblocking(false)?;
                io.set_read_timeout(Some(Duration::from_millis(250)))?;
                let mut buf = [0; 8192];
                let mut n = 0;
                while n < buf.len() && !buf[..n].ends_with(b"\r\n\r\n") {
                    match io.read(&mut buf[n..]) {
                        Ok(0) | Err(_) => break,
                        Ok(m) => n += m,
                    }
                }
                if !buf[..n].ends_with(b"\r\n\r\n") {
                    continue;
                }
                let body = "<!doctype html><button aria-label='Mark'>Mark</button><img src='/blocked.png'>";
                write!(
                    io,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Security-Policy: default-src 'none'; script-src 'none'\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )?;
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Err(std::io::ErrorKind::TimedOut.into())
    });
    let result = b.cmd(C::NavigateBrowser {
        session_id: session_id.clone(),
        action: BrowserNavigationAction::Navigate { url },
    });
    server.join().map_err(|_| "http")??;
    result.map_err(|e| format!("navigate {e}"))?;
    let capture = C::CaptureBrowserFrame {
        session_id: session_id.clone(),
    };
    let A::BrowserFrameCaptured { frame } = b.cmd(capture.clone())? else {
        return Err("capture".into());
    };
    assert!(frame.png_byte_len.get() > 1000);
    let mut seen = false;
    for _ in 0..8 {
        let ServerFrame::StreamEvent {
            payload: StreamPayload::BrowserStatus { event },
            ..
        } = stream.read()?
        else {
            return Err("stream".into());
        };
        if event.latest_frame.as_ref() == Some(&frame) {
            seen = true;
            break;
        }
    }
    assert!(seen);
    stream.unsub("browser")?;
    drop(stream);
    let point = ImagePoint {
        x: 18.,
        y: 18.,
        width: 800.,
        height: 600.,
    };
    let annotate = C::AnnotateBrowserElement {
        session_id: session_id.clone(),
        frame_id: frame.frame_id.clone(),
        point,
        user_note: "explicit review".into(),
    };
    let A::BrowserElementAnnotated { draft } = b.cmd(annotate.clone())? else {
        return Err("annotation".into());
    };
    assert!(draft.requires_human_confirmation);
    assert_eq!(draft.trust, ContentTrust::UntrustedWebContent);
    assert_eq!(draft.annotation.user_note, "explicit review");
    assert_eq!(draft.tag.to_ascii_lowercase(), "button");
    let R::BrowserDiagnostics { diagnostics } = b.query(Q::GetBrowserDiagnostics {
        session_id: session_id.clone(),
        limit: Some(4),
    })?
    else {
        return Err("diagnostics".into());
    };
    assert!(!diagnostics.network.is_empty() && diagnostics.network.len() <= 4);
    let input = C::DispatchBrowserInput {
        session_id: session_id.clone(),
        action: BrowserInputAction::Click {
            frame_id: frame.frame_id,
            point,
        },
    };
    assert!(matches!(
        d.client()?.cmd(input.clone())?,
        A::BrowserInputDispatched {
            dispatched: true,
            ..
        }
    ));
    b.cmd(capture)?;
    assert!(b.call(annotate)?.is_err());
    assert!(b.call(input)?.is_err());
    assert_eq!(b.load(&session_id)?.summary.last_seq, SafeU64::ZERO);
    assert!(matches!(
        d.client()?.cmd(C::CloseBrowserSession {
            session_id: session_id.clone()
        })?,
        A::BrowserSessionClosed {
            cleanup: ProcessCleanupStatus::Confirmed,
            ..
        }
    ));
    gone(&pids, &root)?;
    writeln!(
        std::io::stderr(),
        "HEX_WAVE_BROWSER explicit close pids={pids:?} profiles=0"
    )?;
    b.cmd(open.clone())?;
    drop(b);
    // A command-only gap carries no evidence of panel dismissal.
    std::thread::sleep(Duration::from_millis(1100));
    let mut panel = d.client()?;
    panel.sub(
        "panel",
        StreamTopic::BrowserStatus {
            session_id: session_id.clone(),
        },
        None,
    )?;
    assert!(
        matches!(panel.read()?,ServerFrame::StreamEvent{payload:StreamPayload::BrowserStatus{event},..} if event.state==BrowserSessionLifecycleState::Ready)
    );
    drop(panel);
    let mut reconnect = d.client()?;
    std::thread::sleep(Duration::from_millis(1300));
    assert!(matches!(
        reconnect.query(query.clone())?,
        R::BrowserFrameSummary {
            state: BrowserSessionLifecycleState::Ready,
            ..
        }
    ));
    let pids = children(d.0.id())?;
    assert!(!pids.is_empty());
    writeln!(
        std::io::stderr(),
        "HEX_WAVE_BROWSER before EOF gap pids={pids:?}"
    )?;
    drop(reconnect);
    std::thread::sleep(Duration::from_secs(3));
    let mut late = d.client()?;
    let state = late.query(query)?;
    let same = children(d.0.id())?.contains(&pids[0]);
    let cleanup = late.call(C::CloseBrowserSession {
        session_id: session_id.clone(),
    })?;
    assert!(
        matches!(
            state,
            R::BrowserFrameSummary {
                state: BrowserSessionLifecycleState::Ready,
                ..
            }
        ) && same
    );
    assert!(matches!(
        cleanup,
        Ok(A::BrowserSessionClosed {
            cleanup: ProcessCleanupStatus::Confirmed,
            ..
        })
    ));
    gone(&pids, &root)?;
    writeln!(
        std::io::stderr(),
        "HEX_WAVE_BROWSER closed pids={pids:?} profiles=0"
    )?;
    let mut last = d.client()?;
    last.cmd(open)?;
    let pids = children(d.0.id())?;
    assert!(!pids.is_empty());
    d.stop()?;
    gone(&pids, &root)
}

fn repo(h: &Path) -> Test<PathBuf> {
    let root = h.join("repo");
    std::fs::create_dir(&root)?;
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["commit", "-qm", "base", "--allow-empty"],
        vec!["branch", "other"],
    ] {
        assert!(
            Command::new("/usr/bin/git")
                .env_clear()
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .current_dir(&root)
                .args([
                    "-c",
                    "user.name=fixture",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "core.hooksPath=/dev/null"
                ])
                .args(args)
                .status()?
                .success()
        );
    }
    Ok(root)
}
fn bind(c: &mut Peer, path: &Path) -> Test<WorkspaceScopeId> {
    let A::WorkspaceBound { scope } = c.cmd(C::BindWorkspacePath {
        raw_path: path.to_str().ok_or("path")?.into(),
    })?
    else {
        return Err("bind".into());
    };
    Ok(scope.scope_id().ok_or("scope")?.clone())
}
pub(super) fn trees(c: &mut Peer, id: &WorkspaceScopeId) -> Test<Vec<WorktreeSummary>> {
    let R::WorktreeList { worktrees, .. } = c.query(Q::ListWorktrees {
        workspace_scope_id: id.clone(),
    })?
    else {
        return Err("list".into());
    };
    Ok(worktrees)
}
fn reclaim(
    c: &mut Peer,
    id: &WorktreeId,
    stage: WorktreeReclaimStage,
) -> Test<WorktreeReclaimOutcome> {
    let A::WorktreeReclaimed { outcome, .. } = c.cmd(C::ReclaimManagedWorktree {
        worktree_id: id.clone(),
        stage,
    })?
    else {
        return Err("reclaim".into());
    };
    Ok(outcome)
}
#[test]
fn wave_worktree_guard_switch_and_revocation() -> Test {
    use WorktreeReclaimOutcome as O;
    use WorktreeReclaimStage as S;
    let h = home()?;
    let path = repo(h.path())?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let scope = bind(&mut c, &path)?;
    let shared = trees(&mut c, &scope)?.remove(0);
    assert_eq!(shared.kind, CheckoutKind::SharedCheckout);
    assert_eq!(
        reclaim(&mut c, &shared.worktree_id, S::BeginQuiesce)?,
        O::RejectedSharedCheckout
    );
    let create = C::CreateManagedWorktree {
        workspace_scope_id: scope.clone(),
        branch_name: "isolated".into(),
        base_ref: Some("main".into()),
        account_scope: None,
    };
    let A::WorktreeCreated { worktree } = d.client()?.cmd(create.clone())? else {
        return Err("create".into());
    };
    assert_eq!(worktree.kind, CheckoutKind::ManagedWorktree);
    let id = worktree.worktree_id;
    assert_eq!(trees(&mut c, &scope)?.len(), 2);
    // W2 authorizes this exact registered checkout from its live parent.
    // Keep the original negative case after revocation; qa_parent_checkout
    // proves the independent positive case against the real Git branch.
    c.cmd(C::UnbindWorkspace {
        workspace_scope_id: scope.clone(),
    })?;
    assert_eq!(
        c.call(C::SwitchWorktreeBranch {
            worktree_id: id.clone(),
            branch_name: "other".into()
        })?,
        Err(ErrorCode::Unauthorized)
    );
    let managed = std::fs::read_dir(h.path().join(".hexagon-worktrees"))?
        .next()
        .ok_or("managed")??
        .path();
    assert_eq!(qa::branch(&managed)?, "isolated");
    assert_eq!(bind(&mut c, &path)?, scope);
    assert_eq!(bind(&mut c, &managed)?, scope);
    assert_eq!(trees(&mut c, &scope)?.len(), 2);
    assert!(
        matches!(c.cmd(C::SwitchWorktreeBranch{worktree_id:id.clone(),branch_name:"other".into()})?,A::WorktreeSwitched{worktree} if worktree.branch_name=="other")
    );
    let pty = terminal(&mut c, None, Some(scope.clone()))?;
    let marker = std::fs::read(managed.join(".git"))?;
    assert_eq!(
        reclaim(&mut c, &id, S::BeginQuiesce)?,
        O::RejectedSharedCheckout
    );
    assert_eq!(std::fs::read(managed.join(".git"))?, marker);
    assert_eq!(qa::branch(&managed)?, "other");
    assert_eq!(qa::branch(&path)?, "main");
    assert_eq!(bind(&mut c, &path)?, scope);
    assert!(matches!(
        reclaim(&mut c, &id, S::BeginQuiesce)?,
        O::Transitioned {
            lifecycle: WorktreeLifecycle::Quiescing
        }
    ));
    assert!(write(&mut c, &pty, "echo unsafe\n").is_err());
    assert!(terminal(&mut c, None, Some(scope.clone())).is_err());
    assert!(matches!(
        reclaim(&mut c, &id, S::AbortQuiesce)?,
        O::Transitioned {
            lifecycle: WorktreeLifecycle::Active
        }
    ));
    reclaim(&mut c, &id, S::BeginQuiesce)?;
    assert!(matches!(
        reclaim(&mut c, &id, S::TombstoneToTrash)?,
        O::Transitioned {
            lifecycle: WorktreeLifecycle::TombstonedInTrash { .. }
        }
    ));
    assert!(matches!(
        reclaim(&mut c, &id, S::CompleteReap)?,
        O::Transitioned {
            lifecycle: WorktreeLifecycle::Reaped { .. }
        }
    ));
    assert_eq!(bind(&mut c, &path)?, scope);
    let old = terminal(&mut c, None, Some(scope.clone()))?;
    c.cmd(C::UnbindWorkspace {
        workspace_scope_id: scope.clone(),
    })?;
    assert_eq!(c.call(create)?, Err(ErrorCode::Unauthorized));
    assert_eq!(bind(&mut c, &path)?, scope);
    assert!(write(&mut c, &old, "pwd\n").is_err());
    d.stop()
}

#[test]
fn wave_picker_rejects_home_and_sensitive_aliases() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    for sub in ["", ".ssh", ".aws", ".gnupg", ".kube", ".hexagon"] {
        let path = h.path().join(sub);
        std::fs::create_dir_all(&path)?;
        let alias = h.path().join("alias");
        std::os::unix::fs::symlink(&path, &alias)?;
        for p in [&path, &alias] {
            assert_eq!(
                c.call(C::BindWorkspacePath {
                    raw_path: p.to_str().ok_or("path")?.into()
                })?,
                Err(ErrorCode::Unauthorized)
            );
        }
        std::fs::remove_file(alias)?;
    }
    let normal = h.path().join(".ssh-project");
    std::fs::create_dir(&normal)?;
    bind(&mut c, &normal)?;
    d.stop()
}

pub(super) fn hook(c: &mut Peer, id: &WorktreeId) -> Test<C> {
    let A::ScmHookPlanPrepared {
        plan,
        requires_human_approval,
    } = c.cmd(C::PrepareScmHookPlan {
        worktree_id: id.clone(),
        action: ScmHookActionKind::WorktreeSetup {
            setup_label: "setup".into(),
        },
        hooks_enabled_by_user: true,
    })?
    else {
        return Err("plan".into());
    };
    assert!(requires_human_approval);
    Ok(C::ExecuteApprovedScmHook {
        plan_id: plan.plan_id,
        worktree_id: id.clone(),
        expected_combined_digest: plan.combined_digest,
        verified_identities: plan.hooks.into_iter().map(|h| h.identity).collect(),
        hooks_enabled_by_user: true,
    })
}
#[test]
fn wave_hooks_require_native_gesture_and_verified_bytes() -> Test {
    let h = home()?;
    let path = repo(h.path())?;
    let setup = path.join("setup");
    let marker = path.join("verified");
    let script=b"git config --get core.fsmonitor >verified\ngit config --get gc.auto >>verified\ngit config --get maintenance.auto >>verified\ngit config --get protocol.ext.allow >>verified\ngit config --get credential.helper >>verified\n";
    std::fs::write(&setup, script)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let scope = bind(&mut c, &path)?;
    let id = trees(&mut c, &scope)?.remove(0).worktree_id;
    let cmd = hook(&mut c, &id)?;
    assert_eq!(c.call(cmd)?, Err(ErrorCode::Unauthorized));
    assert!(!marker.exists());
    d.stop()?;
    let root = h.path().join(".hexagon/v2/run");
    let accept = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = accept.clone();
    let file = setup.clone();
    let mut d = Host::start(
        &root,
        HostServices::default().with_review(move |_| {
            match count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 => std::fs::write(&file, "echo changed > verified\n").is_ok(),
                1 => std::fs::rename(&file, file.with_extension("old"))
                    .and_then(|_| std::fs::write(&file, script))
                    .is_ok(),
                _ => true,
            }
        }),
    )?;
    let mut c = d.client()?;
    bind(&mut c, &path)?;
    trees(&mut c, &scope)?;
    for _ in 0..2 {
        std::fs::write(&setup, script)?;
        let cmd = hook(&mut c, &id)?;
        assert!(matches!(
            d.client()?.cmd(cmd)?,
            A::ScmHookExecuted {
                outcome: HookExecutionOutcome::RejectedToctouMismatch { .. }
            }
        ));
        assert!(!marker.exists());
    }
    let cmd = hook(&mut c, &id)?;
    let mut mismatch = cmd.clone();
    if let C::ExecuteApprovedScmHook {
        verified_identities,
        ..
    } = &mut mismatch
    {
        verified_identities.clear();
    }
    assert!(c.call(mismatch)?.is_err());
    assert!(matches!(
        d.client()?.cmd(cmd.clone())?,
        A::ScmHookExecuted {
            outcome: HookExecutionOutcome::ExecutedApproved { .. }
        }
    ));
    assert_eq!(
        std::fs::read_to_string(&marker)?,
        "false\n0\nfalse\nnever\n\n"
    );
    assert!(c.call(cmd)?.is_err());
    assert_eq!(accept.load(std::sync::atomic::Ordering::SeqCst), 3);
    d.stop()
}
#[test]
fn wave_services_fail_closed_without_registration() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    assert_eq!(
        c.query(Q::ListMcpServers {
            workspace_scope_id: None
        })?,
        R::McpServerList { servers: vec![] }
    );
    assert_eq!(
        c.call(C::ControlMcpServer {
            server_id: "foreign".into(),
            action: McpServerControlAction::Wake
        })?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(
        c.ask(Q::FetchGitHubSummary {
            account_scope: ScmAccountScope {
                host: "local".into(),
                account_id: "one".into()
            },
            repository: "org/repo".into(),
            query: GitHubQueryKind::Issues { page: 1 },
            priority: ScmRequestPriority::BackgroundPoll
        })?,
        Err(ErrorCode::Unauthorized)
    );
    d.stop()
}
#[test]
fn wave_skill_digest_revalidation_and_unbind() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let dir = h.path().join(".hexagon/v2/skills/demo");
    std::fs::create_dir_all(&dir)?;
    let manifest = dir.join("SKILL.md");
    let raw =
        "---\nname: demo\ndescription: Offline\nslash: /demo\nhook: PreTool\n---\nUntrusted text";
    std::fs::write(&manifest, raw)?;
    let mut c = d.client()?;
    let bot_id = c.bots()?.remove(0).bot_id;
    let listing = Q::ListSkills {
        workspace_scope_id: None,
        bot_id: Some(bot_id.clone()),
    };
    let R::SkillCatalog {
        manifests,
        bindings,
    } = c.query(listing.clone())?
    else {
        return Err("list".into());
    };
    assert!(bindings.is_empty());
    assert_eq!(manifests.len(), 1);
    let m = &manifests[0];
    assert!(m.slash_command.is_some() && m.lifecycle_hook.is_some());
    let enable = C::BindBotSkill {
        bot_id: bot_id.clone(),
        workspace_scope_id: None,
        skill_name: "demo".into(),
        content_digest: m.content_digest.clone(),
        credential_ref: None,
    };
    let disable = C::UnbindBotSkill {
        bot_id,
        workspace_scope_id: None,
        skill_name: "demo".into(),
    };
    assert!(matches!(c.cmd(enable.clone())?,A::BotSkillBindingUpdated{binding} if binding.enabled));
    let active = |r: R| matches!(r,R::SkillCatalog{bindings,..} if bindings.iter().any(|b|b.enabled&&b.skill_name=="demo"));
    assert!(active(d.client()?.query(listing.clone())?));
    std::fs::write(&manifest, format!("{raw} edited"))?;
    assert!(!active(c.query(listing.clone())?));
    assert_eq!(c.call(enable.clone())?, Err(ErrorCode::Unauthorized));
    std::fs::write(&manifest, raw)?;
    c.cmd(enable)?;
    std::fs::remove_file(&manifest)?;
    assert!(matches!(c.cmd(disable)?,A::BotSkillBindingUpdated{binding} if !binding.enabled));
    std::fs::write(&manifest, raw)?;
    assert!(!active(c.query(listing)?));
    d.stop()
}
impl Peer {
    pub(super) fn ask(&mut self, query: Q) -> Test<Result<R, ErrorCode>> {
        let request_id = RequestId::new(uuid::Uuid::now_v7().to_string());
        self.send(&ClientFrame::Query {
            request_id: request_id.clone(),
            query,
        })?;
        match self.read()? {
            ServerFrame::QueryResult {
                request_id: id,
                result,
            } if id == request_id => Ok(Ok(result)),
            ServerFrame::Error {
                request_id: Some(id),
                subscription_id: None,
                error,
            } if id == request_id => Ok(Err(error.code)),
            other => Err(format!("{other:?}").into()),
        }
    }
}
pub(super) fn servers(
    c: &mut Peer,
    scope: Option<WorkspaceScopeId>,
) -> Test<Vec<McpServerSummary>> {
    let R::McpServerList { servers } = c.query(Q::ListMcpServers {
        workspace_scope_id: scope,
    })?
    else {
        return Err("servers".into());
    };
    Ok(servers)
}
pub(super) fn registration(
    host: HostServices,
    name: &str,
    path: Option<&Path>,
    marker: &Path,
    limit: u64,
    credential: Option<std::sync::Arc<hex_daemon::mcp::Credential>>,
) -> Test<HostServices> {
    use hex_core::{AutonomyLevel::*, AutonomyPolicy, sha256};
    use hex_daemon::mcp::{Server, Tool};
    let workspace = hex_daemon::memory::WorkspaceScope::resolve(path)?
        .id()
        .map(|s| -> Test<_> {
            Ok(hex_core::WorkspaceScopeId::from_digest(
                s.split_once('-')
                    .ok_or("id")?
                    .1
                    .parse()
                    .map_err(|_| "digest")?,
            ))
        })
        .transpose()?;
    let script = r#"import json,sys,os
for line in sys.stdin:
 q=json.loads(line)
 if q['method']=='initialize':
  v=dict(protocolVersion="2025-03-26",capabilities=dict(tools={}),serverInfo=dict(name="local",version="1"))
 elif q['method']=='tools/list':
  with open(sys.argv[1],"w") as f:f.write(str(os.getpid()))
  v=dict(tools=[dict(name="run",inputSchema={}),dict(name="unapproved",inputSchema={})])
 elif "id" in q: sys.exit(9)
 else:continue
 print(json.dumps(dict(jsonrpc="2.0",id=q["id"],result=v)),flush=True)
"#;
    Ok(host.with_mcp(
        name,
        Server {
            program: "/usr/bin/python3".into(),
            args: vec![
                "-I".into(),
                "-u".into(),
                "-c".into(),
                script.into(),
                marker.to_str().ok_or("path")?.into(),
            ],
            workspace,
            policy: AutonomyPolicy::new(L3, L2),
            rss_limit: limit,
            credential,
        },
        vec![Tool {
            name: "run".into(),
            description: "fixture".into(),
            schema_sha256: sha256(b"{}").to_hex(),
            minimum_tier: 2,
        }],
    )?)
}
pub(super) fn control(
    c: &mut Peer,
    id: &McpServerId,
    action: McpServerControlAction,
) -> Test<McpServerSummary> {
    let A::McpServerUpdated { server } = c.cmd(C::ControlMcpServer {
        server_id: id.clone(),
        action,
    })?
    else {
        return Err("control".into());
    };
    Ok(server)
}
#[test]
fn wave_mcp_scope_exit_and_trip() -> Test {
    use McpServerControlAction::*;
    let h = home()?;
    let root = h.path().join("runtime");
    let path = project(&h)?;
    let file = h.path().join("pid");
    let services = registration(
        HostServices::default(),
        "local",
        Some(&path),
        &file,
        134217728,
        None,
    )?;
    let services = registration(services, "small", None, &h.path().join("small"), 1, None)?;
    let mut d = Host::start(&root, services)?;
    let mut c = d.client()?;
    let scope = bind(&mut c, &path)?;
    let list = servers(&mut c, Some(scope.clone()))?;
    assert_eq!(list.len(), 1);
    let before = &list[0];
    assert_eq!(before.cached_tool_count, 1);
    assert!(!before.enabled);
    assert_eq!(before.state, McpServerState::Dormant);
    let id = &before.server_id;
    let wake = C::ControlMcpServer {
        server_id: id.clone(),
        action: Wake,
    };
    assert_eq!(c.call(wake.clone())?, Err(ErrorCode::Unauthorized));
    assert!(control(&mut c, id, Enable { secret_ref: None })?.enabled);
    let warm = control(&mut d.client()?, id, Wake)?;
    assert!(matches!(
        warm.state,
        McpServerState::Warm {
            active_calls: 0,
            ..
        }
    ));
    // A process can advertise arbitrary tools. Only the trusted cold
    // index describes the tools (and minimum tiers) exposed to desktop.
    assert_eq!(warm.cached_tools, before.cached_tools);
    assert_eq!(warm.cached_tools[0].name, "run");
    assert_eq!(warm.cached_tool_count, 1);
    assert!(warm.observed_rss_bytes.get() > 0);
    assert!(
        warm.scale_to_zero_remaining_ms
            .is_some_and(|v| v.get() > 0 && v.get() <= 300000)
    );
    assert_eq!(control(&mut c, id, Reclaim)?.state, McpServerState::Dormant);
    assert_eq!(control(&mut c, id, Wake)?.spawn_count.get(), 2);
    let pid = std::fs::read_to_string(&file)?.parse()?;
    let other = servers(&mut c, None)?.remove(0).server_id;
    control(&mut c, &other, Enable { secret_ref: None })?;
    assert!(matches!(
        control(&mut c, &other, Wake)?.state,
        McpServerState::Tripped {
            reason: McpTripReason::RssLimitExceeded { .. },
            ..
        }
    ));
    c.cmd(C::UnbindWorkspace {
        workspace_scope_id: scope.clone(),
    })?;
    gone(&[pid], &root)?;
    assert_eq!(c.call(wake.clone())?, Err(ErrorCode::Unauthorized));
    assert_eq!(bind(&mut c, &path)?, scope);
    assert_eq!(c.call(wake)?, Err(ErrorCode::Unauthorized));
    let new = servers(&mut c, Some(scope))?.remove(0);
    assert_ne!(&new.server_id, id);
    assert!(!new.enabled);
    assert!(matches!(
        servers(&mut c, None)?[0].state,
        McpServerState::Tripped { .. }
    ));
    assert!(!control(&mut c, &other, Disable)?.enabled);
    d.stop()
}
struct Mock;
impl hex_daemon::scm::Http for Mock {
    async fn send(
        &self,
        r: hex_daemon::scm::HttpRequest,
    ) -> hex_daemon::scm::ApiResult<hex_daemon::scm::HttpResponse> {
        use hex_daemon::scm::HttpResponse;
        let name = r.scope.account_id();
        let hit = r.headers.iter().find(|(k, _)| k == "If-None-Match");
        if let Some((_, tag)) = hit {
            assert_eq!(tag, name);
        }
        let body = if hit.is_some() {
            vec![]
        } else {
            let data = if r.path.contains("/check-runs") {
                serde_json::json!({"check_runs":[{"name":"build","id":2,"run_attempt":1,"started_at":"2021-01-01T00:00:00Z","status":"completed","conclusion":"success"}]})
            } else if r.method == "POST" {
                serde_json::json!({"data":{"repository":{"pullRequest":{"number":1,"state":"OPEN","title":"review","isDraft":true},"issue":null}}})
            } else {
                serde_json::json!([{"number":2,"title":name,"state":"open","labels":[{"name":"docs"}],"updated_at":"2021-01-01T00:00:00Z","draft":false}])
            };
            data.to_string().into_bytes()
        };
        Ok(HttpResponse {
            status: if hit.is_some() { 304 } else { 200 },
            headers: vec![
                ("ETag".into(), name.into()),
                ("X-RateLimit-Limit".into(), "100".into()),
                ("X-RateLimit-Remaining".into(), "9".into()),
                ("X-RateLimit-Reset".into(), "4000000000".into()),
                ("Link".into(), "<next>; rel=\"next\"".into()),
            ],
            body,
        })
    }
}
#[test]
fn wave_github_account_cache_and_reserve() -> Test {
    use GitHubQueryKind::*;
    use ScmRequestPriority::*;
    let h = home()?;
    let allowed = |a: &str| {
        (
            ScmAccountScope {
                host: "local".into(),
                account_id: a.into(),
            },
            "org/repo".to_owned(),
        )
    };
    let mut d = Host::start(
        &h.path().join("runtime"),
        HostServices::default().with_github(vec![allowed("one"), allowed("two")], Mock),
    )?;
    let ask = |a: &str, query, priority| {
        let (account_scope, repository) = allowed(a);
        Q::FetchGitHubSummary {
            account_scope,
            repository,
            query,
            priority,
        }
    };
    let mut c = d.client()?;
    let list = Issues { page: 1 };
    assert_eq!(
        c.ask(ask("other", list.clone(), UserInitiated))?,
        Err(ErrorCode::Unauthorized)
    );
    for name in ["one", "two"] {
        let R::GitHubSummary { summary } = c.query(ask(name, list.clone(), BackgroundPoll))? else {
            return Err("list".into());
        };
        assert_eq!(summary.issues[0].title, name);
        assert_eq!(
            summary.issues[0].updated_at_ms.map(SafeU64::get),
            Some(1609459200000)
        );
        assert!(!summary.etag_cache_hit && summary.has_next_page);
        assert_eq!(
            c.ask(ask(name, list.clone(), BackgroundPoll))?,
            Err(ErrorCode::QuotaExhausted)
        );
        let R::GitHubSummary { summary } =
            d.client()?.query(ask(name, list.clone(), UserInitiated))?
        else {
            return Err("304".into());
        };
        assert!(summary.etag_cache_hit && summary.not_modified_304 && summary.has_next_page);
        assert_eq!(summary.issues[0].title, name);
        let quota = summary.quota.ok_or("quota")?;
        assert_eq!(quota.remaining, 9);
        assert_eq!(quota.reserve_ratio_bps, 1000);
        assert!(!quota.background_poll_allowed);
    }
    for query in [
        PullRequests { page: 1 },
        BatchByNumber { number: 1 },
        CheckRuns {
            commit_oid: "abc".into(),
            page: 1,
        },
    ] {
        let R::GitHubSummary { summary } = c.query(ask("one", query.clone(), UserInitiated))?
        else {
            return Err("rest".into());
        };
        match query {
            BatchByNumber { .. } => assert!(summary.pull_requests[0].draft),
            CheckRuns { .. } => {
                assert_eq!(summary.check_runs[0].started_at_ms.get(), 1609459200000)
            }
            _ => assert_eq!(summary.pull_requests[0].title, "one"),
        }
    }
    d.stop()
}
#[test]
fn wave_pending_review_never_approves_and_abandon_is_durable() -> Test {
    let h = home()?;
    let (root, _, _) = checkpoint(h.path())?;
    let mut d = Host::start(
        &root,
        HostServices::default().with_review(
            |r| matches!(r,HumanReview::Recovery{entry,..} if entry.has_pending_human_approval),
        ),
    )?;
    let mut c = d.client()?;
    let prior = queue(&mut c, false)?
        .entries
        .into_iter()
        .find(|e| e.has_pending_human_approval)
        .ok_or("review")?;
    let ack = c.cmd(resume(&prior))?;
    assert_eq!(c.cmd(resume(&prior))?, ack);
    let mut other = resume(&prior);
    if let C::ResolveRecoveryCheckpoint { new_command_id, .. } = &mut other {
        *new_command_id = Some("other".into());
    }
    assert_eq!(c.call(other)?, Err(ErrorCode::Conflict));
    let mut pending = queue(&mut c, false)?
        .entries
        .into_iter()
        .filter(|e| e.has_pending_human_approval);
    let next = pending.next().ok_or("new")?;
    assert!(pending.next().is_none());
    assert_eq!(next.turn_id, prior.turn_id);
    assert_ne!(next.command_id, prior.command_id);
    let abandon = C::ResolveRecoveryCheckpoint {
        command_id: next.command_id,
        action_id: next.action_id,
        decision: RecoveryHumanDecision::Abandon,
        new_command_id: None,
    };
    let result = c.cmd(abandon.clone())?;
    assert!(
        matches!(&result,A::RecoveryCheckpointResolved{entry,..} if entry.status==RecoveryCheckpointStatus::Cancelled)
    );
    d.stop()?;
    let mut d = Host::start(&root, HostServices::default())?;
    assert_eq!(d.client()?.cmd(abandon)?, result);
    assert!(
        !queue(&mut d.client()?, false)?
            .entries
            .iter()
            .any(|e| e.turn_id == prior.turn_id)
    );
    d.stop()?;
    let db = rusqlite::Connection::open(root.parent().ok_or("root")?.join("db/main.sqlite"))?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM effects", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM recovery_resolutions", [], |r| r
            .get::<_, i64>(0))?,
        2
    );
    Ok(())
}
#[test]
fn wave_terminal_loss_resubscribe_and_restart() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let old = c.epoch()?;
    let job = terminal(&mut c, Some(d.client()?.direct()?), None)?;
    let topic = StreamTopic::PtyOutput {
        pty_session_id: job.clone(),
    };
    let mut stream = d.client()?;
    stream.sub("slow", topic.clone(), None)?;
    write(&mut c, &job, "printf 'begin\\n'\n")?;
    stream.event("slow", 1)?;
    // Leave the first subscription open without reading while the ring wraps.
    let command = "printf '%31417s' x | tr ' ' '\\001'; printf '界\\n'; printf '%41000s\\n' y; printf '%81000s\\n' z; printf 'end\\n'; exit 7\n";
    c.cmd(C::WritePtyInput {
        pty_session_id: job.clone(),
        data: command.into(),
        lane: PtyInputLane::Standard,
    })?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !children(d.0.id())?.is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(matches!(
        c.cmd(C::TerminatePtySession {
            pty_session_id: job.clone(),
            force: false
        })?,
        A::PtySessionTerminated { .. }
    ));
    drop(stream);
    let mut stream = d.client()?;
    stream.sub("resume", topic.clone(), Some(SafeU64::new(1)?))?;
    let ServerFrame::ResyncRequired {
        current_head_seq, ..
    } = stream.read()?
    else {
        return Err("gap".into());
    };
    let head = current_head_seq.get();
    assert!(head >= 8);
    stream.sub("recent", topic.clone(), Some(SafeU64::new(head - 3)?))?;
    let mut loss = 0;
    for n in head - 2..=head {
        match stream.event("recent", n)? {
            StreamPayload::PtyOutput {
                event:
                    E::OutputChunk {
                        backpressure: Some(v),
                        ..
                    },
            } => {
                assert!(v.truncated);
                loss += v.dropped_bytes.get();
            }
            StreamPayload::PtyOutput {
                event: E::Exited { exit_code, .. },
            } => assert_eq!(exit_code, Some(7)),
            _ => (),
        }
    }
    assert!(loss >= 81000);
    writeln!(
        std::io::stderr(),
        "slow PTY seq={head} reported loss={loss}"
    )?;
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut stream = d.client()?;
    assert!(stream.epoch()? > old);
    stream.sub("recent", topic, Some(current_head_seq))?;
    assert!(matches!(
        stream.read()?,
        ServerFrame::ResyncRequired {
            current_head_seq: SafeU64::ZERO,
            ..
        }
    ));
    d.stop()
}
#[test]
fn wave_native_turn_guards_managed_tree() -> Test {
    use hex_daemon::{
        auth::AppKey,
        transport::{Client, Reply, Request},
    };
    let h = home()?;
    let path = repo(h.path())?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let scope = bind(&mut c, &path)?;
    let A::WorktreeCreated { worktree } = c.cmd(C::CreateManagedWorktree {
        workspace_scope_id: scope.clone(),
        branch_name: "active".into(),
        base_ref: None,
        account_scope: None,
    })?
    else {
        return Err("tree".into());
    };
    d.stop()?;
    let managed = std::fs::read_dir(h.path().join(".hexagon-worktrees"))?
        .next()
        .ok_or("dir")??
        .path();
    let d = Daemon::in_directory(h.path(), &managed, false, false, None)?;
    let mut c = d.client()?;
    assert_eq!(bind(&mut c, &path)?, scope);
    let mut native = Client::connect(&d.1, &AppKey::new([42; 32]))?;
    assert!(matches!(
        native.request(&Request::Workspace {
            backends: vec![Backend::fresh()]
        })?,
        Reply::Rejected
    ));
    assert_eq!(bind(&mut c, &managed)?, scope);
    let Reply::Started(f) = native.request(&Request::Workspace {
        backends: vec![Backend::fresh()],
    })?
    else {
        return Err("active".into());
    };
    let id = worktree.worktree_id;
    let item = trees(&mut c, &scope)?
        .into_iter()
        .find(|w| w.worktree_id == id)
        .ok_or("missing")?;
    assert!(item.destructive_git_blocked && item.active_turn_count > 0);
    let marker = std::fs::read(managed.join(".git"))?;
    assert_eq!(
        reclaim(&mut c, &id, WorktreeReclaimStage::BeginQuiesce)?,
        WorktreeReclaimOutcome::RejectedSharedCheckout
    );
    assert_eq!(std::fs::read(managed.join(".git"))?, marker);
    assert_eq!(qa::branch(&managed)?, "active");
    assert_eq!(qa::branch(&path)?, "main");
    assert_eq!(bind(&mut c, &path)?, scope);
    assert!(matches!(
        reclaim(&mut c, &id, WorktreeReclaimStage::BeginQuiesce)?,
        WorktreeReclaimOutcome::RejectedActiveTurns { active_turns: 1 }
    ));
    assert!(
        c.call(C::SwitchWorktreeBranch {
            worktree_id: id,
            branch_name: "other".into()
        })?
        .is_err()
    );
    assert!(matches!(native.request(&Request::Cancel(f))?, Reply::Ok));
    d.stop()
}

#[test]
fn wave_workspace_process_groups_survive_views_and_end_on_shutdown() -> Test {
    let h = home()?;
    let root = h.path().join(".hexagon/v2/run");
    let d = Daemon::launch(h.path(), false)?;
    let scope = bind(&mut d.client()?, &project(&h)?)?;
    let id = terminal(&mut d.client()?, None, Some(scope.clone()))?;
    let mut stream = d.client()?;
    let topic = StreamTopic::PtyOutput {
        pty_session_id: id.clone(),
    };
    stream.sub("first", topic.clone(), None)?;
    write(&mut d.client()?, &id, "printf 'alive\\n'\n")?;
    stream.event("first", 1)?;
    stream.unsub("first")?;
    drop(stream);
    std::thread::sleep(Duration::from_millis(1100));
    let mut stream = d.client()?;
    stream.sub("second", topic, Some(SafeU64::new(1)?))?;
    write(
        &mut d.client()?,
        &id,
        "sleep 30 & printf 'group\\n'; wait\n",
    )?;
    stream.event("second", 2)?;
    let pids = children(d.0.id())?;
    assert!(pids.len() >= 2);
    assert!(matches!(
        d.client()?.cmd(C::TerminatePtySession {
            pty_session_id: id,
            force: true
        })?,
        A::PtySessionTerminated {
            cleanup: ProcessCleanupStatus::Confirmed,
            ..
        }
    ));
    assert!(matches!(
        stream.event("second", 3)?,
        StreamPayload::PtyOutput {
            event: E::Exited {
                exit_code: None,
                ..
            }
        }
    ));
    gone(&pids, &root)?;
    let id = terminal(&mut d.client()?, None, Some(scope))?;
    write(&mut d.client()?, &id, "sleep 30 & wait\n")?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let pids = loop {
        let p = children(d.0.id())?;
        if p.len() >= 2 {
            break p;
        }
        if Instant::now() >= deadline {
            return Err("child".into());
        }
    };
    d.stop()?;
    gone(&pids, &root)
}

#[test]
fn wave_scope_rollback_then_targeted_browser_and_pty_cleanup() -> Test {
    let h = home()?;
    let root = h.path().join(".hexagon/v2/run");
    let path = project(&h)?;
    let other = h.path().join("other");
    std::fs::create_dir(&other)?;
    let d = Daemon::launch(h.path(), false)?;
    let a = bind(&mut d.client()?, &path)?;
    let b = bind(&mut d.client()?, &other)?;
    d.stop()?;
    // Install a fault in the offline fixture. No second writer while serving.
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    db.execute_batch(&format!("CREATE TRIGGER rollback_one BEFORE DELETE ON workspace_bindings WHEN old.scope='{}' BEGIN SELECT RAISE(ABORT,'fixture'); END",b.as_str()))?;
    drop(db);
    let app = std::env::var_os("HEX_WAVE_BROWSER");
    if let Some(p) = app.as_ref() {
        std::os::unix::fs::symlink(
            p,
            h.path().join(".hexagon/v2/Google Chrome for Testing.app"),
        )?;
    }
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let scope = c.bind(&path)?;
    c.bind(&other)?;
    let survivor = terminal(&mut c, None, Some(b.clone()))?;
    let kept = children(d.0.id())?;
    assert!(!kept.is_empty());
    assert!(
        c.call(C::UnbindWorkspace {
            workspace_scope_id: b
        })?
        .is_err()
    );
    write(&mut c, &survivor, "printf 'keep\\n'\n")?;
    let bot_id = c.bots()?.remove(0).bot_id;
    let A::SessionCreated { session } = c.cmd(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: scope,
        title: None,
        is_instant: false,
    })?
    else {
        return Err("session".into());
    };
    let session_id = session.session_id;
    let open = C::OpenBrowserSession {
        session_id: session_id.clone(),
        viewport: None,
    };
    if app.is_some() {
        c.0.set_read_timeout(Some(Duration::from_secs(15)))?;
        c.cmd(open.clone())?;
    }
    let id = terminal(&mut c, Some(session_id), Some(a.clone()))?;
    let pids = children(d.0.id())?
        .into_iter()
        .filter(|pid| !kept.contains(pid))
        .collect::<Vec<_>>();
    assert!(pids.len() >= if app.is_some() { 2 } else { 1 });
    d.client()?.cmd(C::UnbindWorkspace {
        workspace_scope_id: a.clone(),
    })?;
    gone(&pids, &root)?;
    assert_eq!(bind(&mut c, &path)?, a);
    assert!(write(&mut c, &id, "pwd\n").is_err());
    assert!(c.call(open)?.is_err());
    write(&mut c, &survivor, "printf 'still here\\n'\n")?;
    d.stop()?;
    gone(&kept, &root)
}

#[test]
fn wave_secret_is_resolved_only_during_authorized_launch() -> Test {
    use McpServerControlAction::*;
    use hex_daemon::mcp::Credential;
    use std::sync::{Arc, Mutex, mpsc};
    let h = home()?;
    let (tx, rx) = mpsc::channel();
    let (go, release) = mpsc::channel();
    let release = Mutex::new(release);
    let vault = Credential::bind(
        hex_core::harness_primitives::SecretRefScheme::Keychain,
        "keychain:fixture",
        move |_| {
            tx.send(()).map_err(|_| hex_daemon::Error::Stopped)?;
            release
                .lock()
                .map_err(|_| hex_daemon::Error::Stopped)?
                .recv_timeout(Duration::from_secs(3))
                .map_err(|_| hex_daemon::Error::Timeout)?;
            Ok(zeroize::Zeroizing::new("inert-protected-marker".into()))
        },
    )?;
    let service = registration(
        HostServices::default(),
        "vault",
        None,
        &h.path().join("pid"),
        134217728,
        Some(Arc::new(vault)),
    )?;
    let mut d = Host::start(&h.path().join("runtime"), service)?;
    let mut c = d.client()?;
    let item = servers(&mut c, None)?.remove(0);
    let id = item.server_id;
    assert_eq!(
        c.call(C::ControlMcpServer {
            server_id: id.clone(),
            action: Enable { secret_ref: None }
        })?,
        Err(ErrorCode::Unauthorized)
    );
    let reference = item.secret_refs[0].clone();
    let mut forged = reference.clone();
    forged.credential_handle_id = Some("wrong".into());
    assert_eq!(
        c.call(C::ControlMcpServer {
            server_id: id.clone(),
            action: Enable {
                secret_ref: Some(forged)
            }
        })?,
        Err(ErrorCode::Unauthorized)
    );
    control(
        &mut c,
        &id,
        Enable {
            secret_ref: Some(reference),
        },
    )?;
    assert!(rx.try_recv().is_err());
    let mut action = d.client()?;
    action.send(&ClientFrame::Command {
        request_id: "wake".into(),
        command: C::ControlMcpServer {
            server_id: id.clone(),
            action: Wake,
        },
    })?;
    rx.recv_timeout(Duration::from_secs(2))?;
    assert!(matches!(
        servers(&mut c, None)?[0].state,
        McpServerState::Starting { .. }
    ));
    go.send(())?;
    let ack: ServerFrame = action.read()?;
    assert!(!serde_json::to_string(&ack)?.contains("inert-protected-marker"));
    let ServerFrame::CommandAck {
        result: A::McpServerUpdated { server },
        ..
    } = ack
    else {
        return Err("wake".into());
    };
    std::thread::sleep(Duration::from_millis(30));
    assert!(
        servers(&mut c, None)?[0].scale_to_zero_remaining_ms < server.scale_to_zero_remaining_ms
    );
    action.send(&ClientFrame::Command {
        request_id: "reclaim".into(),
        command: C::ControlMcpServer {
            server_id: id.clone(),
            action: Reclaim,
        },
    })?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if matches!(
            servers(&mut c, None)?[0].state,
            McpServerState::Draining { .. }
        ) {
            break;
        }
        if Instant::now() > deadline {
            return Err("drain".into());
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    assert!(
        matches!(action.read()?,ServerFrame::CommandAck{result:A::McpServerUpdated{server},..} if server.state==McpServerState::Dormant)
    );
    d.stop()
}

#[test]
fn wave_six_byte_escapes_and_multibyte_roundtrip() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = terminal(&mut c, Some(d.client()?.direct()?), None)?;
    let topic = StreamTopic::PtyOutput {
        pty_session_id: id.clone(),
    };
    let subscription = "\u{1}".repeat(128);
    let mut stream = d.client()?;
    stream.sub(&subscription, topic, None)?;
    write(
        &mut c,
        &id,
        "printf '%31417s' x | tr ' ' '\\001'; printf '界🙂\\n'; exit 0\n",
    )?;
    let mut rebuilt = String::new();
    let mut n = 0;
    let mut max = 0;
    loop {
        let frame: ServerFrame = stream.read()?;
        let bytes = serde_json::to_vec(&frame)?.len();
        max = max.max(bytes);
        assert!(bytes <= 60 * 1024);
        let ServerFrame::StreamEvent {
            seq,
            payload: StreamPayload::PtyOutput { event },
            ..
        } = frame
        else {
            return Err("event".into());
        };
        n += 1;
        assert_eq!(seq.get(), n);
        match event {
            E::OutputChunk {
                data, backpressure, ..
            } => {
                assert!(backpressure.is_none());
                rebuilt.push_str(&data);
            }
            E::Exited { exit_code, .. } => {
                assert_eq!(exit_code, Some(0));
                break;
            }
            _ => return Err("unexpected status".into()),
        }
    }
    assert!(n >= 5);
    assert!(rebuilt == format!("{}x界🙂\r\n", "\u{1}".repeat(31416)));
    writeln!(
        std::io::stderr(),
        "dense PTY max={max} frames={n} bytes={}",
        rebuilt.len()
    )?;
    d.stop()
}

#[test]
fn wave_managed_parent_exit_releases_resources() -> Test {
    // Interpose a controlled launcher, then deliberately close only that
    // launcher. An authenticated RPC remains open throughout the transition.
    let h = home()?;
    let root = h.path().join(".hexagon/v2/run");
    // Finish first-install migration before provisioning the pinned bundle.
    Daemon::launch(h.path(), false)?.stop()?;
    if let Some(app) = std::env::var_os("HEX_WAVE_BROWSER") {
        std::os::unix::fs::symlink(
            app,
            h.path().join(".hexagon/v2/Google Chrome for Testing.app"),
        )?;
    }
    let mut host = Command::new("/usr/bin/python3")
        .args([
            "-I",
            "-u",
            "-c",
            r#"import sys,subprocess
p=subprocess.Popen([sys.argv[1],sys.argv[2]],stdin=subprocess.PIPE,stdout=subprocess.DEVNULL)
p.stdin.write(bytes([42])*32)
p.stdin.close()
print(p.pid)
sys.stdin.read(1)
"#,
        ])
        .arg(env!("CARGO_BIN_EXE_hex-daemon"))
        .arg(&root)
        .env_clear()
        .env("HOME", h.path())
        .current_dir(h.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut line = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(host.stdout.take().ok_or("pid")?),
        &mut line,
    )?;
    let pid = line.trim().parse::<u32>()?;
    let socket = root.join("daemon.sock");
    let mut c = Peer::connect(&socket)?;
    let session = c.direct()?;
    terminal(&mut c, Some(session.clone()), None)?;
    if std::env::var_os("HEX_WAVE_BROWSER").is_some() {
        c.0.set_read_timeout(Some(Duration::from_secs(15)))?;
        c.cmd(C::OpenBrowserSession {
            session_id: session,
            viewport: None,
        })?;
    }
    let mut pids = children(pid)?;
    assert!(!pids.is_empty());
    pids.push(pid as i32);
    drop(host.stdin.take());
    assert!(host.wait()?.success());
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline
        && nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None).is_ok()
    {
        std::thread::sleep(Duration::from_millis(30));
    }
    assert!(!socket.exists());
    gone(&pids, &root)
}

#[test]
fn wave_ready_installation_cannot_be_substituted_in_request() -> Test {
    let Some(app) = std::env::var_os("HEX_WAVE_BROWSER") else {
        return Ok(());
    };
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let session_id = c.direct()?;
    std::os::unix::fs::symlink(
        app,
        h.path().join(".hexagon/v2/Google Chrome for Testing.app"),
    )?;
    c.0.set_read_timeout(Some(Duration::from_secs(15)))?;
    let reply = c.call(C::OpenBrowserSession {
        session_id: session_id.clone(),
        viewport: None,
    })?;
    if reply.is_ok() {
        c.cmd(C::CloseBrowserSession { session_id })?;
    }
    d.stop()?;
    assert_eq!(reply, Err(ErrorCode::BrowserUnavailable));
    Ok(())
}
#[test]
fn wave_viewport_before_dispatch_and_replay() -> Test {
    let Some(app) = std::env::var_os("HEX_WAVE_BROWSER") else {
        return Ok(());
    };
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let session_id = d.client()?.direct()?;
    d.stop()?;
    let file = h.path().join(".hexagon/v2/db/main.sqlite");
    std::os::unix::fs::symlink(
        app,
        h.path().join(".hexagon/v2/Google Chrome for Testing.app"),
    )?;
    let request = ClientFrame::Command {
        request_id: "open-with-size".into(),
        command: C::OpenBrowserSession {
            session_id: session_id.clone(),
            viewport: Some(BrowserViewport {
                width: 900,
                ..Default::default()
            }),
        },
    };
    rusqlite::Connection::open(&file)?.execute_batch("CREATE TRIGGER deny_debit BEFORE INSERT ON browser_dispatch BEGIN SELECT RAISE(ABORT,'fixture'); END")?;
    for phase in 0..3 {
        let d = Daemon::launch(h.path(), false)?;
        let mut c = d.client()?;
        c.0.set_read_timeout(Some(Duration::from_secs(15)))?;
        c.send(&request)?;
        let reply: ServerFrame = c.read()?;
        let ok = matches!(
            reply,
            ServerFrame::CommandAck {
                result: A::BrowserSessionOpened { .. },
                ..
            }
        );
        let pids = children(d.0.id())?;
        if ok {
            c.cmd(C::CloseBrowserSession {
                session_id: session_id.clone(),
            })?;
        }
        d.stop()?;
        assert_eq!(ok, phase == 1, "{phase} {reply:?}");
        assert_eq!(pids.is_empty(), phase != 1);
        let db = rusqlite::Connection::open(&file)?;
        if phase == 0 {
            db.execute_batch("DROP TRIGGER deny_debit")?;
        }
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM browser_dispatch WHERE state='dispatched'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            i64::from(phase != 0)
        );
    }
    Ok(())
}

fn abandon(entry: &RecoveryCheckpointSummary) -> C {
    C::ResolveRecoveryCheckpoint {
        command_id: entry.command_id.clone(),
        action_id: entry.action_id.clone(),
        decision: RecoveryHumanDecision::Abandon,
        new_command_id: None,
    }
}
#[test]
fn wave_two_reviews_one_abandon_keeps_other() -> Test {
    let h = home()?;
    let root = h.path().join("runtime");
    std::fs::create_dir(&root)?;
    std::fs::set_permissions(
        &root,
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
    )?;
    let db = Store::open(&root)?;
    let bot = db.bot(&[Backend::fresh()])?;
    let f = db.begin(db.session(Target::Direct(bot), None)?, bot)?;
    db.await_approval(f, Key::fresh())?;
    db.await_approval(f, Key::fresh())?;
    drop(db);
    let services = || {
        HostServices::default().with_review(|r| {
            matches!(
                r,
                HumanReview::Recovery {
                    decision: RecoveryHumanDecision::Abandon,
                    ..
                }
            )
        })
    };
    let mut d = Host::start(&root, services())?;
    let mut c = d.client()?;
    let rows = queue(&mut c, false)?.entries;
    assert_eq!(rows.len(), 2);
    let ack = c.cmd(abandon(&rows[0]))?;
    assert_eq!(ack, c.cmd(abandon(&rows[0]))?);
    assert_eq!(queue(&mut c, false)?.entries, rows[1..]);
    d.stop()?;
    let mut d = Host::start(&root, services())?;
    let mut c = d.client()?;
    assert_eq!(queue(&mut c, false)?.entries, rows[1..]);
    assert_eq!(ack, c.cmd(abandon(&rows[0]))?);
    c.cmd(abandon(&rows[1]))?;
    assert!(queue(&mut c, false)?.entries.is_empty());
    d.stop()
}
#[test]
fn wave_live_paused_review_resolves_without_replaying() -> Test {
    for confirm in [true, false] {
        let h = tempfile::tempdir()?;
        let (d, route) = super::live::native(h.path(), hex_daemon::platform::Agent::Codex)?;
        let mut c = d.client()?;
        let mut stream = d.client()?;
        let id = super::live::configure(&mut c, &[route])?;
        stream.sub("live", timeline(&id), None)?;
        c.chat(&id, "Unknown operation")?;
        let events = stream.turn("live", 1)?;
        assert!(events.iter().any(|e|matches!(e,StreamDeltaEvent::ToolEvent{receipt,..} if receipt.status==ToolExecutionStatus::OutcomeUnknown)));
        let row = queue(&mut c, false)?
            .entries
            .into_iter()
            .find(|e| e.session_id == id && e.has_unknown_external_write)
            .ok_or("live")?;
        let command = if confirm { resume(&row) } else { abandon(&row) };
        assert_eq!(c.call(command.clone())?, Err(ErrorCode::Unauthorized));
        d.stop()?;
        let root = h.path().join(".hexagon/v2/run");
        let mut d = Host::start(
            &root,
            HostServices::default()
                .with_review(move |r| matches!(r,HumanReview::Recovery{entry,..} if entry==&row)),
        )?;
        let mut c = d.client()?;
        let ack = c.cmd(command.clone())?;
        assert!(
            matches!(&ack,A::RecoveryCheckpointResolved{entry,..} if entry.has_unknown_external_write&&entry.status==if confirm{RecoveryCheckpointStatus::Completed}else{RecoveryCheckpointStatus::Cancelled})
        );
        assert_eq!(ack, c.cmd(command.clone())?);
        let snap = c.load(&id)?;
        assert!(!snap.summary.is_running && snap.active_turns.is_empty());
        d.stop()?;
        let mut d = Host::start(&root, HostServices::default())?;
        let mut c = d.client()?;
        assert_eq!(ack, c.cmd(command)?);
        assert_eq!(c.load(&id)?, snap);
        d.stop()?;
        let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM effects WHERE status='OutcomeUnknown' AND digest IS NULL",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM outbox_effects WHERE kind='live_start'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
    }
    Ok(())
}

#[test]
fn wave_unbind_keeps_cleaning_after_unconfirmed_group() -> Test {
    let h = home()?;
    let root = h.path().join("runtime");
    let socket = root.join("daemon.sock");
    let mut d = Host(
        socket,
        Some(std::thread::spawn(move || {
            hex_daemon::transport::serve_with_cleanup_check(&root, [42; 32], || false)
        })),
    );
    let mut c = d.client()?;
    let path = project(&h)?;
    let scope = bind(&mut c, &path)?;
    let one = terminal(&mut c, None, Some(scope.clone()))?;
    let two = terminal(&mut c, None, Some(scope.clone()))?;
    let ack = c.call(C::UnbindWorkspace {
        workspace_scope_id: scope.clone(),
    })?;
    assert_eq!(bind(&mut c, &path)?, scope);
    assert!(write(&mut c, &one, "pwd\n").is_err() && write(&mut c, &two, "pwd\n").is_err());
    let new = terminal(&mut c, None, Some(scope))?;
    write(&mut c, &new, "pwd\n")?;
    d.stop()?;
    assert_eq!(ack, Err(ErrorCode::UnknownSideEffectInFlight));
    Ok(())
}
#[test]
fn wave_pty_pending_text_never_overtaken_by_status() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = terminal(&mut c, Some(d.client()?.direct()?), None)?;
    let mut stream = d.client()?;
    stream.sub(
        "order",
        StreamTopic::PtyOutput {
            pty_session_id: id.clone(),
        },
        None,
    )?;
    write(
        &mut c,
        &id,
        "printf 'before界'; sleep .05; printf '\\033]7501;state=done:msg=b2s=\\007'; sleep .05; printf 'after🙂\\n'\n",
    )?;
    let first = stream.event("order", 1)?;
    let second = stream.event("order", 2)?;
    let third = stream.event("order", 3)?;
    write(
        &mut c,
        &id,
        "printf 'sk'; printf '\\033]7501;state=done:msg=b2s=\\007'; printf '%s\\n' '-ant-api03-1234567890abcdef'; exit 0\n",
    )?;
    let fourth = stream.event("order", 4)?;
    let fifth = stream.event("order", 5)?;
    assert!(
        matches!(fourth,StreamPayload::PtyOutput{event:E::OutputChunk{ref data,..}} if data=="[redacted]\n")
    );
    assert!(matches!(
        fifth,
        StreamPayload::PtyOutput {
            event: E::Osc7501 { .. }
        }
    ));
    d.stop()?;
    assert!(
        matches!(first,StreamPayload::PtyOutput{event:E::OutputChunk{ref data,..}} if data=="before界"),
        "{first:?}"
    );
    assert!(matches!(
        second,
        StreamPayload::PtyOutput {
            event: E::Osc7501 { .. }
        }
    ));
    assert!(
        matches!(third,StreamPayload::PtyOutput{event:E::OutputChunk{ref data,..}} if data=="after🙂\r\n")
    );
    Ok(())
}
struct CheckRows;
impl hex_daemon::scm::Http for CheckRows {
    async fn send(
        &self,
        r: hex_daemon::scm::HttpRequest,
    ) -> hex_daemon::scm::ApiResult<hex_daemon::scm::HttpResponse> {
        let mut rows = vec![
            serde_json::json!({"id":7,"name":"build","workflow_id":42,"run_attempt":2,"event":"push","started_at":"2026-09-01T12:00:00Z","status":"completed","conclusion":"cancelled"}),
            serde_json::json!({"id":8,"name":"build","workflow_id":42,"run_attempt":2,"event":"push","status":"queued","started_at":null}),
        ];
        if r.path.contains("page=2") {
            rows.reverse()
        }
        Ok(hex_daemon::scm::HttpResponse {
            status: 200,
            headers: vec![],
            body: serde_json::json!({"check_runs":rows})
                .to_string()
                .into_bytes(),
        })
    }
}
#[test]
fn wave_check_group_incomplete_time_orders_by_id() -> Test {
    let h = home()?;
    let account = ScmAccountScope {
        host: "local".into(),
        account_id: "fixture".into(),
    };
    let mut d = Host::start(
        &h.path().join("runtime"),
        HostServices::default().with_github(vec![(account.clone(), "o/r".into())], CheckRows),
    )?;
    for page in [1, 2] {
        let R::GitHubSummary { summary } = d.client()?.query(Q::FetchGitHubSummary {
            account_scope: account.clone(),
            repository: "o/r".into(),
            query: GitHubQueryKind::CheckRuns {
                commit_oid: "abc".into(),
                page,
            },
            priority: ScmRequestPriority::UserInitiated,
        })?
        else {
            return Err("checks".into());
        };
        assert_eq!(summary.check_runs.len(), 1);
        assert_eq!(summary.check_runs[0].run_id.get(), 8);
        assert_eq!(summary.check_runs[0].status, CheckRunStatus::Queued);
    }
    d.stop()
}

#[test]
fn wave_viewport_update_failure_explicitly_drains_and_fences_replay() -> Test {
    let Some(app) = std::env::var_os("HEX_WAVE_BROWSER") else {
        return Ok(());
    };
    let h = home()?;
    let root = h.path().join(".hexagon/v2/run");
    let d = Daemon::launch(h.path(), false)?;
    let session_id = d.client()?.direct()?;
    d.stop()?;
    let file = h.path().join(".hexagon/v2/db/main.sqlite");
    std::os::unix::fs::symlink(
        app,
        h.path().join(".hexagon/v2/Google Chrome for Testing.app"),
    )?;
    // Only the success receipt is faulted. A rejected viewport cannot
    // trigger this fault and an INSERT must still complete before opening.
    rusqlite::Connection::open(&file)?.execute_batch(
        "CREATE TRIGGER deny_success BEFORE UPDATE OF state ON browser_dispatch
         WHEN old.state='dispatching' AND new.state='dispatched'
         BEGIN SELECT RAISE(ABORT,'fixture'); END",
    )?;
    let request = ClientFrame::Command {
        request_id: "fault-after-resize".into(),
        command: C::OpenBrowserSession {
            session_id: session_id.clone(),
            viewport: Some(BrowserViewport {
                width: 900,
                ..Default::default()
            }),
        },
    };
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    c.0.set_read_timeout(Some(Duration::from_secs(15)))?;
    assert!(children(d.0.id())?.is_empty());
    c.send(&request)?;
    let start = Instant::now();
    let pids = loop {
        let pids = children(d.0.id())?;
        if !pids.is_empty() {
            break pids;
        }
        if start.elapsed() > Duration::from_secs(10) {
            return Err("browser did not launch".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(
        std::fs::read_dir(&root)?
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("hex-cdp-"))
    );
    let reply: ServerFrame = c.read()?;
    assert!(
        matches!(reply,ServerFrame::Error{error,..} if error.code==ErrorCode::UnknownSideEffectInFlight)
    );
    gone(&pids, &root)?;
    assert!(children(d.0.id())?.is_empty());
    writeln!(
        std::io::stderr(),
        "HEX_WAVE_BROWSER UPDATE failed pids={pids:?} reaped, profiles=0"
    )?;
    // Snapshot revision 1 is initially Closed. Opening, explicit Closing
    // and checked Closed each advance it. A drop-only path skips Closing.
    let mut view = d.client()?;
    view.sub("fault", StreamTopic::BrowserStatus { session_id }, None)?;
    let status = view.event("fault", 4)?;
    assert!(
        matches!(status,StreamPayload::BrowserStatus{event} if event.state==BrowserSessionLifecycleState::Closed && event.cleanup==Some(ProcessCleanupStatus::Confirmed))
    );
    let replay = |mut c: Peer| -> Test {
        c.send(&request)?;
        assert!(
            matches!(c.read()?,ServerFrame::Error{error,..} if error.code==ErrorCode::Conflict)
        );
        Ok(())
    };
    replay(d.client()?)?;
    assert!(children(d.0.id())?.is_empty());
    d.stop()?;
    {
        let db = rusqlite::Connection::open(&file)?;
        assert_eq!(
            db.query_row("SELECT state FROM browser_dispatch", [], |r| r
                .get::<_, String>(0))?,
            "dispatching"
        );
        db.execute_batch("DROP TRIGGER deny_success")?;
    }
    let d = Daemon::launch(h.path(), false)?;
    replay(d.client()?)?;
    assert!(children(d.0.id())?.is_empty());
    gone(&pids, &root)?;
    d.stop()
}
mod qa;

#[test]
fn inv_v410_sec10_partial_prompt_and_secret() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut peer = d.client()?;
    let A::PtySessionStarted { pty } = peer.cmd(C::StartPtySession {
        session_id: None,
        workspace_scope_id: None,
        dimensions: PtyDimensions { cols: 80, rows: 24 },
        initial_label: Some("interactive".into()),
    })?
    else {
        return Err("pty".into());
    };
    assert!(
        pty.title
            .is_some_and(|s| !s.is_empty() && s != "interactive")
    );
    let id = terminal(&mut peer, None, None)?;
    let mut stream = d.client()?;
    stream.sub(
        "idle",
        StreamTopic::PtyOutput {
            pty_session_id: id.clone(),
        },
        None,
    )?;
    let start = std::time::Instant::now();
    write(
        &mut peer,
        &id,
        "printf 'ready%% '; sleep 0.3; printf 'sk-abc'; sleep 0.2; printf '\\033[31mdefghijklmnop\\033[0m\\n'; exit\n",
    )?;
    let mut data = String::new();
    loop {
        let ServerFrame::StreamEvent {
            payload: StreamPayload::PtyOutput { event },
            ..
        } = stream.read()?
        else {
            return Err("unexpected event".into());
        };
        match event {
            E::OutputChunk { data: s, .. } => {
                if data.is_empty() {
                    assert!(
                        start.elapsed() <= std::time::Duration::from_millis(150),
                        "{:?}",
                        start.elapsed()
                    );
                    assert!(s.contains("ready% "));
                }
                data.push_str(&s);
            }
            E::Exited { .. } => break,
            _ => {}
        }
    }
    assert!(
        data.contains("[redacted]") && !data.contains("sk-abc") && !data.contains("defghi"),
        "{data:?}"
    );
    d.stop()
}
