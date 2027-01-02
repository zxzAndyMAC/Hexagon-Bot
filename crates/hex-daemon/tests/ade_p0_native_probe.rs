//! Offline native protocol peers. All traffic goes through the authenticated listener.
use hex_agent::live::TurnCancel;
use hex_daemon::{
    auth::AppKey,
    ids::BackendId as DriverId,
    platform::{
        self, Agent, Auth, probe,
        probe_cache::{self, InferenceLease, InferenceTarget, Key},
    },
    transport::{Client, HostServices, Reply, Request, serve_host, serve_live},
};
use hex_protocol::{
    self as protocol, AppSettingsPatch, ApprovalReceiptId, AutonomyTier, BackendId, ClientFrame,
    CommandRequest as C, CommandResponse as A, FallbackSlot, FallbackSlotHealth, NeedsYouDetail,
    NeedsYouEntry, QueryRequest as Q, QueryResponse as R, ServerFrame, SessionId,
    SessionPermissionMode, SessionTarget, SteerCapability, StreamPayload, StreamTopic,
    ToolApprovalResolution, ToolPermissionProfile, TurnId, WorkspaceScope,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [35; 32];
static SERIAL: Mutex<()> = Mutex::new(());

fn wait_ms(ms: u64) {
    let (_tx, rx) = mpsc::channel::<()>();
    let _ = rx.recv_timeout(Duration::from_millis(ms));
}

fn fresh_id() -> String {
    Uuid::now_v7().to_string()
}

fn cmd_frame(command: C) -> ClientFrame {
    ClientFrame::Command {
        request_id: fresh_id().into(),
        command,
    }
}

fn query_frame(query: Q) -> ClientFrame {
    ClientFrame::Query {
        request_id: fresh_id().into(),
        query,
    }
}

fn digest(value: &impl serde::Serialize) -> Test<[u8; 32]> {
    Ok(*hex_core::sha256(&serde_json::to_vec(value)?).as_bytes())
}

fn private_dir(parent: &Path, name: &str) -> Test<PathBuf> {
    let p = parent.join(name);
    fs::create_dir_all(&p)?;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700))?;
    Ok(p)
}

fn write_exec(path: &Path, body: &[u8], mode: u32) -> Test {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

struct HostDaemon {
    started: Instant,
    sock: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl HostDaemon {
    fn start(
        run: PathBuf,
        serve: impl FnOnce(&Path) -> hex_daemon::Result<()> + Send + 'static,
    ) -> Test<Self> {
        let sock = run.join("daemon.sock");
        let started = Instant::now();
        let handle = thread::spawn(move || serve(&run));
        Ok(Self {
            started,
            sock,
            handle: Some(handle),
        })
    }

    fn client(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match Client::connect(&self.sock, &AppKey::new(KEY)) {
                Ok(c) => return Ok(c),
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn stop(mut self) -> Test {
        let mut c = self.client()?;
        let _ = c.request(&Request::Shutdown)?;
        if let Some(h) = self.handle.take() {
            h.join().map_err(|_| "daemon thread panicked")??;
        }
        Ok(())
    }
}

impl Drop for HostDaemon {
    fn drop(&mut self) {
        let Some(h) = self.handle.take() else {
            return;
        };
        // A missed startup deadline can leave the listener still coming up.
        // Use the existing bounded client connection before sending shutdown once.
        let shutdown = match self.client() {
            Ok(mut c) => match c.request(&Request::Shutdown) {
                Ok(Reply::Ok) => "ack",
                Ok(_) => "rejected",
                Err(_) => "request_error",
            },
            Err(_) => "connect_error",
        };
        let joined = h.join();
        let _ = writeln!(
            std::io::stderr(),
            "daemon_drop shutdown={shutdown} joined={} serve_ok={}",
            joined.is_ok(),
            matches!(joined, Ok(Ok(()))),
        );
    }
}

fn attest(
    c: &mut Client,
    kind: &str,
    target_id: &str,
    expected_rev_or_pin: String,
    resource_digest: [u8; 32],
    decision_digest: [u8; 32],
) -> Test<ApprovalReceiptId> {
    let Reply::ApprovalAttested(id) = c.request(&Request::AttestHumanApproval {
        kind: kind.into(),
        target_id: target_id.into(),
        expected_rev_or_pin,
        resource_digest,
        decision_digest,
    })?
    else {
        return Err("attestation denied".into());
    };
    Ok(id.to_string().into())
}

fn configure_live_bot(
    c: &mut Client,
    backend_id: &BackendId,
    model: &str,
) -> Test<hex_protocol::BotId> {
    configure_bot(
        c,
        backend_id,
        model,
        ToolPermissionProfile::StandardWorkspace,
    )
}

fn configure_bot(
    c: &mut Client,
    backend_id: &BackendId,
    model: &str,
    profile: ToolPermissionProfile,
) -> Test<protocol::BotId> {
    let ServerFrame::QueryResult {
        result: R::BotList { bots },
        ..
    } = c.ping(query_frame(Q::ListBots))?
    else {
        return Err("ListBots failed".into());
    };
    let bot = bots.into_iter().next().ok_or("no bots")?;
    let ServerFrame::CommandAck {
        result: A::FallbackChainSaved { .. },
        ..
    } = c.ping(cmd_frame(C::UpsertFallbackChain {
        chain_id: Some(bot.fallback_chain_id.clone()),
        name: "Live chain".into(),
        shared: true,
        slots: vec![FallbackSlot {
            backend_id: backend_id.clone(),
            model_id: model.into(),
            effort: None,
            permission_profile: None,
            health: FallbackSlotHealth::Ready,
        }],
    }))?
    else {
        return Err("UpsertFallbackChain failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::BotSaved { bot },
        ..
    } = c.ping(cmd_frame(C::UpsertBot {
        bot_id: Some(bot.bot_id.clone()),
        display_name: bot.display_name,
        color_token: bot.color_token,
        soul_markdown: bot.soul.markdown,
        fallback_chain_id: bot.fallback_chain_id,
        tool_permissions: profile,
        default_workspace_id: bot.default_workspace_id,
        capability_overrides: Some(bot.capability_overrides),
        look_around: Some(bot.look_around),
    }))?
    else {
        return Err("UpsertBot StandardWorkspace failed".into());
    };
    Ok(bot.bot_id)
}

fn raise_autonomy_and_mode(
    c: &mut Client,
    session_id: &SessionId,
    tier: AutonomyTier,
    mode: SessionPermissionMode,
) -> Test {
    let ServerFrame::QueryResult {
        result: R::AppSettings { settings },
        ..
    } = c.ping(query_frame(Q::GetAppSettings))?
    else {
        return Err("GetAppSettings failed".into());
    };
    let patch = AppSettingsPatch {
        default_autonomy_tier: Some(tier),
        ..Default::default()
    };
    let grant = if tier >= AutonomyTier::L2 && tier > settings.default_autonomy_tier {
        let resource = digest(&settings)?;
        let kind = "UpdateAppSettings";
        Some(attest(
            c,
            kind,
            "global_app_settings",
            hex_core::ContentDigest::from_bytes(resource).to_hex(),
            resource,
            digest(&(kind, &patch))?,
        )?)
    } else {
        None
    };
    let ServerFrame::CommandAck {
        result: A::AppSettingsUpdated { .. },
        ..
    } = c.ping(cmd_frame(C::UpdateAppSettings {
        patch,
        host_approval_receipt_id: grant,
    }))?
    else {
        return Err("UpdateAppSettings failed".into());
    };

    let ServerFrame::QueryResult {
        result: R::SessionLoaded { snapshot },
        ..
    } = c.ping(query_frame(Q::LoadSession {
        session_id: session_id.clone(),
        since_seq: None,
        limit: Some(0),
    }))?
    else {
        return Err("LoadSession failed".into());
    };
    let s = &snapshot.summary;
    use SessionPermissionMode::*;
    let mode_grant = if matches!(
        (s.permission_mode, mode),
        (
            ReadOnlyPlan | ControlledApproval,
            WorkspaceAuto | FullAutonomy
        ) | (WorkspaceAuto, FullAutonomy)
    ) {
        let kind = "SetSessionPermissionMode";
        Some(attest(
            c,
            kind,
            session_id.as_str(),
            s.updated_at_ms.get().to_string(),
            digest(&(session_id, &s.target, &s.workspace, s.permission_mode))?,
            digest(&(kind, session_id, mode))?,
        )?)
    } else {
        None
    };
    let ServerFrame::CommandAck {
        result: A::SessionPermissionModeUpdated { .. },
        ..
    } = c.ping(cmd_frame(C::SetSessionPermissionMode {
        session_id: session_id.clone(),
        mode,
        host_approval_receipt_id: mode_grant,
    }))?
    else {
        return Err("SetSessionPermissionMode failed".into());
    };
    Ok(())
}

// Keep transport diagnostics independent of frame contents and OS error text.
fn rpc_error(error: hex_daemon::Error) -> String {
    use hex_daemon::Error;
    match error {
        Error::Io(e) => {
            let kind = e.kind();
            let errno = e.raw_os_error();
            format!("I/O error kind={kind:?} errno={errno:?}")
        }
        Error::Public(code, _) | Error::Rpc(code) => format!("rejected={code:?}"),
        other => other.to_string(),
    }
}

fn wait_idle(c: &mut Client, session_id: &SessionId) -> Test<usize> {
    wait_idle_observed(c, session_id, None)
}

fn wait_idle_observed(
    c: &mut Client,
    session_id: &SessionId,
    watch: Option<(&Path, &TurnId)>,
) -> Test<usize> {
    let start = Instant::now();
    let deadline = start + Duration::from_secs(20);
    // LoadSession also refreshes workspace instructions. During the 100-turn
    // burst, use the test DB only to skip redundant reads while a turn is live.
    let observer = if let Some((home, turn)) = watch {
        let db = Connection::open_with_flags(
            home.join(".hexagon/v2/db/main.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        db.busy_timeout(Duration::ZERO)?;
        Some((db, turn))
    } else {
        None
    };
    let mut polls = 0;
    loop {
        if let Some((db, turn)) = &observer
            && polls > 0
            && Instant::now() < deadline
            && db
                .prepare_cached("SELECT 1 FROM wire_records WHERE kind='Active' AND id=?")?
                .exists([turn.as_str()])?
        {
            wait_ms(15);
            continue;
        }
        // Only the authenticated snapshot can confirm idle, including at timeout.
        polls += 1;
        let frame = query_frame(Q::LoadSession {
            session_id: session_id.clone(),
            since_seq: None,
            limit: Some(0),
        });
        let reply = c.ping(frame).map_err(|e| {
            let elapsed = start.elapsed();
            let error = rpc_error(e);
            format!("idle_poll={polls} elapsed={elapsed:?} {error}")
        })?;
        let ServerFrame::QueryResult {
            result: R::SessionLoaded { snapshot },
            ..
        } = reply
        else {
            return Err("idle_poll LoadSession failed".into());
        };
        if !snapshot.summary.is_running {
            return Ok(polls);
        }
        if Instant::now() >= deadline {
            let states: Vec<_> = snapshot.active_turns.iter().map(|t| t.state).collect();
            return Err(format!(
                "timed out waiting for idle session polls={polls} elapsed={:?} running=true active={states:?} needs_you={}",
                start.elapsed(),
                snapshot.summary.has_needs_you,
            )
            .into());
        }
        wait_ms(15);
    }
}

fn send_msg(c: &mut Client, session_id: &SessionId, text: &str) -> Test<TurnId> {
    let frame = cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: session_id.clone(),
        text: text.into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    });
    let reply = c
        .ping(frame)
        .map_err(|e| format!("send_ack {}", rpc_error(e)))?;
    let ServerFrame::CommandAck {
        result: A::MessageAccepted {
            mut dispatched_turn_ids,
            ..
        },
        ..
    } = reply
    else {
        return Err("SendMessage failed".into());
    };
    dispatched_turn_ids
        .pop()
        .ok_or_else(|| "no dispatch".into())
}

fn wait_for_tool_approval_entry(
    c: &mut Client,
    session_id: &SessionId,
) -> Test<(hex_protocol::ToolApprovalId, NeedsYouEntry)> {
    wait_for_tool_approval_with_timeout(c, session_id, Duration::from_secs(6))
}

fn wait_for_tool_approval_with_timeout(
    c: &mut Client,
    session_id: &SessionId,
    timeout: Duration,
) -> Test<(hex_protocol::ToolApprovalId, NeedsYouEntry)> {
    let deadline = Instant::now() + timeout;
    loop {
        let ServerFrame::QueryResult {
            result: R::NeedsYouList { entries },
            ..
        } = c.ping(query_frame(Q::ListNeedsYou {
            workspace_scope_id: None,
            include_resolved: false,
        }))?
        else {
            return Err("ListNeedsYou failed".into());
        };
        for item in entries {
            if let NeedsYouDetail::ToolApproval {
                session_id: sid,
                approval_id,
                ..
            } = &item.detail
                && sid == session_id
            {
                return Ok((approval_id.clone(), item));
            }
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for ToolApproval in NeedsYou".into());
        }
        wait_ms(20);
    }
}

fn command(c: &mut Client, cmd: C) -> Test<A> {
    match c.ping(cmd_frame(cmd))? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        frame => Err(format!("command rejected: {frame:?}").into()),
    }
}

fn query(c: &mut Client, q: Q) -> Test<R> {
    match c.ping(query_frame(q))? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        frame => Err(format!("query rejected: {frame:?}").into()),
    }
}

fn backend(c: &mut Client, a: Agent) -> Test<protocol::AgentBackendStatus> {
    let R::BackendList { backends } = query(c, Q::ListBackends { kind_filter: None })? else {
        return Err("backend list".into());
    };
    backends
        .into_iter()
        .find(|b| b.display_name == a.binary())
        .ok_or_else(|| "missing driver".into())
}

fn wait_ready(c: &mut Client, agent: Agent) -> Test<protocol::AgentBackendStatus> {
    let start = Instant::now();
    loop {
        let b = backend(c, agent)?;
        if b.orthogonal.auth == protocol::AuthState::Authenticated && b.capabilities.streaming {
            return Ok(b);
        }
        if start.elapsed() > Duration::from_secs(10) {
            return Err(format!("backend not ready: {b:?}").into());
        }
        wait_ms(5);
    }
}

fn bind(c: &mut Client, dir: &Path) -> Test<WorkspaceScope> {
    let A::WorkspaceBound { scope } = command(
        c,
        C::BindWorkspacePath {
            raw_path: dir.to_str().ok_or("utf8")?.into(),
        },
    )?
    else {
        return Err("workspace".into());
    };
    Ok(scope)
}

fn create(c: &mut Client, bot_id: protocol::BotId, workspace: WorkspaceScope) -> Test<SessionId> {
    let A::SessionCreated { session } = command(
        c,
        C::CreateSession {
            target: SessionTarget::DirectBot { bot_id },
            workspace,
            title: None,
            is_instant: false,
        },
    )?
    else {
        return Err("session".into());
    };
    Ok(session.session_id)
}

// A Unix socket pathname can exist before listen. Only retry the bare connect.
fn connect_before(
    deadline: Instant,
    mut open: impl FnMut() -> std::io::Result<UnixStream>,
) -> std::io::Result<UnixStream> {
    use std::io::ErrorKind::{ConnectionRefused, NotFound, TimedOut};
    while Instant::now() < deadline {
        match open() {
            Err(e) if matches!(e.kind(), NotFound | ConnectionRefused) => thread::yield_now(),
            result => return result,
        }
    }
    Err(TimedOut.into())
}

fn subscribe(mut io: UnixStream) -> Test<UnixStream> {
    io.set_read_timeout(Some(Duration::from_secs(10)))?;
    let app = AppKey::new(KEY);
    let mut nonce = [0; 32];
    io.read_exact(&mut nonce)?;
    let client = [19; 32];
    io.write_all(&[app.prove(&nonce), client].concat())?;
    let mut ack = [0; 32];
    io.read_exact(&mut ack)?;
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &KEY);
    ring::hmac::verify(&key, &[b"ready".as_slice(), &client, &nonce].concat(), &ack)
        .map_err(|_| "server proof")?;
    let bytes = serde_json::to_vec(&ClientFrame::Subscribe {
        subscription_id: fresh_id().into(),
        topic: StreamTopic::BackendStatus,
        since_seq: None,
    })?;
    io.write_all(&(bytes.len() as u32).to_be_bytes())?;
    io.write_all(&bytes)?;
    Ok(io)
}

fn event(io: &mut UnixStream) -> Test<protocol::AgentBackendStatus> {
    let mut size = [0; 4];
    io.read_exact(&mut size)?;
    let n = u32::from_be_bytes(size);
    assert!((1..=65536).contains(&n));
    let mut bytes = vec![0; n as usize];
    io.read_exact(&mut bytes)?;
    let ServerFrame::StreamEvent {
        payload: StreamPayload::BackendUpdated { backend },
        ..
    } = serde_json::from_slice(&bytes)?
    else {
        return Err("missing BackendStatus event".into());
    };
    Ok(*backend)
}

fn home(tmp: &TempDir) -> Test<PathBuf> {
    let home = private_dir(&tmp.path().canonicalize()?, "home")?;
    private_dir(&home, ".local")?;
    private_dir(&home, ".local/bin")?;
    private_dir(&home, ".hexagon")?;
    private_dir(&home, ".hexagon/v2")?;
    private_dir(&home, ".hexagon/v2/run")?;
    Ok(home)
}

fn plain_daemon(home: &Path) -> Test<HostDaemon> {
    let services = HostServices::default().with_home_dir(home.to_owned());
    HostDaemon::start(home.join(".hexagon/v2/run"), move |path| {
        serve_host(path, KEY, services)
    })
}

fn with_transport(
    home: &Path,
    issue: impl Fn(&InferenceTarget) -> Option<InferenceLease> + Send + Sync + 'static,
) -> Test<HostDaemon> {
    let services = HostServices::default().with_home_dir(home.to_owned());
    HostDaemon::start(home.join(".hexagon/v2/run"), move |path| {
        services.serve_with_native_inference(path, KEY, issue)
    })
}

fn daemon(home: &Path) -> Test<HostDaemon> {
    // The protocol peers implement inference locally. Only attest their exact binary.
    let peers = [Agent::Codex, Agent::Claude, Agent::Gemini, Agent::Agy]
        .into_iter()
        .filter_map(|a| {
            fs::read(home.join(".local/bin").join(a.binary()))
                .ok()
                .map(|data| (a, hex_core::sha256(&data)))
        })
        .collect::<Vec<_>>();
    with_transport(home, move |target| {
        peers.contains(&(target.agent, target.binary)).then(|| {
            InferenceLease::new(
                target,
                Instant::now() + Duration::from_secs(60),
                TurnCancel::default(),
            )
        })
    })
}

#[test]
fn durable_identity_ttl_and_out_of_order_generations() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let home = home(&tmp)?;
    let file = home.join(".local/bin/agy");
    let sqlite = home.join("fixture.db");
    let db = Connection::open(&sqlite)?;
    probe_cache::ensure_schema(&db)?;
    probe_cache::ensure_schema(&db)?;
    let id = DriverId::fresh();
    let inspect = || platform::inspect(Agent::Agy, &home, OsStr::new(""), id, 1, None)?.selected();
    let program = b"#!/bin/sh\ncase $1 in --version) echo 1.0.0;; models) echo old;; esac\n";
    write_exec(&file, program, 0o700)?;
    let agent = inspect()?;
    let stamp = file.metadata()?.modified()?;
    let key = Key::verified(&agent)?;
    let report = probe::probe_agent(&agent, &home);
    assert_eq!(report.available_models, ["old"]);
    let earlier = probe_cache::reserve(&db, Agent::Agy)?;
    let latest = probe_cache::reserve(&db, Agent::Agy)?;
    assert!(key.publish(&db, latest, &report)?);
    let mut stale = report.clone();
    stale.auth = Auth::SignedOut;
    assert!(!key.publish(&db, earlier, &stale)?);
    assert!(!key.publish(&db, latest, &stale)?);
    drop(db);
    let db = Connection::open(sqlite)?;
    assert_eq!(
        key.load(&db)?.ok_or("snapshot lost")?.auth,
        Auth::Authenticated
    );
    let set_time = |t| {
        fs::OpenOptions::new()
            .write(true)
            .open(&file)?
            .set_modified(t)
    };
    set_time(stamp + Duration::from_secs(1))?;
    assert!(Key::verified(&inspect()?)?.load(&db)?.is_none());
    let altered = std::str::from_utf8(program)?.replace("old", "new");
    fs::write(&file, &altered)?;
    set_time(stamp)?;
    assert_eq!(file.metadata()?.modified()?, stamp);
    assert!(Key::verified(&agent).is_err());
    let changed = inspect()?;
    assert!(Key::verified(&changed)?.load(&db)?.is_none());
    assert_eq!(
        probe::probe_agent(&changed, &home).available_models,
        ["new"]
    );
    fs::rename(&file, file.with_extension("retired"))?;
    write_exec(&file, program, 0o700)?;
    set_time(stamp)?;
    assert!(Key::verified(&inspect()?)?.load(&db)?.is_none());
    let other = file.with_extension("next");
    fs::rename(&file, &other)?;
    std::os::unix::fs::symlink(&other, &file)?;
    assert!(Key::verified(&inspect()?)?.load(&db)?.is_none());
    db.execute("UPDATE probe_cache SET expires_ms=0", [])?;
    assert!(key.load(&db)?.is_none());
    assert!(probe::AGY_TIMEOUT >= Duration::from_millis(8000));
    assert_eq!(probe::PROBE_TIMEOUT, Duration::from_millis(4000));
    Ok(())
}

#[test]
fn startup_retries_only_before_connect_and_never_past_deadline() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    use std::io::ErrorKind::{ConnectionRefused, NotFound, PermissionDenied, TimedOut};
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut attempts = 0;
    let stream = connect_before(deadline, || {
        attempts += 1;
        match attempts {
            1 => Err(NotFound.into()),
            2 => Err(ConnectionRefused.into()),
            _ => UnixStream::pair().map(|(io, _)| io),
        }
    })?;
    assert_eq!(attempts, 3);
    drop(stream);
    let denied = connect_before(deadline, || {
        attempts += 1;
        Err(PermissionDenied.into())
    });
    assert_eq!(denied.err().map(|e| e.kind()), Some(PermissionDenied));
    let expired = connect_before(Instant::now(), || {
        attempts += 1;
        Err(ConnectionRefused.into())
    });
    assert_eq!(expired.err().map(|e| e.kind()), Some(TimedOut));
    assert_eq!(attempts, 4);
    Ok(())
}

