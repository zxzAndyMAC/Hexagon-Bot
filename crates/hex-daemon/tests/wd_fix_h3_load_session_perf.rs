//! WD-FIX-H3 contract §5 regression & performance matrix:
//! 1. Non-Git 0-fork fast path + topology mutation invalidation
//! 2. Real Git repo & linked worktree cache hit + negative invalidation controls
//! 3. Instruction freshness & racy-git negative control + secret redaction + .hexignore
//! 4. Security fail-closed negative controls (drift, symlink, hardlink, revoke, 2nd worktree)
//! 5. Cross-daemon epoch isolation (back-to-back restart + concurrent daemons)
//! 6. 20-client concurrent hot LoadSession latency gate (< 2 ms median, plain dir + Git repo)
use hex_daemon::{
    auth::AppKey,
    memory::WorkspaceScope,
    transport::{Client, HostServices, Request, serve_host, serve_live},
};
use hex_protocol::{
    BackendId, BotId, ClientFrame, CommandRequest as C, CommandResponse as A, ErrorCode,
    FallbackSlot, FallbackSlotHealth, HexignoreStatus, InstructionFileStatus, QueryRequest as Q,
    QueryResponse as R, ServerFrame, SessionId, SessionTarget, ToolPermissionProfile,
    WorkspaceScope as WireScope,
};
use serde_json::json;
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Barrier, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [73; 32];
static SERIAL: Mutex<()> = Mutex::new(());

fn wait_ms(ms: u64) {
    let (_tx, rx) = mpsc::channel::<()>();
    let _ = rx.recv_timeout(Duration::from_millis(ms));
}

fn fresh_id() -> String {
    Uuid::now_v7().to_string()
}

fn private_dir(parent: &Path, name: &str) -> Test<PathBuf> {
    let dir = parent.join(name);
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

fn git_cmd(dir: &Path, args: &[&str]) -> Test {
    let out = Command::new("/usr/bin/git")
        .env_clear()
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Hex Test")
        .env("GIT_AUTHOR_EMAIL", "hex@example.invalid")
        .env("GIT_COMMITTER_NAME", "Hex Test")
        .env("GIT_COMMITTER_EMAIL", "hex@example.invalid")
        .current_dir(dir)
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(())
}

struct HostDaemon {
    sock: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl HostDaemon {
    fn start_host(run: PathBuf) -> Test<Self> {
        let sock = run.join("daemon.sock");
        let handle = thread::spawn(move || serve_host(&run, KEY, HostServices::default()));
        Ok(Self {
            sock,
            handle: Some(handle),
        })
    }

    fn start_live(run: PathBuf, synthetic: Vec<u8>) -> Test<Self> {
        let sock = run.join("daemon.sock");
        let handle = thread::spawn(move || serve_live(&run, KEY, Some(&synthetic)));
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
                Err(_) if Instant::now() < deadline => wait_ms(5),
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
        if let Ok(mut c) = self.client() {
            let _ = c.request(&Request::Shutdown);
        }
        let _ = h.join();
    }
}

fn cmd(c: &mut Client, command: C) -> Test<A> {
    match c.ping(ClientFrame::Command {
        request_id: fresh_id().into(),
        command,
    })? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        other => Err(format!("unexpected command reply: {other:?}").into()),
    }
}

fn query(c: &mut Client, query: Q) -> Test<R> {
    match c.ping(ClientFrame::Query {
        request_id: fresh_id().into(),
        query,
    })? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        other => Err(format!("unexpected query reply: {other:?}").into()),
    }
}

fn first_bot_id(c: &mut Client) -> Test<BotId> {
    let R::BotList { bots } = query(c, Q::ListBots)? else {
        return Err("ListBots failed".into());
    };
    Ok(bots.into_iter().next().ok_or("no bots")?.bot_id)
}

