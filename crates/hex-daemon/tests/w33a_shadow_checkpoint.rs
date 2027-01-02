//! W33A-DAEMON-SCM deterministic offline regression suite:
//! 1. Plain non-Git workspace shadow capture, `0700` isolation, zero `.git` pollution, fast path
//! 2. Security & size exclusions (`.env`, `.ssh/id_rsa`, `*.pem`, `.hexignore`, symlinks, `>10 MiB`)
//!    plus fail-closed rejection on broken/symlinked `.hexignore`
//! 3. Immunity to malicious `.git/hooks/*`, `.gitattributes` filters, and `.git/config` textconv
//! 4. End-to-end wire `GetTurnDiff.current_sha256` + `RevertTurnHunk` (happy path, stale CAS
//!    `Conflict`, manual-edit L1 Exact `Conflict`, active-turn `Conflict`)
//! 5. `RevertTurnCheckpoint` `setAside + finalizer` mid-flight fault injection & clean recovery
//! 6. 64-ref per-workspace quota pruning & bounded `maintain_gc`

use hex_daemon::{
    Error,
    auth::AppKey,
    scm::{MAX_SHADOW_FILE_BYTES, MAX_TURN_REFS, ShadowCheckpointStore},
    transport::{Client, Request},
};
use hex_protocol::{
    BackendId, ClientFrame, CommandRequest as C, CommandResponse as A, ErrorCode, FallbackSlot,
    FallbackSlotHealth, QueryRequest as Q, QueryResponse as R, ServerFrame, SessionId,
    SessionTarget, Sha256Hex, TurnId,
};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn wait_ms(ms: u64) {
    let (_tx, rx) = mpsc::channel::<()>();
    let _ = rx.recv_timeout(Duration::from_millis(ms));
}

fn sha_hex(bytes: &[u8]) -> String {
    hex_core::hash::sha256(bytes).to_hex()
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

fn private_dir(parent: &Path, name: &str) -> Test<PathBuf> {
    let path = parent.join(name);
    fs::create_dir_all(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

fn shadow_git_output(git_dir: &Path, args: &[&str]) -> Test<String> {
    let out = Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .env("GIT_DIR", git_dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(git_dir)
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(format!("git failed: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

struct LiveDaemon {
    child: Child,
    socket: PathBuf,
    v2_root: PathBuf,
}

impl Drop for LiveDaemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl LiveDaemon {
    fn boot(home: &Path, backend_id: &BackendId, listener: &TcpListener) -> Test<Self> {
        let v2_root = home.join(".hexagon/v2");
        let run = v2_root.join("run");
        fs::create_dir_all(&v2_root)?;
        fs::set_permissions(&v2_root, fs::Permissions::from_mode(0o700))?;
        let providers = serde_json::json!([{
            "id": backend_id,
            "model": "demo-chat",
            "api": "chat",
            "address": listener.local_addr()?,
            "composer": true
        }]);
        let mut child = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
            .arg(&run)
            .arg("--loopback-v1")
            .env_clear()
            .env("HOME", home)
            .env("TMPDIR", std::env::temp_dir())
            .stdin(Stdio::piped())
            .spawn()?;
        {
            let mut input = child.stdin.take().ok_or("missing stdin")?;
            input.write_all(&[42; 32])?;
            input.write_all(&serde_json::to_vec(&providers)?)?;
        }
        Ok(Self {
            child,
            socket: run.join("daemon.sock"),
            v2_root,
        })
    }

    fn connect(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match Client::connect(&self.socket, &AppKey::new([42; 32])) {
                Ok(client) => return Ok(client),
                Err(_) if Instant::now() < deadline => wait_ms(10),
                Err(err) => return Err(err.into()),
            }
        }
    }

    fn shutdown(mut self) -> Test {
        let mut client = self.connect()?;
        let _ = client.request(&Request::Shutdown)?;
        let status = self.child.wait()?;
        assert!(status.success());
        Ok(())
    }
}

fn accept_http_request(listener: &TcpListener) -> Test<TcpStream> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut stream = loop {
        match listener.accept() {
            Ok((io, _)) => break io,
            Err(_) if Instant::now() < deadline => wait_ms(5),
            Err(err) => return Err(err.into()),
        }
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") && header.len() < 8192 {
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
    Ok(stream)
}

fn send_sse_completion(stream: &mut TcpStream, text: &str) -> Test {
    let payload = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"{text}\"}}}}]}}\n\n\
data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":8,\"completion_tokens\":4}}}}\n\n\
data: [DONE]\n\n"
    );
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;
    Ok(())
}

fn wait_for_running_state(client: &mut Client, session_id: &SessionId, want_running: bool) -> Test {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let ServerFrame::QueryResult {
            result: R::SessionLoaded { snapshot },
            ..
        } = client.ping(query_frame(Q::LoadSession {
            session_id: session_id.clone(),
            since_seq: None,
            limit: None,
        }))?
        else {
            return Err("unexpected LoadSession response".into());
        };
        if snapshot.summary.is_running == want_running {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for is_running={want_running}").into());
        }
        wait_ms(10);
    }
}

#[test]
fn plain_non_git_workspace_snapshot_zero_pollution_and_fast_path() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let v2_root = private_dir(tmp.path(), "v2")?;
    let workspace = private_dir(tmp.path(), "plain-workspace")?;
    fs::create_dir_all(workspace.join("src"))?;
    fs::write(workspace.join("README.md"), "# Plain directory\n")?;
    fs::write(
        workspace.join("src/lib.rs"),
        "pub fn value() -> u32 { 1 }\n",
    )?;

    assert!(!workspace.join(".git").exists());
    assert!(!workspace.join(".hexagon").exists());

    let store = ShadowCheckpointStore::open(&v2_root, &workspace)?;
    let cp_dir = v2_root.join("checkpoints");
    let cp_meta = cp_dir.symlink_metadata()?;
    assert!(cp_meta.is_dir() && !cp_meta.file_type().is_symlink());
    assert_eq!(cp_meta.mode() & 0o777, 0o700);
    assert_eq!(cp_meta.uid(), nix::unistd::geteuid().as_raw());

    let git_meta = store.git_dir().symlink_metadata()?;
    assert!(git_meta.is_dir() && !git_meta.file_type().is_symlink());
    assert_eq!(git_meta.mode() & 0o777, 0o700);
    assert_eq!(git_meta.uid(), nix::unistd::geteuid().as_raw());

    let pre1 = store.capture_pre_turn()?;
    assert!(!pre1.reused);
    assert!(pre1.skipped_paths.is_empty());

    // Zero-copy fast path when tree is unchanged.
    let pre2 = store.capture_pre_turn()?;
    assert!(pre2.reused);
    assert_eq!(pre2.commit_oid, pre1.commit_oid);
    assert_eq!(pre2.tree_oid, pre1.tree_oid);

    // Zero-write post-turn when nothing changed.
    let no_change = store.capture_post_turn("turn-noop", &pre2)?;
    assert!(!no_change.changed);
    assert!(no_change.turn_commit_oid.is_none());
    assert!(!store.has_turn("turn-noop")?);

    // Mutate file and capture real turn checkpoint.
    fs::write(
        workspace.join("src/lib.rs"),
        "pub fn value() -> u32 { 42 }\n",
    )?;
    let post = store.capture_post_turn("turn-edit-1", &pre2)?;
    assert!(post.changed);
    assert!(post.turn_commit_oid.is_some());
    assert!(store.has_turn("turn-edit-1")?);

    let diffs = store.diff_turn("turn-edit-1")?;
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0].entry.relative_path, "src/lib.rs");
    assert_eq!(diffs[0].entry.added_lines, 1);
    assert_eq!(diffs[0].entry.removed_lines, 1);

    // Zero workspace pollution: no .git, no .hexagon, no hidden temp files.
    assert!(!workspace.join(".git").exists());
    assert!(!workspace.join(".hexagon").exists());
    let mut top_entries: Vec<String> = fs::read_dir(&workspace)?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .collect();
    top_entries.sort();
    assert_eq!(top_entries, vec!["README.md", "src"]);
    Ok(())
}

#[test]
fn security_size_exclusions_and_fail_closed_hexignore() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let v2_root = private_dir(tmp.path(), "v2")?;
    let workspace = private_dir(tmp.path(), "secured-workspace")?;
    let outside = tmp.path().join("outside-secret.txt");
    fs::write(&outside, "OUTSIDE_SECRET_PAYLOAD")?;

    fs::write(
        workspace.join(".hexignore"),
        "ignored_local.txt\nprivate_dir/\n",
    )?;
    fs::write(workspace.join("keep.txt"), "safe-v1\n")?;
    fs::write(workspace.join(".env"), "TOP_SECRET_ENV=abc123\n")?;
    fs::create_dir_all(workspace.join(".ssh"))?;
    fs::write(workspace.join(".ssh/id_rsa"), "PRIVATE_SSH_KEY_MATERIAL\n")?;
    fs::write(workspace.join("secret.pem"), "PRIVATE_PEM_MATERIAL\n")?;
    fs::write(workspace.join("ignored_local.txt"), "HEXIGNORE_BLOCKED\n")?;
    fs::create_dir_all(workspace.join("private_dir"))?;
    fs::write(
        workspace.join("private_dir/data.txt"),
        "HEXIGNORE_DIR_BLOCKED\n",
    )?;
    symlink(&outside, workspace.join("escape_link.txt"))?;
    let oversized = vec![b'Z'; (MAX_SHADOW_FILE_BYTES as usize) + 64];
    fs::write(workspace.join("huge.bin"), &oversized)?;

    let store = ShadowCheckpointStore::open(&v2_root, &workspace)?;
    let pre = store.capture_pre_turn()?;
    assert!(pre.skipped_paths.contains(&"escape_link.txt".to_owned()));
    assert!(pre.skipped_paths.contains(&"huge.bin".to_owned()));

    fs::write(workspace.join("keep.txt"), "safe-v2\n")?;
    let post = store.capture_post_turn("turn-sec", &pre)?;
    assert!(post.changed);
    assert!(post.skipped_paths.contains(&"escape_link.txt".to_owned()));
    assert!(post.skipped_paths.contains(&"huge.bin".to_owned()));

    // Inspect shadow tree and object list directly.
    let tree_listing = shadow_git_output(
        store.git_dir(),
        &["ls-tree", "-r", "--name-only", "refs/hex/turns/turn-sec"],
    )?;
    let tracked: Vec<&str> = tree_listing.lines().collect();
    assert!(tracked.contains(&"keep.txt"));
    for forbidden in [
        ".env",
        ".ssh/id_rsa",
        "secret.pem",
        "ignored_local.txt",
        "private_dir/data.txt",
        "escape_link.txt",
        "huge.bin",
    ] {
        assert!(
            !tracked.contains(&forbidden),
            "forbidden entry leaked into shadow tree: {forbidden}"
        );
    }

    let exclude_text = fs::read_to_string(store.git_dir().join("info/exclude"))?;
    assert!(exclude_text.contains(".git/"));
    assert!(exclude_text.contains(".env"));
    assert!(exclude_text.contains("ignored_local.txt"));
    assert!(exclude_text.contains("/escape_link.txt"));
    assert!(exclude_text.contains("/huge.bin"));

    // Fail-closed on symlinked .hexignore.
    fs::remove_file(workspace.join(".hexignore"))?;
    symlink(&outside, workspace.join(".hexignore"))?;
    assert!(matches!(store.capture_pre_turn(), Err(Error::Denied)));

    // Fail-closed on invalid UTF-8 .hexignore.
    fs::remove_file(workspace.join(".hexignore"))?;
    fs::write(workspace.join(".hexignore"), [0xff_u8, 0xfe, 0xfd])?;
    assert!(matches!(store.capture_pre_turn(), Err(Error::Denied)));

    // Fail-closed on oversized .hexignore (> 32 KiB).
    fs::write(workspace.join(".hexignore"), "a\n".repeat(20_000))?;
    assert!(matches!(store.capture_pre_turn(), Err(Error::Denied)));
    Ok(())
}