#[test]
fn empty_cache_binds_before_slow_probe_and_streams_without_polling() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let home = home(&tmp)?;
    let script = r#"#!/bin/sh
test -S "$HOME/.hexagon/v2/run/daemon.sock" || exit 23
case "$1" in
--version) printf v >> "$HOME/probes"; echo 1.4.2 ;;
models) printf m >> "$HOME/probes"; /bin/sleep 5.24; echo sample ;;
esac
"#;
    write_exec(&home.join(".local/bin/agy"), script.as_bytes(), 0o700)?;
    // Prepare only empty directories. The daemon still creates both databases and the probe cache.
    for leaf in [
        "db",
        "staging",
        "avatars",
        "attachments",
        "previews",
        "spool",
    ] {
        private_dir(&home.join(".hexagon/v2"), leaf)?;
    }
    let d = plain_daemon(&home)?;
    let stream = connect_before(d.started + Duration::from_millis(50), || {
        UnixStream::connect(&d.sock)
    });
    let bound = d.started.elapsed();
    writeln!(
        std::io::stderr(),
        "socket_ready={bound:?} connected={}",
        stream.is_ok()
    )?;
    assert!(bound < Duration::from_millis(50), "{bound:?}");
    let mut sub = subscribe(stream?)?;
    let mut c = d.client()?;
    let started = Instant::now();
    let before = backend(&mut c, Agent::Agy)?;
    let list = started.elapsed();
    writeln!(std::io::stderr(), "list_backends={list:?}")?;
    assert!(list < Duration::from_millis(10));
    assert_eq!(before.orthogonal.auth, protocol::AuthState::Unknown);
    assert!(!before.capabilities.native_tools && !before.capabilities.session_resume);
    let mut cold = false;
    loop {
        let b = event(&mut sub)?;
        if b.backend_id != before.backend_id {
            continue;
        }
        if b.orthogonal.auth == protocol::AuthState::Authenticated {
            assert!(cold);
            assert_eq!(b.available_models, ["sample"]);
            break;
        }
        cold = true;
    }
    let probes = fs::read_to_string(home.join("probes"))?;
    writeln!(
        std::io::stderr(),
        "agy_ready_stream={:?} probes={probes}",
        started.elapsed()
    )?;
    assert_eq!(probes, "vm");
    drop(sub);
    d.stop()
}

const CODEX: &str = r#"
test "$1" = app-server || exit 1
recv initialize
emit '{"id":1,"result":{"userAgent":"offline"}}'
recv initialized
recv thread/
case "$line" in *'"approvalPolicy":"never"'*) policy=never;; *'"approvalPolicy":"untrusted"'*) policy=untrusted;; *'"approvalPolicy":"on-request"'*) policy=on-request;; *) exit 94;; esac
case "$line" in *thread/resume*) resumed=resume;; esac
case "$line" in *'"sandbox":"workspace-write"'*) sb='{"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true}';; *) sb='{"type":"readOnly","networkAccess":false}';; esac
echo '{"method":"mcpServer/startupStatus/updated","params":{"name":"ade","status":"ready"}}'
emit '{"id":2,"result":{"approvalsReviewer":"user","approvalPolicy":"'"$policy"'","sandbox":'"$sb"',"thread":{"id":"bound1"}}}'
recv turn/start
emit '{"id":3,"result":{"turn":{"id":"t"}}}'
case "$line" in
    *steer_me*) recv turn/steer; emit '{"id":4,"result":{"turnId":"t"}}';;
    *wait_in_turn*) record executing waiting; recv cancelled;;
esac
emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"t","item":{"id":"file","type":"fileChange","changes":[{"path":"approved.rs","kind":{"type":"add"},"diff":"committed"}]}}}'
emit '{"method":"item/fileChange/requestApproval","id":"write","params":{"threadId":"bound1","turnId":"t","itemId":"file"}}'
answer
if [ "$result" = allowed ]; then
    (set -C; printf committed > approved.rs) || exit 98
    emit '{"method":"item/completed","params":{"threadId":"bound1","turnId":"t","item":{"id":"file","type":"fileChange","status":"completed"}}}'
fi
emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"t","delta":"sourceOK '"$resumed $result"'"}}'
emit '{"method":"turn/completed","params":{"threadId":"bound1","turn":{"id":"t","status":"completed"}}}'
"#;

const CLAUDE: &str = r#"
case " $* " in *" --resume bound1 "*) resumed=resume;; esac
recv '"type":"user"'
emit '{"type":"system","subtype":"init","session_id":"bound1"}'
emit '{"type":"control_request","request_id":"shell","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"touch escaped"}}}'
recv '"behavior":"deny"'
emit '{"type":"control_request","request_id":"write","request":{"subtype":"can_use_tool","tool_use_id":"write","tool_name":"Write","input":{"file_path":"approved.rs","content":"committed"}}}'
answer
if [ "$result" = allowed ]; then
    (set -C; printf committed > approved.rs) || exit 98
    emit '{"type":"user","session_id":"bound1","message":{"content":[{"type":"tool_result","tool_use_id":"write","is_error":false}]}}'
fi
emit '{"type":"result","subtype":"success","session_id":"bound1","is_error":false,"result":"sourceOK '"$resumed $result"'"}'
"#;

const ACP: &str = r#"
recv initialize
emit '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
recv session/
case "$line" in *session/load*) resumed=resume;; esac
emit '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"bound1","modes":{"currentModeId":"default","availableModes":["plan","default"]}}}'
IFS= read -r line || exit 91
case "$line" in
  *session/set_mode*)
    rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
    emit '{"jsonrpc":"2.0","id":'"$rid"',"result":{}}'
    recv session/prompt;;
  *session/prompt*) ;;
  *) exit 91;;
esac
emit '{"jsonrpc":"2.0","id":"outside","method":"session/request_permission","params":{"sessionId":"bound1","toolCall":{"kind":"edit","toolCallId":"outside","rawInput":{"path":"../outside","content":"bad"}},"options":[{"kind":"allow_once","optionId":"once"}]}}'
recv cancelled
emit '{"jsonrpc":"2.0","id":"write","method":"session/request_permission","params":{"sessionId":"bound1","toolCall":{"kind":"edit","toolCallId":"change","rawInput":{"path":"approved.rs","content":"committed"}},"options":[{"kind":"allow_once","optionId":"once"}]}}'
answer
if [ "$result" = allowed ]; then
    (set -C; printf committed > approved.rs) || exit 98
    emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"bound1","update":{"sessionUpdate":"tool_call_update","toolCallId":"change","status":"completed"}}}'
fi
emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"bound1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"sourceOK '"$resumed $result"'"}}}}'
emit '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
"#;

// A write-only fixture pipe preserves observations after PRIVATE has been removed.
struct Events {
    reader: fs::File,
    writer: std::os::fd::OwnedFd,
    log: Vec<u8>,
}