fn configure_live_bot(c: &mut Client, backend_id: &BackendId, model: &str) -> Test<BotId> {
    let R::BotList { bots } = query(c, Q::ListBots)? else {
        return Err("ListBots failed".into());
    };
    let bot = bots.into_iter().next().ok_or("no bots")?;
    let A::FallbackChainSaved { .. } = cmd(
        c,
        C::UpsertFallbackChain {
            chain_id: Some(bot.fallback_chain_id.clone()),
            name: "H3 Live Chain".into(),
            shared: true,
            slots: vec![FallbackSlot {
                backend_id: backend_id.clone(),
                model_id: model.into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?
    else {
        return Err("UpsertFallbackChain failed".into());
    };
    let A::BotSaved { bot } = cmd(
        c,
        C::UpsertBot {
            bot_id: Some(bot.bot_id.clone()),
            display_name: bot.display_name,
            color_token: bot.color_token,
            soul_markdown: bot.soul.markdown,
            fallback_chain_id: bot.fallback_chain_id,
            tool_permissions: ToolPermissionProfile::StandardWorkspace,
            default_workspace_id: bot.default_workspace_id,
            capability_overrides: Some(bot.capability_overrides),
            look_around: Some(bot.look_around),
        },
    )?
    else {
        return Err("UpsertBot failed".into());
    };
    Ok(bot.bot_id)
}

fn bind_path(c: &mut Client, path: &Path) -> Test<WireScope> {
    let A::WorkspaceBound { scope } = cmd(
        c,
        C::BindWorkspacePath {
            raw_path: path.to_string_lossy().into_owned(),
        },
    )?
    else {
        return Err("BindWorkspacePath failed".into());
    };
    Ok(scope)
}

fn create_session(c: &mut Client, bot_id: BotId, workspace: WireScope) -> Test<SessionId> {
    let A::SessionCreated { session } = cmd(
        c,
        C::CreateSession {
            target: SessionTarget::DirectBot { bot_id },
            workspace,
            title: Some("WD-FIX-H3".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    Ok(session.session_id)
}

fn load_session_error(c: &mut Client, sid: &SessionId) -> Test<ErrorCode> {
    match c.ping(ClientFrame::Query {
        request_id: fresh_id().into(),
        query: Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: None,
        },
    })? {
        ServerFrame::Error { error, .. } => Ok(error.code),
        other => Err(format!("expected LoadSession error reply, got: {other:?}").into()),
    }
}

fn load_system_rules(c: &mut Client, sid: &SessionId) -> Test<u64> {
    let R::SessionLoaded { snapshot } = query(
        c,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("LoadSession failed".into());
    };
    Ok(snapshot
        .context_usage
        .and_then(|u| u.breakdown)
        .ok_or("missing context breakdown")?
        .system_rules
        .get())
}

fn wait_idle(c: &mut Client, sid: &SessionId) -> Test {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let R::SessionLoaded { snapshot } = query(
            c,
            Q::LoadSession {
                session_id: sid.clone(),
                since_seq: None,
                limit: Some(0),
            },
        )?
        else {
            return Err("LoadSession failed".into());
        };
        if !snapshot.summary.is_running {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("session stayed running".into());
        }
        wait_ms(10);
    }
}

fn send_text(c: &mut Client, sid: &SessionId, text: &str) -> Test {
    let _ = cmd(
        c,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: text.to_owned(),
            attachments: Vec::new(),
            mentions: Vec::new(),
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: Vec::new(),
            reply_target: None,
            diff_annotations: Vec::new(),
        },
    )?;
    Ok(())
}

fn serve_one_chat(listener: &TcpListener) -> Test<String> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut io: TcpStream = loop {
        if let Ok((stream, _)) = listener.accept() {
            break stream;
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for mock chat HTTP request".into());
        }
        wait_ms(5);
    };
    io.set_nonblocking(false)?;
    io.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut headers = Vec::new();
    while !headers.ends_with(b"\r\n\r\n") && headers.len() < 16_384 {
        let mut b = [0u8; 1];
        io.read_exact(&mut b)?;
        headers.push(b[0]);
    }
    let header_text = String::from_utf8(headers)?.to_lowercase();
    let len = header_text
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .ok_or("missing content-length")?
        .trim()
        .parse::<usize>()?;
    let mut body = vec![0u8; len];
    io.read_exact(&mut body)?;
    io.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
    )?;
    write!(
        io,
        "data: {}\n\ndata: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\ndata: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":8,\"completion_tokens\":4}}}}\n\ndata: [DONE]\n\n",
        json!({"choices":[{"index":0,"delta":{"content":"ok"}}]})
    )?;
    Ok(String::from_utf8(body)?)
}

#[test]
fn scenario1_non_git_zero_fork_and_topology_mutation_invalidation() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let plain = tmp.path().join("plain");
    let sub = plain.join("nested/sub");
    fs::create_dir_all(&sub)?;

    let spawns_before = WorkspaceScope::git_spawn_count();
    let mut dir_scope = None;
    for _ in 0..20 {
        let resolved = WorkspaceScope::resolve(Some(&sub))?;
        let id = resolved.id().ok_or("dir scope id")?;
        assert!(id.starts_with("dir-"), "expected dir-* scope, got {id}");
        dir_scope = Some(resolved);
    }
    assert_eq!(
        WorkspaceScope::git_spawn_count(),
        spawns_before,
        "non-Git directory must resolve with 0 git forks"
    );

    // Mid-run git init -> immediate switch to git-* scope.
    git_cmd(&plain, &["init"])?;
    let git_scope = WorkspaceScope::resolve(Some(&sub))?;
    let git_id = git_scope.id().ok_or("git scope id")?;
    assert!(git_id.starts_with("git-"), "expected git-* after git init");
    assert_ne!(Some(git_scope), dir_scope);

    // Corrupt .git (empty dir) -> immediate Error::Invalid.
    fs::remove_dir_all(plain.join(".git"))?;
    fs::create_dir(plain.join(".git"))?;
    assert!(
        WorkspaceScope::resolve(Some(&sub)).is_err(),
        "corrupt empty .git must fail closed"
    );

    // Remove .git -> immediately restores dir-* with 0 git forks.
    fs::remove_dir_all(plain.join(".git"))?;
    let spawns_restore = WorkspaceScope::git_spawn_count();
    let restored = WorkspaceScope::resolve(Some(&sub))?;
    assert_eq!(Some(restored), dir_scope);
    assert_eq!(
        WorkspaceScope::git_spawn_count(),
        spawns_restore,
        "restored non-Git dir must resolve with 0 git forks"
    );
    Ok(())
}

#[test]
fn scenario2_git_repo_and_linked_worktree_cache_hit_and_invalidation() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo)?;
    git_cmd(&repo, &["init"])?;
    git_cmd(&repo, &["commit", "--allow-empty", "-m", "initial"])?;

    // Warm cache on real Git repo.
    let scope1 = WorkspaceScope::resolve(Some(&repo))?;
    assert!(scope1.id().is_some_and(|s| s.starts_with("git-")));
    let spawns_after_warm = WorkspaceScope::git_spawn_count();

    // Steady-state hit + hit surviving git commit (which mutates .git/ mtime).
    assert_eq!(WorkspaceScope::resolve(Some(&repo))?, scope1);
    git_cmd(&repo, &["commit", "--allow-empty", "-m", "second"])?;
    assert_eq!(WorkspaceScope::resolve(Some(&repo))?, scope1);
    assert_eq!(
        WorkspaceScope::git_spawn_count(),
        spawns_after_warm,
        "real Git repo steady-state and post-commit resolve must hit cache with 0 git forks"
    );

    // Linked worktree steady-state cache hit (after 20ms racy-git window).
    let wt1 = tmp.path().join("wt1");
    let wt1_str = wt1.to_string_lossy().into_owned();
    git_cmd(&repo, &["worktree", "add", "-b", "wt1-branch", &wt1_str])?;
    wait_ms(30);
    let wt1_scope = WorkspaceScope::resolve(Some(&wt1))?;
    assert_eq!(wt1_scope, scope1);
    let spawns_wt1 = WorkspaceScope::git_spawn_count();
    assert_eq!(WorkspaceScope::resolve(Some(&wt1))?, scope1);
    assert_eq!(
        WorkspaceScope::git_spawn_count(),
        spawns_wt1,
        "linked worktree must hit cache with 0 git forks after racy window"
    );

    // Negative control 1: corrupting linked worktree .git gitfile immediately invalidates.
    fs::write(wt1.join(".git"), "gitdir: /nonexistent/corrupt/path\n")?;
    assert!(
        WorkspaceScope::resolve(Some(&wt1)).is_err(),
        "corrupted linked worktree gitfile must miss cache and fail"
    );

    // Negative control 2: corrupting commondir on a second linked worktree immediately invalidates.
    let wt2 = tmp.path().join("wt2");
    let wt2_str = wt2.to_string_lossy().into_owned();
    git_cmd(&repo, &["worktree", "add", "-b", "wt2-branch", &wt2_str])?;
    wait_ms(30);
    assert_eq!(WorkspaceScope::resolve(Some(&wt2))?, scope1);
    let spawns_wt2 = WorkspaceScope::git_spawn_count();
    assert_eq!(WorkspaceScope::resolve(Some(&wt2))?, scope1);
    assert_eq!(WorkspaceScope::git_spawn_count(), spawns_wt2);
    let wt2_gitfile = fs::read_to_string(wt2.join(".git"))?;
    let wt2_admin = wt2_gitfile
        .strip_prefix("gitdir: ")
        .ok_or("missing gitdir prefix")?
        .trim();
    let commondir = Path::new(wt2_admin).join("commondir");
    fs::write(&commondir, "/nonexistent/common/dir\n")?;
    assert!(
        WorkspaceScope::resolve(Some(&wt2)).is_err(),
        "corrupted commondir must invalidate linked worktree cache"
    );

    // Negative control 2b (P2-1): symlinked `.git/worktrees` redirect keeping wt admin dir inode
    // must miss cache (`canon_eq(&git_dir)`), fall back to `/usr/bin/git`, and resolve new scope.
    let repo_src = tmp.path().join("repo_src");
    let repo_dst = tmp.path().join("repo_dst");
    fs::create_dir_all(&repo_src)?;
    fs::create_dir_all(&repo_dst)?;
    git_cmd(&repo_src, &["init"])?;
    git_cmd(&repo_src, &["commit", "--allow-empty", "-m", "src"])?;
    git_cmd(&repo_dst, &["init"])?;
    git_cmd(&repo_dst, &["commit", "--allow-empty", "-m", "dst"])?;
    let scope_src = WorkspaceScope::resolve(Some(&repo_src))?;
    let scope_dst = WorkspaceScope::resolve(Some(&repo_dst))?;
    assert_ne!(scope_src, scope_dst);
    let wt3 = tmp.path().join("wt3");
    let wt3_str = wt3.to_string_lossy().into_owned();
    git_cmd(
        &repo_src,
        &["worktree", "add", "-b", "wt3-branch", &wt3_str],
    )?;
    wait_ms(30);
    assert_eq!(WorkspaceScope::resolve(Some(&wt3))?, scope_src);
    let spawns_wt3 = WorkspaceScope::git_spawn_count();
    assert_eq!(WorkspaceScope::resolve(Some(&wt3))?, scope_src);
    assert_eq!(WorkspaceScope::git_spawn_count(), spawns_wt3);
    fs::rename(
        repo_src.join(".git/worktrees"),
        repo_dst.join(".git/worktrees"),
    )?;
    symlink(
        repo_dst.join(".git/worktrees"),
        repo_src.join(".git/worktrees"),
    )?;
    let spawns_redirect = WorkspaceScope::git_spawn_count();
    let redirected = WorkspaceScope::resolve(Some(&wt3))?;
    assert!(
        WorkspaceScope::git_spawn_count() > spawns_redirect,
        "symlinked .git/worktrees redirect must miss scope cache and fall back to /usr/bin/git"
    );
    assert_eq!(
        redirected, scope_dst,
        "symlinked .git/worktrees redirect must resolve to redirected repo scope"
    );

    // Negative control 3: replacing .git dir inode with empty .git immediately invalidates.
    fs::rename(repo.join(".git"), tmp.path().join("git-backup"))?;
    fs::create_dir(repo.join(".git"))?;
    assert!(
        WorkspaceScope::resolve(Some(&repo)).is_err(),
        "replacing .git dir inode with empty .git must invalidate cache"
    );
    Ok(())
}