#[test]
fn malicious_git_hooks_and_gitattributes_filters_never_execute() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let v2_root = private_dir(tmp.path(), "v2")?;
    let workspace = private_dir(tmp.path(), "hostile-repo")?;
    let sentinel_hook = tmp.path().join("pwned-hook");
    let sentinel_filter = tmp.path().join("pwned-filter");
    let sentinel_diff = tmp.path().join("pwned-diff");

    // Initialize a real Git repo inside workspace with hostile hooks, filters, and textconv.
    let status = Command::new("/usr/bin/git")
        .arg("init")
        .arg("--quiet")
        .arg(&workspace)
        .status()?;
    assert!(status.success());

    let hooks_dir = workspace.join(".git/hooks");
    fs::create_dir_all(&hooks_dir)?;
    for hook in ["pre-commit", "post-commit", "pre-auto-gc", "post-checkout"] {
        let hook_path = hooks_dir.join(hook);
        fs::write(
            &hook_path,
            format!("#!/bin/sh\ntouch '{}'\n", sentinel_hook.display()),
        )?;
        fs::set_permissions(&hook_path, fs::Permissions::from_mode(0o755))?;
    }

    fs::write(workspace.join(".gitattributes"), "* filter=pwn diff=pwn\n")?;
    let cfg_path = workspace.join(".git/config");
    let mut cfg = fs::read_to_string(&cfg_path)?;
    cfg.push_str(&format!(
        "\n[filter \"pwn\"]\n\tclean = touch '{}'\n\tsmudge = touch '{}'\n\
[diff \"pwn\"]\n\ttextconv = touch '{}'\n",
        sentinel_filter.display(),
        sentinel_filter.display(),
        sentinel_diff.display(),
    ));
    fs::write(&cfg_path, cfg)?;

    fs::write(workspace.join("code.rs"), "fn alpha() -> i32 { 1 }\n")?;

    let store = ShadowCheckpointStore::open(&v2_root, &workspace)?;
    let pre = store.capture_pre_turn()?;
    fs::write(workspace.join("code.rs"), "fn alpha() -> i32 { 2 }\n")?;
    let post = store.capture_post_turn("turn-hostile", &pre)?;
    assert!(post.changed);
    let diffs = store.diff_turn("turn-hostile")?;
    assert_eq!(diffs.len(), 1);
    assert!(store.maintain_gc(true)?);

    assert!(!sentinel_hook.exists(), "malicious git hook executed");
    assert!(
        !sentinel_filter.exists(),
        "malicious gitattributes filter executed"
    );
    assert!(
        !sentinel_diff.exists(),
        "malicious textconv driver executed"
    );
    Ok(())
}