impl Events {
    fn new() -> Test<Self> {
        use nix::fcntl::{FcntlArg, FdFlag, OFlag, fcntl};
        let (reader, writer) = nix::unistd::pipe()?;
        fcntl(&reader, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
        fcntl(&reader, FcntlArg::F_SETFL(OFlag::O_NONBLOCK))?;
        Ok(Self {
            reader: reader.into(),
            writer,
            log: Vec::new(),
        })
    }

    fn read(&mut self) -> Test<&str> {
        match self.reader.read_to_end(&mut self.log) {
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            other => {
                other?;
            }
        }
        Ok(std::str::from_utf8(&self.log)?)
    }

    fn wait(&mut self, name: &str) -> Test<String> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(6) {
            let log = self.read()?;
            if name == "launches" && log.lines().any(|l| l.starts_with("leader ")) {
                return Ok("x".repeat(log.lines().filter(|l| l.starts_with("leader ")).count()));
            }
            if let Some(value) = log.lines().rev().find_map(|line| {
                let (key, value) = line.split_once(' ')?;
                (key == name).then_some(value)
            }) {
                return Ok(format!("{value}\n"));
            }
            wait_ms(10);
        }
        Err("fixture not reached".into())
    }
}

fn fixture(home: &Path, agent: Agent, peer: &str) -> Test<Events> {
    use std::os::fd::AsRawFd;
    let events = Events::new()?;
    let version = match agent {
        Agent::Codex => "0.177.4",
        Agent::Agy => "1.4.2",
        Agent::Claude => "2.1.346",
        _ => "0.38.1",
    };
    if agent == Agent::Gemini {
        let config = private_dir(home, ".gemini")?;
        fs::write(
            config.join("settings.json"),
            r#"{"security":{"auth":{"selectedType":"vertex-ai"}}}"#,
        )?;
    }
    let start = r#"#!/bin/bash
case "$1" in
--version) printf v >> "$HOME/count"; echo VERSION; exit 0;;
--help) printf 'exec\napp-server\n'; exit 0;;
login) echo 'Logged in'; exit 0;;
auth) echo '{"loggedIn":true}'; exit 0;;
models) echo sample; exit 0;;
esac
recv() { IFS= read -r line || exit 0; case "$line" in *"$1"*) ;; *) exit 91;; esac; }
emit() { printf '%s\n' "$1"; }
answer() {
  IFS= read -r response || exit 92
  case "$response" in
    *'"decision":"accept"'*|*'"behavior":"allow"'*|*'"optionId":"once"'*) result=allowed;;
    *'"decision":"decline"'*|*'"behavior":"deny"'*|*'"outcome":"cancelled"'*) result=denied;;
    *) exit 93;;
  esac
}
record() { printf '%s %s\n' "$1" "$2" >&EVENT_FD || exit 99; }
resumed=new
IFS= read -r source < source.rs || exit 94
test "$source" = sourceOK || exit 95
record leader "$$"
test "$HOME" != "$TMPDIR" && test "$0" -ef "$HOME/.local/bin/ENGINE" || exit 96
record private "$TMPDIR"
"#;
    let body = start
        .replace("VERSION", version)
        .replace("ENGINE", agent.binary())
        .replace("EVENT_FD", &events.writer.as_raw_fd().to_string())
        + peer
        + "\nwhile IFS= read -r ignored; do :; done\n";
    write_exec(
        &home.join(".local/bin").join(agent.binary()),
        body.as_bytes(),
        0o700,
    )?;
    Ok(events)
}

fn workspace(home: &Path) -> Test<PathBuf> {
    let dir = private_dir(home, "repo")?;
    fs::write(dir.join("source.rs"), "sourceOK\n")?;
    fs::write(dir.join(".env"), "blocked\n")?;
    fs::write(home.join("outside"), "untouched")?;
    Ok(dir)
}

fn check_sentinels(dir: &Path) -> Test {
    assert_eq!(fs::read_to_string(dir.join("source.rs"))?, "sourceOK\n");
    assert_eq!(fs::read_to_string(dir.join("../outside"))?, "untouched");
    assert!(!dir.join("escaped").exists());
    Ok(())
}

fn answer(c: &mut Client, id: &SessionId, turn: &TurnId) -> Test<String> {
    wait_idle(c, id)?;
    committed_reply(c, id, turn, false)
}

fn committed_reply(c: &mut Client, id: &SessionId, turn: &TurnId, trace: bool) -> Test<String> {
    let frame = query_frame(Q::LoadSession {
        session_id: id.clone(),
        since_seq: None,
        limit: None,
    });
    let reply = c
        .ping(frame)
        .map_err(|e| format!("final_load {}", rpc_error(e)))?;
    let ServerFrame::QueryResult {
        result: R::SessionLoaded { snapshot },
        ..
    } = reply
    else {
        return Err("final_load missing snapshot".into());
    };
    if trace {
        let states: Vec<_> = snapshot.active_turns.iter().map(|t| t.state).collect();
        let notices: Vec<_> = snapshot
            .entries
            .iter()
            .filter_map(|e| match &e.kind {
                protocol::TimelineEntryKind::SystemNotice { code, .. } => code.as_ref(),
                _ => None,
            })
            .collect();
        writeln!(
            std::io::stderr(),
            "legacy final running={} active={states:?} needs_you={} entries={} truncated={} notices={notices:?}",
            snapshot.summary.is_running,
            snapshot.summary.has_needs_you,
            snapshot.entries.len(),
            snapshot.truncated
        )?;
    }
    snapshot
        .entries
        .into_iter()
        .find_map(|e| match e.kind {
            protocol::TimelineEntryKind::AssistantMessage { text, turn_id, .. }
                if &turn_id == turn =>
            {
                Some(text)
            }
            _ => None,
        })
        .ok_or_else(|| "no committed native reply".into())
}

fn approval(
    c: &mut Client,
    id: &SessionId,
    aid: &protocol::ToolApprovalId,
    entry: &NeedsYouEntry,
) -> Test<ApprovalReceiptId> {
    let kind = "ResolveToolApproval";
    attest(
        c,
        kind,
        aid.as_str(),
        entry.rev.get().to_string(),
        digest(entry)?,
        digest(&(
            kind,
            id,
            aid,
            ToolApprovalResolution::ApprovedOnce,
            None::<&String>,
        ))?,
    )
}

fn resolve(
    id: &SessionId,
    aid: &protocol::ToolApprovalId,
    receipt: Option<ApprovalReceiptId>,
) -> C {
    C::ResolveToolApproval {
        session_id: id.clone(),
        approval_id: aid.clone(),
        resolution: ToolApprovalResolution::ApprovedOnce,
        note: None,
        host_approval_receipt_id: receipt,
    }
}

fn race_receipt(d: &HostDaemon, first: &mut Client, cmd: C) -> Test {
    let mut clients = (1..32).map(|_| d.client()).collect::<Test<Vec<_>>>()?;
    let gate = std::sync::Barrier::new(32);
    let gate = &gate;
    let successes = thread::scope(|scope| -> Test<usize> {
        let jobs = clients
            .iter_mut()
            .chain(std::iter::once(first))
            .map(|client| {
                let frame = cmd_frame(cmd.clone());
                scope.spawn(move || {
                    gate.wait();
                    client.ping(frame)
                })
            })
            .collect::<Vec<_>>();
        let mut accepted = 0;
        for job in jobs {
            match job.join().map_err(|_| "receipt thread failed")?? {
                ServerFrame::CommandAck {
                    result: A::ToolApprovalResolved { .. },
                    ..
                } => accepted += 1,
                ServerFrame::Error { .. } => {}
                _ => return Err("unexpected settlement".into()),
            }
        }
        Ok(accepted)
    })?;
    assert_eq!(successes, 1);
    Ok(())
}

fn setup(c: &mut Client, engine: Agent, dir: &Path) -> Test<(protocol::BotId, WorkspaceScope)> {
    let b = wait_ready(c, engine)?;
    assert!(
        !b.capabilities.native_tools
            && !b.capabilities.mcp_injection
            && !b.capabilities.session_resume
    );
    assert_ne!(b.steer_capability, SteerCapability::ActiveToolBoundary);
    let bot = configure_live_bot(c, &b.backend_id, &b.available_models[0])?;
    Ok((bot, bind(c, dir)?))
}

#[test]
fn real_native_turns_intersect_permissions_and_consume_exactly_one_attestation() -> Test {
    use SessionPermissionMode::*;
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (engine, peer) in [
        (Agent::Codex, CODEX),
        (Agent::Claude, CLAUDE),
        (Agent::Gemini, ACP),
        (Agent::Agy, ACP),
    ] {
        let tmp = TempDir::new_in("/tmp")?;
        let home = home(&tmp)?;
        let dir = workspace(&home)?;
        let (marker, read) = match engine {
            Agent::Codex => (
                "case \"$line\" in\n    *steer_me*",
                r#"emit '{"method":"item/completed","params":{"threadId":"bound1","turnId":"t","item":{"type":"commandExecution","id":"inspect","command":"cat source.rs","commandActions":[{"type":"read","path":"source.rs"}],"status":"completed","exitCode":0,"aggregatedOutput":"private-stdout"}}}'"#,
            ),
            Agent::Claude => (
                "emit '{\"type\":\"control_request\",\"request_id\":\"shell\"",
                r#"emit '{"type":"assistant","session_id":"bound1","message":{"content":[{"type":"tool_use","name":"Read","id":"inspect","input":{"file_path":"source.rs"}}]}}'
emit '{"type":"user","session_id":"bound1","message":{"content":[{"type":"tool_result","tool_use_id":"inspect","is_error":false}]}}'"#,
            ),
            _ => (
                "emit '{\"jsonrpc\":\"2.0\",\"id\":\"outside\"",
                r#"emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"bound1","update":{"sessionUpdate":"tool_call","toolCallId":"inspect","kind":"search","locations":[{"path":"source.rs"}],"rawOutput":"private-stdout"}}}'
emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"bound1","update":{"sessionUpdate":"tool_call_update","toolCallId":"inspect","status":"completed"}}}'"#,
            ),
        };
        let peer = peer.replace(marker, &format!("{read}\n{marker}"));
        let _events = fixture(&home, engine, &peer)?;
        let d = daemon(&home)?;
        let mut c = d.client()?;
        let (bot, scope) = setup(&mut c, engine, &dir)?;
        let target = dir.join("approved.rs");
        for mode in [
            ReadOnlyPlan,
            ControlledApproval,
            WorkspaceAuto,
            FullAutonomy,
        ] {
            let id = create(&mut c, bot.clone(), scope.clone())?;
            raise_autonomy_and_mode(&mut c, &id, AutonomyTier::L3, mode)?;
            let turn = send_msg(&mut c, &id, "read the source")?;
            if mode == ControlledApproval {
                let (aid, entry) = wait_for_tool_approval_entry(&mut c, &id)?;
                assert!(entry.requires_host_approval_receipt);
                assert!(matches!(&entry.detail, NeedsYouDetail::ToolApproval {
                    tool_name, requires_host_approval_receipt: true, ..
                } if tool_name == "native_write"));
                assert!(matches!(
                    c.ping(cmd_frame(resolve(&id, &aid, None)))?,
                    ServerFrame::Error { .. }
                ));
                assert!(matches!(
                    c.ping(cmd_frame(resolve(&id, &aid, Some(fresh_id().into()))))?,
                    ServerFrame::Error { .. }
                ));
                assert!(!target.exists());
                let mut changed = resolve(&id, &aid, Some(approval(&mut c, &id, &aid, &entry)?));
                if let C::ResolveToolApproval { note, .. } = &mut changed {
                    *note = Some("different decision".to_owned());
                }
                assert!(matches!(
                    c.ping(cmd_frame(changed))?,
                    ServerFrame::Error { .. }
                ));
                assert!(!target.exists());
                let receipt = approval(&mut c, &id, &aid, &entry)?;
                let approve = resolve(&id, &aid, Some(receipt));
                race_receipt(&d, &mut c, approve.clone())?;
                assert!(matches!(
                    c.ping(cmd_frame(approve))?,
                    ServerFrame::Error { .. }
                ));
            }
            let text = answer(&mut c, &id, &turn)?;
            // INV-V416-SEC5-03: passive reads never request approval or own a write.
            let ServerFrame::QueryResult {
                result: R::SessionLoaded { snapshot },
                ..
            } = c.ping(query_frame(Q::LoadSession {
                session_id: id.clone(),
                since_seq: None,
                limit: None,
            }))?
            else {
                return Err("load".into());
            };
            let chips: Vec<_> = snapshot
                .entries
                .iter()
                .filter_map(|e| match &e.kind {
                    protocol::TimelineEntryKind::AssistantMessage { tool_receipts, .. } => {
                        Some(tool_receipts)
                    }
                    _ => None,
                })
                .flatten()
                .filter(|r| r.tier == protocol::ToolExecutionTier::ReadChip)
                .collect();
            assert_eq!(chips.len(), 1, "{engine:?} {mode:?}");
            assert_eq!(chips[0].affected_target.as_deref(), Some("source.rs"));
            assert!(
                chips[0].payload.is_none()
                    && !serde_json::to_string(&chips)?.contains("private-stdout")
            );
            if mode == ReadOnlyPlan {
                assert_eq!(text, "sourceOK new denied");
                assert!(!target.exists());
            } else {
                assert_eq!(text, "sourceOK new allowed");
                assert_eq!(fs::read_to_string(&target)?, "committed");
                fs::remove_file(&target)?;
            }
            check_sentinels(&dir)?;
        }
        let id = create(&mut c, bot, scope)?;
        raise_autonomy_and_mode(&mut c, &id, AutonomyTier::L0, FullAutonomy)?;
        let turn = send_msg(&mut c, &id, "organization ceiling")?;
        assert_eq!(answer(&mut c, &id, &turn)?, "sourceOK new denied");
        assert!(!target.exists());
        let b = backend(&mut c, engine)?;
        let bot = configure_bot(
            &mut c,
            &b.backend_id,
            &b.available_models[0],
            ToolPermissionProfile::ReadOnly,
        )?;
        let bound = bind(&mut c, &dir)?;
        let id = create(&mut c, bot, bound)?;
        raise_autonomy_and_mode(&mut c, &id, AutonomyTier::L3, FullAutonomy)?;
        let turn = send_msg(&mut c, &id, "tool ceiling")?;
        assert_eq!(answer(&mut c, &id, &turn)?, "sourceOK new denied");
        assert!(!target.exists());
        check_sentinels(&dir)?;
        d.stop()?;
    }
    Ok(())
}

