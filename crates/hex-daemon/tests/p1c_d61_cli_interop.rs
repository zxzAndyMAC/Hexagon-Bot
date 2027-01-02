//! P1-6B / D61 (`INV-P1BC-13`) daemon integration tests:
//! - Tier 0 declarative CLI Manifest CRUD & `validate_cli_manifest` redlines
//! - 5-state single-writer lease lifecycle & `Conflict` enforcement (no dual-write!)
//! - All 3 `waitpid`-confirmed exit reconciliation paths:
//!   - Path 1: 0 new turns -> `probe::invalidate_cache()` + one receipt for a non-empty tail
//!   - Path 2a: Built-in native CLI (`claude`) new JSONL turn via `hex-telemetry/local` cursor ->
//!     immutable `canonical_events` (`cli_interop_delta`) + `wire_timeline` card + `synced_through_seq`
//!   - Path 2b: Tier 0 CLI with `> 4 KiB` ANSI + secret canary PTY output + `git diff --stat` ->
//!     bounded redacted summary + 0 secret leaks + `synced_through_seq`
//!   - Path 3: Claude workspace rules drift (`CLAUDE.md`) -> `claude_context_epoch_recommended = true`

use hex_daemon::{
    auth::AppKey,
    platform::probe,
    transport::{Client, HostServices, Request, serve_host},
};
use hex_protocol::{
    BotId, CliAdapterManifest, CliInteropLeaseState, ClientFrame, CommandRequest as C,
    CommandResponse as A, ErrorCode, FallbackSlot, FallbackSlotHealth, GuideAction,
    InstallationState, QueryRequest as Q, QueryResponse as R, SafeU64, ServerFrame, SessionId,
    SessionTarget, Sha256Hex, TimelineEntryKind, ToolPermissionProfile,
};
use rusqlite::Connection;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [73; 32];

fn private_dir(parent: &Path, name: &str) -> Test<PathBuf> {
    let p = parent.join(name);
    fs::create_dir_all(&p)?;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700))?;
    Ok(p)
}

fn write_exec(path: &Path, body: &str) -> Test<Sha256Hex> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(Sha256Hex::new(hex_core::sha256(body.as_bytes()).to_hex()))
}

fn run_git(cwd: &Path, args: &[&str]) -> Test {
    let st = Command::new("/usr/bin/git")
        .env_clear()
        .envs([
            ("PATH", "/usr/bin:/bin"),
            ("GIT_AUTHOR_NAME", "Hex Test"),
            ("GIT_AUTHOR_EMAIL", "test@hexagon.local"),
            ("GIT_COMMITTER_NAME", "Hex Test"),
            ("GIT_COMMITTER_EMAIL", "test@hexagon.local"),
        ])
        .current_dir(cwd)
        .args(args)
        .status()?;
    if !st.success() {
        return Err(format!("git {args:?} failed").into());
    }
    Ok(())
}

