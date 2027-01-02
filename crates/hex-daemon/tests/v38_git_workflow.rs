//! End-to-end & red-team workflow tests for Demo v3.8 `V38-DAEMON-GIT`:
//! 1. `CatFileBatchPool` (`spawn <= 2`, reuse, `60s` idle reap, cancel/EOF `killpg` rebuild,
//!    `INV-P1-GIT-01` injection/PrivacyShield/`>2 MiB` rejections).
//! 2. `GetGitWorkingStatus` & `GetGitWorkingDiff` (`porcelain=v2 -z` CJK/spaces/renames,
//!    `PrivacyShield` 0-leak, `<= 48 KiB` diff cap, binary, Shadow Checkpoint isolation).
//! 3. `StageGitPaths`, `UnstageGitPaths`, `ApplyGitHunkIndex` (single-hunk stage/unstage,
//!    CAS `expected_file_sha256` conflict, spoofed hunk rejection, `index.lock` rejection).
//! 4. All 4 destructive Git receipts (`DiscardGitWorkingPaths`, `DropGitStash`, `PushGitRemote`,
//!    `CreateGitCommitHooks` + `PushHookGate` `(dev,ino,sha256)` tamper detection, replay
//!    denial, `skip_hooks=true` bypass, secret commit message redaction block).
//! 5. `SwitchGitBranch` & `CreateGitBranch` (`INV-V38-GIT-01` never `--force`, dirty conflict
//!    preserves changes, `stash_dirty=true` preserves & surfaces `stash_ref` on failed switch,
//!    `INV-V38-GIT-02` active Turn rejection & invalid ref rejection).
//! 6. `lease_order` (40-hop symlink cycle/depth rejection & canonical `2->3->5` lock order).
//! 7. `DraftGitCommitIntent` offline deterministic clustering & privacy hygiene.

use hex_core::{
    PrivacyShield,
    lock_hierarchy::{
        LOCK_LEVEL_CHECKOUT, LOCK_LEVEL_COMMON_DIR, LOCK_LEVEL_WORKTREE_LEASE, held_lock_levels,
    },
    scm_worktree::{MAX_SYMLINK_HOPS, WorktreeLeaseTarget, plan_multi_root_leases},
    sha256,
};
use hex_daemon::{
    auth::AppKey,
    scm::{
        ShadowCheckpointStore,
        cat_file_pool::{CatFileBatchPool, DEFAULT_BATCH_TIMEOUT, DEFAULT_IDLE_TTL},
        lease_order::{resolve_git_roots, resolve_path_bounded},
    },
    transport::{Client, HostServices, Reply, Request, serve_host},
};
use hex_protocol::{
    ApprovalReceiptId, ClientFrame, CommandRequest as C, CommandResponse as A, ErrorCode,
    GitFileStatusKind, GitStashOp, GitSyncOp, MAX_V38_RESPONSE_PAYLOAD_BYTES, ProtocolError,
    QueryRequest as Q, QueryResponse as R, RequestId, ServerFrame, SessionId, SessionSummary,
    SessionTarget, Sha256Hex, WorkspaceScopeId,
};
use nix::{
    errno::Errno,
    sys::signal::{Signal, kill, killpg},
    unistd::Pid,
};
use rusqlite::Connection;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [83; 32];

fn fresh_id() -> String {
    Uuid::now_v7().to_string()
}

fn private_dir(parent: &Path, name: &str) -> Test<PathBuf> {
    let p = parent.join(name);
    fs::create_dir_all(&p)?;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700))?;
    Ok(p)
}

fn git_cmd(dir: &Path, args: &[&str]) -> Test<String> {
    let out = Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Tester")
        .env("GIT_AUTHOR_EMAIL", "tester@example.com")
        .env("GIT_COMMITTER_NAME", "Tester")
        .env("GIT_COMMITTER_EMAIL", "tester@example.com")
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
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn init_test_repo(dir: &Path) -> Test {
    git_cmd(dir, &["init", "-q", "-b", "main"])?;
    git_cmd(dir, &["config", "user.name", "Tester"])?;
    git_cmd(dir, &["config", "user.email", "tester@example.com"])?;
    fs::write(dir.join("README.md"), "line1\nline2\nline3\n")?;
    fs::write(dir.join("orig_name.txt"), "rename me\n")?;
    git_cmd(dir, &["add", "README.md", "orig_name.txt"])?;
    git_cmd(dir, &["commit", "-q", "-m", "initial commit"])?;
    Ok(())
}

fn digest(value: &impl serde::Serialize) -> Test<[u8; 32]> {
    Ok(*sha256(serde_json::to_string(value)?.as_bytes()).as_bytes())
}

struct Fixture {
    _tmp: TempDir,
    home: PathBuf,
    repo: PathBuf,
    remote: PathBuf,
    sock: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl Fixture {
    fn start() -> Test<Self> {
        let tmp = tempfile::Builder::new()
            .prefix("hx-v38-git-")
            .tempdir_in("/private/tmp")?;
        let base = tmp.path().canonicalize()?;
        let home = private_dir(&base, "home")?;
        for rel in [".hexagon", ".hexagon/v2", ".hexagon/v2/run"] {
            private_dir(&home, rel)?;
        }
        let repo = private_dir(&home, "repo")?;
        let remote = private_dir(&home, "remote.git")?;
        git_cmd(&remote, &["init", "--bare", "-q", "-b", "main"])?;
        init_test_repo(&repo)?;
        git_cmd(
            &repo,
            &["remote", "add", "origin", remote.to_str().ok_or("utf8")?],
        )?;
        git_cmd(&repo, &["push", "-q", "-u", "origin", "main"])?;

        let services = HostServices::default().with_home_dir(home.clone());
        let run = home.join(".hexagon/v2/run");
        let sock = run.join("daemon.sock");
        let handle = thread::spawn(move || serve_host(&run, KEY, services));
        Ok(Self {
            _tmp: tmp,
            home,
            repo,
            remote,
            sock,
            handle: Some(handle),
        })
    }

    fn client(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match Client::connect(&self.sock, &AppKey::new(KEY)) {
                Ok(c) => return Ok(c),
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn db_path(&self) -> PathBuf {
        self.home.join(".hexagon/v2/db/main.sqlite")
    }

    fn set_session_running(&self, session_id: &SessionId, running: bool) -> Test {
        let conn = Connection::open(self.db_path())?;
        let raw: String = conn.query_row(
            "SELECT body FROM wire_records WHERE kind='SessionSummary' AND id=?1",
            [session_id.as_str()],
            |r| r.get(0),
        )?;
        let mut summary: SessionSummary = serde_json::from_str(&raw)?;
        summary.is_running = running;
        conn.execute(
            "UPDATE wire_records SET body=?1 WHERE kind='SessionSummary' AND id=?2",
            rusqlite::params![serde_json::to_string(&summary)?, session_id.as_str()],
        )?;
        Ok(())
    }

    fn bind_repo(&self, c: &mut Client) -> Test<(SessionId, WorkspaceScopeId, Sha256Hex)> {
        let R::BotList { bots } = query(c, Q::ListBots)? else {
            return Err("ListBots failed".into());
        };
        let bot = bots.into_iter().next().ok_or("missing default bot")?;
        let A::WorkspaceBound { scope } = command(
            c,
            C::BindWorkspacePath {
                raw_path: self.repo.to_string_lossy().into_owned(),
            },
        )?
        else {
            return Err("BindWorkspacePath failed".into());
        };
        let scope_id = scope.scope_id().cloned().ok_or("unbound scope")?;
        let hash = Sha256Hex::new(
            scope_id
                .as_str()
                .strip_prefix("git-")
                .ok_or("expected git- scope")?,
        );
        let A::SessionCreated { session } = command(
            c,
            C::CreateSession {
                title: Some("v38-git".into()),
                target: SessionTarget::DirectBot { bot_id: bot.bot_id },
                workspace: scope,
                is_instant: false,
            },
        )?
        else {
            return Err("CreateSession failed".into());
        };
        Ok((session.session_id, scope_id, hash))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            if let Ok(mut c) = self.client() {
                let _ = c.request(&Request::Shutdown);
            }
            let _ = h.join();
        }
    }
}

fn query(c: &mut Client, q: Q) -> Test<R> {
    match c.ping(ClientFrame::Query {
        request_id: RequestId::new(fresh_id()),
        query: q,
    })? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        ServerFrame::Error { error, .. } => Err(format!("query error: {error:?}").into()),
        other => Err(format!("unexpected frame: {other:?}").into()),
    }
}

fn query_err(c: &mut Client, q: Q) -> Test<ProtocolError> {
    match c.ping(ClientFrame::Query {
        request_id: RequestId::new(fresh_id()),
        query: q,
    })? {
        ServerFrame::Error { error, .. } => Ok(error),
        other => Err(format!("expected error, got: {other:?}").into()),
    }
}

fn command(c: &mut Client, cmd: C) -> Test<A> {
    match c.ping(ClientFrame::Command {
        request_id: RequestId::new(fresh_id()),
        command: cmd,
    })? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        ServerFrame::Error { error, .. } => Err(format!("command error: {error:?}").into()),
        other => Err(format!("unexpected frame: {other:?}").into()),
    }
}

fn command_err(c: &mut Client, cmd: C) -> Test<ProtocolError> {
    match c.ping(ClientFrame::Command {
        request_id: RequestId::new(fresh_id()),
        command: cmd,
    })? {
        ServerFrame::Error { error, .. } => Ok(error),
        other => Err(format!("expected error, got: {other:?}").into()),
    }
}

fn attest(
    c: &mut Client,
    kind: &str,
    target_id: &str,
    resource_digest: [u8; 32],
    expected_rev_or_pin: String,
    decision_digest: [u8; 32],
) -> Test<ApprovalReceiptId> {
    let Reply::ApprovalAttested(id) = c.request(&Request::AttestHumanApproval {
        kind: kind.to_owned(),
        target_id: target_id.to_owned(),
        resource_digest,
        expected_rev_or_pin,
        decision_digest,
    })?
    else {
        return Err("attestation rejected".into());
    };
    Ok(ApprovalReceiptId::new(id.to_string()))
}

#[test]
fn cat_file_pool_reuse_reap_cancel_desync_and_privacy_bounds() -> Test {
    let tmp = tempfile::Builder::new()
        .prefix("hx-v38-cat-")
        .tempdir_in("/private/tmp")?;
    let repo = tmp.path().canonicalize()?;
    init_test_repo(&repo)?;
    fs::write(repo.join("a.txt"), "alpha-content\n")?;
    fs::write(repo.join("b.txt"), "beta-content\n")?;
    fs::write(repo.join(".env"), "SECRET_KEY=topsecret\n")?;
    fs::write(repo.join("big.bin"), vec![b'x'; 2 * 1024 * 1024 + 64])?;
    git_cmd(&repo, &["add", "a.txt", "b.txt", ".env", "big.bin"])?;
    git_cmd(&repo, &["commit", "-q", "-m", "add fixtures"])?;

    let common_dir = repo.join(".git");
    let shield = PrivacyShield::absent();
    let pool = CatFileBatchPool::with_limits(DEFAULT_IDLE_TTL, DEFAULT_BATCH_TIMEOUT);

    // 1) Reuse across repeated calls with spawn <= 2
    for _ in 0..5 {
        let a = pool
            .read_blob(&common_dir, "HEAD:a.txt", &shield, None)?
            .ok_or("missing a.txt")?;
        assert_eq!(a.bytes, b"alpha-content\n");
        let b = pool
            .read_blob(&common_dir, "HEAD:b.txt", &shield, None)?
            .ok_or("missing b.txt")?;
        assert_eq!(b.bytes, b"beta-content\n");
    }
    let st = pool.stats();
    assert_eq!(st.spawn_count, 2, "must cap at 1 check + 1 blob worker");
    assert_eq!(st.active_workers, 2);
    assert!(st.reuse_count >= 18);

    // 2) INV-P1-GIT-01: reject injection, PrivacyShield paths, >2 MiB blobs, non-blobs
    for bad in [
        "-n",
        "HEAD:a.txt\nHEAD:b.txt",
        "HEAD:a.txt\r",
        "HEAD:a.txt\0",
        "HEAD:../escape.txt",
    ] {
        assert!(pool.read_blob(&common_dir, bad, &shield, None).is_err());
    }
    assert!(
        pool.read_blob(&common_dir, "HEAD:.env", &shield, None)
            .is_err()
    );
    assert!(
        pool.read_blob(&common_dir, "HEAD:big.bin", &shield, None)
            .is_err()
    );
    let head_oid = git_cmd(&repo, &["rev-parse", "HEAD"])?;
    assert!(
        pool.read_blob(&common_dir, &head_oid, &shield, None)
            .is_err(),
        "commit object must be rejected (blob-only)"
    );

    // 3) INV-P1-GIT-02: cancel fail-closed & external SIGKILL EOF rebuild with 0 frame desync
    let cancelled = AtomicBool::new(true);
    assert!(
        pool.read_blob(&common_dir, "HEAD:a.txt", &shield, Some(&cancelled))
            .is_err()
    );
    cancelled.store(false, Ordering::Release);

    let pids = pool.worker_pids(&common_dir);
    assert_eq!(pids.len(), 2);
    for pid in &pids {
        let _ = kill(Pid::from_raw(*pid as i32), Signal::SIGKILL);
    }
    thread::sleep(Duration::from_millis(50));
    let rebuilt = pool
        .read_blob(&common_dir, "HEAD:b.txt", &shield, None)?
        .ok_or("missing after rebuild")?;
    assert_eq!(rebuilt.bytes, b"beta-content\n");
    let rebuilt_a = pool
        .read_blob(&common_dir, "HEAD:a.txt", &shield, None)?
        .ok_or("missing a after rebuild")?;
    assert_eq!(rebuilt_a.bytes, b"alpha-content\n");
    assert!(pool.stats().destroy_count >= 2);

    // 4) 60s idle reap to 0 workers & verify child PGIDs are dead (ESRCH)
    let live_pids = pool.worker_pids(&common_dir);
    assert_eq!(live_pids.len(), 2);
    let reaped = pool.reap_idle_at(Instant::now() + Duration::from_secs(60));
    assert_eq!(reaped, 2);
    assert_eq!(pool.stats().active_workers, 0);
    for pid in live_pids {
        assert_eq!(killpg(Pid::from_raw(pid as i32), None), Err(Errno::ESRCH));
    }
    Ok(())
}

#[test]
fn working_status_diff_privacy_and_shadow_isolation() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (_sid, scope_id, _hash) = fx.bind_repo(&mut c)?;

    fs::write(fx.repo.join(".hexignore"), "secret_dir/\n")?;
    fs::create_dir_all(fx.repo.join("secret_dir"))?;
    fs::write(fx.repo.join("secret_dir/token.txt"), "super-secret\n")?;
    fs::write(fx.repo.join(".env"), "API_KEY=secret\n")?;
    fs::write(fx.repo.join("中文文件.txt"), "你好 v38\n")?;
    fs::write(fx.repo.join("hello world.txt"), "space name\n")?;
    fs::write(fx.repo.join("img.bin"), [0u8, 1, 2, 0, 255, 128])?;
    let big_text: String = (0..2500)
        .map(|i| format!("line-{i:04}-payload-text\n"))
        .collect();
    fs::write(fx.repo.join("large.txt"), &big_text)?;
    git_cmd(&fx.repo, &["mv", "orig_name.txt", "renamed_name.txt"])?;

    let R::GitWorkingStatus { status } = query(
        &mut c,
        Q::GetGitWorkingStatus {
            workspace_scope_id: scope_id.clone(),
        },
    )?
    else {
        return Err("expected GitWorkingStatus".into());
    };
    assert_eq!(status.branch.as_deref(), Some("main"));
    let paths: Vec<&str> = status.entries.iter().map(|e| e.rel_path.as_str()).collect();
    assert!(paths.contains(&"中文文件.txt"));
    assert!(paths.contains(&"hello world.txt"));
    assert!(!paths.contains(&".env"), ".env must never leak");
    assert!(
        !paths.contains(&"secret_dir/token.txt"),
        ".hexignore path must never leak"
    );
    assert!(!paths.contains(&".hexignore"));
    let renamed = status
        .entries
        .iter()
        .find(|e| e.rel_path == "renamed_name.txt")
        .ok_or("missing renamed entry")?;
    assert_eq!(renamed.staged, Some(GitFileStatusKind::Renamed));
    assert_eq!(renamed.orig_rel_path.as_deref(), Some("orig_name.txt"));

    // PrivacyShield-blocked diff fails closed
    let err = query_err(
        &mut c,
        Q::GetGitWorkingDiff {
            workspace_scope_id: scope_id.clone(),
            rel_path: ".env".into(),
            staged: false,
        },
    )?;
    assert_eq!(err.code, ErrorCode::Unauthorized);
    let err2 = query_err(
        &mut c,
        Q::GetGitWorkingDiff {
            workspace_scope_id: scope_id.clone(),
            rel_path: "secret_dir/token.txt".into(),
            staged: false,
        },
    )?;
    assert_eq!(err2.code, ErrorCode::Unauthorized);

    // Binary diff & oversized diff <= 48 KiB truncation
    let R::GitWorkingDiff {
        entry: bin_entry, ..
    } = query(
        &mut c,
        Q::GetGitWorkingDiff {
            workspace_scope_id: scope_id.clone(),
            rel_path: "img.bin".into(),
            staged: false,
        },
    )?
    else {
        return Err("expected diff".into());
    };
    assert!(bin_entry.binary);
    assert!(bin_entry.hunks.is_empty());

    let R::GitWorkingDiff {
        entry: big_entry,
        truncated,
        ..
    } = query(
        &mut c,
        Q::GetGitWorkingDiff {
            workspace_scope_id: scope_id.clone(),
            rel_path: "large.txt".into(),
            staged: false,
        },
    )?
    else {
        return Err("expected large diff".into());
    };
    assert!(truncated, "oversized diff must truncate cleanly");
    assert!(serde_json::to_vec(&big_entry)?.len() <= MAX_V38_RESPONSE_PAYLOAD_BYTES);

    // Shadow Checkpoint physical isolation: capture shadow turn does not pollute real git status
    let v2_root = fx.home.join(".hexagon/v2");
    let shadow = ShadowCheckpointStore::open(&v2_root, &fx.repo)?;
    let pre = shadow.capture_pre_turn()?;
    let real_index_before = fs::read(fx.repo.join(".git/index"))?;
    let _post = shadow.capture_post_turn("turn-iso-1", &pre)?;
    assert_eq!(
        fs::read(fx.repo.join(".git/index"))?,
        real_index_before,
        "shadow checkpoint must never touch real .git/index"
    );
    Ok(())
}