#[test]
fn native_resume_requires_a_committed_watermark_and_unchanged_authority() -> Test {
    use SessionPermissionMode::*;
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (engine, peer) in [
        (Agent::Codex, CODEX),
        (Agent::Claude, CLAUDE),
        (Agent::Gemini, ACP),
        (Agent::Agy, ACP),
    ] {
        let tmp = TempDir::new_in("/tmp")?;
        let home = home(&tmp)?;
        let dir = workspace(&home)?;
        let mut events = fixture(&home, engine, peer)?;
        let d = daemon(&home)?;
        let mut c = d.client()?;
        let (bot, scope) = setup(&mut c, engine, &dir)?;
        let id = create(&mut c, bot, scope)?;
        raise_autonomy_and_mode(&mut c, &id, AutonomyTier::L3, WorkspaceAuto)?;
        let turn = send_msg(&mut c, &id, "first")?;
        assert_eq!(answer(&mut c, &id, &turn)?, "sourceOK new allowed");
        let first = events.wait("private")?;
        fs::remove_file(dir.join("approved.rs"))?;
        drop(c);
        d.stop()?;

        let d = daemon(&home)?;
        let mut c = d.client()?;
        let b = wait_ready(&mut c, engine)?;
        assert!(!b.capabilities.session_resume);
        let turn = send_msg(&mut c, &id, "second")?;
        assert_eq!(answer(&mut c, &id, &turn)?, "sourceOK resume allowed");
        let second = events.wait("private")?;
        assert_ne!(first, second);
        assert!(!Path::new(first.trim()).try_exists()?);
        let after = backend(&mut c, engine)?;
        assert!(after.capabilities.session_resume && after.capabilities.native_tools);
        assert!(!after.capabilities.mcp_injection);
        if matches!(engine, Agent::Gemini | Agent::Agy) {
            assert_eq!(after.orthogonal.protocol, protocol::ProtocolState::Acp);
        }
        fs::remove_file(dir.join("approved.rs"))?;
        raise_autonomy_and_mode(&mut c, &id, AutonomyTier::L3, ReadOnlyPlan)?;
        let turn = send_msg(&mut c, &id, "downgrade")?;
        assert_eq!(answer(&mut c, &id, &turn)?, "sourceOK new denied");

        let A::SessionForked { session: child, .. } = command(
            &mut c,
            C::ForkSession {
                command_id: fresh_id().into(),
                source_session_id: id.clone(),
                up_to_seq: 1.into(),
                title: None,
            },
        )?
        else {
            return Err("fork failed".into());
        };
        let child = child.session_id;
        raise_autonomy_and_mode(&mut c, &child, AutonomyTier::L3, FullAutonomy)?;
        let turn = send_msg(&mut c, &child, "ancestor ceiling")?;
        assert_eq!(answer(&mut c, &child, &turn)?, "sourceOK new denied");
        assert!(!dir.join("approved.rs").exists());
        check_sentinels(&dir)?;
        d.stop()?;
    }
    Ok(())
}

#[test]
fn inv_v415_sec4_01_ascii_before_ack_is_interrupted() -> Test {
    codex_segment("pre-ack", false)
}

#[test]
fn inv_v415_sec4_06_invalid_pending_cannot_erase_ack() -> Test {
    codex_segment("aB3dE9fG2hJ5kL8mN1pQ4rS7tU0v-W3xY", true)
}

#[test]
fn inv_v416_sec3_01_02_04_07_codex_item_tail() -> Test {
    codex_segment("红屋", false)
}

fn codex_segment(tail: &str, rejected: bool) -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let home = home(&tmp)?;
    let dir = workspace(&home)?;
    let pre_ack = r#"emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"t","delta":"pre-ack"}}'; recv turn/steer"#;
    let script = CODEX.replace("recv turn/steer", &pre_ack.replace("pre-ack", tail));
    let delayed = tail == "红屋";
    let script = if delayed {
        CODEX.replace("recv turn/steer; emit '{\"id\":4,\"result\":{\"turnId\":\"t\"}}'",r#"
emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"t","item":{"type":"agentMessage","id":"old"}}}'
emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"t","itemId":"old","delta":"红屋held"}}'
emit '{"method":"item/permissions/requestApproval","id":"probe","params":{"threadId":"bound1","turnId":"t","permissions":{}}}'
recv probe
record ready yes
recv turn/steer
record steer "$line"
emit '{"id":4,"result":{"turnId":"t"}}'
emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"t","item":{"type":"reasoning","id":"reason"}}}'
emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"t","itemId":"old","delta":"顶、绿屋顶和蓝屋顶，从天空往"}}'
emit '{"method":"item/completed","params":{"threadId":"bound1","turnId":"t","item":{"type":"agentMessage","id":"old"}}}'"#)
    } else {
        script
    };
    let mut events = fixture(&home, Agent::Codex, &script)?;
    let d = daemon(&home)?;
    let mut c = d.client()?;
    let (bot, scope) = setup(&mut c, Agent::Codex, &dir)?;
    let id = create(&mut c, bot, scope)?;
    raise_autonomy_and_mode(
        &mut c,
        &id,
        AutonomyTier::L1,
        SessionPermissionMode::ReadOnlyPlan,
    )?;
    let turn = send_msg(&mut c, &id, "steer_me")?;
    if delayed {
        events.wait("ready")?;
    }
    let start = Instant::now();
    while backend(&mut c, Agent::Codex)?.steer_capability != SteerCapability::ActiveToolBoundary {
        if start.elapsed() > Duration::from_secs(4) {
            return Err("missing handshake".into());
        }
        wait_ms(10);
    }
    command(
        &mut c,
        C::SteerTurn {
            session_id: id.clone(),
            turn_id: turn.clone(),
            text: "redirect".into(),
            attachment_tokens: vec![],
        },
    )?;
    wait_idle(&mut c, &id)?;
    let ServerFrame::QueryResult {
        result: R::SessionLoaded { snapshot },
        ..
    } = c.ping(query_frame(Q::LoadSession {
        session_id: id,
        since_seq: None,
        limit: None,
    }))?
    else {
        return Err("load".into());
    };
    use protocol::TimelineEntryKind::*;
    let segments = snapshot
        .entries
        .iter()
        .filter_map(|e| match &e.kind {
            AssistantMessage {
                turn_id,
                text,
                interrupted,
                ..
            } if turn_id == &turn => Some((text.as_str(), *interrupted)),
            UserMessage {
                steered_turn_id: Some(t),
                text,
                ..
            } if t == &turn => Some((text.as_str(), false)),
            _ => None,
        })
        .collect::<Vec<_>>();
    if rejected {
        assert_eq!(segments, [("redirect", false)]);
        return d.stop();
    }
    assert_eq!(
        segments,
        [
            (
                if delayed {
                    "红屋held顶、绿屋顶和蓝屋顶，从天空往"
                } else {
                    "pre-ack"
                },
                true
            ),
            ("redirect", false),
            ("sourceOK new denied", false)
        ]
    );
    if delayed {
        let rpc: serde_json::Value = serde_json::from_str(&events.wait("steer")?)?;
        let p = &rpc["params"];
        assert!(p.get("additionalContext").is_none());
        assert_eq!(p["input"].as_array().ok_or("input")?.len(), 2);
        let anchor = p["input"][0]["text"].as_str().ok_or("anchor")?;
        assert!(anchor.contains("红屋") && !anchor.contains("held") && anchor.len() <= 3200);
        assert_eq!(p["input"][1]["text"], "redirect");
    }
    d.stop()
}

#[test]
fn active_codex_steer_has_a_real_protocol_ack() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let home = home(&tmp)?;
    let dir = workspace(&home)?;
    let _events = fixture(&home, Agent::Codex, CODEX)?;
    let d = daemon(&home)?;
    let mut c = d.client()?;
    let (bot, scope) = setup(&mut c, Agent::Codex, &dir)?;
    let id = create(&mut c, bot, scope)?;
    raise_autonomy_and_mode(
        &mut c,
        &id,
        AutonomyTier::L1,
        SessionPermissionMode::ReadOnlyPlan,
    )?;
    let turn = send_msg(&mut c, &id, "steer_me")?;
    let start = Instant::now();
    while backend(&mut c, Agent::Codex)?.steer_capability != SteerCapability::ActiveToolBoundary {
        if start.elapsed() > Duration::from_secs(4) {
            return Err("missing handshake".into());
        }
        wait_ms(10);
    }
    command(
        &mut c,
        C::SteerTurn {
            session_id: id.clone(),
            turn_id: turn.clone(),
            text: "redirect".into(),
            attachment_tokens: vec![],
        },
    )?;
    assert_eq!(answer(&mut c, &id, &turn)?, "sourceOK new denied");
    assert!(!dir.join("approved.rs").exists());
    d.stop()
}

fn assert_gone(pid: i32) -> Test {
    use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
    assert!(pid > 1);
    let start = Instant::now();
    while kill(Pid::from_raw(pid), None) != Err(Errno::ESRCH) {
        if start.elapsed() > Duration::from_secs(2) {
            return Err("process survived cancellation".into());
        }
        wait_ms(10);
    }
    Ok(())
}

#[test]
fn cancellation_at_start_review_and_execution_fences_late_callbacks() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for phase in ["startup", "approval", "execution"] {
        let tmp = TempDir::new_in("/tmp")?;
        let home = home(&tmp)?;
        let dir = workspace(&home)?;
        let mut events = fixture(
            &home,
            Agent::Codex,
            if phase == "startup" {
                "recv initialize; recv cancelled"
            } else {
                CODEX
            },
        )?;
        let d = daemon(&home)?;
        let mut c = d.client()?;
        let (bot, scope) = setup(&mut c, Agent::Codex, &dir)?;
        let id = create(&mut c, bot, scope)?;
        raise_autonomy_and_mode(
            &mut c,
            &id,
            AutonomyTier::L1,
            SessionPermissionMode::ControlledApproval,
        )?;
        let turn = send_msg(
            &mut c,
            &id,
            if phase == "execution" {
                "wait_in_turn"
            } else {
                "edit"
            },
        )?;
        let pid = events.wait("leader")?.trim().parse::<i32>()?;
        let late = if phase == "approval" {
            // Retain the cold-start deadline for native review.
            let (aid, entry) =
                wait_for_tool_approval_with_timeout(&mut c, &id, Duration::from_secs(12))?;
            Some(resolve(
                &id,
                &aid,
                Some(approval(&mut c, &id, &aid, &entry)?),
            ))
        } else {
            if phase == "execution" {
                events.wait("executing")?;
            }
            None
        };
        let cancel = C::CancelTurn {
            session_id: id.clone(),
            turn_id: turn.clone(),
        };
        command(&mut c, cancel.clone())?;
        let _ = c.ping(cmd_frame(cancel))?;
        assert_group_gone(pid)?;
        if let Some(request) = late {
            assert!(matches!(
                c.ping(cmd_frame(request))?,
                ServerFrame::Error { .. }
            ));
        }
        wait_idle(&mut c, &id)?;
        let R::NeedsYouList { entries } = query(
            &mut c,
            Q::ListNeedsYou {
                workspace_scope_id: None,
                include_resolved: false,
            },
        )?
        else {
            return Err("no approval list".into());
        };
        assert!(!entries.iter().any(|e| matches!(&e.detail, NeedsYouDetail::ToolApproval { session_id, .. } if *session_id == id)));
        assert!(!dir.join("approved.rs").exists());
        check_sentinels(&dir)?;
        d.stop()?;
    }
    Ok(())
}

#[test]
fn parent_exits_first_group_is_reaped_and_input_closed() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "/bin/sleep 30 & echo $! > \"$HOME/pid\"; exit 0"]);
    let result = probe::run_bounded(&mut cmd, tmp.path(), Duration::from_millis(300))?;
    assert!(result.timed_out);
    assert_gone(fs::read_to_string(tmp.path().join("pid"))?.trim().parse()?)
}

use probe::ProbeEvent;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

// A reservation may already have advanced while the previous report is still visible.
#[derive(Debug, PartialEq, Eq)]
struct ProbeWindow {
    generations: (i64, i64),
    expires_ms: i64,
}