#[test]
fn wire_get_turn_diff_sha256_and_revert_turn_hunk_cas_and_active_turn_guards() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let workspace = private_dir(tmp.path(), "work")?;

    let original_doc = (1..=26)
        .map(|i| format!("let line_{i:02} = {i};"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let demo_path = workspace.join("demo.rs");
    fs::write(&demo_path, &original_doc)?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::boot(&home, &backend_id, &listener)?;
    let mut client = daemon.connect()?;

    // Configure fallback chain -> loopback backend.
    let ServerFrame::QueryResult {
        result: R::FallbackChainList { mut chains },
        ..
    } = client.ping(query_frame(Q::ListFallbackChains))?
    else {
        return Err("expected FallbackChainList".into());
    };
    let chain_id = chains.remove(0).chain_id;
    assert!(matches!(
        client.ping(cmd_frame(C::UpsertFallbackChain {
            chain_id: Some(chain_id),
            name: "Loopback".into(),
            shared: true,
            slots: vec![FallbackSlot {
                backend_id,
                model_id: "demo-chat".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        }))?,
        ServerFrame::CommandAck { .. }
    ));

    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope },
        ..
    } = client.ping(cmd_frame(C::BindWorkspacePath {
        raw_path: workspace.to_str().ok_or("utf8 path")?.to_owned(),
    }))?
    else {
        return Err("expected WorkspaceBound".into());
    };

    let ServerFrame::QueryResult {
        result: R::BotList { mut bots },
        ..
    } = client.ping(query_frame(Q::ListBots))?
    else {
        return Err("expected BotList".into());
    };
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = client.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot {
            bot_id: bots.remove(0).bot_id,
        },
        workspace: scope,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("expected SessionCreated".into());
    };
    let session_id = session.session_id;

    // Run Turn 1 through the real loopback daemon so timeline owns `turn_id`.
    let ServerFrame::CommandAck {
        result: A::MessageAccepted {
            mut dispatched_turn_ids,
            ..
        },
        ..
    } = client.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: session_id.clone(),
        text: "Apply two hunks".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?
    else {
        return Err("expected MessageAccepted".into());
    };
    let turn_id: TurnId = dispatched_turn_ids.remove(0);
    let mut http = accept_http_request(&listener)?;
    send_sse_completion(&mut http, "Updated two sections.")?;
    drop(http);
    wait_for_running_state(&mut client, &session_id, false)?;

    // Capture shadow pre-turn -> mutate hunk 0 (line 2) & hunk 1 (line 24) -> capture post-turn.
    let shadow = ShadowCheckpointStore::open(&daemon.v2_root, &workspace)?;
    let pre = shadow.capture_pre_turn()?;
    let modified_doc = original_doc
        .replace("let line_02 = 2;", "let line_02 = 200;")
        .replace("let line_24 = 24;", "let line_24 = 2400;");
    fs::write(&demo_path, &modified_doc)?;
    let post = shadow.capture_post_turn(turn_id.as_str(), &pre)?;
    assert!(post.changed);

    // 1. GetTurnDiff returns accurate current_sha256 and 2 hunks.
    let ServerFrame::QueryResult {
        result: R::TurnDiff { diff },
        ..
    } = client.ping(query_frame(Q::GetTurnDiff {
        session_id: session_id.clone(),
        turn_id: Some(turn_id.clone()),
    }))?
    else {
        return Err("expected TurnDiff".into());
    };
    assert!(diff.checkpoint_available);
    assert_eq!(diff.files.len(), 1);
    assert_eq!(diff.files[0].relative_path, "demo.rs");
    assert_eq!(diff.files[0].hunks.len(), 2);
    let expected_post_sha = sha_hex(modified_doc.as_bytes());
    assert_eq!(
        diff.files[0].current_sha256.as_ref().map(Sha256Hex::as_str),
        Some(expected_post_sha.as_str())
    );

    // 2. Stale expected_sha256 returns Conflict and leaves file untouched.
    let stale_sha = Sha256Hex::new("0".repeat(64));
    let stale_resp = client.ping(cmd_frame(C::RevertTurnHunk {
        session_id: session_id.clone(),
        turn_id: turn_id.clone(),
        rel_path: "demo.rs".into(),
        hunk_index: 1,
        expected_sha256: stale_sha,
    }))?;
    assert!(matches!(
        stale_resp,
        ServerFrame::Error { ref error, .. } if error.code == ErrorCode::Conflict
    ));
    assert_eq!(fs::read_to_string(&demo_path)?, modified_doc);

    // 3. Happy path: revert ONLY hunk 1 while preserving hunk 0.
    let ServerFrame::CommandAck {
        result:
            A::TurnHunkReverted {
                hunk_index,
                new_sha256,
                ..
            },
        ..
    } = client.ping(cmd_frame(C::RevertTurnHunk {
        session_id: session_id.clone(),
        turn_id: turn_id.clone(),
        rel_path: "demo.rs".into(),
        hunk_index: 1,
        expected_sha256: Sha256Hex::new(expected_post_sha),
    }))?
    else {
        return Err("expected TurnHunkReverted".into());
    };
    assert_eq!(hunk_index, 1);
    let after_hunk1 = fs::read_to_string(&demo_path)?;
    assert!(after_hunk1.contains("let line_02 = 200;"));
    assert!(after_hunk1.contains("let line_24 = 24;"));
    assert_eq!(new_sha256.as_str(), sha_hex(after_hunk1.as_bytes()));

    // Subsequent GetTurnDiff reflects only remaining hunk 0 and updated current_sha256.
    let ServerFrame::QueryResult {
        result: R::TurnDiff { diff: diff_after },
        ..
    } = client.ping(query_frame(Q::GetTurnDiff {
        session_id: session_id.clone(),
        turn_id: Some(turn_id.clone()),
    }))?
    else {
        return Err("expected updated TurnDiff".into());
    };
    assert_eq!(diff_after.files.len(), 1);
    assert_eq!(diff_after.files[0].hunks.len(), 1);
    assert_eq!(diff_after.files[0].current_sha256, Some(new_sha256));

    // 4. User manually edits hunk 0 -> strict L1 Exact returns Conflict even with fresh sha256.
    let manual_doc = after_hunk1.replace("let line_02 = 200;", "let line_02 = 999;");
    fs::write(&demo_path, &manual_doc)?;
    let manual_sha = Sha256Hex::new(sha_hex(manual_doc.as_bytes()));
    let manual_resp = client.ping(cmd_frame(C::RevertTurnHunk {
        session_id: session_id.clone(),
        turn_id: turn_id.clone(),
        rel_path: "demo.rs".into(),
        hunk_index: 0,
        expected_sha256: manual_sha.clone(),
    }))?;
    assert!(matches!(
        manual_resp,
        ServerFrame::Error { ref error, .. } if error.code == ErrorCode::Conflict
    ));
    assert_eq!(fs::read_to_string(&demo_path)?, manual_doc);

    // 5. Active running turn on session -> RevertTurnHunk returns Conflict.
    assert!(matches!(
        client.ping(cmd_frame(C::SendMessage {
            retire_queued_item_id: None,
            session_id: session_id.clone(),
            text: "Keep turn running".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        }))?,
        ServerFrame::CommandAck {
            result: A::MessageAccepted { .. },
            ..
        }
    ));
    let mut held_http = accept_http_request(&listener)?;
    wait_for_running_state(&mut client, &session_id, true)?;

    let active_resp = client.ping(cmd_frame(C::RevertTurnHunk {
        session_id: session_id.clone(),
        turn_id,
        rel_path: "demo.rs".into(),
        hunk_index: 0,
        expected_sha256: manual_sha,
    }))?;
    assert!(matches!(
        active_resp,
        ServerFrame::Error { ref error, .. } if error.code == ErrorCode::Conflict
    ));

    send_sse_completion(&mut held_http, "Finished.")?;
    drop(held_http);
    wait_for_running_state(&mut client, &session_id, false)?;
    drop(client);
    daemon.shutdown()
}