struct Daemon {
    sock: PathBuf,
    home: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl Daemon {
    fn start(home: &Path) -> Test<Self> {
        let run = home.join(".hexagon/v2/run");
        let sock = run.join("daemon.sock");
        let services = HostServices::default().with_home_dir(home.to_owned());
        let handle = thread::spawn(move || serve_host(&run, KEY, services));
        Ok(Self {
            sock,
            home: home.to_owned(),
            handle: Some(handle),
        })
    }

    fn client(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match Client::connect(&self.sock, &AppKey::new(KEY)) {
                Ok(c) => return Ok(c),
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn command_raw(&self, command: C) -> Test<ServerFrame> {
        let mut c = self.client()?;
        Ok(c.ping(ClientFrame::Command {
            request_id: Uuid::now_v7().to_string().into(),
            command,
        })?)
    }

    fn command(&self, command: C) -> Test<A> {
        match self.command_raw(command)? {
            ServerFrame::CommandAck { result, .. } => Ok(result),
            other => Err(format!("command failed: {other:?}").into()),
        }
    }

    fn query(&self, query: Q) -> Test<R> {
        let mut c = self.client()?;
        match c.ping(ClientFrame::Query {
            request_id: Uuid::now_v7().to_string().into(),
            query,
        })? {
            ServerFrame::QueryResult { result, .. } => Ok(result),
            other => Err(format!("query failed: {other:?}").into()),
        }
    }

    // ReconcileCliPtyExit(Some(0)) represents a natural exit, not a request
    // to terminate a newly launched process before its transcript is durable.
    fn wait_clean_exit(&self, id: Option<&hex_protocol::PtySessionId>) -> Test {
        use hex_protocol::{ProcessCleanupStatus, PtyStreamEvent, StreamPayload, StreamTopic};
        let id = id.ok_or("PTY owner has no terminal")?;
        let mut cursor = None;
        let until = Instant::now() + Duration::from_secs(15);
        while Instant::now() < until {
            let frame = self.client()?.ping(ClientFrame::Subscribe {
                subscription_id: Uuid::now_v7().to_string().into(),
                topic: StreamTopic::PtyOutput {
                    pty_session_id: id.clone(),
                },
                since_seq: cursor,
            })?;
            let ServerFrame::StreamEvent {
                seq,
                payload: StreamPayload::PtyOutput { event },
                ..
            } = frame
            else {
                return Err("expected PTY stream event".into());
            };
            if let PtyStreamEvent::Exited {
                pty_session_id,
                exit_code,
                cleanup,
                ..
            } = event
            {
                assert_eq!(&pty_session_id, id);
                assert_eq!(exit_code, Some(0));
                assert_eq!(cleanup, ProcessCleanupStatus::Confirmed);
                return Ok(());
            }
            cursor = Some(seq);
        }
        Err("PTY did not exit".into())
    }

    fn db_path(&self) -> PathBuf {
        self.home.join(".hexagon/v2/db/main.sqlite")
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Ok(mut c) = self.client() {
            let _ = c.request(&Request::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn make_home(tmp: &TempDir) -> Test<PathBuf> {
    let root = tmp.path().canonicalize()?;
    let home = private_dir(&root, "home")?;
    private_dir(&home, ".local")?;
    private_dir(&home, ".local/bin")?;
    private_dir(&home, ".hexagon")?;
    private_dir(&home, ".hexagon/v2")?;
    private_dir(&home, ".hexagon/v2/run")?;
    Ok(home)
}

fn sample_manifest(id: &str, bin: &Path, sha: Sha256Hex) -> CliAdapterManifest {
    CliAdapterManifest {
        manifest_id: id.into(),
        display_name: "Tier 0 Test CLI".into(),
        bin_path: bin.to_string_lossy().into_owned(),
        bin_sha256: Some(sha),
        new_args: vec!["--plain".into()],
        resume_args: vec!["--resume".into(), "{session_id}".into()],
        session_id_regex: Some("^[A-Za-z0-9_-]+$".into()),
        transcript_glob: Some("transcripts/*.jsonl".into()),
        env_allowlist: vec!["LANG".into()],
        supports_slash_escape: true,
        enabled: true,
        updated_at_ms: SafeU64::ZERO,
    }
}

#[test]
fn d61_tier0_manifest_crud_and_validation_redlines() -> Test {
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let home = make_home(&tmp)?;
    let daemon = Daemon::start(&home)?;

    let bin = home.join(".local/bin/custom-cli");
    let sha = write_exec(&bin, "#!/bin/sh\necho ok\n")?;
    let valid = sample_manifest("tier0-demo", &bin, sha.clone());

    // 1. Valid manifest saves and lists cleanly.
    let A::CliAdapterManifestSaved { manifest } = daemon.command(C::UpsertCliAdapterManifest {
        manifest: valid.clone(),
        host_approval_receipt_id: None,
    })?
    else {
        return Err("expected CliAdapterManifestSaved".into());
    };
    assert_eq!(manifest.manifest_id, "tier0-demo");
    let R::CliAdapterManifestList { manifests } = daemon.query(Q::ListCliAdapterManifests)? else {
        return Err("expected CliAdapterManifestList".into());
    };
    assert_eq!(manifests.len(), 1);

    // 2. Reject relative path, SHA-256 mismatch, shell metacharacters / --cwd, and secret env vars.
    let mut bad_rel = valid.clone();
    bad_rel.bin_path = "relative/bin".into();
    assert!(matches!(
        daemon.command_raw(C::UpsertCliAdapterManifest {
            manifest: bad_rel,
            host_approval_receipt_id: None,
        })?,
        ServerFrame::Error { ref error, .. } if error.code == ErrorCode::ValidationFailed
    ));

    let mut bad_sha = valid.clone();
    bad_sha.bin_sha256 = Some(Sha256Hex::new("0".repeat(64)));
    assert!(matches!(
        daemon.command_raw(C::UpsertCliAdapterManifest {
            manifest: bad_sha,
            host_approval_receipt_id: None,
        })?,
        ServerFrame::Error { ref error, .. } if error.code == ErrorCode::ValidationFailed
    ));

    let mut bad_arg = valid.clone();
    bad_arg.new_args = vec!["--cwd=/tmp".into()];
    assert!(matches!(
        daemon.command_raw(C::UpsertCliAdapterManifest {
            manifest: bad_arg,
            host_approval_receipt_id: None,
        })?,
        ServerFrame::Error { ref error, .. } if error.code == ErrorCode::ValidationFailed
    ));

    let mut bad_meta = valid.clone();
    bad_meta.new_args = vec!["$(whoami)".into()];
    assert!(matches!(
        daemon.command_raw(C::UpsertCliAdapterManifest {
            manifest: bad_meta,
            host_approval_receipt_id: None,
        })?,
        ServerFrame::Error { ref error, .. } if error.code == ErrorCode::ValidationFailed
    ));

    let mut bad_env = valid.clone();
    bad_env.env_allowlist = vec!["OPENAI_API_KEY".into()];
    assert!(matches!(
        daemon.command_raw(C::UpsertCliAdapterManifest {
            manifest: bad_env,
            host_approval_receipt_id: None,
        })?,
        ServerFrame::Error { ref error, .. } if error.code == ErrorCode::ValidationFailed
    ));

    // 3. Delete manifest cleanly.
    let A::CliAdapterManifestDeleted { manifest_id } =
        daemon.command(C::DeleteCliAdapterManifest {
            manifest_id: "tier0-demo".into(),
        })?
    else {
        return Err("expected CliAdapterManifestDeleted".into());
    };
    assert_eq!(manifest_id, "tier0-demo");
    let R::CliAdapterManifestList { manifests } = daemon.query(Q::ListCliAdapterManifests)? else {
        return Err("expected empty CliAdapterManifestList".into());
    };
    assert!(manifests.is_empty());
    Ok(())
}

#[test]
fn d61_single_writer_lease_conflict_and_three_exit_reconciliation_paths() -> Test {
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let home = make_home(&tmp)?;
    let repo = private_dir(&tmp.path().canonicalize()?, "repo")?;
    run_git(&repo, &["init", "-q"])?;
    fs::write(repo.join("tracked.txt"), "v1\n")?;
    fs::write(repo.join("CLAUDE.md"), "# Rules v1\n")?;
    run_git(&repo, &["add", "tracked.txt", "CLAUDE.md"])?;
    run_git(&repo, &["commit", "-q", "-m", "init"])?;

    // Mode file controls what fake `claude` does on each escape-hatch launch.
    let claude_mode = home.join("claude-mode");
    fs::write(&claude_mode, "login_only")?;
    let claude_bin = home.join(".local/bin/claude");
    write_exec(
        &claude_bin,
        &format!(
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "2.1.0"; exit 0; fi
if [ "$1" = "auth" ] && [ "$2" = "status" ]; then echo '{{"loggedIn":true}}'; exit 0; fi
if [ -n "${{OPENAI_API_KEY:-}}" ] || [ -n "${{ANTHROPIC_API_KEY:-}}" ]; then exit 99; fi
MODE=$(cat "{}")
if [ "$MODE" = "login_only" ]; then
  mkdir -p "$HOME/.claude"
  echo '{{}}' > "$HOME/.claude/settings.json"
  echo "Logged in cleanly"
  exit 0
fi
if [ "$MODE" = "new_turn" ]; then
  mkdir -p "$HOME/.claude/projects/demo"
  printf '%s\n' '{{"type":"assistant","requestId":"cli-turn-1","message":{{"usage":{{"input_tokens":120,"output_tokens":45,"cache_read_input_tokens":10,"cache_creation_input_tokens":0}}}}}}' >> "$HOME/.claude/projects/demo/session.jsonl"
  echo "Completed turn in native Claude CLI"
  exit 0
fi
if [ "$MODE" = "rules_drift" ]; then
  printf '# Rules v2\nStrict new rule\n' > CLAUDE.md
  echo "Updated CLAUDE.md"
  exit 0
fi
exit 0
"#,
            claude_mode.display()
        ),
    )?;

    let daemon = Daemon::start(&home)?;

    // Bind git workspace + create bot backed by `claude`.
    let A::WorkspaceBound { scope } = daemon.command(C::BindWorkspacePath {
        raw_path: repo.to_string_lossy().into_owned(),
    })?
    else {
        return Err("expected WorkspaceBound".into());
    };
    let A::BackendsProbed { backends, .. } = daemon.command(C::ProbeAllBackends {
        include_login_shell_path: false,
    })?
    else {
        return Err("expected BackendsProbed".into());
    };
    let claude_backend = backends
        .iter()
        .find(|b| b.display_name == "claude")
        .ok_or("missing claude backend")?;
    if matches!(
        claude_backend.orthogonal.installation,
        InstallationState::Ambiguous { .. }
    ) {
        let _ = daemon.command(C::GuideBackend {
            backend_id: claude_backend.backend_id.clone(),
            action: GuideAction::PinBinaryPath {
                binary_path: claude_bin.to_string_lossy().into_owned(),
            },
        })?;
    }

    let A::FallbackChainSaved { chain } = daemon.command(C::UpsertFallbackChain {
        chain_id: None,
        name: "Claude D61 Chain".into(),
        shared: false,
        slots: vec![FallbackSlot {
            backend_id: claude_backend.backend_id.clone(),
            model_id: "claude-sonnet-4-6".into(),
            effort: None,
            permission_profile: None,
            health: FallbackSlotHealth::Ready,
        }],
    })?
    else {
        return Err("expected FallbackChainSaved".into());
    };

    let A::BotSaved { bot } = daemon.command(C::UpsertBot {
        bot_id: None,
        display_name: "Claude Engineer".into(),
        color_token: "indigo".into(),
        soul_markdown: "Test D61 bot".into(),
        fallback_chain_id: chain.chain_id.clone(),
        tool_permissions: ToolPermissionProfile::StandardWorkspace,
        default_workspace_id: scope.scope_id().cloned(),
        capability_overrides: None,
        look_around: None,
    })?
    else {
        return Err("expected BotSaved".into());
    };
    let bot_id: BotId = bot.bot_id;

    let A::SessionCreated { session } = daemon.command(C::CreateSession {
        target: SessionTarget::DirectBot {
            bot_id: bot_id.clone(),
        },
        workspace: scope,
        title: Some("D61 Session".into()),
        is_instant: false,
    })?
    else {
        return Err("expected SessionCreated".into());
    };
    let sid: SessionId = session.session_id;

    // Register a sleeping Tier 0 CLI to test single-writer Conflict lock.
    let sleeper_bin = home.join(".local/bin/tier0-sleep");
    let sleeper_sha = write_exec(&sleeper_bin, "#!/bin/sh\nsleep 30\n")?;
    let _ = daemon.command(C::UpsertCliAdapterManifest {
        manifest: sample_manifest("tier0-sleep", &sleeper_bin, sleeper_sha),
        host_approval_receipt_id: None,
    })?;

    let A::CliPtySwitched { lease: lock_lease } = daemon.command(C::SwitchToCliPty {
        session_id: sid.clone(),
        bot_id: bot_id.clone(),
        manifest_id: Some("tier0-sleep".into()),
        cols: Some(100),
        rows: Some(30),
    })?
    else {
        return Err("expected CliPtySwitched".into());
    };
    assert_eq!(lock_lease.state, CliInteropLeaseState::CliPtyOwner);

    // Concurrent SwitchToCliPty MUST fail closed with Conflict.
    assert!(matches!(
        daemon.command_raw(C::SwitchToCliPty {
            session_id: sid.clone(),
            bot_id: bot_id.clone(),
            manifest_id: Some("tier0-sleep".into()),
            cols: None,
            rows: None,
        })?,
        ServerFrame::Error { ref error, .. } if error.code == ErrorCode::Conflict
    ));

    // New structured SendMessage turn while CliPtyOwner MUST fail closed with Conflict!
    assert!(matches!(
        daemon.command_raw(C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "blocked during cli owner".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        })?,
        ServerFrame::Error { ref error, .. } if error.code == ErrorCode::Conflict
    ));

    // Reconcile sleeping CLI -> cleanly reaps PGID and releases lock.
    let A::CliPtyExitReconciled {
        lease: freed_lease,
        summary: unchanged,
    } = daemon.command(C::ReconcileCliPtyExit {
        session_id: sid.clone(),
        lease_id: lock_lease.lease_id,
        exit_code: None,
    })?
    else {
        return Err("expected CliPtyExitReconciled".into());
    };
    assert_eq!(freed_lease.state, CliInteropLeaseState::StructuredActive);

    assert!(!unchanged.auth_changed && !unchanged.auth_or_config_only);

    // A real settings change without a new turn invalidates the probe.
    let before_epoch = probe::cache_epoch();
    let A::CliPtySwitched { lease: l1 } = daemon.command(C::SwitchToCliPty {
        session_id: sid.clone(),
        bot_id: bot_id.clone(),
        manifest_id: None,
        cols: None,
        rows: None,
    })?
    else {
        return Err("expected CliPtySwitched (path 1)".into());
    };
    daemon.wait_clean_exit(l1.pty_session_id.as_ref())?;
    let A::CliPtyExitReconciled {
        lease: l1_done,
        summary: s1,
    } = daemon.command(C::ReconcileCliPtyExit {
        session_id: sid.clone(),
        lease_id: l1.lease_id,
        exit_code: Some(0),
    })?
    else {
        return Err("expected CliPtyExitReconciled (path 1)".into());
    };
    assert_eq!(l1_done.state, CliInteropLeaseState::StructuredActive);
    assert!(s1.auth_or_config_only && s1.auth_changed);
    assert_eq!(s1.new_turns_detected, 0);
    assert!(!s1.claude_context_epoch_recommended);
    assert!(probe::cache_epoch() > before_epoch);

    let R::SessionLoaded { snapshot: snap1 } = daemon.query(Q::LoadSession {
        session_id: sid.clone(),
        since_seq: None,
        limit: Some(50),
    })?
    else {
        return Err("expected SessionLoaded (path 1)".into());
    };
    let deltas = |entries: &[hex_protocol::TimelineEntry]| {
        entries
            .iter()
            .filter_map(|e| match &e.kind {
                TimelineEntryKind::CliInteropDelta { lease_id, .. } => Some(lease_id.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        deltas(&snap1.entries),
        [freed_lease.lease_id.clone(), l1_done.lease_id.clone()]
    );

    // === Path 2a: Built-in native CLI new turn via hex-telemetry/local cursor ===
    fs::write(&claude_mode, "new_turn")?;
    let A::CliPtySwitched { lease: l2a } = daemon.command(C::SwitchToCliPty {
        session_id: sid.clone(),
        bot_id: bot_id.clone(),
        manifest_id: None,
        cols: None,
        rows: None,
    })?
    else {
        return Err("expected CliPtySwitched (path 2a)".into());
    };
    daemon.wait_clean_exit(l2a.pty_session_id.as_ref())?;
    let A::CliPtyExitReconciled { summary: s2a, .. } = daemon.command(C::ReconcileCliPtyExit {
        session_id: sid.clone(),
        lease_id: l2a.lease_id,
        exit_code: Some(0),
    })?
    else {
        return Err("expected CliPtyExitReconciled (path 2a)".into());
    };
    assert!(!s2a.auth_or_config_only);
    assert!(s2a.new_turns_detected >= 1);
    assert!(s2a.synced_through_seq.is_some());
    assert!(s2a.timeline_entry_seq.is_some());

    let R::SessionLoaded { snapshot: snap2a } = daemon.query(Q::LoadSession {
        session_id: sid.clone(),
        since_seq: None,
        limit: Some(50),
    })?
    else {
        return Err("expected SessionLoaded (path 2a)".into());
    };
    assert!(
        snap2a
            .entries
            .iter()
            .any(|e| matches!(e.kind, TimelineEntryKind::CliInteropDelta { .. }))
    );

    // Verify immutable canonical_events row + backend_bindings.synced_through_seq in SQLite.
    let db =
        Connection::open_with_flags(daemon.db_path(), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let ev_count: i64 = db.query_row(
        "SELECT count(*) FROM canonical_events WHERE kind='cli_interop_delta'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(ev_count, 3);
    assert_eq!(
        deltas(&snap2a.entries),
        [freed_lease.lease_id, l1_done.lease_id, s2a.lease_id]
    );
    let synced_seq: i64 = db.query_row(
        "SELECT max(synced_through_seq) FROM backend_bindings",
        [],
        |r| r.get(0),
    )?;
    assert!(synced_seq >= 1);

    // === Path 2b: Tier 0 CLI > 4 KiB noisy ANSI + secret canary + git diff --stat ===
    let secret = "sk-proj-TestCanarySecretValue1234567890abcdef";
    let tier0_bin = home.join(".local/bin/tier0-worker");
    let tier0_sha = write_exec(
        &tier0_bin,
        &format!(
            "#!/bin/sh\ni=0\nwhile [ \"$i\" -lt 80 ]; do printf '\\033[32mline-%03d-padding-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\\033[0m\\n' \"$i\"; i=$((i+1)); done\nprintf 'token=%s\\n' '{secret}'\nprintf 'v2\\n' >> tracked.txt\nprintf 'Refactored tracked.txt successfully\\n'\n"
        ),
    )?;
    let _ = daemon.command(C::UpsertCliAdapterManifest {
        manifest: sample_manifest("tier0-worker", &tier0_bin, tier0_sha),
        host_approval_receipt_id: None,
    })?;
    let A::CliPtySwitched { lease: l2b } = daemon.command(C::SwitchToCliPty {
        session_id: sid.clone(),
        bot_id: bot_id.clone(),
        manifest_id: Some("tier0-worker".into()),
        cols: None,
        rows: None,
    })?
    else {
        return Err("expected CliPtySwitched (path 2b)".into());
    };
    daemon.wait_clean_exit(l2b.pty_session_id.as_ref())?;
    let A::CliPtyExitReconciled { summary: s2b, .. } = daemon.command(C::ReconcileCliPtyExit {
        session_id: sid.clone(),
        lease_id: l2b.lease_id,
        exit_code: Some(0),
    })?
    else {
        return Err("expected CliPtyExitReconciled (path 2b)".into());
    };
    assert!(!s2b.auth_or_config_only);
    assert_eq!(s2b.new_turns_detected, 1);
    assert!(s2b.edits.iter().any(|e| e.contains("tracked.txt")));
    let serialized = serde_json::to_string(&s2b)?;
    assert!(
        !serialized.contains(secret),
        "raw secret leaked into reconcile summary: {serialized}"
    );
    let ev_bodies: Vec<String> = {
        let mut st =
            db.prepare("SELECT body FROM canonical_events WHERE kind='cli_interop_delta'")?;
        st.query_map([], |r| r.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    assert_eq!(ev_bodies.len(), 4);
    assert!(ev_bodies.iter().all(|b| !b.contains(secret)));

    // === Path 3: Claude Code rules drift (`CLAUDE.md`) -> explicit ContextEpoch suggestion ===
    fs::write(&claude_mode, "rules_drift")?;
    let A::CliPtySwitched { lease: l3 } = daemon.command(C::SwitchToCliPty {
        session_id: sid.clone(),
        bot_id: bot_id.clone(),
        manifest_id: None,
        cols: None,
        rows: None,
    })?
    else {
        return Err("expected CliPtySwitched (path 3)".into());
    };
    daemon.wait_clean_exit(l3.pty_session_id.as_ref())?;
    let A::CliPtyExitReconciled { summary: s3, .. } = daemon.command(C::ReconcileCliPtyExit {
        session_id: sid.clone(),
        lease_id: l3.lease_id,
        exit_code: Some(0),
    })?
    else {
        return Err("expected CliPtyExitReconciled (path 3)".into());
    };
    assert!(
        s3.claude_context_epoch_recommended,
        "modifying CLAUDE.md during Claude CLI escape hatch must recommend a new ContextEpoch"
    );

    let R::CliInteropLeaseDetail { lease: final_l, .. } = daemon.query(Q::GetCliInteropLease {
        session_id: sid.clone(),
    })?
    else {
        return Err("expected CliInteropLeaseDetail".into());
    };
    let final_l = final_l.ok_or("missing persisted lease")?;
    assert_eq!(final_l.state, CliInteropLeaseState::StructuredActive);
    assert!(final_l.reconciled_at_ms.is_some());

    // INV-V412-SEC8-08: Orphan cli_pty_owner lease after daemon restart (where in-memory
    // Pool::jobs is empty) must gracefully converge to StructuredActive instead of deadlocking
    // with NotFound.
    let A::CliPtySwitched { lease: orphan } = daemon.command(C::SwitchToCliPty {
        session_id: sid.clone(),
        bot_id: bot_id.clone(),
        manifest_id: Some("tier0-sleep".into()),
        cols: None,
        rows: None,
    })?
    else {
        return Err("expected CliPtySwitched (orphan)".into());
    };
    // Restart daemon while lease is still in cli_pty_owner state so in-memory PTY pool is empty.
    drop(daemon);
    let daemon = Daemon::start(&home)?;
    let A::CliPtyExitReconciled {
        lease: recovered, ..
    } = daemon.command(C::ReconcileCliPtyExit {
        session_id: sid.clone(),
        lease_id: orphan.lease_id,
        exit_code: None,
    })?
    else {
        return Err("expected orphan CliPtyExitReconciled".into());
    };
    assert_eq!(recovered.state, CliInteropLeaseState::StructuredActive);
    Ok(())
}

#[test]
fn inv_v413_sec8_cli_lease_fail_closed_without_proven_exit() -> Test {
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let home = make_home(&tmp)?;
    let repo = private_dir(&tmp.path().canonicalize()?, "repo")?;
    run_git(&repo, &["init", "-q"])?;
    fs::write(repo.join("tracked.txt"), "v1\n")?;
    run_git(&repo, &["add", "tracked.txt"])?;
    run_git(&repo, &["commit", "-q", "-m", "init"])?;

    let sleeper_bin = home.join(".local/bin/tier0-sleep-fc");
    let sleeper_sha = write_exec(&sleeper_bin, "#!/bin/sh\nsleep 30\n")?;

    // 1. Setup workspace, bot, session, and Tier 0 manifest on normal daemon.
    let daemon = Daemon::start(&home)?;
    let A::WorkspaceBound { scope } = daemon.command(C::BindWorkspacePath {
        raw_path: repo.to_string_lossy().into_owned(),
    })?
    else {
        return Err("expected WorkspaceBound".into());
    };
    let _ = daemon.command(C::UpsertCliAdapterManifest {
        manifest: sample_manifest("tier0-sleep-fc", &sleeper_bin, sleeper_sha),
        host_approval_receipt_id: None,
    })?;
    let R::BotList { bots } = daemon.query(Q::ListBots)? else {
        return Err("expected BotList".into());
    };
    let bot_id = bots.into_iter().next().ok_or("bot")?.bot_id;
    let A::SessionCreated { session } = daemon.command(C::CreateSession {
        target: SessionTarget::DirectBot {
            bot_id: bot_id.clone(),
        },
        workspace: scope,
        title: Some("D61 Fail-Closed".into()),
        is_instant: false,
    })?
    else {
        return Err("expected SessionCreated".into());
    };
    let sid = session.session_id;
    let A::CliPtySwitched { lease } = daemon.command(C::SwitchToCliPty {
        session_id: sid.clone(),
        bot_id: bot_id.clone(),
        manifest_id: Some("tier0-sleep-fc".into()),
        cols: Some(80),
        rows: Some(24),
    })?
    else {
        return Err("expected CliPtySwitched".into());
    };
    let db_path = daemon.db_path();
    // Clean shutdown transitions lease to reconciling_on_exit; then simulate an unclean
    // crash by reverting the row back to cli_pty_owner (missing Job + NO exit proof!).
    drop(daemon);
    {
        let db = Connection::open(&db_path)?;
        let updated = db.execute(
            "UPDATE cli_interop_leases SET state='cli_pty_owner' WHERE lease_id=?1",
            [lease.lease_id.as_str()],
        )?;
        assert_eq!(updated, 1);
    }

    // 2. Unclean restart with missing Job & NO exit proof MUST fail closed (refuse release!).
    let daemon = Daemon::start(&home)?;
    let frame = daemon.command_raw(C::ReconcileCliPtyExit {
        session_id: sid.clone(),
        lease_id: lease.lease_id.clone(),
        exit_code: None,
    })?;
    assert!(
        matches!(frame, ServerFrame::Error { .. }),
        "unproven unclean restart must fail closed, got: {frame:?}"
    );
    let R::CliInteropLeaseDetail {
        lease: still_locked,
        ..
    } = daemon.query(Q::GetCliInteropLease {
        session_id: sid.clone(),
    })?
    else {
        return Err("expected CliInteropLeaseDetail".into());
    };
    assert_eq!(
        still_locked.ok_or("missing lease")?.state,
        CliInteropLeaseState::CliPtyOwner,
        "exclusive write lease must remain held when exit is unproven"
    );
    drop(daemon);

    // 3. Running daemon with failing cleanup/stop verification (`cleanup_check = || false`)
    // MUST refuse to release lease (fail-closed) both during ReconcileCliPtyExit and after restart.
    {
        let db = Connection::open(&db_path)?;
        db.execute(
            "UPDATE cli_interop_leases SET state='structured_active' WHERE lease_id=?1",
            [lease.lease_id.as_str()],
        )?;
    }
    let run = home.join(".hexagon/v2/run");
    let sock = run.join("daemon.sock");
    let run_dir = run.clone();
    let handle = thread::spawn(move || {
        hex_daemon::transport::serve_with_cleanup_check(&run_dir, KEY, || false)
    });
    let connect = || -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match Client::connect(&sock, &AppKey::new(KEY)) {
                Ok(c) => return Ok(c),
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(e.into()),
            }
        }
    };
    let res = (|| -> Test {
        let frame = connect()?.ping(ClientFrame::Command {
            request_id: Uuid::now_v7().to_string().into(),
            command: C::SwitchToCliPty {
                session_id: sid.clone(),
                bot_id: bot_id.clone(),
                manifest_id: Some("tier0-sleep-fc".into()),
                cols: Some(80),
                rows: Some(24),
            },
        })?;
        let ServerFrame::CommandAck {
            result: A::CliPtySwitched { lease: l_bad },
            ..
        } = frame
        else {
            return Err(format!("expected CliPtySwitched, got {frame:?}").into());
        };
        let rec = connect()?.ping(ClientFrame::Command {
            request_id: Uuid::now_v7().to_string().into(),
            command: C::ReconcileCliPtyExit {
                session_id: sid.clone(),
                lease_id: l_bad.lease_id,
                exit_code: None,
            },
        })?;
        assert!(
            matches!(rec, ServerFrame::Error { .. }),
            "failed stop/cleanup verification must refuse to release lease: {rec:?}"
        );
        let q = connect()?.ping(ClientFrame::Query {
            request_id: Uuid::now_v7().to_string().into(),
            query: Q::GetCliInteropLease {
                session_id: sid.clone(),
            },
        })?;
        let ServerFrame::QueryResult {
            result: R::CliInteropLeaseDetail { lease: after, .. },
            ..
        } = q
        else {
            return Err(format!("expected detail: {q:?}").into());
        };
        assert_eq!(
            after.ok_or("missing lease")?.state,
            CliInteropLeaseState::CliPtyOwner
        );
        Ok(())
    })();
    if let Ok(mut c) = connect() {
        let _ = c.request(&Request::Shutdown);
    }
    let _ = handle.join();
    res
}

#[test]
fn inv_v416_sec8b_01_03_watermark_skips_large_unparseable_history() -> Test {
    use hex_daemon::pty::cli_lease::{
        capture_watermark, evaluate_exit_reconciliation, resolve_agent,
    };
    use std::io::{Seek, SeekFrom, Write};
    let tmp = TempDir::new()?;
    let home = tmp.path();
    let cache = home.join("cache");
    let dir = private_dir(home, ".claude/projects")?;
    let mut file = fs::File::create(dir.join("session.jsonl"))?;
    file.seek(SeekFrom::Start(70 << 20))?;
    file.write_all(b"invalid history\n")?;
    file.write_all(&vec![b' '; 65537])?;
    let perm = hex_core::SessionPermissionMode::WorkspaceAuto;
    let wm = capture_watermark(home, home, resolve_agent("claude"), false, perm, &cache)?;
    assert_eq!(wm.cursors.len(), 1);
    let saved = serde_json::to_string(&wm)?;
    let exit = || evaluate_exit_reconciliation(Some(&saved), home, home, &cache, "", perm);
    assert_eq!(exit()?.detected_turns, 0);
    file.write_all(include_bytes!(
        "../../hex-telemetry/tests/fixtures/claude.jsonl"
    ))?;
    assert_eq!(exit()?.detected_turns, 1);
    Ok(())
}

#[test]
fn v417_failed_watermark_never_replays_a_valid_prefix() -> Test {
    use hex_daemon::pty::cli_lease::{
        capture_watermark, evaluate_exit_reconciliation, resolve_agent,
    };
    use hex_telemetry::local::{Error, watermark_cursor};
    use std::io::Write;
    let tmp = TempDir::new()?;
    let home = tmp.path();
    let cache = home.join("cache");
    let dir = private_dir(home, ".claude/projects")?;
    let path = dir.join("old.jsonl");
    let mut file = fs::File::create(&path)?;
    let sample = include_bytes!("../../hex-telemetry/tests/fixtures/claude.jsonl");
    let mut block = vec![b' '; 65536];
    block[65535] = b'\n';
    block[..sample.len()].copy_from_slice(sample);
    file.write_all(&block)?;
    block[..sample.len()].fill(b' ');
    block[..2].copy_from_slice(b"{}");
    for _ in 1..1024 {
        file.write_all(&block)?;
    }
    file.set_len(72 << 20)?;
    assert!(matches!(watermark_cursor(&path, &cache), Err(Error::Limit)));
    let perm = hex_core::SessionPermissionMode::WorkspaceAuto;
    let wm = capture_watermark(home, home, resolve_agent("claude"), false, perm, &cache)?;
    let saved = serde_json::to_string(&wm)?;
    let exit = || evaluate_exit_reconciliation(Some(&saved), home, home, &cache, "", perm);
    assert_eq!(exit()?.detected_turns, 0);
    fs::rename(&path, dir.join("retired.jsonl"))?;
    assert_eq!(exit()?.detected_turns, 0);
    fs::write(dir.join("new.jsonl"), sample)?;
    assert_eq!(exit()?.detected_turns, 1);
    Ok(())
}

#[test]
fn v417_changed_watermark_skips_replaced_history() -> Test {
    use hex_daemon::pty::cli_lease::{
        capture_watermark, evaluate_exit_reconciliation, resolve_agent,
    };
    let tmp = TempDir::new()?;
    let home = tmp.path();
    let cache = home.join("cache");
    let dir = private_dir(home, ".claude/projects")?;
    let path = dir.join("old.jsonl");
    let sample = include_bytes!("../../hex-telemetry/tests/fixtures/claude.jsonl");
    fs::write(&path, sample)?;
    let perm = hex_core::SessionPermissionMode::WorkspaceAuto;
    let wm = capture_watermark(home, home, resolve_agent("claude"), false, perm, &cache)?;
    let saved = serde_json::to_string(&wm)?;
    fs::rename(&path, dir.join("retired.jsonl"))?;
    fs::write(&path, sample)?;
    let exit = || evaluate_exit_reconciliation(Some(&saved), home, home, &cache, "", perm);
    assert_eq!(exit()?.detected_turns, 0);
    fs::write(dir.join("new.jsonl"), sample)?;
    assert_eq!(exit()?.detected_turns, 1);
    Ok(())
}