#[test]
fn scenario3_instruction_freshness_racy_git_and_secret_redaction() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let run = private_dir(tmp.path(), "run")?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend = BackendId::new(fresh_id());
    let synthetic = serde_json::to_vec(&json!([{
        "id": backend,
        "model": "demo-chat",
        "api": "chat",
        "address": listener.local_addr()?,
        "composer": true
    }]))?;
    let d = HostDaemon::start_live(run, synthetic)?;
    let mut c = d.client()?;
    let bot_id = configure_live_bot(&mut c, &backend, "demo-chat")?;
    let empty = private_dir(tmp.path(), "empty")?;
    let scope = bind_path(&mut c, &empty)?;
    let control = create_session(&mut c, bot_id.clone(), scope)?;
    let baseline = load_system_rules(&mut c, &control)?;
    let sid = create_session(&mut c, bot_id, WireScope::Unbound)?;

    let v1 = "Rule alpha: be concise.";
    let v2 = "Rule bravo: be precise.";
    assert_eq!(
        v1.len(),
        v2.len(),
        "racy-git test requires exact same byte length"
    );
    fs::write(work.join("AGENTS.md"), v1)?;
    let scope = bind_path(&mut c, &work)?;
    cmd(
        &mut c,
        C::BindWorkspace {
            session_id: sid.clone(),
            workspace: scope,
        },
    )?;

    let rules_v1 = load_system_rules(&mut c, &sid)?;
    assert!(rules_v1 > baseline);

    let l1 = listener.try_clone()?;
    let srv1 = thread::spawn(move || serve_one_chat(&l1).map_err(|e| e.to_string()));
    send_text(&mut c, &sid, "turn 1")?;
    let body1 = srv1.join().map_err(|_| "srv1")??;
    assert!(body1.contains(v1));
    wait_idle(&mut c, &sid)?;

    // Same-length immediate write within the 20ms racy-git window must reflect immediately.
    fs::write(work.join("AGENTS.md"), v2)?;
    let l2 = listener.try_clone()?;
    let srv2 = thread::spawn(move || serve_one_chat(&l2).map_err(|e| e.to_string()));
    send_text(&mut c, &sid, "turn 2")?;
    let body2 = srv2.join().map_err(|_| "srv2")??;
    assert!(
        body2.contains(v2),
        "same-length immediate edit must appear in SendMessage"
    );
    assert!(
        !body2.contains(v1),
        "stale v1 must not leak after immediate overwrite"
    );
    wait_idle(&mut c, &sid)?;

    // Planting a secret -> BlockedSecretRedaction + 0-delay drop in LoadSession & SendMessage.
    fs::write(
        work.join("AGENTS.md"),
        "api_key = sk-test-secret-0123456789",
    )?;
    assert_eq!(load_system_rules(&mut c, &sid)?, baseline);
    let R::WorkspaceContextPolicy { policy: redacted } = query(
        &mut c,
        Q::GetWorkspaceContextPolicy {
            session_id: sid.clone(),
        },
    )?
    else {
        return Err("policy query failed".into());
    };
    assert_eq!(
        redacted.instruction_files.first().map(|f| f.status),
        Some(InstructionFileStatus::BlockedSecretRedaction)
    );
    let l3 = listener.try_clone()?;
    let srv3 = thread::spawn(move || serve_one_chat(&l3).map_err(|e| e.to_string()));
    send_text(&mut c, &sid, "turn 3")?;
    let body3 = srv3.join().map_err(|_| "srv3")??;
    assert!(!body3.contains("sk-test-secret"));
    wait_idle(&mut c, &sid)?;

    // Restore clean instructions, warm past racy window, then add .hexignore ignoring AGENTS.md.
    fs::write(
        work.join("AGENTS.md"),
        "Rule gamma: active instructions for hexignore test.",
    )?;
    wait_ms(30);
    assert!(load_system_rules(&mut c, &sid)? > baseline);
    assert!(load_system_rules(&mut c, &sid)? > baseline);
    fs::write(work.join(".hexignore"), "AGENTS.md\n")?;
    assert_eq!(
        load_system_rules(&mut c, &sid)?,
        baseline,
        "adding .hexignore must immediately zero instruction tokens"
    );
    let R::WorkspaceContextPolicy { policy: ignored } = query(
        &mut c,
        Q::GetWorkspaceContextPolicy {
            session_id: sid.clone(),
        },
    )?
    else {
        return Err("policy query failed".into());
    };
    assert_eq!(
        ignored.instruction_files.first().map(|f| f.status),
        Some(InstructionFileStatus::IgnoredByHexignore)
    );
    d.stop()
}