#[test]
fn revert_turn_checkpoint_setaside_finalizer_fault_recovery_and_clean_rollback() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let v2_root = private_dir(tmp.path(), "v2")?;
    let workspace = private_dir(tmp.path(), "rollback-workspace")?;

    fs::write(workspace.join("a.txt"), "orig-a\n")?;
    fs::write(workspace.join("b.txt"), "orig-b\n")?;
    fs::write(workspace.join("del.txt"), "orig-del\n")?;

    let store = ShadowCheckpointStore::open(&v2_root, &workspace)?;
    let pre = store.capture_pre_turn()?;

    // Turn creates `created.txt`, modifies `a.txt` & `b.txt`, deletes `del.txt`.
    fs::write(workspace.join("created.txt"), "brand-new\n")?;
    fs::write(workspace.join("a.txt"), "mod-a\n")?;
    fs::write(workspace.join("b.txt"), "mod-b\n")?;
    fs::remove_file(workspace.join("del.txt"))?;

    let post = store.capture_post_turn("turn-atomic", &pre)?;
    assert!(post.changed);

    // Inject fault at step 2 (after moving created.txt to setAside and restoring a.txt,
    // right before restoring b.txt). Finalizer must restore exact pre-rollback state.
    let injected = store.revert_turn_checkpoint_with_fault("turn-atomic", Some(2));
    assert!(injected.is_err());

    assert_eq!(
        fs::read_to_string(workspace.join("created.txt"))?,
        "brand-new\n"
    );
    assert_eq!(fs::read_to_string(workspace.join("a.txt"))?, "mod-a\n");
    assert_eq!(fs::read_to_string(workspace.join("b.txt"))?, "mod-b\n");
    assert!(!workspace.join("del.txt").exists());
    assert!(store.has_turn("turn-atomic")?);

    // Zero leftover .hex-write-setaside-* or .hex-write-restore-* entries.
    for entry in fs::read_dir(&workspace)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        assert!(
            !name.starts_with(".hex-write-"),
            "staging artifact leaked after fault recovery: {name}"
        );
    }

    // Now execute clean rollback without fault.
    let reverted = store.revert_turn_checkpoint("turn-atomic")?;
    assert_eq!(reverted, vec!["a.txt", "b.txt", "created.txt", "del.txt"]);
    assert!(!workspace.join("created.txt").exists());
    assert_eq!(fs::read_to_string(workspace.join("a.txt"))?, "orig-a\n");
    assert_eq!(fs::read_to_string(workspace.join("b.txt"))?, "orig-b\n");
    assert_eq!(fs::read_to_string(workspace.join("del.txt"))?, "orig-del\n");
    assert!(!store.has_turn("turn-atomic")?);

    for entry in fs::read_dir(&workspace)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        assert!(
            !name.starts_with(".hex-write-"),
            "staging artifact leaked after rollback: {name}"
        );
    }
    Ok(())
}

#[test]
fn turn_ref_quota_prunes_oldest_beyond_64_and_gc_is_bounded() -> Test {
    assert_eq!(MAX_TURN_REFS, 64);
    let tmp = TempDir::new_in("/tmp")?;
    let v2_root = private_dir(tmp.path(), "v2")?;
    let workspace = private_dir(tmp.path(), "quota-workspace")?;
    let note = workspace.join("counter.txt");
    fs::write(&note, "v0\n")?;

    let store = ShadowCheckpointStore::open(&v2_root, &workspace)?;
    for idx in 1..=70_u32 {
        let pre = store.capture_pre_turn()?;
        fs::write(&note, format!("v{idx}\n"))?;
        let post = store.capture_post_turn(&format!("turn-{idx:03}"), &pre)?;
        assert!(post.changed);
    }

    let refs = store.list_turn_refs()?;
    assert_eq!(refs.len(), 64);
    for pruned in 1..=6_u32 {
        assert!(!store.has_turn(&format!("turn-{pruned:03}"))?);
    }
    for kept in 7..=70_u32 {
        assert!(store.has_turn(&format!("turn-{kept:03}"))?);
    }

    // Hot path stays well below 256 MiB threshold, so passive maintain_gc is a no-op;
    // explicit idle force GC succeeds cleanly.
    assert!(!store.maintain_gc(false)?);
    assert!(store.maintain_gc(true)?);
    Ok(())
}

fn setup_loopback_session(
    client: &mut Client,
    backend_id: BackendId,
    workspace: &Path,
) -> Test<SessionId> {
    let ServerFrame::QueryResult {
        result: R::FallbackChainList { mut chains },
        ..
    } = client.ping(query_frame(Q::ListFallbackChains))?
    else {
        return Err("expected FallbackChainList".into());
    };
    let chain_id = chains.remove(0).chain_id;
    assert!(matches!(
        client.ping(cmd_frame(C::UpsertFallbackChain {
            chain_id: Some(chain_id),
            name: "Loopback".into(),
            shared: true,
            slots: vec![FallbackSlot {
                backend_id,
                model_id: "demo-chat".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        }))?,
        ServerFrame::CommandAck { .. }
    ));
    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope },
        ..
    } = client.ping(cmd_frame(C::BindWorkspacePath {
        raw_path: workspace.to_str().ok_or("utf8 path")?.to_owned(),
    }))?
    else {
        return Err("expected WorkspaceBound".into());
    };
    let ServerFrame::QueryResult {
        result: R::BotList { mut bots },
        ..
    } = client.ping(query_frame(Q::ListBots))?
    else {
        return Err("expected BotList".into());
    };
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = client.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot {
            bot_id: bots.remove(0).bot_id,
        },
        workspace: scope,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("expected SessionCreated".into());
    };
    Ok(session.session_id)
}