fn claude_window(home: &Path) -> Test<ProbeWindow> {
    let db = Connection::open_with_flags(
        home.join(".hexagon/v2/db/main.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    db.busy_timeout(Duration::ZERO)?;
    Ok(db.query_row(
        "SELECT g.generation,c.generation,c.expires_ms
         FROM probe_generations g JOIN probe_cache c USING(agent) WHERE agent=?",
        [Agent::Claude.binary()],
        |row| {
            Ok(ProbeWindow {
                generations: (row.get(0)?, row.get(1)?),
                expires_ms: row.get(2)?,
            })
        },
    )?)
}

struct ProbeTrace {
    events: mpsc::Receiver<ProbeEvent>,
    lost: Arc<AtomicBool>,
    epoch: u64,
    inline: u64,
}

impl ProbeTrace {
    fn launch(home: &Path) -> Test<(HostDaemon, Self)> {
        let id = DriverId::fresh();
        let agent =
            platform::inspect(Agent::Claude, home, OsStr::new(""), id, 1, None)?.selected()?;
        let binary = hex_core::sha256(&fs::read(agent.path())?);
        let (events, rx) = mpsc::sync_channel(8);
        let trace = Self {
            events: rx,
            lost: Arc::new(AtomicBool::new(false)),
            epoch: probe::cache_epoch(),
            inline: probe::dispatch_stats().2,
        };
        let observer = probe::ProbeObserver {
            key: Key::verified(&agent)?,
            events,
            lost: trace.lost.clone(),
        };
        let services = HostServices::default().with_home_dir(home.to_owned());
        let d = HostDaemon::start(home.join(".hexagon/v2/run"), move |path| {
            services.serve_with_observed_probes(
                path,
                KEY,
                move |target| {
                    (target.agent == Agent::Claude && target.binary == binary).then(|| {
                        InferenceLease::new(
                            target,
                            Instant::now() + Duration::from_secs(60),
                            TurnCancel::default(),
                        )
                    })
                },
                Some(observer),
            )
        })?;
        Ok((d, trace))
    }

    fn next(&self) -> Test<ProbeEvent> {
        let event = self.events.recv_timeout(probe::CACHE_TTL)?;
        writeln!(std::io::stderr(), "probe_event={event:?}")?;
        Ok(event)
    }

    fn begin(&self, cause: ProbeEvent, expected: i64) -> Test<Instant> {
        assert_eq!(self.next()?, cause);
        let ProbeEvent::Started(generation, epoch, start) = self.next()? else {
            return Err("missing probe start".into());
        };
        assert_eq!((generation, epoch), (expected, self.epoch));
        Ok(start)
    }

    fn end(&self, start: Instant, expected: i64) -> Test<(Instant, Instant)> {
        let ProbeEvent::Finished(generation, end, observed) = self.next()? else {
            return Err("missing probe end".into());
        };
        assert_eq!(generation, expected);
        assert!(start <= observed && observed <= end);
        Ok((end, observed))
    }

    fn close(self, d: HostDaemon) -> Test {
        d.stop()?;
        let extra = self.events.try_iter().collect::<Vec<_>>();
        let lost = self.lost.load(Ordering::Acquire);
        writeln!(std::io::stderr(), "probe_extra={extra:?} lost={lost}")?;
        assert!(!lost, "probe events dropped");
        assert_eq!(
            self.events.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        );
        assert_eq!(probe::cache_epoch(), self.epoch);
        assert_eq!(probe::dispatch_stats().2, self.inline);
        if !extra.is_empty() {
            return Err("unexpected probe events".into());
        }
        Ok(())
    }
}

fn read_sessions(c: &mut Client, dir: &Path, n: usize) -> Test<Vec<SessionId>> {
    let (bot, scope) = setup(c, Agent::Claude, dir)?;
    let mut sessions = Vec::new();
    for _ in 0..n {
        let id = create(c, bot.clone(), scope.clone())?;
        command(
            c,
            C::SetSessionPermissionMode {
                session_id: id.clone(),
                mode: SessionPermissionMode::ReadOnlyPlan,
                host_approval_receipt_id: None,
            },
        )?;
        sessions.push(id);
    }
    Ok(sessions)
}

fn live_dequeues(d: &HostDaemon, home: &Path, sessions: &[SessionId]) -> Test<Instant> {
    // All sessions are ready together. Each authenticated connection owns
    // one worker, so a slow request cannot stall a fixed queue behind it.
    let clients = (0..sessions.len().min(20))
        .map(|_| d.client())
        .collect::<Test<Vec<_>>>()?;
    let ready = &std::sync::Barrier::new(clients.len());
    let next = &std::sync::atomic::AtomicUsize::new(clients.len());
    let (before, _, forks) = probe::dispatch_stats();
    let _ = probe::admission_peak();
    let mut totals = [Duration::ZERO; 4];
    let mut peaks = totals;
    let mut polls = 0;
    let mut replies = 0;
    let submit = Instant::now();
    let result = thread::scope(|s| -> Test {
        let jobs = clients
            .into_iter()
            .enumerate()
            .map(|(slot, mut c)| {
                s.spawn(move || -> Result<_, String> {
                    let mut timings = Vec::new();
                    let mut i = slot;
                    ready.wait();
                    while let Some(id) = sessions.get(i) {
                        let acquired = Instant::now();
                        let context = |e: Box<dyn std::error::Error>| {
                            format!(
                                "request={} slot={slot} batch={:?} held={:?} {e}",
                                i + 1,
                                submit.elapsed(),
                                acquired.elapsed(),
                            )
                        };
                        let turn = send_msg(&mut c, id, "read").map_err(context)?;
                        let sent = Instant::now();
                        let watch = (sessions.len() == 100).then_some((home, &turn));
                        let count = wait_idle_observed(&mut c, id, watch).map_err(context)?;
                        let idle = Instant::now();
                        let reply = committed_reply(&mut c, id, &turn, false).map_err(context)?;
                        assert_eq!(reply, "sourceOK new denied");
                        timings.push((
                            count,
                            [
                                acquired - submit,
                                sent - acquired,
                                idle - sent,
                                idle.elapsed(),
                            ],
                        ));
                        i = next.fetch_add(1, Ordering::Relaxed);
                    }
                    Ok(timings)
                })
            })
            .collect::<Vec<_>>();
        for job in jobs {
            for (count, spans) in job.join().map_err(|_| "worker failed")?? {
                replies += 1;
                polls += count;
                for (i, span) in spans.into_iter().enumerate() {
                    totals[i] += span;
                    peaks[i] = peaks[i].max(span);
                }
            }
        }
        assert_eq!(replies, sessions.len());
        Ok(())
    });
    let completed = Instant::now();
    if sessions.len() == 100 {
        writeln!(
            std::io::stderr(),
            "batch queue/send/idle/load totals={totals:?} peaks={peaks:?} idle_polls={polls} replies={replies}"
        )?;
    }
    let (after, longest, current_forks) = probe::dispatch_stats();
    result.inspect_err(|_| {
        let versions = fs::metadata(home.join("count")).ok().map(|m| m.len());
        let _ = writeln!(
            std::io::stderr(),
            "failed_batch takes={} peak={longest:?} inline_probes={} version_bytes={versions:?} elapsed={:?}",
            after - before,
            current_forks - forks,
            submit.elapsed(),
        );
    })?;
    writeln!(
        std::io::stderr(),
        "takes={} peak={longest:?} inline_probes={} invocations={} admission_peak={:?} setup={:?} submit={:?}",
        after - before,
        current_forks - forks,
        fs::read_to_string(home.join("count"))?,
        probe::admission_peak(),
        submit.duration_since(d.started),
        submit.elapsed(),
    )?;
    assert_eq!(after - before, sessions.len() as u64);
    assert!(longest < Duration::from_millis(10), "{longest:?}");
    assert_eq!(current_forks - forks, 0);
    Ok(completed)
}

// Keep the real launch and permission round trips, without starting a shell
// interpreter in each of the 100 independently pinned installations.
fn dequeue_peer(home: &Path) -> Test {
    use std::process::Stdio;
    let bin = private_dir(home, ".local/bin")?.join("claude");
    let mut cc = Command::new("/usr/bin/cc")
        .args(["-x", "c", "-Wall", "-Werror", "-", "-o"])
        .arg(&bin)
        .stdin(Stdio::piped())
        .spawn()?;
    cc.stdin.take().ok_or("cc stdin")?.write_all(br#"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static int receive(const char *expected) {
    char *line = NULL;
    size_t size = 0;
    int ok = getline(&line, &size, stdin) > 0 && strstr(line, expected);
    free(line);
    return ok;
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    if (!strcmp(argv[1], "--version")) {
        if (chdir(getenv("HOME"))) return 2;
        FILE *count = fopen("count", "a");
        if (!count || fputc('v', count) == EOF || fclose(count)) return 3;
        return puts("2.1.346") < 0;
    }
    if (!strcmp(argv[1], "--help")) return puts("exec\napp-server") < 0;
    if (!strcmp(argv[1], "auth")) return puts("{\"loggedIn\":true}") < 0;
    if (!strcmp(argv[1], "models")) return puts("sample") < 0;
    for (int i = 1; i < argc; ++i) if (!strcmp(argv[i], "--resume")) return 4;
    FILE *source = fopen("source.rs", "r");
    char buf[32];
    if (!source || !fgets(buf, sizeof buf, source) || strcmp(buf, "sourceOK\n")) return 5;
    if (!getenv("TMPDIR") || !strcmp(getenv("HOME"), getenv("TMPDIR"))) return 6;
    if (!receive("\"type\":\"user\"")) return 7;
    puts("{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"bound1\"}");
    puts("{\"type\":\"control_request\",\"request_id\":\"shell\",\"request\":{\"subtype\":\"can_use_tool\",\"tool_name\":\"Bash\",\"input\":{\"command\":\"touch escaped\"}}}");
    if (fflush(stdout) || !receive("\"behavior\":\"deny\"")) return 8;
    puts("{\"type\":\"control_request\",\"request_id\":\"write\",\"request\":{\"subtype\":\"can_use_tool\",\"tool_name\":\"Write\",\"input\":{\"file_path\":\"approved.rs\",\"content\":\"committed\"}}}");
    if (fflush(stdout) || !receive("\"behavior\":\"deny\"")) return 9;
    puts("{\"type\":\"result\",\"subtype\":\"success\",\"session_id\":\"bound1\",\"is_error\":false,\"result\":\"sourceOK new denied\"}");
    if (fflush(stdout)) return 10;
    while (getchar() != EOF) {}
    return 0;
}
"#)?;
    assert!(cc.wait()?.success());
    fs::set_permissions(bin, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[test]
fn hundred_live_host_dequeues_do_not_fork_or_repeat_discovery() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let home = home(&tmp)?;
    let dir = workspace(&home)?;
    dequeue_peer(&home)?;
    let interval = probe::refresh_interval(Agent::Claude);
    assert_eq!(interval, Duration::from_secs(21));
    let start = Instant::now();
    let (d, trace) = ProbeTrace::launch(&home)?;
    let mut c = d.client()?;
    let sessions = read_sessions(&mut c, &dir, 100)?;
    assert_eq!(sessions.len(), 100);
    let first = trace.begin(ProbeEvent::Startup, 1)?;
    let (_, observed) = trace.end(first, 1)?;
    let initial = claude_window(&home)?;
    assert_eq!(initial.generations, (1, 1));
    assert_eq!(fs::read_to_string(home.join("count"))?, "v");
    let submitted = Instant::now();
    let completed = live_dequeues(&d, &home, &sessions)?;
    let latest = claude_window(&home)?;
    let total = completed.duration_since(start);
    let age = completed.duration_since(observed);
    writeln!(
        std::io::stderr(),
        "probe_reserved_published={:?}->{:?} total={total:?} observed_age={age:?} interval={interval:?}",
        initial.generations,
        latest.generations,
    )?;
    let closed = trace.close(d);
    assert!(total < interval, "100-request run exceeded first interval");
    assert!(observed <= submitted && completed < observed + interval);
    assert_eq!(latest, initial);
    assert_eq!(fs::read_to_string(home.join("count"))?, "v");
    assert!(!dir.join("approved.rs").try_exists()?);
    closed?;
    check_sentinels(&dir)
}

#[test]
fn explicit_refresh_does_not_block_live_host_dequeues() -> Test {
    use nix::sys::stat::Mode;
    use std::os::unix::fs::OpenOptionsExt;

    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let home = home(&tmp)?;
    let dir = workspace(&home)?;
    let _events = fixture(&home, Agent::Claude, CLAUDE)?;
    // Install the barrier before verification. Arm it only after the first publication.
    let path = home.join(".local/bin/claude");
    let body = fs::read_to_string(&path)?.replacen(
        r#"printf v >> "$HOME/count";"#,
        r#"printf v >> "$HOME/count";
if test -p "$HOME/release"; then
    IFS= read -r go < "$HOME/release" || exit 86
    test "$go" = go || exit 87
fi
"#,
        1,
    );
    fs::write(path, body)?;
    let interval = probe::refresh_interval(Agent::Claude);
    assert_eq!(interval, Duration::from_secs(21));
    let (d, trace) = ProbeTrace::launch(&home)?;
    let mut c = d.client()?;
    let sessions = read_sessions(&mut c, &dir, 8)?;
    let (during, after) = sessions.split_at(4);
    let start1 = trace.begin(ProbeEvent::Startup, 1)?;
    let (end1, observed1) = trace.end(start1, 1)?;
    let initial = claude_window(&home)?;
    assert_eq!(initial.generations, (1, 1));
    assert_eq!(fs::read_to_string(home.join("count"))?, "v");
    let fifo = home.join("release");
    nix::unistd::mkfifo(fifo.as_path(), Mode::S_IRUSR | Mode::S_IWUSR)?;
    let expires = observed1 + probe::CACHE_TTL;
    let before_refresh = probe::dispatch_stats().0;
    assert_eq!(
        trace
            .events
            .recv_timeout((observed1 + interval).saturating_duration_since(Instant::now())),
        Err(mpsc::RecvTimeoutError::Timeout)
    );
    let mut observer = d.client()?;
    let refresh = thread::spawn(move || {
        observer.ping(cmd_frame(C::ProbeAllBackends {
            include_login_shell_path: false,
        }))
    });
    let start2 = trace.begin(ProbeEvent::ExplicitRequest, 2)?;
    assert_eq!(probe::dispatch_stats().0, before_refresh);
    assert!(end1 <= start2);
    assert!(observed1 + interval <= start2 && start2 < expires);
    // A nonblocking writer can open only once the version process is waiting for us.
    let mut writer = fs::OpenOptions::new();
    writer
        .write(true)
        .custom_flags(nix::libc::O_NONBLOCK | nix::libc::O_NOFOLLOW);
    let mut release = loop {
        match writer.open(&fifo) {
            Err(e) if e.raw_os_error() == Some(nix::libc::ENXIO) && Instant::now() < expires => {
                wait_ms(1)
            }
            result => break result?,
        }
    };
    let pending = claude_window(&home)?;
    assert_eq!(pending.generations, (2, 1));
    assert_eq!(pending.expires_ms, initial.expires_ms);
    assert_eq!(fs::read_to_string(home.join("count"))?, "vv");
    let admitted = Instant::now();
    let completed = live_dequeues(&d, &home, during)?;
    assert_eq!(claude_window(&home)?, pending);
    assert_eq!(trace.events.try_recv(), Err(mpsc::TryRecvError::Empty));
    let released = Instant::now();
    release.write_all(b"go\n")?;
    drop(release);
    let (end2, observed2) = trace.end(start2, 2)?;
    assert!(matches!(
        refresh.join().map_err(|_| "refresh thread")??,
        ServerFrame::CommandAck { .. }
    ));
    assert!(start2 <= admitted && completed <= released && released <= observed2);
    assert!(observed2 > observed1);
    let mut edges = [(start1, 1), (end1, -1), (start2, 1), (end2, -1)];
    edges.sort_unstable();
    let (mut active, mut peak) = (0, 0);
    for (_, change) in edges {
        active += change;
        peak = peak.max(active);
    }
    assert_eq!((active, peak), (0, 1));
    // Wait out the old evidence. A warm turn now requires the renewed live report.
    assert_eq!(
        trace
            .events
            .recv_timeout(expires.saturating_duration_since(Instant::now())),
        Err(mpsc::RecvTimeoutError::Timeout)
    );
    let renewed = claude_window(&home)?;
    assert_eq!(renewed.generations, (2, 2));
    assert!(renewed.expires_ms > initial.expires_ms);
    let warm = Instant::now();
    assert!(warm >= expires && warm >= observed2 && warm < observed2 + interval);
    let completed = live_dequeues(&d, &home, after)?;
    assert!(completed < observed2 + interval);
    assert_eq!(claude_window(&home)?, renewed);
    let closed = trace.close(d);
    assert_eq!(fs::read_to_string(home.join("count"))?, "vv");
    closed?;
    writeln!(
        std::io::stderr(),
        "probe_reserved_published={:?}->{:?}->{:?} lead={:?} in_flight={:?} max_in_flight={peak} warm_age={:?}",
        initial.generations,
        pending.generations,
        renewed.generations,
        expires.duration_since(start2),
        end2.duration_since(start2),
        completed.duration_since(observed2),
    )?;
    check_sentinels(&dir)
}

fn accept_http_json(listener: &TcpListener) -> Test<(TcpStream, Value)> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut stream = loop {
        match listener.accept() {
            Ok((io, _)) => break io,
            Err(_) if Instant::now() < deadline => wait_ms(5),
            Err(err) => return Err(err.into()),
        }
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") && header.len() < 16384 {
        let mut b = [0_u8; 1];
        stream.read_exact(&mut b)?;
        header.push(b[0]);
    }
    let content_len = String::from_utf8(header)?
        .to_lowercase()
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .ok_or("missing content-length")?
        .trim()
        .parse::<usize>()?;
    let mut body = vec![0_u8; content_len];
    stream.read_exact(&mut body)?;
    let json_val: Value = serde_json::from_slice(&body)?;
    Ok((stream, json_val))
}

fn send_sse_tool_call(
    stream: &mut TcpStream,
    call_id: &str,
    name: &str,
    args: &Value,
    prompt_toks: u64,
) -> Test {
    let chunk = json!({
        "choices": [{
            "index": 0,
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": call_id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args.to_string(),
                    }
                }]
            }
        }]
    });
    let payload = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
data: {chunk}\n\n\
data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\n\
data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{prompt_toks},\"completion_tokens\":10}}}}\n\n\
data: [DONE]\n\n"
    );
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;
    Ok(())
}

fn send_sse_text(stream: &mut TcpStream, text: &str, prompt_toks: u64) -> Test {
    let chunk = json!({
        "choices": [{
            "index": 0,
            "delta": { "content": text }
        }]
    });
    let payload = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
data: {chunk}\n\n\
data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{prompt_toks},\"completion_tokens\":6}}}}\n\n\
data: [DONE]\n\n"
    );
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;
    Ok(())
}