#[test]
fn scenario4_security_fail_closed_negative_controls() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let run = private_dir(tmp.path(), "run")?;
    let d = HostDaemon::start_host(run)?;
    let mut c = d.client()?;
    let bot_id = first_bot_id(&mut c)?;
    let empty = private_dir(tmp.path(), "empty")?;
    let scope = bind_path(&mut c, &empty)?;
    let control = create_session(&mut c, bot_id.clone(), scope)?;
    let baseline = load_system_rules(&mut c, &control)?;

    // Git repo for hardlink, symlink, and 2nd worktree controls.
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo)?;
    git_cmd(&repo, &["init"])?;
    git_cmd(&repo, &["commit", "--allow-empty", "-m", "init"])?;
    let agents_body = "Strict workspace policy rules for fail-closed verification.\n";
    fs::write(repo.join("AGENTS.md"), agents_body)?;
    wait_ms(30);
    let repo_scope = bind_path(&mut c, &repo)?;
    let sid = create_session(&mut c, bot_id.clone(), repo_scope)?;
    assert!(load_system_rules(&mut c, &sid)? > baseline);
    assert!(load_system_rules(&mut c, &sid)? > baseline);

    // 1. Hardlink (nlink == 2) on AGENTS.md -> fail-closed.
    let hardlink_alias = repo.join("AGENTS_alias.md");
    fs::hard_link(repo.join("AGENTS.md"), &hardlink_alias)?;
    assert_eq!(
        load_system_rules(&mut c, &sid)?,
        baseline,
        "hardlinked AGENTS.md must fail closed"
    );
    fs::remove_file(&hardlink_alias)?;
    wait_ms(30);
    assert!(load_system_rules(&mut c, &sid)? > baseline);
    assert!(load_system_rules(&mut c, &sid)? > baseline);

    // 2. Symlink replacing AGENTS.md -> fail-closed.
    let external = tmp.path().join("external.md");
    fs::write(&external, agents_body)?;
    fs::remove_file(repo.join("AGENTS.md"))?;
    symlink(&external, repo.join("AGENTS.md"))?;
    assert_eq!(
        load_system_rules(&mut c, &sid)?,
        baseline,
        "symlink AGENTS.md must fail closed"
    );
    fs::remove_file(repo.join("AGENTS.md"))?;
    fs::write(repo.join("AGENTS.md"), agents_body)?;
    wait_ms(30);
    assert!(load_system_rules(&mut c, &sid)? > baseline);
    assert!(load_system_rules(&mut c, &sid)? > baseline);

    // 3. Symlink replacing .hexignore -> fail-closed.
    let ext_ignore = tmp.path().join("ext.hexignore");
    fs::write(&ext_ignore, "secret/\n")?;
    symlink(&ext_ignore, repo.join(".hexignore"))?;
    assert_eq!(
        load_system_rules(&mut c, &sid)?,
        baseline,
        "symlink .hexignore must fail closed"
    );
    let R::WorkspaceContextPolicy { policy: sym_pol } = query(
        &mut c,
        Q::GetWorkspaceContextPolicy {
            session_id: sid.clone(),
        },
    )?
    else {
        return Err("policy query failed".into());
    };
    assert!(matches!(
        sym_pol.hexignore_status,
        HexignoreStatus::Error { .. }
    ));
    fs::remove_file(repo.join(".hexignore"))?;
    wait_ms(30);
    assert!(load_system_rules(&mut c, &sid)? > baseline);
    assert!(load_system_rules(&mut c, &sid)? > baseline);

    // 4. A second checkout changes both the instruction and shield cache identity.
    let wt2 = tmp.path().join("wt2");
    let wt2_str = wt2.to_string_lossy().into_owned();
    git_cmd(&repo, &["worktree", "add", "-b", "second-wt", &wt2_str])?;
    fs::write(
        wt2.join("AGENTS.md"),
        "Second checkout has separate instructions.\n".repeat(24),
    )?;
    fs::write(wt2.join(".hexignore"), "private/\n")?;
    let first = load_system_rules(&mut c, &sid)?;
    bind_path(&mut c, &wt2)?;
    let second = load_system_rules(&mut c, &sid)?;
    assert!(second > baseline && second != first);
    bind_path(&mut c, &repo)?;
    assert_eq!(load_system_rules(&mut c, &sid)?, first);

    // 5. Revoking workspace via UnbindWorkspace -> fail-closed.
    let dir_rev = tmp.path().join("dir_revoke");
    fs::create_dir_all(&dir_rev)?;
    fs::write(dir_rev.join("AGENTS.md"), agents_body)?;
    wait_ms(30);
    let rev_scope = bind_path(&mut c, &dir_rev)?;
    let rev_scope_id = rev_scope.scope_id().ok_or("rev scope id")?.clone();
    let rev_sid = create_session(&mut c, bot_id.clone(), rev_scope)?;
    assert!(load_system_rules(&mut c, &rev_sid)? > baseline);
    assert!(load_system_rules(&mut c, &rev_sid)? > baseline);
    let A::WorkspaceUnbound { .. } = cmd(
        &mut c,
        C::UnbindWorkspace {
            workspace_scope_id: rev_scope_id,
        },
    )?
    else {
        return Err("UnbindWorkspace failed".into());
    };
    assert_eq!(
        load_system_rules(&mut c, &rev_sid)?,
        baseline,
        "revoked workspace must fail closed"
    );

    // 6. Workspace dir rename + recreate (inode drift) -> fail-closed.
    let dir_drift = tmp.path().join("dir_drift");
    fs::create_dir_all(&dir_drift)?;
    fs::write(dir_drift.join("AGENTS.md"), agents_body)?;
    wait_ms(30);
    let drift_scope = bind_path(&mut c, &dir_drift)?;
    let drift_sid = create_session(&mut c, bot_id, drift_scope)?;
    assert!(load_system_rules(&mut c, &drift_sid)? > baseline);
    assert!(load_system_rules(&mut c, &drift_sid)? > baseline);
    fs::rename(&dir_drift, tmp.path().join("dir_drift_old"))?;
    fs::create_dir_all(&dir_drift)?;
    fs::write(dir_drift.join("AGENTS.md"), agents_body)?;
    assert_eq!(
        load_system_rules(&mut c, &drift_sid)?,
        baseline,
        "inode drift after dir rename+recreate must fail closed"
    );
    d.stop()
}