fn run_loopback_turn(
    client: &mut Client,
    listener: &TcpListener,
    session_id: &SessionId,
    prompt: &str,
    reply: &str,
) -> Test<TurnId> {
    let ServerFrame::CommandAck {
        result: A::MessageAccepted {
            mut dispatched_turn_ids,
            ..
        },
        ..
    } = client.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: session_id.clone(),
        text: prompt.into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?
    else {
        return Err("expected MessageAccepted".into());
    };
    let turn_id = dispatched_turn_ids.remove(0);
    let mut http = accept_http_request(listener)?;
    send_sse_completion(&mut http, reply)?;
    drop(http);
    wait_for_running_state(client, session_id, false)?;
    Ok(turn_id)
}

#[test]
fn r2_p0_1_surgical_hunk_update_preserves_unrelated_edits_and_later_turns() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let workspace = private_dir(tmp.path(), "work")?;

    let original_doc = (1..=26)
        .map(|i| format!("let item_{i:02} = {i};"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let demo_path = workspace.join("demo.rs");
    let other_path = workspace.join("other.rs");
    fs::write(&demo_path, &original_doc)?;
    fs::write(&other_path, "pub const VERSION: u32 = 1;\n")?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::boot(&home, &backend_id, &listener)?;
    let mut client = daemon.connect()?;
    let session_id = setup_loopback_session(&mut client, backend_id, &workspace)?;

    // Turn 1 edits demo.rs (two hunks).
    let turn1 = run_loopback_turn(&mut client, &listener, &session_id, "Turn 1", "Done 1")?;
    let shadow = ShadowCheckpointStore::open(&daemon.v2_root, &workspace)?;
    let pre1 = shadow.capture_pre_turn()?;
    let mod_doc = original_doc
        .replace("let item_02 = 2;", "let item_02 = 200;")
        .replace("let item_24 = 24;", "let item_24 = 2400;");
    fs::write(&demo_path, &mod_doc)?;
    assert!(shadow.capture_post_turn(turn1.as_str(), &pre1)?.changed);

    // User creates unrelated notes.md and Turn 2 edits other.rs.
    let notes_path = workspace.join("notes.md");
    fs::write(&notes_path, "keep my manual notes!\n")?;
    let turn2 = run_loopback_turn(&mut client, &listener, &session_id, "Turn 2", "Done 2")?;
    let pre2 = shadow.capture_pre_turn()?;
    fs::write(&other_path, "pub const VERSION: u32 = 2;\n")?;
    let post2 = shadow.capture_post_turn(turn2.as_str(), &pre2)?;
    assert!(post2.changed);
    let latest_before = shadow_git_output(shadow.git_dir(), &["rev-parse", "refs/hex/latest"])?
        .trim()
        .to_owned();
    assert_eq!(
        Some(latest_before.as_str()),
        post2.turn_commit_oid.as_deref()
    );

    // Revert hunk 1 of Turn 1 on demo.rs.
    let ServerFrame::CommandAck {
        result: A::TurnHunkReverted { .. },
        ..
    } = client.ping(cmd_frame(C::RevertTurnHunk {
        session_id: session_id.clone(),
        turn_id: turn1.clone(),
        rel_path: "demo.rs".into(),
        hunk_index: 1,
        expected_sha256: Sha256Hex::new(sha_hex(mod_doc.as_bytes())),
    }))?
    else {
        return Err("expected TurnHunkReverted".into());
    };

    // GetTurnDiff(Turn 1) must NOT absorb notes.md or other.rs, and refs/hex/latest stays Turn 2.
    let ServerFrame::QueryResult {
        result: R::TurnDiff { diff: diff1 },
        ..
    } = client.ping(query_frame(Q::GetTurnDiff {
        session_id: session_id.clone(),
        turn_id: Some(turn1.clone()),
    }))?
    else {
        return Err("expected TurnDiff for Turn 1".into());
    };
    let diff1_paths: Vec<&str> = diff1
        .files
        .iter()
        .map(|f| f.relative_path.as_str())
        .collect();
    assert_eq!(diff1_paths, vec!["demo.rs"]);
    assert_eq!(diff1.files[0].hunks.len(), 1);
    let latest_after = shadow_git_output(shadow.git_dir(), &["rev-parse", "refs/hex/latest"])?
        .trim()
        .to_owned();
    assert_eq!(latest_after, latest_before);

    // RevertTurnCheckpoint(Turn 1) restores demo.rs while leaving notes.md and other.rs intact.
    let ServerFrame::CommandAck {
        result: A::TurnCheckpointReverted { reverted_files, .. },
        ..
    } = client.ping(cmd_frame(C::RevertTurnCheckpoint {
        session_id,
        turn_id: turn1,
    }))?
    else {
        return Err("expected TurnCheckpointReverted".into());
    };
    assert_eq!(reverted_files, vec!["demo.rs"]);
    assert_eq!(fs::read_to_string(&demo_path)?, original_doc);
    assert_eq!(fs::read_to_string(&notes_path)?, "keep my manual notes!\n");
    assert_eq!(
        fs::read_to_string(&other_path)?,
        "pub const VERSION: u32 = 2;\n"
    );

    drop(client);
    daemon.shutdown()
}

#[test]
fn r2_p1_1_dual_ledger_sync_and_running_turn_checkpoint_conflict() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let workspace = private_dir(tmp.path(), "work")?;

    let dual_orig = (1..=26)
        .map(|i| format!("let dual_{i:02} = {i};"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let solo_orig = "solo_before\n";
    let dual_path = workspace.join("dual.rs");
    let solo_path = workspace.join("solo.rs");
    fs::write(&dual_path, &dual_orig)?;
    fs::write(&solo_path, solo_orig)?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::boot(&home, &backend_id, &listener)?;
    let mut client = daemon.connect()?;
    let session_id = setup_loopback_session(&mut client, backend_id.clone(), &workspace)?;
    let turn1 = run_loopback_turn(&mut client, &listener, &session_id, "Dual edit", "Applied")?;

    let shadow = ShadowCheckpointStore::open(&daemon.v2_root, &workspace)?;
    let pre = shadow.capture_pre_turn()?;
    let dual_mod = dual_orig
        .replace("let dual_02 = 2;", "let dual_02 = 200;")
        .replace("let dual_24 = 24;", "let dual_24 = 2400;");
    let solo_mod = "solo_after\n";
    fs::write(&dual_path, &dual_mod)?;
    fs::write(&solo_path, solo_mod)?;
    assert!(shadow.capture_post_turn(turn1.as_str(), &pre)?.changed);

    // Seed matching `w3_edits` rows alongside the Shadow Checkpoint to test U6 dual-ledger sync.
    drop(client);
    let v2_root = daemon.v2_root.clone();
    daemon.shutdown()?;

    let db_path = v2_root.join("db/main.sqlite");
    let dual_action = Uuid::now_v7();
    let solo_action = Uuid::now_v7();
    {
        let conn = rusqlite::Connection::open(&db_path)?;
        let turn_uuid = Uuid::parse_str(turn1.as_str())?;
        let attempt_id: Uuid = conn.query_row(
            "SELECT id FROM attempts WHERE turn_id=? ORDER BY attempt_epoch DESC LIMIT 1",
            [turn_uuid],
            |r| r.get(0),
        )?;
        let (generation, directory): (String, String) = conn.query_row(
            "SELECT generation, directory FROM workspace_paths LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        for (action, path, before, after) in [
            (
                dual_action,
                "dual.rs",
                dual_orig.as_str(),
                dual_mod.as_str(),
            ),
            (solo_action, "solo.rs", solo_orig, solo_mod),
        ] {
            let pre_sha = sha_hex(before.as_bytes());
            let post_sha = sha_hex(after.as_bytes());
            let digest = hex_core::hash::sha256(after.as_bytes());
            conn.execute(
                "INSERT INTO w3_edits VALUES(?,?,?,?,?,?,?,?,?,?,?,'applied')",
                rusqlite::params![
                    action,
                    session_id.as_str(),
                    turn1.as_str(),
                    attempt_id,
                    generation,
                    directory,
                    path,
                    pre_sha,
                    post_sha,
                    before,
                    after,
                ],
            )?;
            conn.execute(
                "INSERT INTO effects VALUES(?,?,?,?,'Committed',?)",
                rusqlite::params![action, turn_uuid, attempt_id, action, digest.as_bytes()],
            )?;
        }
    }

    // Reboot daemon, re-bind workspace, and verify both RevertTurnHunk & RevertTurnCheckpoint sync.
    let daemon = LiveDaemon::boot(&home, &backend_id, &listener)?;
    let mut client = daemon.connect()?;
    assert!(matches!(
        client.ping(cmd_frame(C::BindWorkspacePath {
            raw_path: workspace.to_str().ok_or("utf8 path")?.to_owned(),
        }))?,
        ServerFrame::CommandAck {
            result: A::WorkspaceBound { .. },
            ..
        }
    ));

    // Both live rollback commands must fail before publishing a file, ref or ledger row.
    let git = shadow.git_dir();
    let latest = git.join("refs/hex/latest");
    let turns = git.join("refs/hex/turns");
    let turn = turns.join(turn1.as_str());
    let packed = git.join("packed-refs");
    let saved = tmp.path().join("saved");
    let stamp = |p: &Path| -> Test<_> {
        let m = p.metadata()?;
        Ok((fs::read(p)?, m.ino(), m.mode()))
    };
    let conn = rusqlite::Connection::open(&db_path)?;
    let snapshot = || -> Test<_> {
        let mut stmt = conn.prepare("SELECT w.*, e.* FROM w3_edits w JOIN effects e ON e.id=w.action WHERE w.turn=? ORDER BY w.path")?;
        let n = stmt.column_count();
        let rows = stmt
            .query_map([turn1.as_str()], |row| {
                (0..n)
                    .map(|i| row.get::<_, rusqlite::types::Value>(i))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(rows.len(), 2);
        Ok((
            stamp(&dual_path)?,
            stamp(&solo_path)?,
            stamp(&latest)?,
            stamp(&turn)?,
            rows,
        ))
    };
    let before = snapshot()?;
    for (path, hard) in [
        (&latest, true),
        (&latest, false),
        (&turns, false),
        (&packed, false),
        (&packed, true),
    ] {
        if hard {
            if path == packed.as_path() {
                fs::write(&saved, b"")?;
                fs::hard_link(&saved, &packed)?;
            } else {
                fs::hard_link(path, &saved)?;
            }
        } else {
            if path.exists() {
                fs::rename(path, &saved)?;
            }
            symlink(&saved, path)?;
        }
        let invalid = path.symlink_metadata()?;
        for command in [
            C::RevertTurnHunk {
                session_id: session_id.clone(),
                turn_id: turn1.clone(),
                rel_path: "dual.rs".into(),
                hunk_index: 1,
                expected_sha256: Sha256Hex::new(sha_hex(dual_mod.as_bytes())),
            },
            C::RevertTurnCheckpoint {
                session_id: session_id.clone(),
                turn_id: turn1.clone(),
            },
        ] {
            let reply = client.ping(cmd_frame(command))?;
            assert_eq!(snapshot()?, before);
            assert_eq!(path.symlink_metadata()?.ino(), invalid.ino());
            assert!(
                matches!(reply,ServerFrame::Error {ref error,..} if error.code==ErrorCode::Unauthorized),
                "{reply:?}"
            );
        }
        if hard && path == latest.as_path() {
            fs::remove_file(&saved)?;
        } else {
            fs::remove_file(path)?;
            if hard {
                fs::remove_file(&saved)?;
            } else if saved.exists() {
                fs::rename(&saved, path)?;
            }
        }
    }
    drop(conn);

    // 1. Partial hunk revert on dual.rs updates matching w3_edits post_sha/after_text.
    let ServerFrame::CommandAck {
        result:
            A::TurnHunkReverted {
                new_sha256: dual_after_hunk1_sha,
                ..
            },
        ..
    } = client.ping(cmd_frame(C::RevertTurnHunk {
        session_id: session_id.clone(),
        turn_id: turn1.clone(),
        rel_path: "dual.rs".into(),
        hunk_index: 1,
        expected_sha256: Sha256Hex::new(sha_hex(dual_mod.as_bytes())),
    }))?
    else {
        return Err("expected dual.rs TurnHunkReverted".into());
    };

    // 2. Full hunk revert on solo.rs marks solo.rs w3_edits row 'reverted'.
    assert!(matches!(
        client.ping(cmd_frame(C::RevertTurnHunk {
            session_id: session_id.clone(),
            turn_id: turn1.clone(),
            rel_path: "solo.rs".into(),
            hunk_index: 0,
            expected_sha256: Sha256Hex::new(sha_hex(solo_mod.as_bytes())),
        }))?,
        ServerFrame::CommandAck {
            result: A::TurnHunkReverted { .. },
            ..
        }
    ));

    {
        let conn = rusqlite::Connection::open(&db_path)?;
        let (dual_state, dual_sha): (String, String) = conn.query_row(
            "SELECT state, post_sha FROM w3_edits WHERE action=?",
            [dual_action],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(dual_state, "applied");
        assert_eq!(dual_sha, dual_after_hunk1_sha.as_str());
        let solo_state: String = conn.query_row(
            "SELECT state FROM w3_edits WHERE action=?",
            [solo_action],
            |r| r.get(0),
        )?;
        assert_eq!(solo_state, "reverted");
    }

    // 3. Active running turn blocks RevertTurnCheckpoint with Conflict.
    assert!(matches!(
        client.ping(cmd_frame(C::SendMessage {
            retire_queued_item_id: None,
            session_id: session_id.clone(),
            text: "Hold turn active".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        }))?,
        ServerFrame::CommandAck {
            result: A::MessageAccepted { .. },
            ..
        }
    ));
    let mut held_http = accept_http_request(&listener)?;
    wait_for_running_state(&mut client, &session_id, true)?;
    let busy_resp = client.ping(cmd_frame(C::RevertTurnCheckpoint {
        session_id: session_id.clone(),
        turn_id: turn1.clone(),
    }))?;
    assert!(matches!(
        busy_resp,
        ServerFrame::Error { ref error, .. } if error.code == ErrorCode::Conflict
    ));
    send_sse_completion(&mut held_http, "Released.")?;
    drop(held_http);
    wait_for_running_state(&mut client, &session_id, false)?;

    // 4. RevertTurnCheckpoint succeeds and marks remaining w3_edits rows 'reverted' (no ghost diff).
    assert!(matches!(
        client.ping(cmd_frame(C::RevertTurnCheckpoint {
            session_id: session_id.clone(),
            turn_id: turn1.clone(),
        }))?,
        ServerFrame::CommandAck {
            result: A::TurnCheckpointReverted { .. },
            ..
        }
    ));
    assert_eq!(fs::read_to_string(&dual_path)?, dual_orig);
    assert_eq!(fs::read_to_string(&solo_path)?, solo_orig);

    {
        let conn = rusqlite::Connection::open(&db_path)?;
        let applied_left: u32 = conn.query_row(
            "SELECT count(*) FROM w3_edits WHERE session=? AND turn=? AND state='applied'",
            rusqlite::params![session_id.as_str(), turn1.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(applied_left, 0);
    }

    let ServerFrame::QueryResult {
        result: R::TurnDiff { diff: post_revert },
        ..
    } = client.ping(query_frame(Q::GetTurnDiff {
        session_id,
        turn_id: Some(turn1),
    }))?
    else {
        return Err("expected clean TurnDiff after dual-ledger revert".into());
    };
    assert!(!post_revert.checkpoint_available);
    assert!(post_revert.files.is_empty());

    drop(client);
    daemon.shutdown()
}

#[test]
fn r2_p1_2_streaming_in_process_sha1_and_zero_fork_fast_path() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let v2_root = private_dir(tmp.path(), "v2")?;
    let workspace = private_dir(tmp.path(), "stream-workspace")?;

    for idx in 0..20_u32 {
        fs::write(
            workspace.join(format!("file_{idx:02}.txt")),
            format!("body-{idx}\n"),
        )?;
    }
    let script = workspace.join("run.sh");
    fs::write(&script, "#!/bin/sh\necho ok\n")?;
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755))?;

    let store = ShadowCheckpointStore::open(&v2_root, &workspace)?;
    let pre1 = store.capture_pre_turn()?;
    assert!(!pre1.reused);

    // Identical workspace hits the zero-fork fast path and returns exact latest tree OID.
    let pre2 = store.capture_pre_turn()?;
    assert!(pre2.reused);
    assert_eq!(pre2.tree_oid, pre1.tree_oid);
    assert_eq!(pre2.commit_oid, pre1.commit_oid);

    // Modify only 1 file among 21 and confirm exact Git blob OID + executable mode preservation.
    let updated_body = "body-07-modified\n";
    fs::write(workspace.join("file_07.txt"), updated_body)?;
    let post1 = store.capture_post_turn("turn-stream-mod", &pre2)?;
    assert!(post1.changed);

    let expected_oid = shadow_git_output(
        store.git_dir(),
        &["rev-parse", "refs/hex/turns/turn-stream-mod:file_07.txt"],
    )?
    .trim()
    .to_owned();
    let ls_tree = shadow_git_output(
        store.git_dir(),
        &["ls-tree", "-r", "refs/hex/turns/turn-stream-mod"],
    )?;
    assert!(ls_tree.contains(&format!("100644 blob {expected_oid}\tfile_07.txt")));
    assert!(ls_tree.contains("100755 blob "));
    assert!(ls_tree.contains("\trun.sh"));
    assert_eq!(ls_tree.lines().count(), 21);

    // Delete 1 file and verify fast path does not falsely match when count shrinks.
    let pre3 = store.capture_pre_turn()?;
    assert!(pre3.reused);
    fs::remove_file(workspace.join("file_19.txt"))?;
    let post2 = store.capture_post_turn("turn-stream-del", &pre3)?;
    assert!(post2.changed);
    let ls_after_del = shadow_git_output(
        store.git_dir(),
        &[
            "ls-tree",
            "-r",
            "--name-only",
            "refs/hex/turns/turn-stream-del",
        ],
    )?;
    assert_eq!(ls_after_del.lines().count(), 20);
    assert!(!ls_after_del.lines().any(|line| line == "file_19.txt"));
    Ok(())
}

#[test]
fn r2_p1_3_setaside_rollback_rejects_oversized_live_file_fail_closed() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let v2_root = private_dir(tmp.path(), "v2")?;
    let workspace = private_dir(tmp.path(), "oversize-rollback")?;

    let grow_path = workspace.join("grow.bin");
    let keep_path = workspace.join("keep.txt");
    fs::write(&grow_path, "small-orig\n")?;
    fs::write(&keep_path, "orig-keep\n")?;

    let store = ShadowCheckpointStore::open(&v2_root, &workspace)?;
    let pre = store.capture_pre_turn()?;
    fs::write(&grow_path, "small-mod\n")?;
    fs::write(&keep_path, "mod-keep\n")?;
    assert!(store.capture_post_turn("turn-oversize", &pre)?.changed);

    // Externally grow grow.bin past the 10 MiB hard cap before rollback.
    let huge = vec![b'X'; (MAX_SHADOW_FILE_BYTES as usize) + 64];
    fs::write(&grow_path, &huge)?;

    assert!(matches!(
        store.revert_turn_checkpoint("turn-oversize"),
        Err(Error::Denied)
    ));
    assert_eq!(fs::read_to_string(&keep_path)?, "mod-keep\n");
    assert_eq!(
        fs::metadata(&grow_path)?.len(),
        (MAX_SHADOW_FILE_BYTES) + 64
    );
    assert!(store.has_turn("turn-oversize")?);

    for entry in fs::read_dir(&workspace)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        assert!(
            !name.starts_with(".hex-write-"),
            "staging artifact leaked after oversized refusal: {name}"
        );
    }
    Ok(())
}

#[test]
fn inv_v411_sec2_segment_ownership_preserves_human_paths() -> Test {
    let tmp = TempDir::new()?;
    let root = private_dir(tmp.path(), "workspace")?;
    let shadow = ShadowCheckpointStore::open(tmp.path(), &root)?;
    let id = fresh_id();
    let foo = root.join("foo.txt");
    let pause = root.join("pause.txt");
    let red = root.join("red.txt");
    let blue = root.join("blue.txt");
    fs::write(&foo, "v1")?;
    fs::write(root.join("old"), "base")?;
    fs::write(
        root.join("Makefile"),
        "test:\n\tmkdir -p reports && printf artifact > reports/artifact.log\n",
    )?;
    let first = shadow.capture_pre_turn()?;
    fs::write(&red, "red")?;
    fs::write(&foo, "assistant")?;
    fs::rename(root.join("old"), root.join("renamed"))?;
    shadow.capture_post_turn(&id, &first)?;
    fs::write(&pause, [])?;
    fs::write(&foo, "human")?;
    fs::rename(root.join("renamed"), root.join("human-name"))?;
    fs::write(root.join("old"), "human replacement")?;
    let second = shadow.capture_pre_turn()?;
    fs::write(&blue, "blue")?;
    shadow.capture_post_turn(&id, &second)?;
    fs::write(&pause, "user bytes")?;
    fs::remove_file(&red)?;
    let inode = pause.metadata()?.ino();
    let third = shadow.capture_pre_turn()?;
    assert!(
        Command::new("/usr/bin/make")
            .current_dir(&root)
            .args(["-s", "test"])
            .status()?
            .success()
    );
    shadow.capture_post_turn(&id, &third)?;
    let diff = shadow.diff_turn(&id)?;
    assert_eq!(
        diff.iter()
            .map(|f| f.entry.relative_path.as_str())
            .collect::<Vec<_>>(),
        ["blue.txt", "reports/artifact.log"]
    );
    shadow.revert_turn_checkpoint(&id)?;
    assert_eq!(pause.metadata()?.ino(), inode);
    assert_eq!(fs::read(&pause)?, b"user bytes");
    assert_eq!(fs::read(&foo)?, b"human");
    assert_eq!(fs::read(root.join("old"))?, b"human replacement");
    assert_eq!(fs::read(root.join("human-name"))?, b"base");
    assert!(!blue.exists() && !red.exists() && !root.join("reports/artifact.log").exists());
    Ok(())
}

#[test]
fn inv_v411_sec2_03_hunk_and_checkpoint_restore_latest_human_baseline() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let workspace = private_dir(tmp.path(), "work")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::boot(&home, &backend_id, &listener)?;
    let mut client = daemon
        .connect()
        .map_err(|e| format!("connect hunk test: {e}"))?;
    let sid = setup_loopback_session(&mut client, backend_id, &workspace)?;
    let shadow = ShadowCheckpointStore::open(&daemon.v2_root, &workspace)?;
    let foo = workspace.join("foo.txt");
    for hunk in [true, false] {
        let turn = run_loopback_turn(&mut client, &listener, &sid, "Edit", "Done")?;
        fs::write(&foo, "v1\n")?;
        let pre = shadow.capture_pre_turn()?;
        fs::write(&foo, "assistant first\n")?;
        shadow.capture_post_turn(turn.as_str(), &pre)?;
        fs::write(&foo, "v2\n")?;
        let pre = shadow.capture_pre_turn()?;
        fs::write(&foo, "v3\n")?;
        shadow.capture_post_turn(turn.as_str(), &pre)?;
        let diff = shadow.diff_turn(turn.as_str())?;
        assert_eq!(diff.len(), 1);
        let lines = &diff[0].entry.hunks[0].lines;
        assert_eq!(
            lines.iter().map(|l| l.text.trim()).collect::<Vec<_>>(),
            ["v2", "v3"]
        );
        if hunk {
            let reply = client.ping(cmd_frame(C::RevertTurnHunk {
                session_id: sid.clone(),
                turn_id: turn,
                rel_path: "foo.txt".into(),
                hunk_index: 0,
                expected_sha256: Sha256Hex::new(sha_hex(b"v3\n")),
            }))?;
            assert!(matches!(
                reply,
                ServerFrame::CommandAck {
                    result: A::TurnHunkReverted { .. },
                    ..
                }
            ));
        } else {
            shadow.revert_turn_checkpoint(turn.as_str())?;
        }
        assert_eq!(fs::read(&foo)?, b"v2\n");
    }
    daemon.shutdown()
}

#[test]
fn inv_v411_sec2_02_seeded_segment_attribution() -> Test {
    let tmp = TempDir::new()?;
    let root = private_dir(tmp.path(), "workspace")?;
    let shadow = ShadowCheckpointStore::open(tmp.path(), &root)?;
    let id = fresh_id();
    let mut seed = 0x4110_0987_u32;
    let mut paths = vec![];
    for i in 0..48 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let name = format!("sample-{i:02}.txt");
        fs::write(root.join(&name), "v1")?;
        paths.push((name, seed >> 29));
    }
    let first = shadow.capture_pre_turn()?;
    for (p, mask) in &paths {
        if mask & 1 != 0 {
            fs::write(root.join(p), "first")?;
        }
    }
    shadow.capture_post_turn(&id, &first)?;
    for (p, mask) in &paths {
        if mask & 2 != 0 {
            fs::write(root.join(p), "v2")?;
        }
    }
    let second = shadow.capture_pre_turn()?;
    let mut expected = vec![];
    for (p, mask) in &paths {
        if mask & 4 != 0 {
            fs::write(root.join(p), "second")?;
        }
        if mask & 4 != 0 || mask & 3 == 1 {
            expected.push(p.as_str());
        }
    }
    shadow.capture_post_turn(&id, &second)?;
    let diff = shadow.diff_turn(&id)?;
    assert_eq!(
        diff.iter()
            .map(|f| f.entry.relative_path.as_str())
            .collect::<Vec<_>>(),
        expected
    );
    shadow.revert_turn_checkpoint(&id)?;
    for (p, mask) in paths {
        assert_eq!(
            fs::read_to_string(root.join(p))?,
            if mask & 2 != 0 { "v2" } else { "v1" }
        );
    }
    Ok(())
}