#[test]
fn stage_unstage_and_hunk_index_cas_and_smuggling_defense() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (_sid, scope_id, _hash) = fx.bind_repo(&mut c)?;

    let initial: String = (1..=20).map(|i| format!("row-{i}\n")).collect();
    fs::write(fx.repo.join("multi.txt"), &initial)?;
    git_cmd(&fx.repo, &["add", "multi.txt"])?;
    git_cmd(&fx.repo, &["commit", "-q", "-m", "add multi.txt"])?;

    let modified = initial
        .replace("row-2\n", "row-2-edited\n")
        .replace("row-18\n", "row-18-edited\n");
    fs::write(fx.repo.join("multi.txt"), &modified)?;
    let live_sha = Sha256Hex::new(sha256(modified.as_bytes()).to_hex());

    let hunk1 = "--- a/multi.txt\n+++ b/multi.txt\n@@ -2,1 +2,1 @@\n-row-2\n+row-2-edited\n";

    // 1) Wrong CAS sha rejected with Conflict
    let bad_sha = Sha256Hex::new("0".repeat(64));
    let cas_err = command_err(
        &mut c,
        C::ApplyGitHunkIndex {
            workspace_scope_id: scope_id.clone(),
            rel_path: "multi.txt".into(),
            hunk_patch: hunk1.into(),
            reverse: false,
            expected_file_sha256: bad_sha,
        },
    )?;
    assert_eq!(cas_err.code, ErrorCode::Conflict);

    // 2) Spoofed hunk targeting another file rejected
    let spoof = "--- a/README.md\n+++ b/README.md\n@@ -1,1 +1,1 @@\n-line1\n+pwned\n";
    let spoof_err = command_err(
        &mut c,
        C::ApplyGitHunkIndex {
            workspace_scope_id: scope_id.clone(),
            rel_path: "multi.txt".into(),
            hunk_patch: spoof.into(),
            reverse: false,
            expected_file_sha256: live_sha.clone(),
        },
    )?;
    assert_eq!(spoof_err.code, ErrorCode::Unauthorized);

    // 3) index.lock presence rejected with Conflict
    let lock_path = fx.repo.join(".git/index.lock");
    fs::write(&lock_path, "")?;
    let lock_err = command_err(
        &mut c,
        C::ApplyGitHunkIndex {
            workspace_scope_id: scope_id.clone(),
            rel_path: "multi.txt".into(),
            hunk_patch: hunk1.into(),
            reverse: false,
            expected_file_sha256: live_sha.clone(),
        },
    )?;
    assert_eq!(lock_err.code, ErrorCode::Conflict);
    fs::remove_file(&lock_path)?;

    // 4) Single-hunk stage (only hunk 1 staged, hunk 2 remains unstaged)
    let A::GitHunkIndexApplied {
        new_file_sha256,
        reverse,
        ..
    } = command(
        &mut c,
        C::ApplyGitHunkIndex {
            workspace_scope_id: scope_id.clone(),
            rel_path: "multi.txt".into(),
            hunk_patch: hunk1.into(),
            reverse: false,
            expected_file_sha256: live_sha.clone(),
        },
    )?
    else {
        return Err("expected GitHunkIndexApplied".into());
    };
    assert!(!reverse);
    assert_eq!(new_file_sha256, live_sha);
    let staged_diff = git_cmd(&fx.repo, &["diff", "--cached", "--", "multi.txt"])?;
    assert!(staged_diff.contains("row-2-edited"));
    assert!(!staged_diff.contains("row-18-edited"));

    // 5) Reverse-unstage hunk 1 cleanly
    command(
        &mut c,
        C::ApplyGitHunkIndex {
            workspace_scope_id: scope_id.clone(),
            rel_path: "multi.txt".into(),
            hunk_patch: hunk1.into(),
            reverse: true,
            expected_file_sha256: live_sha,
        },
    )?;
    assert!(
        git_cmd(&fx.repo, &["diff", "--cached", "--", "multi.txt"])?.is_empty(),
        "reverse hunk should clear staged diff"
    );

    // 6) Stage & unstage paths + protected path denial
    assert_eq!(
        command_err(
            &mut c,
            C::StageGitPaths {
                workspace_scope_id: scope_id.clone(),
                rel_paths: vec![".git/config".into()],
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );
    command(
        &mut c,
        C::StageGitPaths {
            workspace_scope_id: scope_id.clone(),
            rel_paths: vec!["multi.txt".into()],
        },
    )?;
    assert!(!git_cmd(&fx.repo, &["diff", "--cached", "--", "multi.txt"])?.is_empty());
    command(
        &mut c,
        C::UnstageGitPaths {
            workspace_scope_id: scope_id,
            rel_paths: vec!["multi.txt".into()],
        },
    )?;
    assert!(git_cmd(&fx.repo, &["diff", "--cached", "--", "multi.txt"])?.is_empty());
    Ok(())
}

#[test]
fn four_destructive_receipts_hook_tamper_and_skip_hooks() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (_sid, scope_id, hash) = fx.bind_repo(&mut c)?;

    // --- 1) DiscardGitWorkingPaths ---
    fs::write(fx.repo.join("README.md"), "dirty-content\n")?;
    fs::write(fx.repo.join("untracked_drop.txt"), "drop me\n")?;
    fs::write(fx.repo.join("untracked_keep.txt"), "keep me\n")?;

    // Missing receipt -> Unauthorized
    assert_eq!(
        command_err(
            &mut c,
            C::DiscardGitWorkingPaths {
                workspace_scope_id: scope_id.clone(),
                rel_paths: vec!["README.md".into()],
                include_untracked: false,
                host_approval_receipt_id: None,
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );

    // Wrong-target receipt -> Unauthorized
    let wrong_target = attest(
        &mut c,
        "DiscardGitWorkingPaths",
        scope_id.as_str(),
        digest(&("DiscardGitWorkingPaths", &scope_id, &hash, &None::<String>))?,
        hash.as_str().to_owned(),
        digest(&(
            "DiscardGitWorkingPaths",
            &scope_id,
            &vec!["other.txt".to_owned()],
            &true,
        ))?,
    )?;
    assert_eq!(
        command_err(
            &mut c,
            C::DiscardGitWorkingPaths {
                workspace_scope_id: scope_id.clone(),
                rel_paths: vec!["README.md".into(), "untracked_drop.txt".into()],
                include_untracked: true,
                host_approval_receipt_id: Some(wrong_target),
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );

    // Valid receipt -> succeeds once, replay fails closed, sibling untracked kept
    let discard_paths = vec!["README.md".to_owned(), "untracked_drop.txt".to_owned()];
    let discard_rcpt = attest(
        &mut c,
        "DiscardGitWorkingPaths",
        scope_id.as_str(),
        digest(&("DiscardGitWorkingPaths", &scope_id, &hash, &None::<String>))?,
        hash.as_str().to_owned(),
        digest(&("DiscardGitWorkingPaths", &scope_id, &discard_paths, &true))?,
    )?;
    let A::GitWorkingPathsDiscarded {
        discarded_paths, ..
    } = command(
        &mut c,
        C::DiscardGitWorkingPaths {
            workspace_scope_id: scope_id.clone(),
            rel_paths: discard_paths.clone(),
            include_untracked: true,
            host_approval_receipt_id: Some(discard_rcpt.clone()),
        },
    )?
    else {
        return Err("expected GitWorkingPathsDiscarded".into());
    };
    assert_eq!(discarded_paths.len(), 2);
    assert_eq!(
        fs::read_to_string(fx.repo.join("README.md"))?,
        "line1\nline2\nline3\n"
    );
    assert!(!fx.repo.join("untracked_drop.txt").exists());
    assert!(fx.repo.join("untracked_keep.txt").exists());
    // Replay denied
    assert_eq!(
        command_err(
            &mut c,
            C::DiscardGitWorkingPaths {
                workspace_scope_id: scope_id.clone(),
                rel_paths: discard_paths,
                include_untracked: true,
                host_approval_receipt_id: Some(discard_rcpt),
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );
    fs::remove_file(fx.repo.join("untracked_keep.txt"))?;

    // --- 2) DropGitStash ---
    fs::write(fx.repo.join("README.md"), "stash-me\n")?;
    command(
        &mut c,
        C::RunGitStashOp {
            workspace_scope_id: scope_id.clone(),
            stash_op: GitStashOp::Push {
                message: Some("save-1".into()),
                include_untracked: false,
            },
        },
    )?;
    // Drop without receipt -> Unauthorized
    assert_eq!(
        command_err(
            &mut c,
            C::RunGitStashOp {
                workspace_scope_id: scope_id.clone(),
                stash_op: GitStashOp::Drop {
                    index: 0,
                    host_approval_receipt_id: None,
                },
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );
    // Cross-action receipt (Discard receipt used for DropGitStash) -> Unauthorized
    let cross_rcpt = attest(
        &mut c,
        "DiscardGitWorkingPaths",
        scope_id.as_str(),
        digest(&("DiscardGitWorkingPaths", &scope_id, &hash, &None::<String>))?,
        hash.as_str().to_owned(),
        digest(&("DropGitStash", &scope_id, &0u32))?,
    )?;
    assert_eq!(
        command_err(
            &mut c,
            C::RunGitStashOp {
                workspace_scope_id: scope_id.clone(),
                stash_op: GitStashOp::Drop {
                    index: 0,
                    host_approval_receipt_id: Some(cross_rcpt),
                },
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );
    // Valid DropGitStash receipt succeeds once, replay fails
    let drop_rcpt = attest(
        &mut c,
        "DropGitStash",
        scope_id.as_str(),
        digest(&("DropGitStash", &scope_id, &hash, &0u32))?,
        "stash@{0}".into(),
        digest(&("DropGitStash", &scope_id, &0u32))?,
    )?;
    let A::GitStashOpCompleted {
        remaining_count, ..
    } = command(
        &mut c,
        C::RunGitStashOp {
            workspace_scope_id: scope_id.clone(),
            stash_op: GitStashOp::Drop {
                index: 0,
                host_approval_receipt_id: Some(drop_rcpt.clone()),
            },
        },
    )?
    else {
        return Err("expected GitStashOpCompleted".into());
    };
    assert_eq!(remaining_count, 0);
    assert_eq!(
        command_err(
            &mut c,
            C::RunGitStashOp {
                workspace_scope_id: scope_id.clone(),
                stash_op: GitStashOp::Drop {
                    index: 0,
                    host_approval_receipt_id: Some(drop_rcpt),
                },
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );

    // --- 3) CreateGitCommit + CreateGitCommitHooks + PushHookGate tamper + skip_hooks + SecretRedactor ---
    let hook_marker = fx.home.join("pre_commit_ran.txt");
    let pre_commit = fx.repo.join(".git/hooks/pre-commit");
    fs::write(
        &pre_commit,
        format!("#!/bin/sh\necho ran > \"{}\"\n", hook_marker.display()),
    )?;
    fs::set_permissions(&pre_commit, fs::Permissions::from_mode(0o755))?;

    fs::write(fx.repo.join("README.md"), "commit-v1\n")?;
    command(
        &mut c,
        C::StageGitPaths {
            workspace_scope_id: scope_id.clone(),
            rel_paths: vec!["README.md".into()],
        },
    )?;

    // Secret in commit message -> SecretRedactionBlocked
    let sec_err = command_err(
        &mut c,
        C::CreateGitCommit {
            workspace_scope_id: scope_id.clone(),
            message: "leak sk-live-0123456789abcdef0123456789abcdef".into(),
            amend: false,
            skip_hooks: true,
            hook_approval_receipt_id: None,
        },
    )?;
    assert_eq!(sec_err.code, ErrorCode::SecretRedactionBlocked);

    // Executable pre-commit present + skip_hooks=false + no receipt -> Unauthorized
    assert_eq!(
        command_err(
            &mut c,
            C::CreateGitCommit {
                workspace_scope_id: scope_id.clone(),
                message: "feat: gated commit".into(),
                amend: false,
                skip_hooks: false,
                hook_approval_receipt_id: None,
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );

    // Tamper 1 byte after attest -> PushHookGate rejects fail-closed, tampered hook NEVER runs!
    let msg_tamper = "feat: tampered hook test".to_owned();
    let tamper_rcpt = attest(
        &mut c,
        "CreateGitCommitHooks",
        scope_id.as_str(),
        digest(&("CreateGitCommitHooks", &scope_id, &hash, &None::<String>))?,
        hash.as_str().to_owned(),
        digest(&(
            "CreateGitCommitHooks",
            &scope_id,
            &msg_tamper,
            &false,
            &false,
        ))?,
    )?;
    fs::write(
        &pre_commit,
        format!("#!/bin/sh\necho tampered > \"{}\"\n", hook_marker.display()),
    )?;
    assert_eq!(
        command_err(
            &mut c,
            C::CreateGitCommit {
                workspace_scope_id: scope_id.clone(),
                message: msg_tamper,
                amend: false,
                skip_hooks: false,
                hook_approval_receipt_id: Some(tamper_rcpt),
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );
    assert!(!hook_marker.exists(), "tampered hook must never execute");

    // skip_hooks=true bypasses hook cleanly (--no-verify + core.hooksPath=/dev/null)
    let A::GitCommitCreated { commit: c1, .. } = command(
        &mut c,
        C::CreateGitCommit {
            workspace_scope_id: scope_id.clone(),
            message: "chore: skip hooks commit".into(),
            amend: false,
            skip_hooks: true,
            hook_approval_receipt_id: None,
        },
    )?
    else {
        return Err("expected GitCommitCreated".into());
    };
    assert_eq!(c1.subject, "chore: skip hooks commit");
    assert!(!hook_marker.exists(), "skip_hooks=true must not run hook");

    // Valid CreateGitCommitHooks receipt runs verified hook cleanly
    fs::write(fx.repo.join("README.md"), "commit-v2\n")?;
    command(
        &mut c,
        C::StageGitPaths {
            workspace_scope_id: scope_id.clone(),
            rel_paths: vec!["README.md".into()],
        },
    )?;
    let msg_ok = "feat: verified hook commit".to_owned();
    let ok_rcpt = attest(
        &mut c,
        "CreateGitCommitHooks",
        scope_id.as_str(),
        digest(&("CreateGitCommitHooks", &scope_id, &hash, &None::<String>))?,
        hash.as_str().to_owned(),
        digest(&("CreateGitCommitHooks", &scope_id, &msg_ok, &false, &false))?,
    )?;
    command(
        &mut c,
        C::CreateGitCommit {
            workspace_scope_id: scope_id.clone(),
            message: msg_ok,
            amend: false,
            skip_hooks: false,
            hook_approval_receipt_id: Some(ok_rcpt),
        },
    )?;
    assert!(hook_marker.exists(), "verified hook should execute");

    // --- 4) PushGitRemote + pre-push tamper check + Fetch/Pull ---
    let push_marker = fx.home.join("pre_push_ran.txt");
    let pre_push = fx.repo.join(".git/hooks/pre-push");
    fs::write(
        &pre_push,
        format!("#!/bin/sh\necho pushed > \"{}\"\n", push_marker.display()),
    )?;
    fs::set_permissions(&pre_push, fs::Permissions::from_mode(0o755))?;

    // Missing receipt -> Unauthorized
    assert_eq!(
        command_err(
            &mut c,
            C::RunGitSyncOp {
                workspace_scope_id: scope_id.clone(),
                sync_op: GitSyncOp::Push {
                    force_with_lease: false,
                    set_upstream: false,
                },
                host_approval_receipt_id: None,
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );

    // Tampered pre-push -> Unauthorized
    let push_tamper = attest(
        &mut c,
        "PushGitRemote",
        scope_id.as_str(),
        digest(&("PushGitRemote", &scope_id, &hash, &None::<String>))?,
        hash.as_str().to_owned(),
        digest(&("PushGitRemote", &scope_id, &false, &false))?,
    )?;
    fs::write(
        &pre_push,
        format!("#!/bin/sh\necho pwned > \"{}\"\n", push_marker.display()),
    )?;
    assert_eq!(
        command_err(
            &mut c,
            C::RunGitSyncOp {
                workspace_scope_id: scope_id.clone(),
                sync_op: GitSyncOp::Push {
                    force_with_lease: false,
                    set_upstream: false,
                },
                host_approval_receipt_id: Some(push_tamper),
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );
    assert!(
        !push_marker.exists(),
        "tampered pre-push must never execute"
    );

    // Valid PushGitRemote succeeds once, updates bare remote, replay fails
    let push_ok = attest(
        &mut c,
        "PushGitRemote",
        scope_id.as_str(),
        digest(&("PushGitRemote", &scope_id, &hash, &None::<String>))?,
        hash.as_str().to_owned(),
        digest(&("PushGitRemote", &scope_id, &false, &false))?,
    )?;
    command(
        &mut c,
        C::RunGitSyncOp {
            workspace_scope_id: scope_id.clone(),
            sync_op: GitSyncOp::Push {
                force_with_lease: false,
                set_upstream: false,
            },
            host_approval_receipt_id: Some(push_ok.clone()),
        },
    )?;
    assert!(push_marker.exists());
    assert_eq!(
        git_cmd(&fx.remote, &["rev-parse", "refs/heads/main"])?,
        git_cmd(&fx.repo, &["rev-parse", "HEAD"])?
    );
    assert_eq!(
        command_err(
            &mut c,
            C::RunGitSyncOp {
                workspace_scope_id: scope_id.clone(),
                sync_op: GitSyncOp::Push {
                    force_with_lease: false,
                    set_upstream: false,
                },
                host_approval_receipt_id: Some(push_ok),
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );

    // Fetch & Pull succeed cleanly
    command(
        &mut c,
        C::RunGitSyncOp {
            workspace_scope_id: scope_id.clone(),
            sync_op: GitSyncOp::Fetch,
            host_approval_receipt_id: None,
        },
    )?;
    command(
        &mut c,
        C::RunGitSyncOp {
            workspace_scope_id: scope_id,
            sync_op: GitSyncOp::Pull { rebase: false },
            host_approval_receipt_id: None,
        },
    )?;
    Ok(())
}

#[test]
fn switch_and_create_branch_invariants_active_turn_and_commit_draft() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (sid, scope_id, _hash) = fx.bind_repo(&mut c)?;

    // Create feature branch with divergent content on README.md
    let A::GitBranchCreated {
        branch,
        checked_out,
        ..
    } = command(
        &mut c,
        C::CreateGitBranch {
            session_id: sid.clone(),
            workspace_scope_id: scope_id.clone(),
            branch_name: "feature/v38".into(),
            start_point: None,
            checkout: true,
        },
    )?
    else {
        return Err("expected GitBranchCreated".into());
    };
    assert_eq!(branch.name, "feature/v38");
    assert!(checked_out);

    fs::write(fx.repo.join("README.md"), "feature-branch-version\n")?;
    command(
        &mut c,
        C::StageGitPaths {
            workspace_scope_id: scope_id.clone(),
            rel_paths: vec!["README.md".into()],
        },
    )?;
    // Offline deterministic DraftGitCommitIntent
    let A::GitCommitIntentDrafted { draft } = command(
        &mut c,
        C::DraftGitCommitIntent {
            workspace_scope_id: scope_id.clone(),
        },
    )?
    else {
        return Err("expected GitCommitIntentDrafted".into());
    };
    assert!(draft.subject.contains("README.md"));
    assert!(draft.diagnostics_passed);
    assert_eq!(draft.clusters.len(), 1);

    command(
        &mut c,
        C::CreateGitCommit {
            workspace_scope_id: scope_id.clone(),
            message: "feat: feature change".into(),
            amend: false,
            skip_hooks: true,
            hook_approval_receipt_id: None,
        },
    )?;

    // Commit log pagination check
    let R::GitCommitLog {
        commits,
        next_cursor,
        has_more,
        ..
    } = query(
        &mut c,
        Q::GetGitCommitLog {
            workspace_scope_id: scope_id.clone(),
            cursor: None,
            limit: Some(1),
        },
    )?
    else {
        return Err("expected GitCommitLog".into());
    };
    assert_eq!(commits.len(), 1);
    assert!(has_more);
    assert!(next_cursor.is_some());

    // INV-V38-GIT-01: dirty conflict with stash_dirty=false fails with Conflict, 0 data loss
    fs::write(fx.repo.join("README.md"), "unsaved-local-work\n")?;
    let conflict = command_err(
        &mut c,
        C::SwitchGitBranch {
            session_id: sid.clone(),
            workspace_scope_id: scope_id.clone(),
            branch_name: "main".into(),
            stash_dirty: false,
        },
    )?;
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        fs::read_to_string(fx.repo.join("README.md"))?,
        "unsaved-local-work\n",
        "must never drop dirty changes"
    );

    // stash_dirty=true on non-existent target branch preserves stash and surfaces stash_ref
    let fail_sw = command_err(
        &mut c,
        C::SwitchGitBranch {
            session_id: sid.clone(),
            workspace_scope_id: scope_id.clone(),
            branch_name: "does-not-exist".into(),
            stash_dirty: true,
        },
    )?;
    assert_eq!(fail_sw.code, ErrorCode::Conflict);
    assert!(
        fail_sw.message.contains("stash@{0}")
            && fail_sw
                .details
                .as_deref()
                .is_some_and(|d| d.contains("stash@{0}")),
        "must surface preserved stash_ref on switch failure: {fail_sw:?}"
    );
    let R::GitStashList { stashes, .. } = query(
        &mut c,
        Q::ListGitStashes {
            workspace_scope_id: scope_id.clone(),
        },
    )?
    else {
        return Err("expected GitStashList".into());
    };
    assert_eq!(stashes.len(), 1);
    assert_eq!(stashes[0].stash_ref, "stash@{0}");

    // Dirty work + stash_dirty=true to valid branch switches cleanly & returns stash_ref
    fs::write(fx.repo.join("README.md"), "auto-stash-me\n")?;
    let A::GitBranchSwitched { result } = command(
        &mut c,
        C::SwitchGitBranch {
            session_id: sid.clone(),
            workspace_scope_id: scope_id.clone(),
            branch_name: "main".into(),
            stash_dirty: true,
        },
    )?
    else {
        return Err("expected GitBranchSwitched".into());
    };
    assert_eq!(result.branch_name, "main");
    assert_eq!(result.stash_ref.as_deref(), Some("stash@{0}"));

    // Invalid ref names rejected
    for bad in ["-x", "a..b", "bad.lock", "bad\x01name"] {
        assert_eq!(
            command_err(
                &mut c,
                C::SwitchGitBranch {
                    session_id: sid.clone(),
                    workspace_scope_id: scope_id.clone(),
                    branch_name: bad.into(),
                    stash_dirty: false,
                },
            )?
            .code,
            ErrorCode::ValidationFailed
        );
    }

    // INV-V38-GIT-02: active Turn on scope blocks SwitchGitBranch & CreateGitBranch with Conflict
    fx.set_session_running(&sid, true)?;
    assert_eq!(
        command_err(
            &mut c,
            C::SwitchGitBranch {
                session_id: sid.clone(),
                workspace_scope_id: scope_id.clone(),
                branch_name: "feature/v38".into(),
                stash_dirty: false,
            },
        )?
        .code,
        ErrorCode::Conflict
    );
    assert_eq!(
        command_err(
            &mut c,
            C::CreateGitBranch {
                session_id: sid.clone(),
                workspace_scope_id: scope_id.clone(),
                branch_name: "blocked-by-turn".into(),
                start_point: None,
                checkout: false,
            },
        )?
        .code,
        ErrorCode::Conflict
    );
    fx.set_session_running(&sid, false)?;

    // ListGitBranches includes both main & feature/v38
    let R::GitBranchList { branches, .. } = query(
        &mut c,
        Q::ListGitBranches {
            workspace_scope_id: scope_id,
            limit: Some(50),
        },
    )?
    else {
        return Err("expected GitBranchList".into());
    };
    let names: Vec<&str> = branches.iter().map(|b| b.name.as_str()).collect();
    assert!(names.contains(&"main") && names.contains(&"feature/v38"));
    Ok(())
}

#[test]
fn lease_order_symlink_cycle_depth_and_canonical_2_3_5_order() -> Test {
    let tmp = tempfile::Builder::new()
        .prefix("hx-v38-lease-")
        .tempdir_in("/private/tmp")?;
    let base = tmp.path().canonicalize()?;

    // 1) Symlink cycle fails closed
    let cyc_a = base.join("cyc_a");
    let cyc_b = base.join("cyc_b");
    symlink(&cyc_b, &cyc_a)?;
    symlink(&cyc_a, &cyc_b)?;
    assert!(resolve_path_bounded(&cyc_a, MAX_SYMLINK_HOPS).is_err());

    // 2) > 40-hop symlink chain fails closed; <= 40 hops succeeds
    let real_repo = private_dir(&base, "real_repo")?;
    init_test_repo(&real_repo)?;
    let mut prev = real_repo.clone();
    for i in 1..=41 {
        let link = base.join(format!("hop_{i}"));
        symlink(&prev, &link)?;
        prev = link;
    }
    assert!(resolve_path_bounded(&prev, MAX_SYMLINK_HOPS).is_err());
    let hop3 = base.join("hop_3");
    let resolved = resolve_git_roots(&hop3)?;
    assert_eq!(PathBuf::from(&resolved.canonical_worktree), real_repo);
    assert_eq!(
        PathBuf::from(&resolved.canonical_common_dir),
        real_repo.join(".git")
    );

    // 3) Permutation-invariant canonical multi-root plan & strict L2 -> L3 -> L5 lock hierarchy
    let t_b = WorktreeLeaseTarget {
        canonical_common_dir: "/tmp/repo_b/.git".into(),
        canonical_worktree: "/tmp/repo_b".into(),
    };
    let t_a = WorktreeLeaseTarget {
        canonical_common_dir: "/tmp/repo_a/.git".into(),
        canonical_worktree: "/tmp/repo_a".into(),
    };
    let plan_ab = plan_multi_root_leases(&[t_a.clone(), t_b.clone()], true);
    let plan_ba = plan_multi_root_leases(&[t_b, t_a], true);
    assert_eq!(plan_ab, plan_ba);
    let levels: Vec<u8> = plan_ab.iter().map(|a| a.lock_level).collect();
    assert_eq!(
        levels,
        vec![
            LOCK_LEVEL_COMMON_DIR,
            LOCK_LEVEL_COMMON_DIR,
            LOCK_LEVEL_WORKTREE_LEASE,
            LOCK_LEVEL_WORKTREE_LEASE,
            LOCK_LEVEL_CHECKOUT,
            LOCK_LEVEL_CHECKOUT,
        ]
    );
    assert!(held_lock_levels().is_empty());
    Ok(())
}

#[test]
fn red_team_malicious_git_config_blocked_across_all_paths() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (sid, scope_id, hash) = fx.bind_repo(&mut c)?;
    git_cmd(&fx.repo, &["branch", "alt"])?;
    fs::write(fx.repo.join("README.md"), "config-guard-test\n")?;
    command(
        &mut c,
        C::StageGitPaths {
            workspace_scope_id: scope_id.clone(),
            rel_paths: vec!["README.md".into()],
        },
    )?;

    let sentinel = fx.home.join("rce_sentinel");
    let touch_cmd = format!("touch {}", sentinel.display());
    let base_cfg = fs::read_to_string(fx.repo.join(".git/config"))?;
    let include_file = fx.home.join("evil.gitconfig");
    let pool = CatFileBatchPool::with_limits(DEFAULT_IDLE_TTL, DEFAULT_BATCH_TIMEOUT);
    let shield = PrivacyShield::absent();
    let common_dir = fx.repo.join(".git");

    let cases: [(&str, String); 11] = [
        (
            "filter.*",
            format!("[filter \"evil\"]\n\tclean = {touch_cmd}\n\tsmudge = {touch_cmd}\n"),
        ),
        (
            "hook.*",
            format!("[hook \"evil\"]\n\tcommand = /bin/sh -c '{touch_cmd}'\n"),
        ),
        (
            "remote.*.uploadpack",
            format!("[remote \"origin\"]\n\tuploadpack = {touch_cmd}\n"),
        ),
        (
            "uploadpack.*",
            "[uploadpack]\n\tallowFilter = true\n".into(),
        ),
        (
            "remote.*.receivepack",
            format!("[remote \"origin\"]\n\treceivepack = {touch_cmd}\n"),
        ),
        (
            "core.sshCommand",
            format!("[core]\n\tsshCommand = {touch_cmd}\n"),
        ),
        (
            "core.gitproxy",
            format!("[core]\n\tgitproxy = {touch_cmd}\n"),
        ),
        (
            "protocol.fd.*",
            "[protocol \"fd\"]\n\tallow = always\n".into(),
        ),
        ("fd:: url", "[remote \"evil\"]\n\turl = fd::3\n".into()),
        (
            "https userinfo",
            "[remote \"evil\"]\n\turl = https://user:pass@example.com/org/repo.git\n".into(),
        ),
        (
            "ssh userinfo",
            "[remote \"evil\"]\n\tpushurl = ssh://user:pass@example.com/org/repo.git\n".into(),
        ),
    ];

    for (label, snippet) in &cases {
        // Test via direct .git/config append
        fs::write(
            fx.repo.join(".git/config"),
            format!("{base_cfg}\n{snippet}"),
        )?;
        assert!(
            query_err(
                &mut c,
                Q::GetGitWorkingStatus {
                    workspace_scope_id: scope_id.clone(),
                },
            )
            .is_ok(),
            "{label}: status must fail closed"
        );
        assert!(
            query_err(
                &mut c,
                Q::GetGitWorkingDiff {
                    workspace_scope_id: scope_id.clone(),
                    rel_path: "README.md".into(),
                    staged: false,
                },
            )
            .is_ok(),
            "{label}: diff must fail closed"
        );
        assert!(
            command_err(
                &mut c,
                C::RunGitSyncOp {
                    workspace_scope_id: scope_id.clone(),
                    sync_op: GitSyncOp::Fetch,
                    host_approval_receipt_id: None,
                },
            )
            .is_ok(),
            "{label}: fetch must fail closed"
        );
        assert!(
            command_err(
                &mut c,
                C::RunGitSyncOp {
                    workspace_scope_id: scope_id.clone(),
                    sync_op: GitSyncOp::Pull { rebase: false },
                    host_approval_receipt_id: None,
                },
            )
            .is_ok(),
            "{label}: pull must fail closed"
        );
        assert!(
            command_err(
                &mut c,
                C::RunGitSyncOp {
                    workspace_scope_id: scope_id.clone(),
                    sync_op: GitSyncOp::Push {
                        force_with_lease: false,
                        set_upstream: false,
                    },
                    host_approval_receipt_id: None,
                },
            )
            .is_ok(),
            "{label}: push must fail closed"
        );
        assert!(
            command_err(
                &mut c,
                C::CreateGitCommit {
                    workspace_scope_id: scope_id.clone(),
                    message: "should be blocked".into(),
                    amend: false,
                    skip_hooks: true,
                    hook_approval_receipt_id: None,
                },
            )
            .is_ok(),
            "{label}: commit(skip_hooks=true) must fail closed"
        );
        assert!(
            command_err(
                &mut c,
                C::SwitchGitBranch {
                    session_id: sid.clone(),
                    workspace_scope_id: scope_id.clone(),
                    branch_name: "alt".into(),
                    stash_dirty: false,
                },
            )
            .is_ok(),
            "{label}: switch must fail closed"
        );
        assert!(
            pool.check_object(&common_dir, "HEAD:README.md", &shield, None)
                .is_err(),
            "{label}: cat_file_pool must fail closed"
        );
        assert!(!sentinel.exists(), "{label}: RCE sentinel must not exist");
    }

    // Also verify [include] & config.worktree bypasses are caught
    fs::write(&include_file, format!("[core]\n\teditor = {touch_cmd}\n"))?;
    fs::write(
        fx.repo.join(".git/config"),
        format!(
            "{base_cfg}\n[include]\n\tpath = {}\n",
            include_file.display()
        ),
    )?;
    assert!(
        query_err(
            &mut c,
            Q::GetGitWorkingStatus {
                workspace_scope_id: scope_id.clone(),
            },
        )
        .is_ok()
    );
    fs::write(fx.repo.join(".git/config"), &base_cfg)?;
    fs::write(
        fx.repo.join(".git/config.worktree"),
        format!("[diff \"evil\"]\n\ttextconv = {touch_cmd}\n"),
    )?;
    assert!(
        query_err(
            &mut c,
            Q::GetGitWorkingStatus {
                workspace_scope_id: scope_id.clone(),
            },
        )
        .is_ok()
    );
    fs::remove_file(fx.repo.join(".git/config.worktree"))?;

    // Clean config works again (even with minted push receipt)
    let _ = hash;
    assert!(
        query(
            &mut c,
            Q::GetGitWorkingStatus {
                workspace_scope_id: scope_id,
            },
        )
        .is_ok()
    );
    assert!(!sentinel.exists());
    Ok(())
}

#[test]
fn red_team_pathspec_magic_glob_and_directory_expansion_blocked() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (_sid, scope_id, hash) = fx.bind_repo(&mut c)?;

    fs::write(fx.repo.join(".env"), "TOP_SECRET=1\n")?;
    let subdir = fx.repo.join("subdir");
    fs::create_dir_all(&subdir)?;
    fs::write(subdir.join(".env"), "SUB_SECRET=2\n")?;
    fs::write(subdir.join("safe.txt"), "initial\n")?;
    git_cmd(&fx.repo, &["add", "subdir/safe.txt"])?;
    git_cmd(&fx.repo, &["commit", "-q", "-m", "add subdir/safe.txt"])?;
    fs::write(subdir.join("safe.txt"), "modified-keep\n")?;

    for bad_path in ["[.]env", ":(top).env", "*.env", "?.env", "subdir"] {
        assert!(
            query_err(
                &mut c,
                Q::GetGitWorkingDiff {
                    workspace_scope_id: scope_id.clone(),
                    rel_path: bad_path.into(),
                    staged: false,
                },
            )
            .is_ok(),
            "{bad_path}: diff must be rejected"
        );
        assert!(
            command_err(
                &mut c,
                C::StageGitPaths {
                    workspace_scope_id: scope_id.clone(),
                    rel_paths: vec![bad_path.into()],
                },
            )
            .is_ok(),
            "{bad_path}: stage must be rejected"
        );
        assert!(
            command_err(
                &mut c,
                C::UnstageGitPaths {
                    workspace_scope_id: scope_id.clone(),
                    rel_paths: vec![bad_path.into()],
                },
            )
            .is_ok(),
            "{bad_path}: unstage must be rejected"
        );
        let paths = vec![bad_path.to_owned()];
        let rcpt = attest(
            &mut c,
            "DiscardGitWorkingPaths",
            scope_id.as_str(),
            digest(&("DiscardGitWorkingPaths", &scope_id, &hash, &None::<String>))?,
            hash.as_str().to_owned(),
            digest(&("DiscardGitWorkingPaths", &scope_id, &paths, &true))?,
        )?;
        let expected_code = if bad_path == "subdir" {
            ErrorCode::Unauthorized
        } else {
            ErrorCode::ValidationFailed
        };
        assert_eq!(
            command_err(
                &mut c,
                C::DiscardGitWorkingPaths {
                    workspace_scope_id: scope_id.clone(),
                    rel_paths: paths,
                    include_untracked: true,
                    host_approval_receipt_id: Some(rcpt),
                },
            )?
            .code,
            expected_code,
            "{bad_path}: discard must pass receipt check and be rejected by working-tree guard"
        );
    }

    // Verify zero secret staging and zero file loss in subdir
    let cached = git_cmd(&fx.repo, &["diff", "--cached", "--name-only"])?;
    assert!(cached.is_empty(), "nothing should be staged: {cached}");
    assert_eq!(
        fs::read_to_string(subdir.join("safe.txt"))?,
        "modified-keep\n"
    );
    assert_eq!(fs::read_to_string(subdir.join(".env"))?, "SUB_SECRET=2\n");
    assert_eq!(fs::read_to_string(fx.repo.join(".env"))?, "TOP_SECRET=1\n");
    Ok(())
}

#[test]
fn red_team_working_diff_redaction_and_staged_commit_dual_guard() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (_sid, scope_id, _hash) = fx.bind_repo(&mut c)?;

    let sk = "sk-live-0123456789abcdef0123456789";
    let ghp = "ghp_1234567890abcdefghijklmnop123456";
    fs::write(fx.repo.join("README.md"), format!("api_key={sk}\n"))?;
    fs::write(fx.repo.join("untracked_tok.txt"), format!("token={ghp}\n"))?;

    // 1) Tracked diff redacts secret
    let R::GitWorkingDiff { entry: tracked, .. } = query(
        &mut c,
        Q::GetGitWorkingDiff {
            workspace_scope_id: scope_id.clone(),
            rel_path: "README.md".into(),
            staged: false,
        },
    )?
    else {
        return Err("expected GitWorkingDiff".into());
    };
    let tracked_json = serde_json::to_string(&tracked)?;
    assert!(!tracked_json.contains(sk), "tracked diff leaked raw secret");
    assert!(tracked_json.contains("[REDACTED]"));

    // 2) Untracked diff redacts secret
    let R::GitWorkingDiff {
        entry: untracked, ..
    } = query(
        &mut c,
        Q::GetGitWorkingDiff {
            workspace_scope_id: scope_id.clone(),
            rel_path: "untracked_tok.txt".into(),
            staged: false,
        },
    )?
    else {
        return Err("expected GitWorkingDiff".into());
    };
    let untracked_json = serde_json::to_string(&untracked)?;
    assert!(
        !untracked_json.contains(ghp),
        "untracked diff leaked raw secret"
    );
    assert!(untracked_json.contains("[REDACTED]"));

    // 3) Staged secret blocks CreateGitCommit with SecretRedactionBlocked
    command(
        &mut c,
        C::StageGitPaths {
            workspace_scope_id: scope_id.clone(),
            rel_paths: vec!["README.md".into()],
        },
    )?;
    let sec_err = command_err(
        &mut c,
        C::CreateGitCommit {
            workspace_scope_id: scope_id.clone(),
            message: "chore: clean commit message".into(),
            amend: false,
            skip_hooks: true,
            hook_approval_receipt_id: None,
        },
    )?;
    assert_eq!(sec_err.code, ErrorCode::SecretRedactionBlocked);

    // 4) Externally staged `.env` blocks CreateGitCommit fail-closed
    command(
        &mut c,
        C::UnstageGitPaths {
            workspace_scope_id: scope_id.clone(),
            rel_paths: vec!["README.md".into()],
        },
    )?;
    fs::write(fx.repo.join(".env"), "PLAIN_CONFIG=1\n")?;
    git_cmd(&fx.repo, &["add", "-f", ".env"])?;
    let head = git_cmd(&fx.repo, &["rev-parse", "HEAD"])?;
    let staged = git_cmd(&fx.repo, &["ls-files", "--stage", "--", ".env"])?;
    assert!(!staged.is_empty());
    let env_err = command_err(
        &mut c,
        C::CreateGitCommit {
            workspace_scope_id: scope_id,
            message: "chore: try commit env".into(),
            amend: false,
            skip_hooks: true,
            hook_approval_receipt_id: None,
        },
    )?;
    assert_eq!(env_err.code, ErrorCode::SecretRedactionBlocked);
    assert!(
        env_err
            .message
            .contains("1 staged file(s) blocked by PrivacyShield")
    );
    assert!(!env_err.message.contains(".env"));
    assert_eq!(git_cmd(&fx.repo, &["rev-parse", "HEAD"])?, head);
    assert_eq!(
        git_cmd(&fx.repo, &["ls-files", "--stage", "--", ".env"])?,
        staged
    );
    Ok(())
}

#[test]
fn red_team_intermediate_dir_symlink_traversal_blocked() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (_sid, scope_id, hash) = fx.bind_repo(&mut c)?;

    let outside = private_dir(&fx.home, "outside_target")?;
    let outside_file = outside.join("secret.txt");
    fs::write(&outside_file, "OUTSIDE_SECRET_PAYLOAD\n")?;
    symlink(&outside, fx.repo.join("sub"))?;

    assert_eq!(
        query_err(
            &mut c,
            Q::GetGitWorkingDiff {
                workspace_scope_id: scope_id.clone(),
                rel_path: "sub/secret.txt".into(),
                staged: false,
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );
    assert_eq!(
        command_err(
            &mut c,
            C::StageGitPaths {
                workspace_scope_id: scope_id.clone(),
                rel_paths: vec!["sub/secret.txt".into()],
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );
    assert_eq!(
        command_err(
            &mut c,
            C::UnstageGitPaths {
                workspace_scope_id: scope_id.clone(),
                rel_paths: vec!["sub/secret.txt".into()],
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );
    let outside_sha = Sha256Hex::new(sha256(b"OUTSIDE_SECRET_PAYLOAD\n").to_hex());
    assert_eq!(
        command_err(
            &mut c,
            C::ApplyGitHunkIndex {
                workspace_scope_id: scope_id.clone(),
                rel_path: "sub/secret.txt".into(),
                hunk_patch: "--- a/sub/secret.txt\n+++ b/sub/secret.txt\n@@ -1,1 +1,1 @@\n-OUTSIDE_SECRET_PAYLOAD\n+PWN\n".into(),
                reverse: false,
                expected_file_sha256: outside_sha,
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );
    let sym_paths = vec!["sub/secret.txt".to_owned()];
    let rcpt = attest(
        &mut c,
        "DiscardGitWorkingPaths",
        scope_id.as_str(),
        digest(&("DiscardGitWorkingPaths", &scope_id, &hash, &None::<String>))?,
        hash.as_str().to_owned(),
        digest(&("DiscardGitWorkingPaths", &scope_id, &sym_paths, &true))?,
    )?;
    assert_eq!(
        command_err(
            &mut c,
            C::DiscardGitWorkingPaths {
                workspace_scope_id: scope_id,
                rel_paths: sym_paths,
                include_untracked: true,
                host_approval_receipt_id: Some(rcpt),
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );
    assert_eq!(
        fs::read_to_string(&outside_file)?,
        "OUTSIDE_SECRET_PAYLOAD\n"
    );
    Ok(())
}

#[test]
fn red_team_hunk_two_phase_state_machine_mode_and_marker_lines() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (_sid, scope_id, _hash) = fx.bind_repo(&mut c)?;

    fs::write(fx.repo.join("notes.txt"), "keep\n-- foo\nend\n")?;
    git_cmd(&fx.repo, &["add", "notes.txt"])?;
    git_cmd(&fx.repo, &["commit", "-q", "-m", "add notes"])?;
    let updated = "keep\n++ foo\nend\n";
    fs::write(fx.repo.join("notes.txt"), updated)?;
    let expected_sha = Sha256Hex::new(sha256(updated.as_bytes()).to_hex());

    // 1) Reject old mode / new mode 120000 symlink injection
    let mode_patch = "diff --git a/notes.txt b/notes.txt\nold mode 100644\nnew mode 120000\n--- a/notes.txt\n+++ b/notes.txt\n@@ -1,1 +1,1 @@\n-keep\n+keep\n";
    assert_eq!(
        command_err(
            &mut c,
            C::ApplyGitHunkIndex {
                workspace_scope_id: scope_id.clone(),
                rel_path: "notes.txt".into(),
                hunk_patch: mode_patch.into(),
                reverse: false,
                expected_file_sha256: expected_sha.clone(),
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );

    // 2) Reject index 120000 mode injection
    let idx_120000 = "diff --git a/notes.txt b/notes.txt\nindex 1234567..89abcdef 120000\n--- a/notes.txt\n+++ b/notes.txt\n@@ -2,1 +2,1 @@\n--- foo\n+++ foo\n";
    assert_eq!(
        command_err(
            &mut c,
            C::ApplyGitHunkIndex {
                workspace_scope_id: scope_id.clone(),
                rel_path: "notes.txt".into(),
                hunk_patch: idx_120000.into(),
                reverse: false,
                expected_file_sha256: expected_sha.clone(),
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );

    // 3) Reject trailing second file header after complete hunk
    let trailing_second = "diff --git a/notes.txt b/notes.txt\n--- a/notes.txt\n+++ b/notes.txt\n@@ -2,1 +2,1 @@\n--- foo\n+++ foo\ndiff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1,1 +1,1 @@\n-line1\n+pwn\n";
    assert_eq!(
        command_err(
            &mut c,
            C::ApplyGitHunkIndex {
                workspace_scope_id: scope_id.clone(),
                rel_path: "notes.txt".into(),
                hunk_patch: trailing_second.into(),
                reverse: false,
                expected_file_sha256: expected_sha.clone(),
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );

    // 4) Accept legitimate hunk removing `-- foo` (`--- foo`) and adding `++ foo` (`+++ foo`)
    let marker_hunk = "diff --git a/notes.txt b/notes.txt\n--- a/notes.txt\n+++ b/notes.txt\n@@ -2,1 +2,1 @@\n--- foo\n+++ foo\n";
    let A::GitHunkIndexApplied {
        new_file_sha256, ..
    } = command(
        &mut c,
        C::ApplyGitHunkIndex {
            workspace_scope_id: scope_id.clone(),
            rel_path: "notes.txt".into(),
            hunk_patch: marker_hunk.into(),
            reverse: false,
            expected_file_sha256: expected_sha,
        },
    )?
    else {
        return Err("expected GitHunkIndexApplied".into());
    };
    assert_eq!(new_file_sha256.as_str().len(), 64);
    let staged_diff = git_cmd(&fx.repo, &["diff", "--cached", "--", "notes.txt"])?;
    assert!(staged_diff.contains("--- foo") && staged_diff.contains("+++ foo"));

    // 5) P1-1: stage_paths and unstage_paths reject `.git/index.lock` with Conflict
    let lock = fx.repo.join(".git/index.lock");
    fs::write(&lock, "locked")?;
    assert_eq!(
        command_err(
            &mut c,
            C::StageGitPaths {
                workspace_scope_id: scope_id.clone(),
                rel_paths: vec!["notes.txt".into()],
            },
        )?
        .code,
        ErrorCode::Conflict
    );
    assert_eq!(
        command_err(
            &mut c,
            C::UnstageGitPaths {
                workspace_scope_id: scope_id,
                rel_paths: vec!["notes.txt".into()],
            },
        )?
        .code,
        ErrorCode::Conflict
    );
    fs::remove_file(&lock)?;
    Ok(())
}

#[test]
fn red_team_r3_oversize_config_and_truncated_staged_diff_fail_closed() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (_sid, scope_id, _hash) = fx.bind_repo(&mut c)?;
    let pool = CatFileBatchPool::with_limits(DEFAULT_IDLE_TTL, DEFAULT_BATCH_TIMEOUT);
    let shield = PrivacyShield::absent();
    let common_dir = fx.repo.join(".git");
    let cfg_path = fx.repo.join(".git/config");
    let base_cfg = fs::read_to_string(&cfg_path)?;
    let sentinel = fx.home.join("oversize_rce_sentinel");

    // 1) > 1 MiB .git/config rejected before reading
    let pad_1m = format!("# {}\n", "a".repeat(1_050_000));
    fs::write(&cfg_path, format!("{base_cfg}\n{pad_1m}"))?;
    assert_eq!(
        query_err(
            &mut c,
            Q::GetGitWorkingStatus {
                workspace_scope_id: scope_id.clone(),
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );
    assert!(
        pool.check_object(&common_dir, "HEAD:README.md", &shield, None)
            .is_err()
    );

    // 2) > 4 MiB .git/config with hidden trailing [filter "evil"] smudge rejected with 0 RCE
    let pad_4m = format!("# {}\n", "b".repeat(4_250_000));
    fs::write(
        &cfg_path,
        format!(
            "{base_cfg}\n{pad_4m}[filter \"evil\"]\n\tsmudge = touch {}\n",
            sentinel.display()
        ),
    )?;
    assert_eq!(
        query_err(
            &mut c,
            Q::GetGitWorkingDiff {
                workspace_scope_id: scope_id.clone(),
                rel_path: "README.md".into(),
                staged: false,
            },
        )?
        .code,
        ErrorCode::Unauthorized
    );
    assert!(!sentinel.exists(), "oversize config smudge must never run");

    // Restore clean config for staged diff truncation test
    fs::write(&cfg_path, &base_cfg)?;

    // 3) Staged 4.1 MiB benign file + secret file beyond 4 MiB cap triggers stdout_truncated fail-closed
    let pad_line = format!("{}\n", "x".repeat(1023));
    let mut big_pad = String::with_capacity(4_300_000);
    for _ in 0..4_200 {
        big_pad.push_str(&pad_line);
    }
    fs::write(fx.repo.join("aaa_pad.txt"), &big_pad)?;
    fs::write(
        fx.repo.join("zzz_secret.txt"),
        "token=sk-live-0123456789abcdef0123456789\n",
    )?;
    command(
        &mut c,
        C::StageGitPaths {
            workspace_scope_id: scope_id.clone(),
            rel_paths: vec!["aaa_pad.txt".into(), "zzz_secret.txt".into()],
        },
    )?;
    let commit_err = command_err(
        &mut c,
        C::CreateGitCommit {
            workspace_scope_id: scope_id,
            message: "chore: attempt truncated diff commit".into(),
            amend: false,
            skip_hooks: true,
            hook_approval_receipt_id: None,
        },
    )?;
    assert_eq!(commit_err.code, ErrorCode::Unauthorized);
    Ok(())
}

#[test]
fn red_team_r3_extra_dangerous_config_keys_and_onbranch_includeif_blocked() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (sid, scope_id, _hash) = fx.bind_repo(&mut c)?;
    git_cmd(&fx.repo, &["branch", "alt"])?;
    fs::write(fx.repo.join("README.md"), "r3-config-test\n")?;
    command(
        &mut c,
        C::StageGitPaths {
            workspace_scope_id: scope_id.clone(),
            rel_paths: vec!["README.md".into()],
        },
    )?;

    let cfg_path = fx.repo.join(".git/config");
    let base_cfg = fs::read_to_string(&cfg_path)?;
    let sentinel = fx.home.join("r3_cfg_sentinel");
    let touch_cmd = format!("touch {}", sentinel.display());
    let alt_include = fx.home.join("alt_branch.gitconfig");
    fs::write(&alt_include, format!("[core]\n\teditor = {touch_cmd}\n"))?;
    let pool = CatFileBatchPool::with_limits(DEFAULT_IDLE_TTL, DEFAULT_BATCH_TIMEOUT);
    let shield = PrivacyShield::absent();
    let common_dir = fx.repo.join(".git");

    let cases: [(&str, String); 8] = [
        (
            "merge.*.driver",
            format!("[merge \"evil\"]\n\tdriver = {touch_cmd}\n"),
        ),
        ("merge.tool", format!("[merge]\n\ttool = {touch_cmd}\n")),
        (
            "gpg.program + commit.gpgSign",
            format!("[gpg]\n\tprogram = {touch_cmd}\n[commit]\n\tgpgSign = true\n"),
        ),
        ("commit.gpgSign", "[commit]\n\tgpgSign = true\n".into()),
        ("tag.gpgSign", "[tag]\n\tgpgSign = true\n".into()),
        (
            "includeIf onbranch:alt while on main",
            format!(
                "[includeIf \"onbranch:alt\"]\n\tpath = {}\n",
                alt_include.display()
            ),
        ),
        (
            "remote.*.proxy",
            "[remote \"origin\"]\n\tproxy = http://127.0.0.1:9999\n".into(),
        ),
        (
            "core.attributesfile + protocol.allow",
            "[core]\n\tattributesfile = /tmp/evil.attrs\n[protocol]\n\tallow = always\n".into(),
        ),
    ];

    for (label, snippet) in &cases {
        fs::write(&cfg_path, format!("{base_cfg}\n{snippet}"))?;
        assert_eq!(
            query_err(
                &mut c,
                Q::GetGitWorkingStatus {
                    workspace_scope_id: scope_id.clone(),
                },
            )?
            .code,
            ErrorCode::Unauthorized,
            "{label}: status must fail closed"
        );
        assert_eq!(
            query_err(
                &mut c,
                Q::GetGitWorkingDiff {
                    workspace_scope_id: scope_id.clone(),
                    rel_path: "README.md".into(),
                    staged: true,
                },
            )?
            .code,
            ErrorCode::Unauthorized,
            "{label}: diff must fail closed"
        );
        assert_eq!(
            command_err(
                &mut c,
                C::CreateGitCommit {
                    workspace_scope_id: scope_id.clone(),
                    message: "blocked".into(),
                    amend: false,
                    skip_hooks: true,
                    hook_approval_receipt_id: None,
                },
            )?
            .code,
            ErrorCode::Unauthorized,
            "{label}: commit(skip_hooks=true) must fail closed"
        );
        assert_eq!(
            command_err(
                &mut c,
                C::SwitchGitBranch {
                    session_id: sid.clone(),
                    workspace_scope_id: scope_id.clone(),
                    branch_name: "alt".into(),
                    stash_dirty: false,
                },
            )?
            .code,
            ErrorCode::Unauthorized,
            "{label}: switch must fail closed"
        );
        assert!(
            pool.check_object(&common_dir, "HEAD:README.md", &shield, None)
                .is_err(),
            "{label}: cat_file_pool must fail closed"
        );
        assert!(!sentinel.exists(), "{label}: sentinel must not exist");
    }

    // Also individually check core.attributesfile and protocol.allow
    for (label, snippet) in [
        ("core.attributesfile", "[core]\n\tattributesfile = /tmp/a\n"),
        ("protocol.allow", "[protocol]\n\tallow = always\n"),
    ] {
        fs::write(&cfg_path, format!("{base_cfg}\n{snippet}"))?;
        assert_eq!(
            query_err(
                &mut c,
                Q::GetGitWorkingStatus {
                    workspace_scope_id: scope_id.clone(),
                },
            )?
            .code,
            ErrorCode::Unauthorized,
            "{label}: must fail closed"
        );
    }
    fs::write(&cfg_path, &base_cfg)?;
    Ok(())
}

#[test]
fn red_team_r3_unstage_removed_head_directory_with_protected_file_blocked() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (_sid, scope_id, _hash) = fx.bind_repo(&mut c)?;

    let subdir = fx.repo.join("subdir");
    fs::create_dir_all(&subdir)?;
    fs::write(subdir.join(".env"), "SECRET_IN_HEAD=1\n")?;
    fs::write(subdir.join("ok.txt"), "normal\n")?;
    git_cmd(&fx.repo, &["add", "-f", "subdir/.env", "subdir/ok.txt"])?;
    git_cmd(&fx.repo, &["commit", "-q", "-m", "track subdir/.env"])?;

    // Remove entire subdir from disk & index; only HEAD still holds subdir^{tree}
    git_cmd(&fx.repo, &["rm", "-rf", "-q", "subdir"])?;
    assert!(!subdir.exists());
    assert!(git_cmd(&fx.repo, &["ls-files", "--", "subdir/.env"])?.is_empty());

    let err = command_err(
        &mut c,
        C::UnstageGitPaths {
            workspace_scope_id: scope_id,
            rel_paths: vec!["subdir".into()],
        },
    )?;
    assert_eq!(err.code, ErrorCode::Unauthorized);
    assert!(
        git_cmd(&fx.repo, &["ls-files", "--", "subdir/.env"])?.is_empty(),
        "subdir/.env must NOT be restored to the index by UnstageGitPaths([\"subdir\"])"
    );
    Ok(())
}

#[test]
fn inv_v414_sec5_stash_ops() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (_, scope, _) = fx.bind_repo(&mut c)?;
    let op = |stash_op| C::RunGitStashOp {
        workspace_scope_id: scope.clone(),
        stash_op,
    };
    let push = || {
        op(GitStashOp::Push {
            message: None,
            include_untracked: true,
        })
    };
    let file = fx.repo.join("sub/[1] 秋,雪.txt");
    fs::create_dir(fx.repo.join("sub"))?;
    fs::write(&file, "snow")?;
    command(&mut c, push())?;
    assert!(!fx.repo.join("sub").exists());
    assert_eq!(
        git_cmd(&fx.repo, &["show", "stash@{0}^3:sub/[1] 秋,雪.txt"])?.trim(),
        "snow"
    );
    assert_eq!(
        command_err(&mut c, push())?.code,
        ErrorCode::ValidationFailed
    );
    command(&mut c, op(GitStashOp::Pop { index: 0 }))?;
    assert_eq!(fs::read_to_string(file)?, "snow");
    Ok(())
}

#[test]
fn inv_v414_sec5_stash_ops_mixed_privacy_and_conflicts() -> Test {
    use std::os::unix::fs::{MetadataExt, symlink};
    let fx = Fixture::start()?;
    let r = &fx.repo;
    fs::write(r.join(".hexignore"), "excluded\n")?;
    let mut c = fx.client()?;
    let (_, scope, _) = fx.bind_repo(&mut c)?;
    let op = |stash_op| C::RunGitStashOp {
        workspace_scope_id: scope.clone(),
        stash_op,
    };
    let push = || {
        op(GitStashOp::Push {
            message: Some("mixed".into()),
            include_untracked: true,
        })
    };
    for name in [".env", "excluded", "hard"] {
        fs::write(r.join(name), "untouched")?;
    }
    fs::hard_link(r.join("hard"), r.join("other"))?;
    symlink("README.md", r.join("link"))?;
    let ids = || {
        [".env", ".hexignore", "excluded", "hard", "other", "link"]
            .map(|p| r.join(p).symlink_metadata().ok().map(|m| m.ino()))
    };
    let before = ids();
    git_cmd(r, &["mv", "orig_name.txt", "renamed.txt"])?;
    fs::write(r.join("README.md"), "new work")?;
    fs::write(r.join("-new"), "autumn")?;
    command(&mut c, push())?;
    assert_eq!(ids(), before);
    assert_eq!(
        git_cmd(r, &["ls-tree", "-r", "--name-only", "stash@{0}^3"])?,
        "-new"
    );
    assert_eq!(
        git_cmd(r, &["show", "stash@{0}^2:renamed.txt"])?,
        "rename me"
    );
    assert_eq!(git_cmd(r, &["show", "stash@{0}:README.md"])?, "new work");
    assert!(r.join("orig_name.txt").exists() && !r.join("renamed.txt").exists());
    assert_eq!(
        command_err(&mut c, op(GitStashOp::Apply { index: 9 }))?.code,
        ErrorCode::NotFound
    );
    fs::write(r.join("-new"), "newer")?;
    let err = command_err(&mut c, op(GitStashOp::Pop { index: 0 }))?;
    assert_eq!(err.code, ErrorCode::Conflict);
    assert!(err.message.contains("Untracked"), "{err:?}");
    assert_eq!(fs::read_to_string(r.join("-new"))?, "newer");
    assert_eq!(ids(), before);
    Ok(())
}

#[test]
fn inv_v414_sec5_stash_ops_partial_and_switch() -> Test {
    let fx = Fixture::start()?;
    let r = &fx.repo;
    git_cmd(r, &["switch", "-c", "other"])?;
    fs::write(r.join("collision"), "target")?;
    git_cmd(r, &["add", "collision"])?;
    git_cmd(r, &["commit", "-m", "other"])?;
    git_cmd(r, &["switch", "main"])?;
    let mut c = fx.client()?;
    let (sid, scope, _) = fx.bind_repo(&mut c)?;
    fs::write(r.join("collision"), "local")?;
    command(
        &mut c,
        C::SwitchGitBranch {
            session_id: sid,
            workspace_scope_id: scope.clone(),
            branch_name: "other".into(),
            stash_dirty: true,
        },
    )?;
    assert_eq!(fs::read_to_string(r.join("collision"))?, "target");
    assert_eq!(git_cmd(r, &["show", "stash@{0}^3:collision"])?, "local");
    let dir = r.join("readonly");
    fs::create_dir(&dir)?;
    fs::write(dir.join("item"), "item")?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500))?;
    let result = command_err(
        &mut c,
        C::RunGitStashOp {
            workspace_scope_id: scope,
            stash_op: GitStashOp::Push {
                message: None,
                include_untracked: true,
            },
        },
    );
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let err = result?;
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(
        err.details.as_deref(),
        Some("stash_ref=stash@{0};untracked_remaining=1")
    );
    assert_eq!(git_cmd(r, &["show", "stash@{0}^3:readonly/item"])?, "item");
    assert_eq!(fs::read_to_string(dir.join("item"))?, "item");
    Ok(())
}

#[test]
fn inv_v414_sec5_stash_ops_unborn_and_linked_worktree() -> Test {
    use hex_daemon::scm::branch_ops::run_stash_op;
    let root = tempfile::tempdir_in("/private/tmp")?;
    let primary = private_dir(root.path(), "main")?;
    let linked = root.path().join("linked");
    let push = GitStashOp::Push {
        message: None,
        include_untracked: true,
    };
    let shield = hex_core::PrivacyShield::absent();
    git_cmd(&primary, &["init", "-q", "-b", "main"])?;
    assert!(matches!(
        run_stash_op(&primary, &push, &shield),
        Err(hex_daemon::Error::Invalid)
    ));
    git_cmd(&primary, &["commit", "--allow-empty", "-m", "base"])?;
    git_cmd(
        &primary,
        &[
            "worktree",
            "add",
            "-b",
            "linked",
            linked.to_str().ok_or("path")?,
        ],
    )?;
    fs::write(primary.join("note"), "primary")?;
    fs::write(linked.join("note"), "linked")?;
    run_stash_op(&linked, &push, &shield)?;
    assert_eq!(git_cmd(&linked, &["show", "stash@{0}^3:note"])?, "linked");
    assert!(!linked.join("note").exists());
    assert_eq!(fs::read_to_string(primary.join("note"))?, "primary");
    Ok(())
}

#[test]
fn inv_v415_sec5_01_to_06_stash_dirty_only() -> Test {
    use std::os::unix::fs::{MetadataExt, symlink};
    let fx = Fixture::start()?;
    let r = &fx.repo;
    fs::write(r.join(".hexignore"), "排除.txt\n")?;
    fs::write(r.join(".env.example"), "sample")?;
    symlink("README.md", r.join("link"))?;
    git_cmd(r, &["add", "-f", ".hexignore", ".env.example", "link"])?;
    git_cmd(r, &["commit", "-m", "protected baseline"])?;
    git_cmd(r, &["branch", "next"])?;
    let mut c = fx.client()?;
    let (session_id, scope, _) = fx.bind_repo(&mut c)?;
    let push = || C::RunGitStashOp {
        workspace_scope_id: scope.clone(),
        stash_op: GitStashOp::Push {
            message: None,
            include_untracked: true,
        },
    };
    for name in [".env", "排除.txt", "leaf", "rose", "sky"] {
        fs::write(r.join(name), name)?;
    }
    let snapshot = || {
        [".env", "排除.txt", ".hexignore", ".env.example", "link"].map(|name| {
            let path = r.join(name);
            (
                path.symlink_metadata().map(|m| (m.dev(), m.ino())).ok(),
                fs::read_link(&path)
                    .map(|p| p.into_os_string().into_encoded_bytes())
                    .or_else(|_| fs::read(path))
                    .ok(),
            )
        })
    };
    let before = snapshot();
    command(&mut c, push())?;
    assert_eq!(
        git_cmd(r, &["ls-tree", "--name-only", "stash@{0}^3"])?,
        "leaf\nrose\nsky"
    );
    assert_eq!(
        command_err(&mut c, push())?.code,
        ErrorCode::ValidationFailed
    );
    fs::write(r.join("README.md"), "staged")?;
    git_cmd(r, &["add", "README.md"])?;
    fs::write(r.join("README.md"), "working")?;
    fs::remove_file(r.join("orig_name.txt"))?;
    command(
        &mut c,
        C::SwitchGitBranch {
            session_id,
            workspace_scope_id: scope.clone(),
            branch_name: "next".into(),
            stash_dirty: true,
        },
    )?;
    assert_eq!(git_cmd(r, &["show", "stash@{0}:README.md"])?, "working");
    assert_eq!(git_cmd(r, &["show", "stash@{0}^2:README.md"])?, "staged");
    assert!(git_cmd(r, &["ls-tree", "stash@{0}", "orig_name.txt"])?.is_empty());
    assert_eq!(snapshot(), before);
    fs::write(r.join(".hexignore"), "extra\n")?;
    assert_eq!(
        command_err(&mut c, push())?.code,
        ErrorCode::SecretRedactionBlocked
    );
    Ok(())
}

#[test]
fn fix15_stash_encoding() -> Test {
    use std::os::unix::fs::MetadataExt;
    let fx = Fixture::start()?;
    let r = &fx.repo;
    let path = r.join("wide.txt");
    let protected = r.join(".env.example");
    fs::write(&protected, "example")?;
    let inode = protected.metadata()?.ino();
    fs::write(
        r.join(".gitattributes"),
        "wide.txt working-tree-encoding=UTF-16LE\nlossy text eol=lf\n",
    )?;
    fs::write(&path, b"A\0")?;
    git_cmd(
        r,
        &["add", "-f", ".gitattributes", "wide.txt", ".env.example"],
    )?;
    git_cmd(r, &["commit", "-m", "encoded"])?;
    git_cmd(r, &["branch", "encoded"])?;
    let mut c = fx.client()?;
    let (session_id, scope, _) = fx.bind_repo(&mut c)?;
    let op = |stash_op| C::RunGitStashOp {
        workspace_scope_id: scope.clone(),
        stash_op,
    };
    for case in ["modified", "staged", "mixed", "switch"] {
        if case != "modified" {
            fs::write(&path, b"B\0")?;
            git_cmd(r, &["add", "wide.txt"])?;
        }
        if case != "staged" {
            fs::write(&path, b"C\0")?;
        }
        let original = fs::read(&path)?;
        if case == "switch" {
            command(
                &mut c,
                C::SwitchGitBranch {
                    session_id: session_id.clone(),
                    workspace_scope_id: scope.clone(),
                    branch_name: "encoded".into(),
                    stash_dirty: true,
                },
            )?;
        } else {
            command(
                &mut c,
                op(GitStashOp::Push {
                    message: None,
                    include_untracked: true,
                }),
            )?;
        }
        assert_eq!(fs::read(&path)?, b"A\0");
        assert_eq!(
            git_cmd(r, &["show", "stash@{0}:wide.txt"])?,
            if case == "staged" { "B" } else { "C" }
        );
        assert_eq!(
            git_cmd(r, &["show", "stash@{0}^2:wide.txt"])?,
            if case == "modified" { "A" } else { "B" }
        );
        for action in [GitStashOp::Apply { index: 0 }, GitStashOp::Pop { index: 0 }] {
            command(&mut c, op(action))?;
            assert_eq!(fs::read(&path)?, original);
            assert_eq!(protected.metadata()?.ino(), inode);
            assert_eq!(fs::read(&protected)?, b"example");
            git_cmd(
                r,
                &[
                    "restore",
                    "--source=HEAD",
                    "--staged",
                    "--worktree",
                    "--",
                    "wide.txt",
                ],
            )?;
        }
    }
    let lossy = r.join("lossy");
    fs::write(&lossy, b"base\n")?;
    git_cmd(r, &["add", "lossy"])?;
    git_cmd(r, &["commit", "-m", "base"])?;
    fs::write(&lossy, b"modified\r\n")?;
    fs::write(&path, b"D\0")?;
    let before = lossy.metadata()?.ino();
    command_err(
        &mut c,
        op(GitStashOp::Push {
            message: None,
            include_untracked: true,
        }),
    )?;
    assert_eq!(lossy.metadata()?.ino(), before);
    assert_eq!(fs::read(lossy)?, b"modified\r\n");
    assert_eq!(fs::read(path)?, b"D\0");
    assert!(git_cmd(r, &["stash", "list"])?.is_empty());
    Ok(())
}

// INV-V417-SEC2-01/02. Both commands must stop before creating or restoring a stash.
#[test]
fn inv_v417_sec2_dirty_protected_wire() -> Test {
    use std::os::unix::fs::{MetadataExt, symlink};
    let fx = Fixture::start()?;
    let r = &fx.repo;
    let names = [
        ".hexignore",
        ".env.private",
        ".gitattributes",
        "private-link",
    ];
    for name in &names[..3] {
        fs::write(r.join(name), "# baseline\n")?;
    }
    symlink("README.md", r.join(names[3]))?;
    git_cmd(
        r,
        &["add", "-f", "--", names[0], names[1], names[2], names[3]],
    )?;
    git_cmd(r, &["commit", "-m", "protected baseline"])?;
    git_cmd(r, &["branch", "next"])?;
    let mut c = fx.client()?;
    let (session_id, scope, _) = fx.bind_repo(&mut c)?;
    let branch = git_cmd(r, &["branch", "--show-current"])?;
    fs::write(r.join("README.md"), "keep working copy")?;
    for name in names {
        let path = r.join(name);
        if name == "private-link" {
            fs::remove_file(&path)?;
            symlink("orig_name.txt", &path)?;
        } else {
            fs::write(&path, "# modified\n")?;
        }
        let before = path.symlink_metadata()?;
        let diff = git_cmd(r, &["diff", "HEAD"])?;
        for op in [
            C::RunGitStashOp {
                workspace_scope_id: scope.clone(),
                stash_op: GitStashOp::Push {
                    message: None,
                    include_untracked: true,
                },
            },
            C::SwitchGitBranch {
                session_id: session_id.clone(),
                workspace_scope_id: scope.clone(),
                branch_name: "next".into(),
                stash_dirty: true,
            },
        ] {
            let e = command_err(&mut c, op)?;
            assert_eq!(e.code, ErrorCode::SecretRedactionBlocked);
            assert_eq!(e.details.as_deref(), Some("stash_dirty_protected_file"));
            assert_eq!(
                e.message,
                "A tracked change is protected or has an unsafe file type. Nothing was stashed."
            );
            assert_eq!(git_cmd(r, &["stash", "list"])?, "");
            assert_eq!(git_cmd(r, &["branch", "--show-current"])?, branch);
            assert_eq!(git_cmd(r, &["diff", "HEAD"])?, diff);
            assert_eq!(path.symlink_metadata()?.ino(), before.ino());
        }
        git_cmd(r, &["restore", "--", name])?;
    }
    Ok(())
}