#[test]
fn scenario4b_delete_session_returns_not_found_and_evicts_hint() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let run = private_dir(tmp.path(), "run")?;
    let repo = tmp.path().join("repo_del");
    fs::create_dir_all(&repo)?;
    git_cmd(&repo, &["init"])?;
    git_cmd(&repo, &["commit", "--allow-empty", "-m", "init"])?;
    fs::write(repo.join("AGENTS.md"), "Delete session test rules.\n")?;
    wait_ms(30);

    let d = HostDaemon::start_host(run)?;
    let mut c = d.client()?;
    let bot_id = first_bot_id(&mut c)?;
    let unbound = create_session(&mut c, bot_id.clone(), WireScope::Unbound)?;
    let baseline = load_system_rules(&mut c, &unbound)?;
    let ws = bind_path(&mut c, &repo)?;
    let sid = create_session(&mut c, bot_id, ws)?;

    // Warm up session_hint + policy_cache and confirm fast-path hit.
    let rules = load_system_rules(&mut c, &sid)?;
    assert!(rules > baseline);
    assert_eq!(load_system_rules(&mut c, &sid)?, rules);

    let A::SessionDeleted { session_id } = cmd(
        &mut c,
        C::DeleteSession {
            session_id: sid.clone(),
        },
    )?
    else {
        return Err("DeleteSession failed".into());
    };
    assert_eq!(session_id, sid);

    // 1st LoadSession after delete: confirm_session_db sees Drift, evicts stale hint, and returns NotFound.
    let err1 = load_session_error(&mut c, &sid)?;
    assert_eq!(err1, ErrorCode::NotFound);
    assert_ne!(err1, ErrorCode::ValidationFailed);

    // Corrupt `.git` so any un-evicted fast-path disk probe would miss scope cache and fork `/usr/bin/git`.
    fs::remove_dir_all(repo.join(".git"))?;
    fs::create_dir(repo.join(".git"))?;
    let spawns_before_second = WorkspaceScope::git_spawn_count();

    // 2nd LoadSession after delete: must still return NotFound with 0 git forks (stale hint evicted).
    let err2 = load_session_error(&mut c, &sid)?;
    assert_eq!(err2, ErrorCode::NotFound);
    assert_ne!(err2, ErrorCode::ValidationFailed);
    assert_eq!(
        WorkspaceScope::git_spawn_count(),
        spawns_before_second,
        "stale session_hint must be evicted after DeleteSession so subsequent LoadSession skips disk scan"
    );

    d.stop()
}