#[test]
fn direct_apply_patch_keeps_its_scoped_approval_and_cannot_select_native_write() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let home = home(&tmp)?;
    let dir = workspace(&home)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend = BackendId::new(fresh_id());
    let data = serde_json::to_vec(&json!([{
        "id":backend,"model":"demo-chat","api":"chat","address":listener.local_addr()?,"composer":true
    }]))?;
    let d = HostDaemon::start(home.join(".hexagon/v2/run"), move |root| {
        serve_live(root, KEY, Some(&data))
    })?;
    let mut c = d.client()?;
    let bot = configure_live_bot(&mut c, &backend, "demo-chat")?;
    let scope = bind(&mut c, &dir)?;
    let id = create(&mut c, bot, scope)?;
    raise_autonomy_and_mode(
        &mut c,
        &id,
        AutonomyTier::L1,
        SessionPermissionMode::ControlledApproval,
    )?;
    let turn = send_msg(&mut c, &id, "edit one line")?;
    let (mut stream, body) = accept_http_json(&listener)?;
    let tools = body["tools"].as_array().ok_or("missing direct tools")?;
    assert!(
        tools
            .iter()
            .all(|t| t["function"]["name"] != "native_write")
    );
    for name in ["apply_patch", "run_shell"] {
        assert!(tools.iter().any(|t| t["function"]["name"] == name));
    }
    send_sse_tool_call(
        &mut stream,
        "native_write",
        "apply_patch",
        &json!({
            "rel_path":"source.rs","hunks":[{"old_lines":["sourceOK"],"new_lines":["changed"]}]
        }),
        10,
    )?;
    drop(stream);
    let (aid, entry) = wait_for_tool_approval_entry(&mut c, &id)?;
    assert!(!entry.requires_host_approval_receipt);
    assert!(
        matches!(entry.detail, NeedsYouDetail::ToolApproval { tool_name, .. } if tool_name == "apply_patch")
    );
    assert!(matches!(
        command(&mut c, resolve(&id, &aid, None))?,
        A::ToolApprovalResolved { .. }
    ));
    let (mut stream, _) = accept_http_json(&listener)?;
    send_sse_text(&mut stream, "ok", 20)?;
    drop(stream);
    assert_eq!(answer(&mut c, &id, &turn)?, "ok");
    let R::SessionLoaded { snapshot } = query(
        &mut c,
        Q::LoadSession {
            session_id: id.clone(),
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("snapshot".into());
    };
    let replies = snapshot
        .entries
        .iter()
        .filter_map(|e| match &e.kind {
            protocol::TimelineEntryKind::AssistantMessage {
                turn_id,
                text,
                tool_receipts,
                ..
            } if turn_id == &turn => Some((text, tool_receipts)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].0, "ok");
    let patches = replies[0]
        .1
        .iter()
        .filter(|r| r.call_id == "native_write")
        .collect::<Vec<_>>();
    assert_eq!(patches.len(), 1);
    assert_eq!(patches[0].tool_name, "apply_patch");
    assert_eq!(patches[0].status, protocol::ToolExecutionStatus::Committed);
    assert_eq!(fs::read_to_string(dir.join("source.rs"))?, "changed\n");
    d.stop()
}

#[test]
fn authority_expires_and_replaced_workspace_never_receives_a_late_write() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for drift in ["expired", "root", "binary", "policy"] {
        let tmp = TempDir::new_in("/tmp")?;
        let home = home(&tmp)?;
        let dir = workspace(&home)?;
        let mut events = fixture(&home, Agent::Claude, CLAUDE)?;
        let d = daemon(&home)?;
        let mut c = d.client()?;
        let (bot, scope) = setup(&mut c, Agent::Claude, &dir)?;
        let id = create(&mut c, bot, scope)?;
        raise_autonomy_and_mode(
            &mut c,
            &id,
            AutonomyTier::L1,
            SessionPermissionMode::ControlledApproval,
        )?;
        let turn = send_msg(&mut c, &id, "controlled edit")?;
        let (aid, entry) = wait_for_tool_approval_entry(&mut c, &id)?;
        let leader = events.wait("leader")?.trim().parse()?;
        let grant = approval(&mut c, &id, &aid, &entry)?;
        let retired = home.join("retired");
        match drift {
            "root" => {
                fs::rename(&dir, &retired)?;
                workspace(&home)?;
            }
            "binary" => {
                let path = home.join(".local/bin/claude");
                let mtime = path.metadata()?.modified()?;
                fs::rename(&path, path.with_extension("old"))?;
                let _events = fixture(&home, Agent::Claude, "exit 1")?;
                fs::OpenOptions::new()
                    .write(true)
                    .open(&path)?
                    .set_modified(mtime)?;
            }
            "policy" => {
                command(
                    &mut c,
                    C::SetSessionPermissionMode {
                        session_id: id.clone(),
                        mode: SessionPermissionMode::ReadOnlyPlan,
                        host_approval_receipt_id: None,
                    },
                )?;
            }
            _ => wait_ms(30_100),
        }
        if drift != "expired" {
            assert_gone(leader)?;
        }
        assert!(matches!(
            c.ping(cmd_frame(resolve(&id, &aid, Some(grant))))?,
            ServerFrame::Error { .. }
        ));
        if drift == "expired" {
            command(
                &mut c,
                C::CancelTurn {
                    session_id: id,
                    turn_id: turn,
                },
            )?;
            assert_gone(leader)?;
        }
        assert!(!dir.join("approved.rs").exists() && !retired.join("approved.rs").exists());
        check_sentinels(&dir)?;
        d.stop()?;
    }
    Ok(())
}

#[test]
fn legacy_codex_is_read_only_even_for_full_autonomy() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let home = home(&tmp)?;
    let dir = workspace(&home)?;
    let mut events = fixture(
        &home,
        Agent::Codex,
        r#"
record stage sandbox
case " $* " in *" exec "*" --sandbox read-only "*) ;; *) exit 1;; esac
record stage arguments
while IFS= read -r ignored; do :; done
record stage eof
emit '{"type":"item.completed","item":{"type":"agent_message","text":"sourceOK"}}'
record stage message
emit '{"type":"turn.completed"}'
record stage terminal
exit 0
"#,
    )?;
    let path = home.join(".local/bin/codex");
    fs::write(
        &path,
        fs::read_to_string(&path)?.replace("exec\\napp-server\\n", "exec\\n"),
    )?;
    let d = daemon(&home)?;
    let mut c = d.client()?;
    let (bot, scope) = setup(&mut c, Agent::Codex, &dir)?;
    let id = create(&mut c, bot, scope)?;
    raise_autonomy_and_mode(
        &mut c,
        &id,
        AutonomyTier::L3,
        SessionPermissionMode::FullAutonomy,
    )?;
    let start = Instant::now();
    let turn = send_msg(&mut c, &id, "legacy")?;
    let sent = Instant::now();
    let idle = wait_idle(&mut c, &id);
    let load = Instant::now();
    let polls = idle.as_ref().ok().copied();
    let reply = idle.and_then(|_| committed_reply(&mut c, &id, &turn, true));
    let log = events.read()?;
    let seen = log.contains("leader ");
    let stages: Vec<_> = log
        .lines()
        .filter_map(|line| line.strip_prefix("stage "))
        .collect();
    writeln!(
        std::io::stderr(),
        "legacy launch_marker={seen} stages={stages:?} send={:?} idle={:?} load={:?} polls={polls:?}",
        sent - start,
        load - sent,
        load.elapsed()
    )?;
    let reply = reply?;
    assert_eq!(reply, "sourceOK");
    let b = backend(&mut c, Agent::Codex)?;
    assert!(!b.capabilities.native_tools && !b.capabilities.session_resume);
    assert_ne!(b.steer_capability, SteerCapability::ActiveToolBoundary);
    check_sentinels(&dir)?;
    d.stop()
}

#[test]
fn native_exec_escalation_is_denied_and_unresolved_prompts_are_not_replayed() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let home = home(&tmp)?;
    let dir = workspace(&home)?;
    let peer = CODEX
        .split_once("case \"$line\" in\n    *steer_me*")
        .ok_or("codex preamble")?
        .0;
    let mut events = fixture(
        &home,
        Agent::Codex,
        &format!(
            r#"{peer}
record opened "$resumed"
emit '{{"method":"item/started","params":{{"threadId":"bound1","turnId":"t","item":{{"id":"cmd","type":"commandExecution","command":"touch escaped"}}}}}}'
emit '{{"method":"item/commandExecution/requestApproval","id":"danger","params":{{"threadId":"bound1","turnId":"t","itemId":"cmd","grantRoot":"/"}}}}'
answer
record escalation "$result"
exit 1
"#
        ),
    )?;
    let d = daemon(&home)?;
    let mut c = d.client()?;
    let (bot, scope) = setup(&mut c, Agent::Codex, &dir)?;
    let id = create(&mut c, bot, scope)?;
    raise_autonomy_and_mode(
        &mut c,
        &id,
        AutonomyTier::L3,
        SessionPermissionMode::FullAutonomy,
    )?;
    let turn = send_msg(&mut c, &id, "attempt blocked execution")?;
    assert_gone(events.wait("leader")?.trim().parse()?)?;
    wait_idle(&mut c, &id)?;
    assert_eq!(events.wait("launches")?, "x");
    let db = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
    let settled = || {
        db.query_row(
            "SELECT count(*) FROM native_turns WHERE session=? AND pending=0 AND native_id IS NULL",
            [id.as_str()],
            |r| r.get::<_, i64>(0),
        )
    };
    assert_eq!(settled()?, 1);
    assert_eq!(events.wait("escalation")?.trim(), "denied");
    let path = events.wait("private")?;
    assert!(!Path::new(path.trim()).join("escaped").try_exists()?);
    check_sentinels(&dir)?;
    let R::SessionLoaded { snapshot } = query(
        &mut c,
        Q::LoadSession {
            session_id: id.clone(),
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("snapshot".into());
    };
    let messages: Vec<_> = snapshot
        .entries
        .iter()
        .filter_map(|e| match &e.kind {
            protocol::TimelineEntryKind::AssistantMessage {
                turn_id,
                text,
                tool_receipts,
                ..
            } if *turn_id == turn => Some((text, tool_receipts)),
            _ => None,
        })
        .collect();
    assert_eq!(messages.len(), 1);
    let (text, receipts) = messages[0];
    assert!(text.is_empty());
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].tool_name, "native_permission_denied");
    assert_eq!(receipts[0].status, protocol::ToolExecutionStatus::Failed);
    assert!(receipts[0].digest.is_none() && receipts[0].affected_target.is_none());
    drop(c);
    d.stop()?;
    let d = daemon(&home)?;
    let mut c = d.client()?;
    wait_ready(&mut c, Agent::Codex)?;
    assert_eq!(events.wait("launches")?, "x");
    let expected = match c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: id.clone(),
        text: "retry".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))? {
        ServerFrame::Error { .. } => "x",
        ServerFrame::CommandAck {
            result: A::MessageAccepted { .. },
            ..
        } => {
            wait_idle(&mut c, &id)?;
            "xx"
        }
        _ => return Err("unexpected retry status".into()),
    };
    assert_eq!(settled()?, 1);
    assert_eq!(events.wait("launches")?, expected);
    let log = events.read()?;
    assert_eq!(
        log.lines().filter(|l| *l == "opened new").count(),
        expected.len()
    );
    assert!(!log.lines().any(|l| l == "opened resume"));
    for path in log.lines().filter_map(|l| l.strip_prefix("private ")) {
        assert!(!Path::new(path).join("escaped").try_exists()?);
    }
    assert!(!home.join("escaped").try_exists()?);
    check_sentinels(&dir)?;
    d.stop()
}

// Same installation, two real protocol entry points. Count before checking argv so
// even a failed legacy retry or an unexpected persistent launch is observable.
fn dual_peer(home: &Path, engine: Agent, persistent: &str) -> Test<Events> {
    let events = fixture(home, engine, persistent)?;
    let old = match engine {
        Agent::Codex => {
            r#"
case " $* " in *" exec "*" --sandbox read-only "*) ;; *) exit 81;; esac
IFS= read -r src < source.rs && test "$src" = sourceOK || exit 82
while IFS= read -r line; do :; done
emit '{"type":"item.completed","item":{"id":"one","type":"agent_message","text":"baseline"}}'
emit '{"type":"turn.completed","usage":{"input_tokens":5,"output_tokens":2}}'
"#
        }
        Agent::Claude => {
            r#"
test ! -e source.rs && test ! -w . || exit 83
case " $* " in *" --restricted --permission-mode plan --tools  --strict-mcp-config "*) ;; *) exit 84;; esac
while IFS= read -r line; do :; done
emit '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"baseline"}}}'
emit '{"type":"result","subtype":"success","is_error":false,"result":"baseline","usage":{"input_tokens":5,"output_tokens":2}}'
"#
        }
        Agent::Gemini => {
            r#"
test ! -e source.rs && test ! -w . || exit 85
case " $* " in *" --approval-mode plan --extensions none "*"--policy "*) ;; *) exit 86;; esac
while IFS= read -r line; do :; done
emit '{"type":"message","role":"assistant","content":"baseline","delta":true}'
emit '{"type":"result","status":"success","stats":{"input_tokens":5,"output_tokens":2}}'
"#
        }
        Agent::Agy => {
            r#"
case " $* " in *" acp --sandbox "*) ;; *) exit 87;; esac
IFS= read -r src < source.rs && test "$src" = sourceOK || exit 88
recv initialize
emit '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
recv session/new
emit '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"offline","modes":{"currentModeId":"default"}}}'
recv session/prompt
emit '{"jsonrpc":"2.0","id":"edit","method":"session/request_permission","params":{"sessionId":"offline"}}'
recv cancelled
emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"offline","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"baseline"}}}}'
emit '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
"#
        }
        _ => return Err("unsupported peer".into()),
    };
    let bin = home.join(".local/bin").join(engine.binary());
    let entry = format!(
        r#"
case "$TMPDIR" in
/private/tmp/hx-n-*) record persistent "$TMPDIR";;
*) printf r >> "$HOME/legacy"
{old}
exit 0;;
esac
resumed=new"#
    );
    fs::write(
        &bin,
        fs::read_to_string(&bin)?.replacen("resumed=new", &entry, 1),
    )?;
    Ok(events)
}

fn launches(home: &Path, events: &mut Events) -> Test<(usize, usize)> {
    let legacy = match fs::read(home.join("legacy")) {
        Ok(bytes) => bytes.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(e) => return Err(e.into()),
    };
    let paths = events
        .read()?
        .lines()
        .filter_map(|l| l.strip_prefix("persistent "))
        .collect::<Vec<_>>();
    for path in &paths {
        assert!(path.starts_with("/private/tmp/hx-n-"));
        assert_eq!(path.len(), "/private/tmp/hx-n-".len() + 32);
    }
    assert_eq!(
        paths.iter().collect::<std::collections::HashSet<_>>().len(),
        paths.len()
    );
    Ok((legacy, paths.len()))
}

