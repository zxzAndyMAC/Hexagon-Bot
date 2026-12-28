//! Offline deterministic W351 regressions for workspace rehydration, multi-worktree,
//! trust-root pinning, bounded read-only probes, and dynamic Binding::Native routing.
use hex_agent::{
    EffortLevel,
    cli_selection::{Evidence, Product, Target},
    live::Installation as NativeInstallation,
};
use hex_daemon::{
    auth::AppKey,
    ids::BackendId as CoreBackendId,
    platform::{self, Agent, Auth, Installation, probe},
    transport::{Client, HostServices, Reply, Request, serve_host},
};
use hex_protocol::{
    AuthState, BackendKind, BackendUiPrimaryState, ClientFrame, CommandRequest as C,
    CommandResponse as A, ErrorCode, FallbackSlot, FallbackSlotHealth, GuideAction, GuideResult,
    MidTurnSwitchPolicy, ModelServiceProtocol, QueryRequest as Q, QueryResponse as R, ServerFrame,
    ServiceDraftInput, ServiceTestMode, SessionTarget, SteerCapability, WorkspaceScope,
    WorkspaceScopeId,
};
use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
use rusqlite::Connection;
use std::{
    ffi::OsStr,
    fs,
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::TempDir;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

const KEY: [u8; 32] = [35; 32];
static PROBE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn req_id() -> hex_protocol::RequestId {
    uuid::Uuid::now_v7().to_string().into()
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
    sock: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl HostDaemon {
    fn start(run: PathBuf, services: HostServices) -> Test<Self> {
        let sock = run.join("daemon.sock");
        let handle = thread::spawn(move || serve_host(&run, KEY, services));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !sock.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        Ok(Self {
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
        if let Ok(mut c) = Client::connect(&self.sock, &AppKey::new(KEY)) {
            let _ = c.request(&Request::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn cmd_ok(c: &mut Client, command: C) -> Test<A> {
    match c.ping(ClientFrame::Command {
        request_id: req_id(),
        command,
    })? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        other => Err(format!("expected CommandAck, got {other:?}").into()),
    }
}

fn cmd_err(c: &mut Client, command: C) -> Test<ErrorCode> {
    match c.ping(ClientFrame::Command {
        request_id: req_id(),
        command,
    })? {
        ServerFrame::Error { error, .. } => Ok(error.code),
        other => Err(format!("expected Error, got {other:?}").into()),
    }
}

fn query_ok(c: &mut Client, query: Q) -> Test<R> {
    match c.ping(ClientFrame::Query {
        request_id: req_id(),
        query,
    })? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        other => Err(format!("expected QueryResult, got {other:?}").into()),
    }
}

fn query_err(c: &mut Client, query: Q) -> Test<ErrorCode> {
    match c.ping(ClientFrame::Query {
        request_id: req_id(),
        query,
    })? {
        ServerFrame::Error { error, .. } => Ok(error.code),
        other => Err(format!("expected Error, got {other:?}").into()),
    }
}

fn create_bound_session(
    c: &mut Client,
    workspace: WorkspaceScope,
) -> Test<hex_protocol::SessionId> {
    let R::BotList { bots } = query_ok(c, Q::ListBots)? else {
        return Err("expected BotList".into());
    };
    let bot_id = bots.into_iter().next().ok_or("no default bot")?.bot_id;
    let A::SessionCreated { session } = cmd_ok(
        c,
        C::CreateSession {
            target: SessionTarget::DirectBot { bot_id },
            workspace,
            title: None,
            is_instant: false,
        },
    )?
    else {
        return Err("expected SessionCreated".into());
    };
    Ok(session.session_id)
}

fn git(dir: &Path, args: &[&str]) -> Test {
    let status = Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(format!("git {:?} failed", args).into());
    }
    Ok(())
}

// Group 1: Workspace rehydration across daemon restart, inode-tamper fail-closed,
// UnbindWorkspace ON DELETE CASCADE, zero canonical_path leak, and hot-upgrade migration.
#[test]
fn w351_workspace_rehydration_tamper_cascade_and_upgrade() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let run = private_dir(&home.join(".hexagon/v2"), "run")?;
    let work = private_dir(tmp.path(), "secret-project-alpha")?;
    fs::write(work.join("hello.txt"), "rehydrated-content")?;

    let d1 = HostDaemon::start(
        run.clone(),
        HostServices::default().with_home_dir(home.clone()),
    )?;
    let mut c1 = d1.client()?;
    let A::WorkspaceBound { scope } = cmd_ok(
        &mut c1,
        C::BindWorkspacePath {
            raw_path: work.to_str().ok_or("utf8")?.into(),
        },
    )?
    else {
        return Err("expected WorkspaceBound".into());
    };
    let scope_id = scope.scope_id().ok_or("scope_id")?.clone();
    assert!(!serde_json::to_string(&scope)?.contains("secret-project-alpha"));
    let session_id = create_bound_session(&mut c1, scope)?;
    d1.stop()?;

    // Restart brand-new daemon instance on same DB: in-memory cache is cold.
    let d2 = HostDaemon::start(
        run.clone(),
        HostServices::default().with_home_dir(home.clone()),
    )?;
    let mut c2 = d2.client()?;
    let R::WorkspaceFiles { entries, .. } = query_ok(
        &mut c2,
        Q::ListWorkspaceFiles {
            session_id: session_id.clone(),
            scope_id: scope_id.clone(),
            rel_dir: None,
            max_entries: Some(32),
        },
    )?
    else {
        return Err("expected WorkspaceFiles".into());
    };
    assert!(entries.iter().any(|e| e.rel_path == "hello.txt"));

    let R::WorkspaceFileContent { file } = query_ok(
        &mut c2,
        Q::ReadWorkspaceFile {
            session_id: session_id.clone(),
            scope_id: scope_id.clone(),
            rel_path: "hello.txt".into(),
            max_bytes: None,
        },
    )?
    else {
        return Err("expected WorkspaceFileContent".into());
    };
    assert_eq!(file.content_utf8, "rehydrated-content");

    let resolved = c2.request(&Request::ResolveWorkspaceTarget {
        session_id: session_id.clone(),
        scope_id: scope_id.clone(),
        rel_path: "hello.txt".into(),
    })?;
    assert!(matches!(
        resolved,
        Reply::WorkspaceTargetResolved { is_dir: false, .. }
    ));

    let R::BoundWorkspaces { workspaces } = query_ok(&mut c2, Q::ListBoundWorkspaces)? else {
        return Err("expected BoundWorkspaces".into());
    };
    assert!(!serde_json::to_string(&workspaces)?.contains("secret-project-alpha"));
    d2.stop()?;

    // Tamper: delete and recreate directory (new inode) -> fail-closed Unauthorized on restart.
    let moved = tmp.path().join("moved-away");
    fs::rename(&work, &moved)?;
    fs::create_dir(&work)?;
    fs::write(work.join("hello.txt"), "imposter")?;

    let d3 = HostDaemon::start(
        run.clone(),
        HostServices::default().with_home_dir(home.clone()),
    )?;
    let mut c3 = d3.client()?;
    assert_eq!(
        query_err(
            &mut c3,
            Q::ListWorkspaceFiles {
                session_id: session_id.clone(),
                scope_id: scope_id.clone(),
                rel_dir: None,
                max_entries: Some(32),
            }
        )?,
        ErrorCode::Unauthorized
    );
    assert_eq!(
        query_err(
            &mut c3,
            Q::ReadWorkspaceFile {
                session_id: session_id.clone(),
                scope_id: scope_id.clone(),
                rel_path: "hello.txt".into(),
                max_bytes: None,
            }
        )?,
        ErrorCode::Unauthorized
    );
    assert!(matches!(
        c3.request(&Request::ResolveWorkspaceTarget {
            session_id: session_id.clone(),
            scope_id: scope_id.clone(),
            rel_path: "hello.txt".into(),
        })?,
        Reply::Rejected
    ));

    // UnbindWorkspace physically cascades workspace_path_roots to 0 rows.
    cmd_ok(
        &mut c3,
        C::UnbindWorkspace {
            workspace_scope_id: scope_id,
        },
    )?;
    d3.stop()?;

    let db_path = home.join(".hexagon/v2/db/main.sqlite");
    {
        let conn = Connection::open(&db_path)?;
        let count: i64 = conn.query_row("SELECT count(*) FROM workspace_path_roots", [], |r| {
            r.get(0)
        })?;
        assert_eq!(count, 0);
        // Simulate legacy DB upgrade missing workspace_path_roots.
        conn.execute_batch("DROP TABLE workspace_path_roots;")?;
    }
    let d4 = HostDaemon::start(run, HostServices::default().with_home_dir(home))?;
    d4.stop()?;
    let conn = Connection::open(&db_path)?;
    assert!(conn.table_exists(None, "workspace_path_roots")?);
    Ok(())
}

// Group 2: Multi-worktree same Git repo unlocked live and across restart.
#[test]
fn w351_multi_worktree_same_git_repo_unlocked() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let run = private_dir(&home.join(".hexagon/v2"), "run")?;
    let main_tree = private_dir(tmp.path(), "repo-main")?;
    git(&main_tree, &["init", "-q", "-b", "main"])?;
    fs::write(main_tree.join("shared.txt"), "from-main")?;
    git(&main_tree, &["add", "shared.txt"])?;
    git(
        &main_tree,
        &[
            "-c",
            "user.name=tester",
            "-c",
            "user.email=tester@example.invalid",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    )?;
    let wt2 = tmp.path().join("repo-wt2");
    git(
        &main_tree,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat",
            wt2.to_str().ok_or("wt2")?,
        ],
    )?;
    fs::write(wt2.join("wt2_only.txt"), "from-wt2")?;

    let d1 = HostDaemon::start(
        run.clone(),
        HostServices::default().with_home_dir(home.clone()),
    )?;
    let mut c1 = d1.client()?;
    let A::WorkspaceBound { scope: s1 } = cmd_ok(
        &mut c1,
        C::BindWorkspacePath {
            raw_path: main_tree.to_str().ok_or("main")?.into(),
        },
    )?
    else {
        return Err("bind main".into());
    };
    let A::WorkspaceBound { scope: s2 } = cmd_ok(
        &mut c1,
        C::BindWorkspacePath {
            raw_path: wt2.to_str().ok_or("wt2")?.into(),
        },
    )?
    else {
        return Err("bind wt2".into());
    };
    assert_eq!(s1.scope_id(), s2.scope_id());
    let scope_id: WorkspaceScopeId = s2.scope_id().ok_or("scope_id")?.clone();
    let session_id = create_bound_session(&mut c1, s2)?;

    // Both worktrees exist in workspace_paths (count == 2), yet file ops succeed on wt2!
    let R::WorkspaceFileContent { file } = query_ok(
        &mut c1,
        Q::ReadWorkspaceFile {
            session_id: session_id.clone(),
            scope_id: scope_id.clone(),
            rel_path: "wt2_only.txt".into(),
            max_bytes: None,
        },
    )?
    else {
        return Err("read wt2".into());
    };
    assert_eq!(file.content_utf8, "from-wt2");
    d1.stop()?;

    // Verify 2 rows exist in workspace_paths and restart rehydrates cleanly!
    {
        let conn = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
        let count: i64 =
            conn.query_row("SELECT count(*) FROM workspace_paths", [], |r| r.get(0))?;
        assert_eq!(count, 2);
    }
    let d2 = HostDaemon::start(run, HostServices::default().with_home_dir(home))?;
    let mut c2 = d2.client()?;
    let R::WorkspaceFiles { entries, .. } = query_ok(
        &mut c2,
        Q::ListWorkspaceFiles {
            session_id: session_id.clone(),
            scope_id: scope_id.clone(),
            rel_dir: None,
            max_entries: Some(32),
        },
    )?
    else {
        return Err("list after restart".into());
    };
    assert!(entries.iter().any(|e| e.rel_path == "wt2_only.txt"));
    assert!(matches!(
        c2.request(&Request::ResolveWorkspaceTarget {
            session_id,
            scope_id,
            rel_path: "wt2_only.txt".into(),
        })?,
        Reply::WorkspaceTargetResolved { is_dir: false, .. }
    ));
    d2.stop()
}

fn install_mock_clis(home: &Path, signed_in: bool) -> Test {
    let bin = home.join(".local/bin");
    fs::create_dir_all(&bin)?;
    fs::set_permissions(home.join(".local"), fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
    let flag = home.join("codex-logged-in");
    if signed_in {
        fs::write(&flag, "1")?;
    }
    write_exec(
        &bin.join("codex"),
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"codex-cli 0.177.4\"; exit 0; fi\nif [ \"$1\" = \"login\" ] && [ \"$2\" = \"status\" ]; then\n  if [ -f \"{}\" ]; then echo \"Logged in\"; exit 0; else echo \"Not logged in\"; exit 1; fi\nfi\nif [ \"$1\" = \"login\" ]; then echo \"codex-login-pty\"; exit 0; fi\nexit 0\n",
            flag.display()
        )
        .as_bytes(),
        0o700,
    )?;
    write_exec(
        &bin.join("claude"),
        b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"2.1.346 (Claude Code)\"; exit 0; fi\nif [ \"$1\" = \"auth\" ] && [ \"$2\" = \"status\" ]; then echo '{\"loggedIn\":true}'; exit 0; fi\nexit 0\n",
        0o700,
    )?;
    write_exec(
        &bin.join("agy"),
        b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"1.4.2\"; exit 0; fi\nif [ \"$1\" = \"models\" ]; then printf 'gemini-2.5-pro\\nclaude-sonnet-4\\n'; exit 0; fi\nexit 0\n",
        0o700,
    )?;
    write_exec(
        &bin.join("gemini"),
        b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"0.38.1\"; exit 0; fi\nexit 0\n",
        0o700,
    )?;
    let gem_dir = home.join(".gemini");
    fs::create_dir_all(&gem_dir)?;
    fs::write(
        gem_dir.join("settings.json"),
        r#"{"security":{"auth":{"selectedType":"vertex-ai"}}}"#,
    )?;
    let oc_dir = home.join(".opencode/bin");
    fs::create_dir_all(&oc_dir)?;
    fs::set_permissions(home.join(".opencode"), fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(&oc_dir, fs::Permissions::from_mode(0o700))?;
    write_exec(
        &oc_dir.join("opencode"),
        b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"0.9.1\"; exit 0; fi\nif [ \"$1\" = \"auth\" ] && [ \"$2\" = \"list\" ]; then echo \"anthropic  api\"; exit 0; fi\nexit 0\n",
        0o700,
    )?;
    // Warm macOS Endpoint Security first-exec cache on freshly written fixture scripts
    // so parallel ProbeAllBackends measures probe logic rather than cold EDR scan spikes.
    for script in [
        bin.join("codex"),
        bin.join("claude"),
        bin.join("agy"),
        bin.join("gemini"),
        oc_dir.join("opencode"),
    ] {
        let _ = Command::new(script)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    Ok(())
}

// Groups 3 & 4: Dynamic Binding::Native sync, Providers::commit preservation,
// OpenCode foreground support, default-vs-evidence enforcement, and Kernel::guide boundary.
#[test]
fn w351_dynamic_native_sync_commit_preservation_and_guide_boundary() -> Test {
    let _probe_guard = PROBE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    probe::invalidate_cache();
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let run = private_dir(&home.join(".hexagon/v2"), "run")?;
    install_mock_clis(&home, true)?;

    let d = HostDaemon::start(run, HostServices::default().with_home_dir(home.clone()))?;
    let mut c = d.client()?;
    let A::BackendsProbed { backends, .. } = cmd_ok(
        &mut c,
        C::ProbeAllBackends {
            include_login_shell_path: false,
        },
    )?
    else {
        return Err("expected BackendsProbed".into());
    };

    // Single canonical BackendId per CLI (no duplicate live/* cards).
    for name in ["codex", "claude", "agy", "gemini"] {
        let matches: Vec<_> = backends.iter().filter(|b| b.display_name == name).collect();
        assert_eq!(matches.len(), 1, "expected exactly 1 card for {name}");
        let b = matches[0];
        assert_eq!(b.orthogonal.auth, AuthState::Authenticated, "{name}");
        assert_eq!(b.ui_status.primary, BackendUiPrimaryState::Ready, "{name}");
        assert!(b.capabilities.streaming, "{name} streaming");
        assert!(b.capabilities.cancel_inflight, "{name} cancel_inflight");
        assert_ne!(b.steer_capability, SteerCapability::Unsupported, "{name}");
    }
    let opencode = backends
        .iter()
        .find(|b| b.display_name == "opencode")
        .ok_or("opencode missing")?;
    assert_eq!(opencode.orthogonal.auth, AuthState::Authenticated);
    assert_eq!(
        opencode.orthogonal.protocol,
        hex_protocol::ProtocolState::Acp
    );
    assert_eq!(
        opencode.dispatch_readiness,
        Some(hex_protocol::BackendDispatchReadiness::ReadyDirect)
    );
    assert_eq!(opencode.ui_status.primary, BackendUiPrimaryState::Ready);
    assert_eq!(opencode.available_models, ["default"]);
    assert!(opencode.capabilities.streaming);

    let codex_id = backends
        .iter()
        .find(|b| b.display_name == "codex")
        .ok_or("codex")?
        .backend_id
        .clone();

    // Enroll a Direct LLM local service -> calls Providers::commit(tx).
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let draft = ServiceDraftInput {
        preset_id: None,
        brand_key: None,
        name: "LocalDirect".into(),
        protocol: ModelServiceProtocol::OpenAiChat,
        base_url: format!("http://{}", listener.local_addr()?),
        local_no_key: true,
    };
    let A::ServicePrepared { prepared } = cmd_ok(
        &mut c,
        C::PrepareService {
            draft,
            expected_rev: None,
            target_service_id: None,
        },
    )?
    else {
        return Err("expected ServicePrepared".into());
    };
    let serve_models = |l: &TcpListener| -> Test<JoinHandle<std::io::Result<()>>> {
        let l = l.try_clone()?;
        Ok(thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut io, _) = l.accept()?;
            let mut buf = [0u8; 2048];
            let _ = io.read(&mut buf)?;
            let body = r#"{"data":[{"id":"local-chat"}]}"#;
            write!(
                io,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
        }))
    };
    let draft_id_str = prepared.draft_id.to_string();
    let h1 = serve_models(&listener)?;
    cmd_ok(
        &mut c,
        C::TestService {
            service_or_draft_id: draft_id_str.clone(),
            mode: ServiceTestMode::Catalog,
            model_id: Some("local-chat".into()),
        },
    )?;
    h1.join().map_err(|_| "catalog thread")??;
    let h2 = serve_models(&listener)?;
    query_ok(
        &mut c,
        Q::FetchServiceModels {
            service_or_draft_id: draft_id_str,
            cursor: None,
        },
    )?;
    h2.join().map_err(|_| "fetch thread")??;
    cmd_ok(
        &mut c,
        C::CreateService {
            command_id: uuid::Uuid::now_v7().to_string().into(),
            draft_id: prepared.draft_id,
            credential_receipt_id: None,
            enabled: true,
        },
    )?;

    // Providers::commit must retain all mounted Binding::Native routes!
    let R::BackendList {
        backends: after_commit,
    } = query_ok(&mut c, Q::ListBackends { kind_filter: None })?
    else {
        return Err("expected BackendList".into());
    };
    let direct_id = after_commit
        .iter()
        .find(|b| b.kind == BackendKind::DirectLlm && b.display_name == "LocalDirect")
        .ok_or("direct service missing")?
        .backend_id
        .clone();
    for name in ["codex", "claude", "agy", "gemini"] {
        let b = after_commit
            .iter()
            .find(|b| b.display_name == name)
            .ok_or("native missing after commit")?;
        assert_eq!(b.orthogonal.auth, AuthState::Authenticated);
        assert!(b.capabilities.streaming);
    }

    // Group 4: Kernel::guide allows StartPtyLogin on mounted native backend, rejects Direct LLM.
    assert_eq!(
        cmd_err(
            &mut c,
            C::GuideBackend {
                backend_id: direct_id,
                action: GuideAction::StartPtyLogin,
            }
        )?,
        ErrorCode::Conflict
    );
    let core_codex_id: CoreBackendId = uuid::Uuid::parse_str(codex_id.as_str())?.try_into()?;
    let Reply::Candidates(_, pins) =
        c.request(&Request::Inspect(Agent::Codex, core_codex_id, false))?
    else {
        return Err("expected Candidates".into());
    };
    assert!(matches!(
        c.request(&Request::Bind(core_codex_id, pins[0]))?,
        Reply::Ok
    ));
    let A::BackendGuideResult {
        result: GuideResult::PtyLoginOpened { .. },
    } = cmd_ok(
        &mut c,
        C::GuideBackend {
            backend_id: codex_id.clone(),
            action: GuideAction::StartPtyLogin,
        },
    )?
    else {
        return Err("expected PtyLoginOpened on mounted native codex".into());
    };
    let out = c.guide_read()?;
    assert!(String::from_utf8_lossy(&out).contains("codex-login-pty"));
    assert!(matches!(c.request(&Request::CloseGuide)?, Reply::Ok));

    // Sign out codex -> ProbeAllBackends unmounts codex immediately.
    fs::remove_file(home.join("codex-logged-in"))?;
    let A::BackendsProbed {
        backends: after_signout,
        ..
    } = cmd_ok(
        &mut c,
        C::ProbeAllBackends {
            include_login_shell_path: false,
        },
    )?
    else {
        return Err("expected BackendsProbed".into());
    };
    let codex_after = after_signout
        .iter()
        .find(|b| b.backend_id == codex_id)
        .ok_or("codex missing")?;
    assert_eq!(codex_after.orthogonal.auth, AuthState::SignedOut);
    assert_eq!(
        codex_after.ui_status.primary,
        BackendUiPrimaryState::Unauthenticated
    );
    assert!(!codex_after.capabilities.streaming);

    // Explicit model/effort selection STILL requires exact cli_selection::Evidence bound to binary SHA-256.
    let claude_path = home.join(".local/bin/claude").canonicalize()?;
    let claude_sha = hex_core::sha256(&fs::read(&claude_path)?);
    let inst = NativeInstallation::from_verified_path_with_home(
        "claude",
        home.clone(),
        claude_path.clone(),
        claude_sha,
        None,
    )?;
    let target = Target {
        product: Product::Claude,
        version: "2.1.346",
        binary: claude_sha,
        model: "sonnet",
    };
    assert!(
        inst.with_selection(target, Some(EffortLevel::High), None)
            .is_err()
    );
    let inst2 = NativeInstallation::from_verified_path_with_home(
        "claude",
        home,
        claude_path,
        claude_sha,
        None,
    )?;
    let proof = Evidence {
        target,
        levels: &[EffortLevel::High],
    };
    assert!(
        inst2
            .with_selection(target, Some(EffortLevel::High), Some(&proof))
            .is_ok()
    );
    d.stop()
}

// Group 5: probe.rs 2s timeout + killpg reap, 16 KiB stream cap, SecretRedactor,
// 30s cache hit + invalidation, and exact 5-backend parsers.
#[test]
fn w351_probe_guardrails_reap_cap_redaction_cache_and_parsers() -> Test {
    let _probe_guard = PROBE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    probe::invalidate_cache();
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;

    // 1. Timeout + killpg reap of both leader and background grandchild.
    let pid_file = tmp.path().join("grandchild.pid");
    let hang = tmp.path().join("hang.sh");
    write_exec(
        &hang,
        format!(
            "#!/bin/sh\n/bin/sleep 60 &\necho $! > \"{}\"\nwait\n",
            pid_file.display()
        )
        .as_bytes(),
        0o700,
    )?;
    let mut cmd = Command::new(&hang);
    let started = Instant::now();
    let out = probe::run_bounded(&mut cmd, &home, Duration::from_millis(200))?;
    assert!(out.timed_out);
    assert!(!out.success);
    assert!(started.elapsed() < Duration::from_millis(1_500));
    if let Ok(raw) = fs::read_to_string(&pid_file)
        && let Ok(gpid) = raw.trim().parse::<i32>()
    {
        let wait_until = Instant::now() + Duration::from_millis(500);
        while kill(Pid::from_raw(gpid), None) != Err(Errno::ESRCH) && Instant::now() < wait_until {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(kill(Pid::from_raw(gpid), None), Err(Errno::ESRCH));
    }

    // 2. 16 KiB stdout/stderr cap & SecretRedactor filtering.
    let noisy = tmp.path().join("noisy.sh");
    write_exec(
        &noisy,
        b"#!/bin/sh\necho 'sk-proj-1234567890abcdef1234567890abcdef'\ni=0\nwhile [ $i -lt 300 ]; do\n  printf '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\\n'\n  i=$((i+1))\ndone\n",
        0o700,
    )?;
    let mut cmd = Command::new(&noisy);
    let out = probe::run_bounded(&mut cmd, &home, Duration::from_millis(2_000))?;
    assert!(!out.timed_out);
    assert!(out.success);
    assert!(out.stdout.len() <= probe::MAX_STREAM_BYTES + 256);
    assert!(
        !out.stdout
            .contains("sk-proj-1234567890abcdef1234567890abcdef")
    );

    // 3. 30s cache hit + explicit invalidation.
    let counter = tmp.path().join("count");
    let bin = home.join(".local/bin");
    fs::create_dir_all(&bin)?;
    fs::set_permissions(home.join(".local"), fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
    write_exec(
        &bin.join("codex"),
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then printf x >> \"{}\"; echo \"1.2.3\"; exit 0; fi\necho \"Logged in\"\n",
            counter.display()
        )
        .as_bytes(),
        0o700,
    )?;
    let profile = CoreBackendId::fresh();
    let agent =
        platform::inspect(Agent::Codex, &home, OsStr::new(""), profile, 1, None)?.selected()?;
    let r1 = probe::probe_agent(&agent, &home);
    let r2 = probe::probe_agent(&agent, &home);
    assert_eq!(r1.version.as_deref(), Some("1.2.3"));
    assert_eq!(r1.auth, Auth::Authenticated);
    assert_eq!(r2.auth, Auth::Authenticated);
    assert_eq!(fs::read_to_string(&counter)?.len(), 1);
    probe::invalidate_cache();
    let r3 = probe::probe_agent(&agent, &home);
    assert_eq!(r3.auth, Auth::Authenticated);
    assert_eq!(fs::read_to_string(&counter)?.len(), 2);

    // 4. Exact 5-backend parser coverage.
    assert_eq!(
        probe::parse_semver("codex-cli v0.177.4-beta.1").as_deref(),
        Some("0.177.4")
    );
    assert_eq!(
        probe::parse_codex_auth(true, "Logged in as user", ""),
        Auth::Authenticated
    );
    assert_eq!(
        probe::parse_codex_auth(true, "Not logged in", ""),
        Auth::SignedOut
    );
    assert_eq!(
        probe::parse_codex_auth(false, "Logged in", ""),
        Auth::SignedOut
    );

    assert_eq!(
        probe::parse_claude_auth(true, r#"{"loggedIn":true}"#),
        Auth::Authenticated
    );
    assert_eq!(
        probe::parse_claude_auth(true, r#"{"authenticated":true}"#),
        Auth::Authenticated
    );
    assert_eq!(
        probe::parse_claude_auth(true, r#"{"loggedIn":false}"#),
        Auth::SignedOut
    );
    assert_eq!(probe::parse_claude_auth(true, "not-json"), Auth::SignedOut);

    let mut agy_out = String::from("Available models:\n../escape\n--danger\n");
    for i in 1..=20 {
        agy_out.push_str(&format!("- model-{i}\n"));
    }
    let (agy_auth, agy_models) = probe::parse_agy_models(true, &agy_out);
    assert_eq!(agy_auth, Auth::Authenticated);
    assert_eq!(agy_models.len(), 16);
    assert!(agy_models.iter().all(|m| probe::valid_model_id(m)));
    assert_eq!(probe::parse_agy_models(false, &agy_out).0, Auth::SignedOut);

    let gdir = home.join(".gemini");
    fs::create_dir_all(&gdir)?;
    assert_eq!(probe::inspect_gemini_auth(&home, 1_000), Auth::SignedOut);
    fs::write(gdir.join("oauth_creds.json"), r#"{"expiry_date":2000}"#)?;
    fs::write(
        gdir.join("google_accounts.json"),
        r#"{"active":"user@example.invalid"}"#,
    )?;
    let settings = gdir.join("settings.json");
    fs::write(
        &settings,
        r#"{"security":{"auth":{"selectedType":"oauth-personal"}}}"#,
    )?;
    assert_eq!(probe::inspect_gemini_auth(&home, 1_000), Auth::SignedOut);
    assert_eq!(probe::inspect_gemini_auth(&home, 3_000), Auth::SignedOut);
    fs::write(
        &settings,
        r#"{"security":{"auth":{"selectedType":"vertex-ai"}}}"#,
    )?;
    assert_eq!(
        probe::inspect_gemini_auth(&home, 1_000),
        Auth::Authenticated
    );

    assert_eq!(
        probe::parse_opencode_auth(true, "\x1b[32manthropic\x1b[0m  api-key\n"),
        Auth::Authenticated
    );
    assert_eq!(
        probe::parse_opencode_auth(true, "No credentials found\n"),
        Auth::SignedOut
    );
    assert_eq!(
        probe::parse_opencode_auth(false, "anthropic"),
        Auth::SignedOut
    );
    Ok(())
}

// Group 6: Trust-root security & pinned node script launcher verification.
#[test]
fn w351_trust_root_security_and_pinned_node_launcher() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let profile = CoreBackendId::fresh();

    // 1. Untrusted PATH hijack outside controlled roots -> hard rejected (Blocked).
    let evil_path = private_dir(tmp.path(), "evil-path")?;
    write_exec(
        &evil_path.join("codex"),
        b"#!/bin/sh\necho hijacked\n",
        0o700,
    )?;
    let report = platform::inspect(Agent::Codex, &home, evil_path.as_os_str(), profile, 1, None)?;
    assert_eq!(report.installation, Installation::Blocked);

    // 2. "shims" path component -> hard rejected.
    let shims_dir = home.join(".local/bin/Shims");
    fs::create_dir_all(&shims_dir)?;
    fs::set_permissions(home.join(".local"), fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(home.join(".local/bin"), fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(&shims_dir, fs::Permissions::from_mode(0o700))?;
    write_exec(&shims_dir.join("claude"), b"#!/bin/sh\nexit 0\n", 0o700)?;
    let report = platform::inspect(
        Agent::Claude,
        &home,
        shims_dir.as_os_str(),
        profile,
        1,
        None,
    )?;
    assert_eq!(report.installation, Installation::Blocked);

    // 3. World-writable / group-writable directory in user-home root -> hard rejected.
    let ww_dir = home.join(".npm-global/bin");
    fs::create_dir_all(&ww_dir)?;
    fs::set_permissions(home.join(".npm-global"), fs::Permissions::from_mode(0o700))?;
    write_exec(&ww_dir.join("gemini"), b"#!/bin/sh\nexit 0\n", 0o700)?;
    fs::set_permissions(&ww_dir, fs::Permissions::from_mode(0o777))?;
    let report = platform::inspect(Agent::Gemini, &home, OsStr::new(""), profile, 1, None)?;
    assert_eq!(report.installation, Installation::Blocked);
    fs::set_permissions(&ww_dir, fs::Permissions::from_mode(0o700))?;

    // 4. Controlled node script launcher (`#!/usr/bin/env node` & explicit nvm node) with pinned
    // nvm node Mach-O: executes directly via verified node without `/usr/bin/env`, and rejects
    // script or node tampering.
    let nvm_bin = home.join(".nvm/versions/node/v22.0.0/bin");
    fs::create_dir_all(&nvm_bin)?;
    for rel in [
        ".nvm",
        ".nvm/versions",
        ".nvm/versions/node",
        ".nvm/versions/node/v22.0.0",
        ".nvm/versions/node/v22.0.0/bin",
    ] {
        fs::set_permissions(home.join(rel), fs::Permissions::from_mode(0o700))?;
    }
    let node_path = nvm_bin.join("node");
    fs::copy("/usr/bin/true", &node_path)?;
    fs::set_permissions(&node_path, fs::Permissions::from_mode(0o700))?;
    let canonical_node = node_path.canonicalize()?;
    let script_path = ww_dir.join("gemini");
    write_exec(
        &script_path,
        b"#!/usr/bin/env node\nconsole.log('ok');\n",
        0o700,
    )?;

    let report = platform::inspect(Agent::Gemini, &home, OsStr::new(""), profile, 1, None)?;
    assert_eq!(report.installation, Installation::Available);
    let script_sha = hex_core::sha256(&fs::read(&script_path)?);
    let node_sha = hex_core::sha256(&fs::read(&node_path)?);
    let canonical_script = script_path.canonicalize()?;

    // Verify Installation::from_verified_path_with_home accepts matching script + node SHA-256.
    assert!(
        NativeInstallation::from_verified_path_with_home(
            "gemini",
            home.clone(),
            canonical_script.clone(),
            script_sha,
            Some((canonical_node.clone(), node_sha)),
        )
        .is_ok()
    );
    // Rejects node script when verified_node is omitted.
    assert!(
        NativeInstallation::from_verified_path_with_home(
            "gemini",
            home.clone(),
            canonical_script.clone(),
            script_sha,
            None,
        )
        .is_err()
    );
    // Rejects tampered script SHA-256.
    write_exec(
        &script_path,
        b"#!/usr/bin/env node\nconsole.log('tampered');\n",
        0o700,
    )?;
    assert!(
        NativeInstallation::from_verified_path_with_home(
            "gemini",
            home.clone(),
            canonical_script.clone(),
            script_sha,
            Some((canonical_node.clone(), node_sha)),
        )
        .is_err()
    );
    // Explicit nvm node shebang: pin must invalidate when node binary is tampered!
    let explicit_script = format!("#!{}\nconsole.log('ok');\n", canonical_node.display());
    write_exec(&script_path, explicit_script.as_bytes(), 0o700)?;
    let pinned_report = platform::inspect(Agent::Gemini, &home, OsStr::new(""), profile, 1, None)?;
    assert_eq!(pinned_report.installation, Installation::Available);
    let original_pin = pinned_report.selected()?.pin();
    fs::copy("/usr/bin/false", &node_path)?;
    fs::set_permissions(&node_path, fs::Permissions::from_mode(0o700))?;
    let after_node_tamper = platform::inspect(
        Agent::Gemini,
        &home,
        OsStr::new(""),
        profile,
        1,
        Some(original_pin),
    )?;
    assert_ne!(after_node_tamper.installation, Installation::Available);
    assert!(
        NativeInstallation::from_verified_path_with_home(
            "gemini",
            home,
            canonical_script,
            hex_core::sha256(explicit_script.as_bytes()),
            Some((canonical_node, node_sha)),
        )
        .is_err()
    );
    Ok(())
}

// R2 P0-1: Dynamic native Claude/Gemini model selection via Providers::selectable &
// Providers::bind_model with SHA-256 verified --model forwarding and fail-closed unlisted rejection.
#[test]
fn w351_r2_p0_1_dynamic_native_model_selection_and_verified_cli_args() -> Test {
    let _probe_guard = PROBE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    probe::invalidate_cache();
    let tmp = TempDir::new_in("/tmp")?;
    let base = tmp.path().canonicalize()?;
    let home = private_dir(&base, "home")?;
    let run = private_dir(&home.join(".hexagon/v2"), "run")?;
    let work = private_dir(&base, "r2-model-work")?;
    let bin = home.join(".local/bin");
    fs::create_dir_all(&bin)?;
    fs::set_permissions(home.join(".local"), fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;

    let claude_args = home.join("claude-args");
    write_exec(
        &bin.join("claude"),
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"2.1.346 (Claude Code)\"; exit 0; fi\nif [ \"$1\" = \"auth\" ] && [ \"$2\" = \"status\" ]; then echo '{{\"loggedIn\":true}}'; exit 0; fi\nprintf '%s\\n' \"$@\" > \"{}\"\nread -r _prompt || exit 91\necho '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"claude-r2\"}}'\necho '{{\"type\":\"stream_event\",\"event\":{{\"type\":\"content_block_delta\",\"delta\":{{\"type\":\"text_delta\",\"text\":\"hi-claude\"}}}}}}'\necho '{{\"type\":\"result\",\"session_id\":\"claude-r2\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"hi-claude\",\"usage\":{{\"input_tokens\":5,\"output_tokens\":2}}}}'\nread -r _eof\nexit 0\n",
            claude_args.display()
        )
        .as_bytes(),
        0o700,
    )?;
    let gemini_args = home.join("gemini-args");
    write_exec(
        &bin.join("gemini"),
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"0.38.1\"; exit 0; fi\nprintf '%s\\n' \"$@\" > \"{}\"\nread -r _init || exit 91\necho '{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{\"protocolVersion\":1}}}}'\nread -r _new || exit 91\necho '{{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{{\"sessionId\":\"gem-r2\"}}}}'\nread -r _prompt || exit 91\necho '{{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"gem-r2\",\"update\":{{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{{\"type\":\"text\",\"text\":\"hi-gemini\"}}}}}}}}'\necho '{{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{{\"stopReason\":\"end_turn\"}}}}'\nread -r _eof\nexit 0\n",
            gemini_args.display()
        )
        .as_bytes(),
        0o700,
    )?;
    let gem_dir = home.join(".gemini");
    fs::create_dir_all(&gem_dir)?;
    fs::write(
        gem_dir.join("settings.json"),
        r#"{"security":{"auth":{"selectedType":"vertex-ai"}}}"#,
    )?;
    for script in [bin.join("claude"), bin.join("gemini")] {
        let _ = Command::new(script)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    let d = HostDaemon::start(run, HostServices::default().with_home_dir(home))?;
    let mut c = d.client()?;
    let A::BackendsProbed { backends, .. } = cmd_ok(
        &mut c,
        C::ProbeAllBackends {
            include_login_shell_path: false,
        },
    )?
    else {
        return Err("expected BackendsProbed".into());
    };
    let claude_id = backends
        .iter()
        .find(|b| b.display_name == "claude")
        .ok_or("claude missing")?
        .backend_id
        .clone();
    let gemini_id = backends
        .iter()
        .find(|b| b.display_name == "gemini")
        .ok_or("gemini missing")?
        .backend_id
        .clone();

    let R::BotList { bots } = query_ok(&mut c, Q::ListBots)? else {
        return Err("expected BotList".into());
    };
    let bot = bots.into_iter().next().ok_or("default bot missing")?;
    cmd_ok(
        &mut c,
        C::UpsertFallbackChain {
            chain_id: Some(bot.fallback_chain_id),
            name: "r2 models".into(),
            shared: false,
            slots: vec![
                FallbackSlot {
                    backend_id: claude_id.clone(),
                    model_id: "sonnet".into(),
                    effort: None,
                    permission_profile: None,
                    health: FallbackSlotHealth::Ready,
                },
                FallbackSlot {
                    backend_id: gemini_id.clone(),
                    model_id: "gemini-2.5-pro".into(),
                    effort: None,
                    permission_profile: None,
                    health: FallbackSlotHealth::Ready,
                },
                FallbackSlot {
                    backend_id: claude_id.clone(),
                    model_id: "unlisted-1".into(),
                    effort: None,
                    permission_profile: None,
                    health: FallbackSlotHealth::Ready,
                },
            ],
        },
    )?;

    let A::WorkspaceBound { scope } = cmd_ok(
        &mut c,
        C::BindWorkspacePath {
            raw_path: work.to_str().ok_or("utf8")?.into(),
        },
    )?
    else {
        return Err("expected WorkspaceBound".into());
    };
    let A::SessionCreated { session } = cmd_ok(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot.bot_id.clone(),
            },
            workspace: scope,
            title: None,
            is_instant: false,
        },
    )?
    else {
        return Err("expected SessionCreated".into());
    };
    let session_id = session.session_id;

    let R::AgentOptions { options } = query_ok(
        &mut c,
        Q::ListAgentOptions {
            session_id: Some(session_id.clone()),
            bot_id: bot.bot_id.clone(),
        },
    )?
    else {
        return Err("expected AgentOptions".into());
    };
    let slot_selectable = |bid: &hex_protocol::BackendId, mid: &str| {
        options
            .options
            .iter()
            .find(|o| &o.backend_id == bid && o.models.iter().any(|m| m.id == mid))
            .map(|o| o.selectable)
    };
    assert_eq!(slot_selectable(&claude_id, "sonnet"), Some(true));
    assert_eq!(slot_selectable(&gemini_id, "gemini-2.5-pro"), Some(true));
    assert_eq!(slot_selectable(&claude_id, "unlisted-1"), Some(false));

    // Unlisted model strictly rejected on SelectTurnModel.
    assert_eq!(
        cmd_err(
            &mut c,
            C::SelectTurnModel {
                session_id: session_id.clone(),
                bot_id: bot.bot_id.clone(),
                backend_id: claude_id,
                model_id: "unlisted-1".into(),
                effort: None,
                expected_rev: options.chain_rev,
                policy: MidTurnSwitchPolicy::NextTurnOnly,
            },
        )?,
        ErrorCode::Unauthorized
    );

    let send_msg = |text: &str| C::SendMessage {
        retire_queued_item_id: None,
        session_id: session_id.clone(),
        text: text.into(),
        attachments: Vec::new(),
        mentions: Vec::new(),
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: Vec::new(),
        reply_target: None,
        diff_annotations: Vec::new(),
    };
    let wait_idle = |client: &mut Client| -> Test {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let R::SessionLoaded { snapshot } = query_ok(
                client,
                Q::LoadSession {
                    session_id: session_id.clone(),
                    since_seq: None,
                    limit: None,
                },
            )? && !snapshot.summary.is_running
            {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(25));
        }
        Err("turn did not finish in time".into())
    };

    // Slot 0: Claude "sonnet" -> SHA-256 verified `--model sonnet` forwarded to child process.
    cmd_ok(&mut c, send_msg("hello claude"))?;
    wait_idle(&mut c)?;
    let recorded_claude = fs::read_to_string(&claude_args)?;
    let claude_lines: Vec<_> = recorded_claude.lines().collect();
    assert!(
        claude_lines.windows(2).any(|w| w == ["--model", "sonnet"]),
        "missing --model sonnet in {claude_lines:?}"
    );

    // Select Gemini "gemini-2.5-pro" -> SHA-256 verified `--model gemini-2.5-pro` forwarded.
    cmd_ok(
        &mut c,
        C::SelectTurnModel {
            session_id: session_id.clone(),
            bot_id: bot.bot_id,
            backend_id: gemini_id,
            model_id: "gemini-2.5-pro".into(),
            effort: None,
            expected_rev: options.chain_rev,
            policy: MidTurnSwitchPolicy::NextTurnOnly,
        },
    )?;
    cmd_ok(&mut c, send_msg("hello gemini"))?;
    wait_idle(&mut c)?;
    let recorded_gemini = fs::read_to_string(&gemini_args)?;
    let gemini_lines: Vec<_> = recorded_gemini.lines().collect();
    assert!(
        gemini_lines
            .windows(2)
            .any(|w| w == ["--model", "gemini-2.5-pro"]),
        "missing --model gemini-2.5-pro in {gemini_lines:?}"
    );
    d.stop()
}

// R2 P1-2: Cold-restart multi-worktree partial survival in resources.rs::skill_paths().
#[test]
fn w351_r2_p1_2_skill_paths_partial_survival_after_cold_restart() -> Test {
    let _probe_guard = PROBE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    probe::invalidate_cache();
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let run = private_dir(&home.join(".hexagon/v2"), "run")?;
    let bin = home.join(".local/bin");
    fs::create_dir_all(&bin)?;
    fs::set_permissions(home.join(".local"), fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
    write_exec(
        &bin.join("codex"),
        b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"codex-cli 0.177.4\"; exit 0; fi\nif [ \"$1\" = \"login\" ] && [ \"$2\" = \"status\" ]; then echo \"Logged in\"; exit 0; fi\ncat > /dev/null\necho '{\"type\":\"item.completed\",\"item\":{\"id\":\"one\",\"type\":\"agent_message\",\"text\":\"ok\"}}'\necho '{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":5,\"output_tokens\":2}}'\n",
        0o700,
    )?;
    let _ = Command::new(bin.join("codex"))
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let main_tree = private_dir(tmp.path(), "repo-main-p12")?;
    git(&main_tree, &["init", "-q", "-b", "main"])?;
    fs::write(main_tree.join("readme.txt"), "root")?;
    git(&main_tree, &["add", "readme.txt"])?;
    git(
        &main_tree,
        &[
            "-c",
            "user.name=tester",
            "-c",
            "user.email=tester@example.invalid",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    )?;
    let skill_dir = main_tree.join(".hexagon/skills/surviving-skill");
    fs::create_dir_all(&skill_dir)?;
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: surviving-skill\ndescription: survives partial worktree delete\n---\nBody\n",
    )?;
    let wt2 = tmp.path().join("repo-wt2-p12");
    git(
        &main_tree,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat",
            wt2.to_str().ok_or("wt2")?,
        ],
    )?;

    let d1 = HostDaemon::start(
        run.clone(),
        HostServices::default().with_home_dir(home.clone()),
    )?;
    let mut c1 = d1.client()?;
    let A::WorkspaceBound { scope: s1 } = cmd_ok(
        &mut c1,
        C::BindWorkspacePath {
            raw_path: main_tree.to_str().ok_or("main")?.into(),
        },
    )?
    else {
        return Err("bind main".into());
    };
    let A::WorkspaceBound { scope: s2 } = cmd_ok(
        &mut c1,
        C::BindWorkspacePath {
            raw_path: wt2.to_str().ok_or("wt2")?.into(),
        },
    )?
    else {
        return Err("bind wt2".into());
    };
    assert_eq!(s1.scope_id(), s2.scope_id());
    let scope_id = s2.scope_id().ok_or("scope_id")?.clone();
    let session_id = create_bound_session(&mut c1, s2)?;
    d1.stop()?;

    // Remove 1 of the 2 bound worktrees, then cold-restart the daemon.
    fs::remove_dir_all(&wt2)?;

    let d2 = HostDaemon::start(
        run.clone(),
        HostServices::default().with_home_dir(home.clone()),
    )?;
    let mut c2 = d2.client()?;
    cmd_ok(
        &mut c2,
        C::ProbeAllBackends {
            include_login_shell_path: false,
        },
    )?;
    let send_msg = || C::SendMessage {
        retire_queued_item_id: None,
        session_id: session_id.clone(),
        text: "partial survival ping".into(),
        attachments: Vec::new(),
        mentions: Vec::new(),
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: Vec::new(),
        reply_target: None,
        diff_annotations: Vec::new(),
    };
    // Session-scoped SendMessage with mounted native backend invokes Root::load ->
    // skill_paths(&owner) on cold cache -> skips dead wt2, keeps live main_tree, backfills cache.
    assert!(matches!(
        cmd_ok(&mut c2, send_msg())?,
        A::MessageAccepted { .. }
    ));
    let R::SkillCatalog { manifests, .. } = query_ok(
        &mut c2,
        Q::ListSkills {
            workspace_scope_id: Some(scope_id),
            bot_id: None,
        },
    )?
    else {
        return Err("expected SkillCatalog".into());
    };
    assert!(manifests.iter().any(|m| m.name == "surviving-skill"));
    d2.stop()?;

    // Tamper/replace the last remaining worktree -> cold restart fails closed (Unauthorized).
    let moved = tmp.path().join("moved-main-p12");
    fs::rename(&main_tree, &moved)?;
    fs::create_dir(&main_tree)?;

    let d3 = HostDaemon::start(run, HostServices::default().with_home_dir(home))?;
    let mut c3 = d3.client()?;
    cmd_ok(
        &mut c3,
        C::ProbeAllBackends {
            include_login_shell_path: false,
        },
    )?;
    assert_eq!(cmd_err(&mut c3, send_msg())?, ErrorCode::Unauthorized);
    d3.stop()
}