#[test]
fn scenario5_cross_daemon_epoch_isolation() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let run_restart = private_dir(tmp.path(), "run_restart")?;
    let work = tmp.path().join("work_restart");
    fs::create_dir_all(&work)?;
    fs::write(work.join("AGENTS.md"), "Short v1 rule.")?;
    wait_ms(30);

    // Part A: Back-to-back daemon restart on identical db_path.
    let (sid, rules_v1) = {
        let d1 = HostDaemon::start_host(run_restart.clone())?;
        let mut c1 = d1.client()?;
        let bot = first_bot_id(&mut c1)?;
        let ws = bind_path(&mut c1, &work)?;
        let sid = create_session(&mut c1, bot, ws)?;
        let r1 = load_system_rules(&mut c1, &sid)?;
        assert_eq!(load_system_rules(&mut c1, &sid)?, r1);
        d1.stop()?;
        (sid, r1)
    };
    fs::write(
        work.join("AGENTS.md"),
        "Expanded v2 rule line.\n".repeat(120),
    )?;
    let d2 = HostDaemon::start_host(run_restart)?;
    let mut c2 = d2.client()?;
    let rules_v2 = load_system_rules(&mut c2, &sid)?;
    assert!(
        rules_v2 > rules_v1 + 100,
        "restarted daemon on same db_path must allocate fresh daemon_epoch (v1={rules_v1}, v2={rules_v2})"
    );
    d2.stop()?;

    // Part B: Two concurrent in-process daemons never cross-contaminate caches.
    let run_a = private_dir(tmp.path(), "run_a")?;
    let run_b = private_dir(tmp.path(), "run_b")?;
    let work_a = tmp.path().join("work_a");
    let work_b = tmp.path().join("work_b");
    fs::create_dir_all(&work_a)?;
    fs::create_dir_all(&work_b)?;
    fs::write(work_a.join("AGENTS.md"), "Daemon A short rules.")?;
    fs::write(
        work_b.join("AGENTS.md"),
        "Daemon B extensive rules.\n".repeat(150),
    )?;
    wait_ms(30);

    let da = HostDaemon::start_host(run_a)?;
    let db = HostDaemon::start_host(run_b)?;
    let mut ca = da.client()?;
    let mut cb = db.client()?;
    let bot_a = first_bot_id(&mut ca)?;
    let ws_a = bind_path(&mut ca, &work_a)?;
    let sid_a = create_session(&mut ca, bot_a, ws_a)?;
    let bot_b = first_bot_id(&mut cb)?;
    let ws_b = bind_path(&mut cb, &work_b)?;
    let sid_b = create_session(&mut cb, bot_b, ws_b)?;

    let ra1 = load_system_rules(&mut ca, &sid_a)?;
    let rb1 = load_system_rules(&mut cb, &sid_b)?;
    assert!(rb1 > ra1 + 200);
    assert_eq!(load_system_rules(&mut ca, &sid_a)?, ra1);
    assert_eq!(load_system_rules(&mut cb, &sid_b)?, rb1);

    // Mutate Daemon A's workspace; Daemon B's cached value remains completely isolated.
    fs::write(
        work_a.join("AGENTS.md"),
        "Daemon A updated long rules.\n".repeat(80),
    )?;
    let ra2 = load_system_rules(&mut ca, &sid_a)?;
    assert!(ra2 > ra1 + 100);
    assert_eq!(load_system_rules(&mut cb, &sid_b)?, rb1);

    da.stop()?;
    db.stop()
}