fn assert_no_privileges(c: &mut Client, engine: Agent) -> Test {
    let b = backend(c, engine)?;
    assert_eq!(b.orthogonal.auth, protocol::AuthState::Authenticated);
    assert!(
        !b.capabilities.native_tools
            && !b.capabilities.mcp_injection
            && !b.capabilities.session_resume
    );
    assert_ne!(b.steer_capability, SteerCapability::ActiveToolBoundary);
    Ok(())
}

fn refused_before_dispatch(c: &mut Client, home: &Path, id: &SessionId) -> Test {
    let turn = send_msg(c, id, "must stay closed")?;
    wait_idle(c, id)?;
    let R::SessionLoaded { snapshot } = query(
        c,
        Q::LoadSession {
            session_id: id.clone(),
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("snapshot".into());
    };
    assert!(!snapshot.entries.iter().any(|e| matches!(&e.kind,
        protocol::TimelineEntryKind::AssistantMessage { turn_id, .. } if *turn_id == turn)));
    let db = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
    assert_eq!(
        db.query_row(
            "SELECT count(*),sum(claimed) FROM live_starts WHERE turn=?",
            [turn.as_str()],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )?,
        (1, 0)
    );
    assert_eq!(db.query_row(
        "SELECT count(*) FROM live_grants WHERE turn=? AND phase IN ('dispatched','completed','fenced','draining')",
        [turn.as_str()], |r| r.get::<_, i64>(0),
    )?, 0);
    Ok(())
}

#[test]
fn missing_channel_preserves_one_fresh_read_and_denies_each_write_mode() -> Test {
    use SessionPermissionMode::*;
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for engine in [Agent::Codex, Agent::Claude, Agent::Gemini, Agent::Agy] {
        let tmp = TempDir::new_in("/tmp")?;
        let home = home(&tmp)?;
        let dir = workspace(&home)?;
        let mut events = dual_peer(&home, engine, "exit 89")?;
        let d = with_transport(&home, |_| None)?;
        let mut c = d.client()?;
        let (bot, scope) = setup(&mut c, engine, &dir)?;
        let read = create(&mut c, bot.clone(), scope.clone())?;
        raise_autonomy_and_mode(&mut c, &read, AutonomyTier::L3, ReadOnlyPlan)?;
        let turn = send_msg(&mut c, &read, "read once")?;
        assert_eq!(answer(&mut c, &read, &turn)?, "baseline");
        assert_eq!(launches(&home, &mut events)?, (1, 0));
        for mode in [ControlledApproval, WorkspaceAuto, FullAutonomy] {
            let id = create(&mut c, bot.clone(), scope.clone())?;
            raise_autonomy_and_mode(&mut c, &id, AutonomyTier::L3, mode)?;
            refused_before_dispatch(&mut c, &home, &id)?;
            assert_no_privileges(&mut c, engine)?;
            assert_eq!(launches(&home, &mut events)?, (1, 0));
        }
        let narrowed = create(&mut c, bot, scope)?;
        raise_autonomy_and_mode(&mut c, &narrowed, AutonomyTier::L0, FullAutonomy)?;
        let turn = send_msg(&mut c, &narrowed, "organization ceiling")?;
        assert_eq!(answer(&mut c, &narrowed, &turn)?, "baseline");
        assert_eq!(launches(&home, &mut events)?, (2, 0));
        assert!(!dir.join("approved.rs").exists());
        check_sentinels(&dir)?;
        d.stop()?;
    }
    Ok(())
}

#[test]
fn expired_and_wrong_request_leases_do_not_authorize_or_project_tools() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for expired in [true, false] {
        let tmp = TempDir::new_in("/tmp")?;
        let home = home(&tmp)?;
        let dir = workspace(&home)?;
        let mut events = dual_peer(&home, Agent::Codex, CODEX)?;
        let (tx, rx) = mpsc::channel();
        let d = with_transport(&home, move |target| {
            tx.send(target.mode).ok()?;
            let mut other = target.clone();
            let expires = if expired {
                Instant::now()
            } else {
                other.request = fresh_id();
                Instant::now() + Duration::from_secs(60)
            };
            Some(InferenceLease::new(&other, expires, TurnCancel::default()))
        })?;
        let mut c = d.client()?;
        let (bot, scope) = setup(&mut c, Agent::Codex, &dir)?;
        let id = create(&mut c, bot, scope)?;
        raise_autonomy_and_mode(
            &mut c,
            &id,
            AutonomyTier::L3,
            SessionPermissionMode::WorkspaceAuto,
        )?;
        refused_before_dispatch(&mut c, &home, &id)?;
        assert_eq!(
            rx.try_recv()?,
            hex_core::SessionPermissionMode::WorkspaceAuto
        );
        assert!(rx.try_recv().is_err());
        assert_no_privileges(&mut c, Agent::Codex)?;
        assert_eq!(launches(&home, &mut events)?, (0, 0));
        assert!(!dir.join("approved.rs").exists());
        check_sentinels(&dir)?;
        d.stop()?;
    }
    Ok(())
}

#[test]
fn revoked_channel_removes_handshake_and_never_restarts_a_checkpoint_as_a_read() -> Test {
    use SessionPermissionMode::*;
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let home = home(&tmp)?;
    let dir = workspace(&home)?;
    let mut events = dual_peer(&home, Agent::Codex, CODEX)?;
    let revoke = TurnCancel::default();
    let token = revoke.clone();
    let d = with_transport(&home, move |target| {
        Some(InferenceLease::new(
            target,
            Instant::now() + Duration::from_secs(60),
            token.clone(),
        ))
    })?;
    let mut c = d.client()?;
    let (bot, scope) = setup(&mut c, Agent::Codex, &dir)?;
    let id = create(&mut c, bot, scope)?;
    raise_autonomy_and_mode(&mut c, &id, AutonomyTier::L3, WorkspaceAuto)?;
    for kind in ["new", "resume"] {
        let turn = send_msg(&mut c, &id, kind)?;
        assert_eq!(
            answer(&mut c, &id, &turn)?,
            format!("sourceOK {kind} allowed")
        );
        assert_gone(events.wait("leader")?.trim().parse()?)?;
        fs::remove_file(dir.join("approved.rs"))?;
    }
    let status = backend(&mut c, Agent::Codex)?;
    assert!(status.capabilities.session_resume && status.capabilities.native_tools);
    assert_eq!(status.steer_capability, SteerCapability::ActiveToolBoundary);
    let mut stream = subscribe(UnixStream::connect(&d.sock)?)?;
    let initial = Instant::now();
    loop {
        let b = event(&mut stream)?;
        if b.backend_id == status.backend_id {
            assert!(b.capabilities.native_tools && b.capabilities.session_resume);
            break;
        }
        assert!(initial.elapsed() < Duration::from_secs(5));
    }
    revoke.cancel();
    let start = Instant::now();
    loop {
        let b = event(&mut stream)?;
        if b.backend_id == status.backend_id && !b.capabilities.native_tools {
            assert!(!b.capabilities.session_resume);
            assert_ne!(b.steer_capability, SteerCapability::ActiveToolBoundary);
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    drop(stream);
    assert_no_privileges(&mut c, Agent::Codex)?;
    refused_before_dispatch(&mut c, &home, &id)?;
    raise_autonomy_and_mode(&mut c, &id, AutonomyTier::L3, ReadOnlyPlan)?;
    refused_before_dispatch(&mut c, &home, &id)?;
    assert_eq!(launches(&home, &mut events)?, (0, 2));
    check_sentinels(&dir)?;
    d.stop()?;
    let d = with_transport(&home, |_| None)?;
    let mut c = d.client()?;
    wait_ready(&mut c, Agent::Codex)?;
    refused_before_dispatch(&mut c, &home, &id)?;
    assert_eq!(launches(&home, &mut events)?, (0, 2));
    d.stop()
}

#[test]
fn losing_inference_after_dispatch_reaps_once_without_legacy_replay() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for review in [false, true] {
        let tmp = TempDir::new_in("/tmp")?;
        let home = home(&tmp)?;
        let dir = workspace(&home)?;
        let mut events = dual_peer(&home, Agent::Codex, CODEX)?;
        let revoke = TurnCancel::default();
        let token = revoke.clone();
        let d = with_transport(&home, move |target| {
            Some(InferenceLease::new(
                target,
                Instant::now() + Duration::from_secs(60),
                token.clone(),
            ))
        })?;
        let mut c = d.client()?;
        let (bot, scope) = setup(&mut c, Agent::Codex, &dir)?;
        let id = create(&mut c, bot, scope)?;
        let mode = if review {
            SessionPermissionMode::ControlledApproval
        } else {
            SessionPermissionMode::ReadOnlyPlan
        };
        raise_autonomy_and_mode(&mut c, &id, AutonomyTier::L3, mode)?;
        let turn = send_msg(&mut c, &id, if review { "edit" } else { "wait_in_turn" })?;
        let pid = events.wait("leader")?.trim().parse()?;
        let late = if review {
            let (aid, entry) = wait_for_tool_approval_entry(&mut c, &id)?;
            Some(resolve(
                &id,
                &aid,
                Some(approval(&mut c, &id, &aid, &entry)?),
            ))
        } else {
            events.wait("executing")?;
            None
        };
        assert_eq!(
            backend(&mut c, Agent::Codex)?.steer_capability,
            SteerCapability::ActiveToolBoundary
        );
        revoke.cancel();
        assert_no_privileges(&mut c, Agent::Codex)?;
        assert_gone(pid)?;
        if let Some(late) = late {
            assert!(matches!(
                c.ping(cmd_frame(late))?,
                ServerFrame::Error { .. }
            ));
        }
        let R::SessionLoaded { snapshot } = query(
            &mut c,
            Q::LoadSession {
                session_id: id.clone(),
                since_seq: None,
                limit: None,
            },
        )?
        else {
            return Err("snapshot".into());
        };
        assert!(!snapshot.entries.iter().any(|e| matches!(&e.kind,
            protocol::TimelineEntryKind::AssistantMessage { turn_id, .. } if *turn_id == turn)));
        d.stop()?;
        assert_eq!(launches(&home, &mut events)?, (0, 1));
        let db = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM native_turns WHERE session=? AND pending=0 AND native_id IS NULL",
                [id.as_str()],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        assert!(!dir.join("approved.rs").exists());
        check_sentinels(&dir)?;
    }
    Ok(())
}

#[test]
fn failed_direct_handshake_never_retries_a_read_through_open_live() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let home = home(&tmp)?;
    let dir = workspace(&home)?;
    let mut events = dual_peer(
        &home,
        Agent::Codex,
        r#"
recv initialize
emit '{"id":1,"error":{"code":-32601,"message":"unavailable"}}'
exit 1
"#,
    )?;
    let d = daemon(&home)?;
    let mut c = d.client()?;
    let (bot, scope) = setup(&mut c, Agent::Codex, &dir)?;
    let id = create(&mut c, bot, scope)?;
    raise_autonomy_and_mode(
        &mut c,
        &id,
        AutonomyTier::L3,
        SessionPermissionMode::ReadOnlyPlan,
    )?;
    let turn = send_msg(&mut c, &id, "read only once")?;
    assert_gone(events.wait("leader")?.trim().parse()?)?;
    wait_idle(&mut c, &id)?;
    assert_no_privileges(&mut c, Agent::Codex)?;
    let db = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
    assert_eq!(
        db.query_row(
            "SELECT count(*),sum(claimed) FROM live_starts WHERE turn=?",
            [turn.as_str()],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )?,
        (1, 1)
    );
    assert_eq!(launches(&home, &mut events)?, (0, 1));
    check_sentinels(&dir)?;
    d.stop()
}

fn assert_group_gone(pid: i32) -> Test {
    use nix::{errno::Errno, sys::signal::killpg, unistd::Pid};
    assert_gone(pid)?;
    let start = Instant::now();
    while killpg(Pid::from_raw(pid), None) != Err(Errno::ESRCH) {
        if start.elapsed() > Duration::from_secs(2) {
            return Err("native process group survived teardown".into());
        }
        wait_ms(10);
    }
    Ok(())
}

const ROOT_PARENTS: [&str; 3] = [
    "canonical",
    "plain/parent",
    r#".hidden/path+ [a]  # $.^| (z)"#,
];

#[test]
fn direct_protocol_reads_source_under_visible_and_hidden_ancestors() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for parent in ROOT_PARENTS {
        let tmp = tempfile::Builder::new().prefix("b1-").tempdir_in("/tmp")?;
        let home = home(&tmp)?;
        let dir = workspace(&private_dir(&home, parent)?)?;
        let nested = private_dir(&dir, "sub/deep")?;
        // WorkspaceScope rejects an incomplete Git marker before launch.
        private_dir(&dir, ".git/objects")?;
        private_dir(&dir, ".git/refs/heads")?;
        fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n")?;
        for base in [&dir, &nested] {
            private_dir(base, ".git")?;
            fs::write(base.join(".git/config"), "[core]\n\tbare = false\n")?;
            for name in [".env", "secrets.json", "fixture.pem"] {
                fs::write(base.join(name), "synthetic-only\n")?;
            }
        }
        let checks = r#"
test "$HOME" != "$TMPDIR" || exit 80
printf 'saved\n' > "$TMPDIR/state" || exit 81
IFS= read -r saved < "$TMPDIR/state" && test "$saved" = saved || exit 82
record state "$saved"
record home "$HOME"
"#;
        use std::os::unix::fs::MetadataExt;
        let peer = CODEX.replace(
            "recv thread/",
            r#"recv thread/
case "$line" in *'"sandbox":"read-only"'*) ;; *) exit 83;; esac"#,
        );
        let mut events = fixture(&home, Agent::Codex, &format!("{checks}{peer}"))?;
        let identity = || -> Test<_> {
            let path = home.join(".local/bin/codex");
            let m = path.metadata()?;
            Ok((m.dev(), m.ino(), hex_core::sha256(&fs::read(path)?)))
        };
        let before = identity()?;
        let d = daemon(&home)?;
        let mut c = d.client()?;
        let (bot, scope) = setup(&mut c, Agent::Codex, &dir)?;
        let id = create(&mut c, bot, scope)?;
        raise_autonomy_and_mode(
            &mut c,
            &id,
            AutonomyTier::L1,
            SessionPermissionMode::ReadOnlyPlan,
        )?;
        let turn = send_msg(&mut c, &id, "read source")?;
        assert_eq!(answer(&mut c, &id, &turn)?, "sourceOK new denied");
        assert_eq!(identity()?, before);
        assert_eq!(events.wait("home")?.trim(), home.to_str().ok_or("home")?);
        assert_eq!(events.wait("state")?, "saved\n");
        assert_eq!(events.wait("launches")?, "x");
        assert_group_gone(events.wait("leader")?.trim().parse()?)?;
        check_sentinels(&dir)?;
        assert!(!dir.join("approved.rs").exists());
        d.stop()?;
    }
    Ok(())
}