// INV-V417-SEC5-01..04: owner execute follows Git, reader classes follow the live inode.
#[test]
fn inv_v417_sec5_checkpoint_modes() -> Test {
    let tmp = TempDir::new()?;
    let ws = private_dir(tmp.path(), "modes")?;
    let store = ShadowCheckpointStore::open(&private_dir(tmp.path(), "v2")?, &ws)?;
    let cases = [
        (0o600, Some(0o600), 0o600),
        (0o700, Some(0o700), 0o700),
        (0o640, Some(0o640), 0o640),
        (0o600, Some(0o666), 0o644),
        (0o700, Some(0o777), 0o755),
        (0o700, Some(0o600), 0o700),
        (0o600, Some(0o700), 0o600),
        (0o700, Some(0o604), 0o705),
        (0o700, Some(0o640), 0o750),
        (0o600, None, 0o644),
        (0o700, None, 0o755),
    ];
    let file = |i| ws.join(format!("case-{i}"));
    for (i, (initial, _, _)) in cases.into_iter().enumerate() {
        fs::write(file(i), "before")?;
        fs::set_permissions(file(i), fs::Permissions::from_mode(initial))?;
    }
    let pre = store.capture_pre_turn()?;
    for (i, (_, live, _)) in cases.into_iter().enumerate() {
        if let Some(mode) = live {
            fs::write(file(i), "after")?;
            fs::set_permissions(file(i), fs::Permissions::from_mode(mode))?;
        } else {
            fs::remove_file(file(i))?;
        }
    }
    assert!(store.capture_post_turn("turn-modes", &pre)?.changed);
    assert_eq!(
        store.revert_turn_checkpoint("turn-modes")?.len(),
        cases.len()
    );
    for (i, (_, _, expected)) in cases.into_iter().enumerate() {
        assert_eq!(fs::read_to_string(file(i))?, "before");
        assert_eq!(file(i).metadata()?.mode() & 0o7777, expected, "case {i}");
    }
    Ok(())
}