#[test]
fn scenario5b_wake_outbox_drains_queued_and_expired_speculative_compact() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;
    let run = private_dir(tmp.path(), "run")?;
    let d = HostDaemon::start_host(run)?;
    let mut c = d.client()?;
    let bot_id = first_bot_id(&mut c)?;
    let sid = create_session(&mut c, bot_id.clone(), WireScope::Unbound)?;
    let _ = load_system_rules(&mut c, &sid)?;

    let db_path = tmp.path().join("db/main.sqlite");
    let conn = rusqlite::Connection::open(&db_path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let payload = json!({
        "session_id": sid.as_str(),
        "bot_id": bot_id.as_str(),
        "source_through_seq": 0,
        "workspace_generation": 0
    })
    .to_string();
    let queued_id = fresh_id();
    let expired_id = fresh_id();
    conn.execute(
        "INSERT INTO daemon_outbox(job_id,lane,session_id,dedupe_key,payload_json,state,priority,
         attempts,max_attempts,lease_owner,lease_epoch,lease_expires_at_ms,created_at_ms,updated_at_ms)
         VALUES(?1,'speculative_compact',?2,?3,?4,'queued',0,0,3,NULL,0,NULL,1,1)",
        rusqlite::params![&queued_id, sid.as_str(), format!("q-{queued_id}"), &payload],
    )?;
    conn.execute(
        "INSERT INTO daemon_outbox(job_id,lane,session_id,dedupe_key,payload_json,state,priority,
         attempts,max_attempts,lease_owner,lease_epoch,lease_expires_at_ms,created_at_ms,updated_at_ms)
         VALUES(?1,'speculative_compact',?2,?3,?4,'leased',0,1,3,'dead-worker',1,1,1,1)",
        rusqlite::params![&expired_id, sid.as_str(), format!("e-{expired_id}"), &payload],
    )?;
    drop(conn);

    // Idle LoadSession triggers wake_outbox() -> drain_speculative_outbox().
    let _ = load_system_rules(&mut c, &sid)?;

    let deadline = Instant::now() + Duration::from_secs(5);
    let check_conn = rusqlite::Connection::open(&db_path)?;
    check_conn.busy_timeout(Duration::from_secs(5))?;
    loop {
        let q_state: String = check_conn.query_row(
            "SELECT state FROM daemon_outbox WHERE job_id=?1",
            [&queued_id],
            |r| r.get(0),
        )?;
        let e_state: String = check_conn.query_row(
            "SELECT state FROM daemon_outbox WHERE job_id=?1",
            [&expired_id],
            |r| r.get(0),
        )?;
        if q_state == "completed" && e_state == "completed" {
            break;
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "wake_outbox failed to drain speculative_compact rows: queued={q_state}, expired={e_state}"
            )
            .into());
        }
        let _ = load_system_rules(&mut c, &sid)?;
        wait_ms(10);
    }
    d.stop()
}