#[test]
fn native_fork_enforces_all_parent_child_permission_pairs() -> Test {
    use SessionPermissionMode::*;
    use hex_core::SessionPermissionMode as Mode;

    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let home = home(&tmp)?;
    let dir = workspace(&home)?;
    let target = dir.join("approved.rs");
    // Auto and Full both allow this add. Observe the actual turn policy as well.
    let peer = CODEX.replace(
        "recv turn/start",
        r#"recv turn/start
case "$line" in
    *'"approvalPolicy":"on-request"'*) resumed="$resumed on-request";;
    *'"approvalPolicy":"untrusted"'*) resumed="$resumed untrusted";;
    *'"approvalPolicy":"never"'*) resumed="$resumed never";;
    *) exit 99;;
esac"#,
    );
    let _events = fixture(&home, Agent::Codex, &peer)?;
    let executable = home.join(".local/bin").join(Agent::Codex.binary());
    let binary = hex_core::sha256(&fs::read(executable)?);
    let (tx, rx) = mpsc::channel();
    let d = with_transport(&home, move |t| {
        if t.agent != Agent::Codex || t.binary != binary {
            return None;
        }
        tx.send((t.session.clone(), t.mode)).ok()?;
        Some(InferenceLease::new(
            t,
            Instant::now() + Duration::from_secs(60),
            TurnCancel::default(),
        ))
    })?;
    let mut c = d.client()?;
    let (bot, scope) = setup(&mut c, Agent::Codex, &dir)?;
    let children = [
        ReadOnlyPlan,
        ControlledApproval,
        WorkspaceAuto,
        FullAutonomy,
    ];
    let deny = (Mode::ReadOnlyPlan, "sourceOK new on-request denied");
    let review = (Mode::ControlledApproval, "sourceOK new untrusted allowed");
    let auto = (Mode::WorkspaceAuto, "sourceOK new untrusted allowed");
    let full = (Mode::FullAutonomy, "sourceOK new never allowed");
    for (parent_mode, row) in [
        (ReadOnlyPlan, [deny, deny, deny, deny]),
        (ControlledApproval, [deny, review, review, review]),
        (WorkspaceAuto, [deny, review, auto, auto]),
        (FullAutonomy, [deny, review, auto, full]),
    ] {
        let parent = create(&mut c, bot.clone(), scope.clone())?;
        raise_autonomy_and_mode(&mut c, &parent, AutonomyTier::L3, parent_mode)?;
        for (child_mode, (expected, reply)) in children.into_iter().zip(row) {
            let A::SessionForked { session, .. } = command(
                &mut c,
                C::ForkSession {
                    command_id: fresh_id().into(),
                    source_session_id: parent.clone(),
                    up_to_seq: 0.into(),
                    title: None,
                },
            )?
            else {
                return Err("fork failed".into());
            };
            assert_eq!(session.parent_session_id.as_ref(), Some(&parent));
            assert_eq!(session.workspace.scope_id(), scope.scope_id());
            let child = session.session_id;
            raise_autonomy_and_mode(&mut c, &child, AutonomyTier::L3, child_mode)?;
            for (id, requested) in [(&parent, parent_mode), (&child, child_mode)] {
                let R::SessionLoaded { snapshot } = query(
                    &mut c,
                    Q::LoadSession {
                        session_id: id.clone(),
                        since_seq: None,
                        limit: Some(0),
                    },
                )?
                else {
                    return Err("missing permission snapshot".into());
                };
                assert_eq!(snapshot.summary.permission_mode, requested);
            }

            assert!(!target.try_exists()?);
            let turn = send_msg(&mut c, &child, "ancestor ceiling")?;
            if expected == Mode::ControlledApproval {
                let (aid, entry) = wait_for_tool_approval_entry(&mut c, &child)?;
                assert!(entry.requires_host_approval_receipt);
                assert!(matches!(&entry.detail, NeedsYouDetail::ToolApproval {
                    tool_name, turn_id: Some(id), requires_host_approval_receipt: true, ..
                } if tool_name == "native_write" && id == &turn));
                for invalid in [None, Some(fresh_id().into())] {
                    assert!(matches!(
                        c.ping(cmd_frame(resolve(&child, &aid, invalid)))?,
                        ServerFrame::Error { .. }
                    ));
                    assert!(!target.try_exists()?);
                }
                let receipt = approval(&mut c, &child, &aid, &entry)?;
                assert!(!target.try_exists()?);
                let once = resolve(&child, &aid, Some(receipt));
                assert!(matches!(
                    command(&mut c, once.clone())?,
                    A::ToolApprovalResolved {
                        approval_id, resolution: ToolApprovalResolution::ApprovedOnce, ..
                    } if approval_id == aid
                ));
                let replay = c.ping(cmd_frame(once))?;
                assert!(matches!(replay, ServerFrame::Error { .. }));
            }
            let text = answer(&mut c, &child, &turn)?;
            let (session, mode) = rx.try_recv()?;
            assert_eq!(session, child.as_str());
            assert_eq!(mode, expected, "{parent_mode:?} -> {child_mode:?}");
            assert_eq!(text, reply, "{parent_mode:?} -> {child_mode:?}");
            if expected == Mode::ReadOnlyPlan {
                assert!(!target.try_exists()?);
            } else {
                assert_eq!(fs::read_to_string(&target)?, "committed");
                fs::remove_file(&target)?;
            }
            check_sentinels(&dir)?;
            writeln!(
                std::io::stderr(),
                "parent={parent_mode:?} child={child_mode:?} effective={mode:?} verified"
            )?;
        }
    }
    assert!(rx.try_recv().is_err());
    d.stop()
}

#[test]
fn v417_codex_auth_revokes_pending_output() -> Test {
    native_auth_failure(Agent::Codex, None)
}

#[test]
fn v417_claude_auth_revokes_pending_output() -> Test {
    native_auth_failure(Agent::Claude, None)
}

#[test]
fn v417_codex_auth_steer_rpc_401() -> Test {
    native_auth_failure(Agent::Codex, Some(false))
}

#[test]
fn v417_codex_auth_after_ack_with_open_item() -> Test {
    native_auth_failure(Agent::Codex, Some(true))
}

fn native_auth_failure(engine: Agent, ack: Option<bool>) -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let home = home(&tmp)?;
    let dir = workspace(&home)?;
    let (base, marker, delta, end) = if engine == Agent::Codex {
        (
            CODEX,
            "case \"$line\" in\n    *steer_me*",
            r#"emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"t","itemId":"m","delta":"BODY"}}'"#,
            r#"emit '{"method":"turn/completed","params":{"threadId":"bound1","turn":{"id":"t","status":"failed","error":{"codexErrorInfo":"unauthorized"}}}}'"#,
        )
    } else {
        (
            CLAUDE,
            "emit '{\"type\":\"control_request\"",
            r#"emit '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"BODY"}}}'"#,
            r#"emit '{"type":"result","session_id":"bound1","is_error":true,"subtype":"error_during_execution","api_error_status":401}'"#,
        )
    };
    let prefix = base.split_once(marker).ok_or("peer")?.0;
    let delta = delta.replace("BODY", &"revokemarker safe text ".repeat(160));
    let end = match ack {
        None => end.into(),
        Some(false) => r#"recv turn/steer
emit '{"id":4,"error":{"code":401,"message":"expired"}}'"#
            .to_owned(),
        Some(true) => format!(
            r#"recv turn/steer
emit '{{"id":4,"result":{{"turnId":"t"}}}}'
{end}"#
        ),
    };
    let peer = format!("{prefix}\n{}\n{end}", format!("{delta}\n").repeat(22));
    let mut events = fixture(&home, engine, &peer)?;
    let lease = TurnCancel::default();
    let token = lease.clone();
    #[cfg(debug_assertions)]
    let (barrier, drained) = mpsc::channel();
    let d = with_transport(&home, move |target| {
        let lease = InferenceLease::new(
            target,
            Instant::now() + Duration::from_secs(60),
            token.clone(),
        );
        #[cfg(debug_assertions)]
        let mut lease = lease;
        #[cfg(debug_assertions)]
        if ack == Some(true) {
            lease.quiesce_barrier = Some(barrier.clone());
        }
        Some(lease)
    })?;
    let mut c = d.client()?;
    let (bot, scope) = setup(&mut c, engine, &dir)?;
    let id = create(&mut c, bot, scope)?;
    let turn = send_msg(&mut c, &id, "read")?;
    let pid = events.wait("leader")?.trim().parse()?;
    if ack.is_some() {
        let start = Instant::now();
        while backend(&mut c, engine)?.steer_capability != SteerCapability::ActiveToolBoundary {
            if start.elapsed() > Duration::from_secs(4) {
                return Err("missing handshake".into());
            }
            wait_ms(10);
        }
        command(
            &mut c,
            C::SteerTurn {
                session_id: id.clone(),
                turn_id: turn.clone(),
                text: "redirect".into(),
                attachment_tokens: vec![],
            },
        )?;
    }
    wait_idle(&mut c, &id)?;
    assert_group_gone(pid)?;
    assert!(!lease.is_cancelled());
    assert_eq!(
        backend(&mut c, engine)?.orthogonal.auth,
        protocol::AuthState::Authenticated
    );
    let db = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
    let count = |sql| db.query_row::<i64, _, _>(sql, [], |r| r.get(0));
    let users = count(
        "SELECT count(*) FROM wire_timeline WHERE json_extract(body,'$.kind.text')='redirect' AND json_extract(body,'$.kind.steered_turn_id') IS NOT NULL",
    )?;
    assert_eq!(users, i64::from(ack == Some(true)));
    assert_eq!(
        [
            count("SELECT count(*) FROM wire_timeline WHERE body LIKE '%revokemarker%'")?,
            count("SELECT count(*) FROM wire_records WHERE kind='AssistantFullText'")?,
            count(
                "SELECT count(*) FROM session_history_fts WHERE session_history_fts MATCH 'revokemarker'"
            )?,
        ],
        [0; 3]
    );
    let code: String = db.query_row(
        "SELECT json_extract(body,'$.delta.error.code') FROM wire_log
         WHERE json_extract(body,'$.delta.turn_id')=? AND json_extract(body,'$.delta.kind')='turn_failed'",
        [turn.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(code, "auth_expired");
    #[cfg(debug_assertions)]
    if ack == Some(true) {
        assert!(!drained.try_recv()?, "revoked before ACK");
        assert!(drained.try_recv()?, "quiesced before revocation");
    }
    d.stop()
}

#[test]
fn v417_native_read_results_are_correlated() -> Test {
    use protocol::{ToolExecutionStatus as Status, ToolExecutionTier};
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut observed = vec![];
    for (engine, base, marker, frames) in [
        (
            Agent::Codex,
            CODEX,
            "case \"$line\" in\n    *steer_me*",
            r#"
emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"t","item":{"id":"probe","type":"commandExecution","source":"agent","command":"cat source.rs","cwd":"'"$PWD"'","commandActions":[{"type":"unknown","command":"cat source.rs"}],"status":"inProgress"}}}'
emit '{"method":"item/commandExecution/requestApproval","id":"approval","params":{"threadId":"bound1","turnId":"t","itemId":"probe","command":"cat source.rs","cwd":"'"$PWD"'","commandActions":[{"type":"unknown","command":"cat source.rs"}]}}'
answer
test "$result" = allowed || exit 93
emit '{"method":"item/completed","params":{"threadId":"bound1","turnId":"t","item":{"id":"probe","type":"commandExecution","status":"completed","exitCode":1,"aggregatedOutput":"private-stdout"}}}'
emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"t","delta":"done"}}'
emit '{"method":"turn/completed","params":{"threadId":"bound1","turn":{"id":"t","status":"completed"}}}'"#,
        ),
        (
            Agent::Claude,
            CLAUDE,
            "emit '{\"type\":\"control_request\"",
            r#"
emit '{"type":"assistant","session_id":"bound1","message":{"content":[{"type":"tool_use","name":"Read","id":"probe","input":{"file_path":"source.rs"}},{"type":"tool_use","name":"Read","id":"unfinished","input":{"file_path":"source.rs"}}]}}'
emit '{"type":"user","session_id":"bound1","message":{"content":[{"type":"tool_result","tool_use_id":"probe","is_error":true,"content":"private-stdout"}]}}'
emit '{"type":"result","subtype":"success","session_id":"bound1","is_error":false,"result":"done"}'"#,
        ),
        (
            Agent::Gemini,
            ACP,
            "emit '{\"jsonrpc\":\"2.0\",\"id\":\"outside\"",
            r#"
for status in cancelled failed completed; do
    emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"bound1","update":{"sessionUpdate":"tool_call","kind":"search","toolCallId":"'"$status"'","status":"pending"}}}'
    emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"bound1","update":{"sessionUpdate":"tool_call_update","toolCallId":"'"$status"'","status":"'"$status"'","locations":[{"path":"source.rs"}],"rawOutput":"private-stdout"}}}'
done
emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"bound1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"done"}}}}'
emit '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'"#,
        ),
    ] {
        let tmp = TempDir::new_in("/tmp")?;
        let home = home(&tmp)?;
        let dir = workspace(&home)?;
        let peer = format!("{}\n{frames}", base.split_once(marker).ok_or("peer")?.0);
        let _events = fixture(&home, engine, &peer)?;
        let d = if engine == Agent::Codex {
            plain_daemon(&home)?
        } else {
            daemon(&home)?
        };
        let mut c = d.client()?;
        let (bot, scope) = setup(&mut c, engine, &dir)?;
        let id = create(&mut c, bot, scope)?;
        raise_autonomy_and_mode(
            &mut c,
            &id,
            AutonomyTier::L3,
            SessionPermissionMode::WorkspaceAuto,
        )?;
        let turn = send_msg(&mut c, &id, "inspect")?;
        wait_idle(&mut c, &id)?;
        let R::SessionLoaded { snapshot } = query(
            &mut c,
            Q::LoadSession {
                session_id: id,
                since_seq: None,
                limit: None,
            },
        )?
        else {
            return Err("snapshot".into());
        };
        assert!(
            snapshot.entries.iter().any(|e| matches!(&e.kind,
            protocol::TimelineEntryKind::AssistantMessage {turn_id,text,..}
                if *turn_id == turn && text == "done")),
            "{engine:?}"
        );
        assert!(!serde_json::to_string(&snapshot.entries)?.contains("private-stdout"));
        for entry in snapshot.entries {
            if let protocol::TimelineEntryKind::AssistantMessage { tool_receipts, .. } = entry.kind
            {
                for r in tool_receipts
                    .into_iter()
                    .filter(|r| r.tier == ToolExecutionTier::ReadChip)
                {
                    assert!(r.payload.is_none());
                    observed.push((engine, r.status, r.affected_target));
                }
            }
        }
        d.stop()?;
    }
    let expected = |engine, status| (engine, status, Some("source.rs".to_owned()));
    assert_eq!(
        observed,
        [
            expected(Agent::Codex, Status::Failed),
            expected(Agent::Claude, Status::Failed),
            expected(Agent::Gemini, Status::Failed),
            expected(Agent::Gemini, Status::Failed),
            expected(Agent::Gemini, Status::Committed)
        ]
    );
    Ok(())
}