fn measure_concurrent_load_session(
    d: &HostDaemon,
    sid: &SessionId,
    expected_rules: u64,
    label: &str,
) -> Test {
    const CLIENTS: usize = 20;
    const ITERS: usize = 25;
    let barrier = Arc::new(Barrier::new(CLIENTS));
    let mut handles = Vec::with_capacity(CLIENTS);
    for idx in 0..CLIENTS {
        let mut client = d.client()?;
        let sid_clone = sid.clone();
        let b = Arc::clone(&barrier);
        handles.push(thread::spawn(move || -> Result<Vec<Duration>, String> {
            let mut times = Vec::with_capacity(ITERS);
            b.wait();
            wait_ms((idx * 3) as u64);
            for iter in 0..ITERS {
                let t0 = Instant::now();
                let rules =
                    load_system_rules(&mut client, &sid_clone).map_err(|e| e.to_string())?;
                let elapsed = t0.elapsed();
                if rules != expected_rules {
                    return Err(format!("rules mismatch: {rules} != {expected_rules}"));
                }
                times.push(elapsed);
                wait_ms(17 + ((idx + iter) % 13) as u64);
            }
            Ok(times)
        }));
    }
    let mut all = Vec::with_capacity(CLIENTS * ITERS);
    for h in handles {
        all.extend(h.join().map_err(|_| "client thread panicked")??);
    }
    all.sort_unstable();
    let n = all.len();
    let p50 = all[n / 2];
    let p95 = all[(n * 95) / 100];
    let p99 = all[(n * 99) / 100];
    let _ = writeln!(
        std::io::stderr(),
        "WD_FIX_H3_LATENCY label={label} samples={n} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3}",
        p50.as_secs_f64() * 1000.0,
        p95.as_secs_f64() * 1000.0,
        p99.as_secs_f64() * 1000.0,
    );
    assert!(
        p50 < Duration::from_millis(2),
        "{label}: 20-client concurrent LoadSession median {:?} exceeded 2ms gate",
        p50
    );
    Ok(())
}

#[test]
fn scenario6_concurrent_load_session_latency_gate() -> Test {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempDir::new_in("/tmp")?;

    // Sub-scenario A: Plain non-Git directory workspace (20-client hot LoadSession).
    {
        let run_plain = private_dir(tmp.path(), "run_plain")?;
        let d = HostDaemon::start_host(run_plain)?;
        let mut c = d.client()?;
        let bot_id = first_bot_id(&mut c)?;
        let unbound = create_session(&mut c, bot_id.clone(), WireScope::Unbound)?;
        let baseline = load_system_rules(&mut c, &unbound)?;
        let plain = tmp.path().join("plain_ws");
        fs::create_dir_all(&plain)?;
        fs::write(
            plain.join("AGENTS.md"),
            "Plain workspace hot-path instructions.\n",
        )?;
        wait_ms(30);
        let plain_ws = bind_path(&mut c, &plain)?;
        let plain_sid = create_session(&mut c, bot_id, plain_ws)?;
        let plain_rules = load_system_rules(&mut c, &plain_sid)?;
        assert!(plain_rules > baseline);
        assert_eq!(load_system_rules(&mut c, &plain_sid)?, plain_rules);
        let spawns_plain = WorkspaceScope::git_spawn_count();
        measure_concurrent_load_session(&d, &plain_sid, plain_rules, "plain_dir")?;
        assert_eq!(
            WorkspaceScope::git_spawn_count(),
            spawns_plain,
            "plain_dir concurrent LoadSession must perform 0 git forks"
        );
        d.stop()?;
    }

    // Sub-scenario B: Real Git repository workspace (20-client hot LoadSession).
    {
        let run_git = private_dir(tmp.path(), "run_git")?;
        let d = HostDaemon::start_host(run_git)?;
        let mut c = d.client()?;
        let bot_id = first_bot_id(&mut c)?;
        let unbound = create_session(&mut c, bot_id.clone(), WireScope::Unbound)?;
        let baseline = load_system_rules(&mut c, &unbound)?;
        let repo = tmp.path().join("git_ws");
        fs::create_dir_all(&repo)?;
        git_cmd(&repo, &["init"])?;
        git_cmd(&repo, &["commit", "--allow-empty", "-m", "init"])?;
        fs::write(repo.join("AGENTS.md"), "Git repo hot-path instructions.\n")?;
        wait_ms(30);
        let git_ws = bind_path(&mut c, &repo)?;
        let git_sid = create_session(&mut c, bot_id, git_ws)?;
        let git_rules = load_system_rules(&mut c, &git_sid)?;
        assert!(git_rules > baseline);
        assert_eq!(load_system_rules(&mut c, &git_sid)?, git_rules);
        let spawns_git = WorkspaceScope::git_spawn_count();
        measure_concurrent_load_session(&d, &git_sid, git_rules, "git_repo")?;
        assert_eq!(
            WorkspaceScope::git_spawn_count(),
            spawns_git,
            "git_repo concurrent LoadSession must perform 0 git forks"
        );
        d.stop()?;
    }

    Ok(())
}
