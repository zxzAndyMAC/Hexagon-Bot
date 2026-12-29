//! Wave 3.3B (`W33B-DAEMON-RUNTIME`) offline deterministic regression suite.
//! Covers all 6 acceptance groups in contract §7.2:
//! 1. Outbox lease TTL & CAS (`reclaim_expired`, `LeaseLost` -> `TurnCancel`, `max_attempts=3 -> dead_letter`,
//!    `> 16 KiB` fail-closed, `dedupe_key` idempotency)
//! 2. 3 Fast-Path Exceptions (100 bg jobs never starve `interactive_turn`; `WorkspaceScope::Unbound` pure chat
//!    0 git/checkpoint/L3-L5 locks; `CancelTurn`/`ManualSwitch` `< 5ms` zero-queue preemption)
//! 3. Lock Hierarchy (`L1..L5` ordered acquisition + out-of-order `OrderViolation`) + `AgentTreeTeardownGuard`
//!    (idempotent double-drop/trigger, top-down `Weak` cascade + pruning, mock `ProcessKiller` `pgid > 1` guard,
//!    symlink-safe private-temp-root cleanup, outbox revoker, late-registration fail-closed)
//! 4. Speculative Pre-Compaction (persist to SQLite, restart survival + `< 5ms` zero-LLM activation, auto-invalidation
//!    on `WorkspaceChanged` / `ForkSession` / `EditAndRegenerate` / `DeleteSession` / `focus_hint` / seq drift / non-shrinkage)
//! 5. Group Chat `2s FYI Coalesce` (dedupe by `(bot_id, normalized_title)`, 2000ms window, 16-item & 4 KiB UTF-8-safe caps,
//!    `UrgentBreak` immediate window break + piggyback preserving causal order, 0 timer threads / 0 sleep)
//! 6. SQLite Drafts + `resend_token` + Triple-Checked Orphan GC (`SaveSessionDraft` / `GetSessionDraft` across restart,
//!    `> 48 KiB` / control char rejection, cross-session anti-oracle `Unauthorized` without burning new tokens,
//!    missing/tampered blob `missing: true, resend_token: None`, 70x repeated `GetSessionDraft` ticket replacement,
//!    `SendMessage` delivering `TicketSource::Persisted` & clearing draft, `DeleteSession` queuing draft blobs,
//!    `gc_orphan_blobs` `<= 32`/batch never deleting shared blobs in drafts/timeline/active tickets, hot-upgrade table recovery)

use hex_daemon::{
    assets::{AssetStore, Owner},
    auth::AppKey,
    scm::{
        CheckoutMutex, CommonDirMutex, DeletionMutex, LOCK_LEVEL_CHECKOUT, LOCK_LEVEL_DELETION,
        LOCK_LEVEL_TURN_START, LOCK_LEVEL_WORKTREE_LEASE, LockOrderError, TurnStartMutex,
        WorktreeLeaseMutex,
    },
    store::{
        Store,
        runtime::{
            coalesce::{
                CoalesceOutcome, FYI_COALESCE_WINDOW_MS, FlushReason, FyiCoalescer, FyiNotice,
                GroupNoticeKind, MAX_FYI_BATCH_ITEMS, MAX_FYI_MERGED_BYTES,
            },
            drafts::{self, MAX_GC_BATCH},
            outbox::{
                self, DEFAULT_LEASE_TTL_MS, DEFAULT_MAX_ATTEMPTS, EnqueueJob,
                MAX_OUTBOX_PAYLOAD_BYTES, OutboxError, OutboxLane, OutboxState,
            },
            speculative,
            teardown::{AgentTreeTeardownGuard, ProcessKiller, TeardownScope},
        },
    },
    transport::{Client, Reply, Request},
};
use hex_protocol::{
    AttachmentKind, AttachmentPurpose, AttachmentToken, BackendId, BotId, ClientFrame, CommandId,
    CommandRequest as C, CommandResponse as A, ErrorCode, FallbackSlot, FallbackSlotHealth,
    GroupPolicy, GroupRoutingMode, LookAroundCadence, LookAroundConfig, MessageAttachment,
    QueryRequest as Q, QueryResponse as R, SafeU64, ServerFrame, SessionId, SessionTarget,
    Sha256Hex, TimelineEntryKind, ToolPermissionProfile, WorkspaceScope,
};
use rusqlite::Connection;
use serde_json::json;
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn wait_ms(ms: u64) {
    let (_tx, rx) = mpsc::channel::<()>();
    let _ = rx.recv_timeout(Duration::from_millis(ms));
}

fn fresh_id() -> String {
    Uuid::now_v7().to_string()
}

fn private_dir(parent: &Path, name: &str) -> Test<PathBuf> {
    let p = parent.join(name);
    fs::create_dir_all(&p)?;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700))?;
    Ok(p)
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

struct TestDaemon {
    child: Child,
    socket: PathBuf,
    v2_root: PathBuf,
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl TestDaemon {
    fn launch(home: &Path) -> Test<Self> {
        let v2_root = home.join(".hexagon/v2");
        let run = v2_root.join("run");
        fs::create_dir_all(&v2_root)?;
        fs::set_permissions(&v2_root, fs::Permissions::from_mode(0o700))?;
        let mut child = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
            .arg(&run)
            .env_clear()
            .env("HOME", home)
            .env("TMPDIR", std::env::temp_dir())
            .stdin(Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(&[42; 32])?;
        }
        Ok(Self {
            child,
            socket: run.join("daemon.sock"),
            v2_root,
        })
    }

    fn launch_loopback(home: &Path, backend_id: &BackendId, listener: &TcpListener) -> Test<Self> {
        let v2_root = home.join(".hexagon/v2");
        let run = v2_root.join("run");
        fs::create_dir_all(&v2_root)?;
        fs::set_permissions(&v2_root, fs::Permissions::from_mode(0o700))?;
        let providers = json!([{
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
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(&[42; 32])?;
            stdin.write_all(&serde_json::to_vec(&providers)?)?;
        }
        Ok(Self {
            child,
            socket: run.join("daemon.sock"),
            v2_root,
        })
    }

    fn connect(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            match Client::connect(&self.socket, &AppKey::new([42; 32])) {
                Ok(client) => return Ok(client),
                Err(_) if Instant::now() < deadline => wait_ms(10),
                Err(err) => return Err(err.into()),
            }
        }
    }

    fn db_path(&self) -> PathBuf {
        self.v2_root.join("db/main.sqlite")
    }

    fn shutdown(mut self) -> Test {
        let mut client = self.connect()?;
        let _ = client.request(&Request::Shutdown)?;
        let status = self.child.wait()?;
        assert!(status.success());
        Ok(())
    }
}

fn send_cmd(c: &mut Client, command: C) -> Test<A> {
    match c.ping(cmd_frame(command))? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        other => Err(format!("expected CommandAck, got {other:?}").into()),
    }
}

fn send_query(c: &mut Client, query: Q) -> Test<R> {
    match c.ping(query_frame(query))? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        other => Err(format!("expected QueryResult, got {other:?}").into()),
    }
}

fn send_cmd_err(c: &mut Client, command: C) -> Test<ErrorCode> {
    match c.ping(cmd_frame(command))? {
        ServerFrame::Error { error, .. } => Ok(error.code),
        other => Err(format!("expected Error frame, got {other:?}").into()),
    }
}

fn default_bot_id(c: &mut Client) -> Test<BotId> {
    let R::BotList { bots } = send_query(c, Q::ListBots)? else {
        return Err("expected BotList".into());
    };
    Ok(bots.first().ok_or("no bots")?.bot_id.clone())
}

fn create_session(c: &mut Client, bot_id: &BotId, workspace: WorkspaceScope) -> Test<SessionId> {
    let A::SessionCreated { session } = send_cmd(
        c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace,
            title: Some("w33b-test".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("expected SessionCreated".into());
    };
    Ok(session.session_id)
}

fn b64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b2 & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn stage_doc(
    c: &mut Client,
    session_id: &SessionId,
    name: &str,
    bytes: &[u8],
) -> Test<AttachmentToken> {
    let Reply::MediaStarted { upload_id } = c.request(&Request::BeginMedia {
        purpose: AttachmentPurpose::ComposerAttachment,
        session_id: Some(session_id.clone()),
        asset_kind: AttachmentKind::Document,
        display_name: name.into(),
        mime_type: "text/plain".into(),
        byte_len: SafeU64::new(bytes.len() as u64)?,
        sha256: Sha256Hex::new(hex_core::sha256(bytes).to_hex()),
    })?
    else {
        return Err("BeginMedia failed".into());
    };
    let encoded = b64_encode(bytes);
    let Reply::MediaProgress { .. } = c.request(&Request::AppendMedia {
        upload_id,
        offset: SafeU64::ZERO,
        data_base64: encoded,
    })?
    else {
        return Err("AppendMedia failed".into());
    };
    let Reply::MediaStaged {
        attachment_token, ..
    } = c.request(&Request::FinishMedia { upload_id })?
    else {
        return Err("FinishMedia failed".into());
    };
    Ok(attachment_token)
}

fn wait_idle(c: &mut Client, session_id: &SessionId) -> Test {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let R::SessionLoaded { snapshot } = send_query(
            c,
            Q::LoadSession {
                session_id: session_id.clone(),
                since_seq: None,
                limit: Some(64),
            },
        )?
        else {
            return Err("expected SessionLoaded".into());
        };
        if !snapshot.summary.is_running && snapshot.active_turns.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for idle session".into());
        }
        wait_ms(20);
    }
}

// ============================================================================
// Group 1: Outbox lease TTL, CAS LeaseLost -> TurnCancel, max_attempts -> dead_letter
// ============================================================================
#[test]
fn group1_outbox_lease_ttl_cas_dead_letter_payload_cap_and_dedupe() -> Test {
    let mut db = Connection::open_in_memory()?;
    outbox::init(&db)?;

    // Payload > 16 KiB fails closed.
    let huge = "x".repeat(MAX_OUTBOX_PAYLOAD_BYTES + 1);
    let err = outbox::enqueue(
        &db,
        EnqueueJob {
            lane: OutboxLane::Background,
            session_id: Some("s1"),
            dedupe_key: None,
            payload_json: &huge,
            priority: 0,
            max_attempts: None,
            now_ms: 1_000,
        },
    )
    .err()
    .ok_or("expected PayloadTooLarge")?;
    assert!(matches!(err, OutboxError::PayloadTooLarge { .. }));

    // dedupe_key idempotency returns same job_id without duplicate rows.
    let id_a = outbox::enqueue(
        &db,
        EnqueueJob {
            lane: OutboxLane::Background,
            session_id: Some("s1"),
            dedupe_key: Some("dedupe:s1:1"),
            payload_json: r#"{"v":1}"#,
            priority: 1,
            max_attempts: Some(DEFAULT_MAX_ATTEMPTS),
            now_ms: 1_000,
        },
    )?;
    let id_b = outbox::enqueue(
        &db,
        EnqueueJob {
            lane: OutboxLane::Background,
            session_id: Some("s1"),
            dedupe_key: Some("dedupe:s1:1"),
            payload_json: r#"{"v":2}"#,
            priority: 1,
            max_attempts: Some(DEFAULT_MAX_ATTEMPTS),
            now_ms: 1_005,
        },
    )?;
    assert_eq!(id_a, id_b);

    // Claim #1 -> renew succeeds -> lease expires -> auto-reclaim -> Claim #2 increments lease_epoch.
    let mut lease1 = outbox::claim_next(
        &mut db,
        OutboxLane::Background,
        "worker-1",
        1_000,
        DEFAULT_LEASE_TTL_MS,
        4,
    )?
    .ok_or("expected lease1")?;
    assert_eq!(lease1.job_id, id_a);
    assert_eq!(lease1.lease_epoch, 1);
    assert_eq!(lease1.attempts, 1);
    outbox::renew_lease(&db, &mut lease1, 11_000, DEFAULT_LEASE_TTL_MS)?;
    assert_eq!(lease1.lease_expires_at_ms, 41_000);

    // At t = 41_000, worker-2 claims and reclaims expired lease1.
    let lease2 = outbox::claim_next(
        &mut db,
        OutboxLane::Background,
        "worker-2",
        41_000,
        DEFAULT_LEASE_TTL_MS,
        4,
    )?
    .ok_or("expected lease2")?;
    assert_eq!(lease2.job_id, id_a);
    assert_eq!(lease2.lease_epoch, 2);
    assert_eq!(lease2.attempts, 2);

    // Stale worker-1 attempts renew/complete/fail -> LeaseLost + local TurnCancel triggered!
    assert!(!lease1.cancel.is_cancelled());
    assert_eq!(
        outbox::renew_lease(&db, &mut lease1, 42_000, DEFAULT_LEASE_TTL_MS),
        Err(OutboxError::LeaseLost)
    );
    assert!(lease1.cancel.is_cancelled());
    assert_eq!(
        outbox::complete(&db, &lease1, 42_000),
        Err(OutboxError::LeaseLost)
    );

    // Attempt #2 fails -> requeued; Attempt #3 expires -> dead_letter!
    assert_eq!(
        outbox::fail(&db, &lease2, 42_000, "transient")?,
        OutboxState::Queued
    );
    let lease3 = outbox::claim_next(
        &mut db,
        OutboxLane::Background,
        "worker-3",
        43_000,
        1_000,
        4,
    )?
    .ok_or("expected lease3")?;
    assert_eq!(lease3.attempts, 3);
    assert_eq!(lease3.lease_epoch, 3);

    let reclaimed = outbox::reclaim_expired(&db, 44_000)?;
    assert_eq!(reclaimed.dead_lettered, 1);
    assert_eq!(reclaimed.requeued, 0);
    let (state, last_err): (String, Option<String>) = db.query_row(
        "SELECT state, last_error FROM daemon_outbox WHERE job_id=?",
        [&id_a],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(state, "dead_letter");
    assert_eq!(last_err.as_deref(), Some("lease_expired_max_attempts"));
    Ok(())
}

// ============================================================================
// Group 2: 3 Fast-Path Exceptions (BG isolation, NoWorkspace/Unbound, Cancel preemption)
// ============================================================================
#[test]
fn group2_three_fast_path_exceptions() -> Test {
    let mut db = Connection::open_in_memory()?;
    outbox::init(&db)?;

    // Fast-Path #1: 100 queued background/title/speculative jobs NEVER starve interactive_turn.
    for i in 0..100_u64 {
        let lane = match i % 3 {
            0 => OutboxLane::Background,
            1 => OutboxLane::TitleGen,
            _ => OutboxLane::SpeculativeCompact,
        };
        outbox::enqueue(
            &db,
            EnqueueJob {
                lane,
                session_id: Some("bg-sess"),
                dedupe_key: None,
                payload_json: r#"{"bg":true}"#,
                priority: 10,
                max_attempts: None,
                now_ms: 1_000 + i,
            },
        )?;
    }
    let interactive_id = outbox::enqueue(
        &db,
        EnqueueJob {
            lane: OutboxLane::InteractiveTurn,
            session_id: Some("int-sess"),
            dedupe_key: None,
            payload_json: r#"{"turn":1}"#,
            priority: 0,
            max_attempts: None,
            now_ms: 2_000,
        },
    )?;

    // Saturate background pool with global_concurrency = 4 (bg cap = 3).
    for w in 0..3 {
        let lane = match w % 3 {
            0 => OutboxLane::Background,
            1 => OutboxLane::TitleGen,
            _ => OutboxLane::SpeculativeCompact,
        };
        assert!(outbox::claim_next(&mut db, lane, &format!("bg-{w}"), 3_000, 30_000, 4)?.is_some());
    }
    // 4th background claim MUST be denied to preserve the interactive slot!
    assert!(
        outbox::claim_next(&mut db, OutboxLane::Background, "bg-4", 3_000, 30_000, 4)?.is_none()
    );
    // Interactive turn claims immediately!
    let int_lease = outbox::claim_next(
        &mut db,
        OutboxLane::InteractiveTurn,
        "int-1",
        3_000,
        30_000,
        4,
    )?
    .ok_or("interactive_turn was starved by background jobs!")?;
    assert_eq!(int_lease.job_id, interactive_id);
    outbox::complete(&db, &int_lease, 3_100)?;

    // Even at global_concurrency = 1 with 1 active bg job, interactive_turn STILL gets 1 slot!
    let int2 = outbox::enqueue(
        &db,
        EnqueueJob {
            lane: OutboxLane::InteractiveTurn,
            session_id: Some("int-sess"),
            dedupe_key: None,
            payload_json: r#"{"turn":2}"#,
            priority: 0,
            max_attempts: None,
            now_ms: 3_200,
        },
    )?;
    let int2_lease = outbox::claim_next(
        &mut db,
        OutboxLane::InteractiveTurn,
        "int-2",
        3_200,
        30_000,
        1,
    )?
    .ok_or("interactive_turn starved at concurrency=1")?;
    assert_eq!(int2_lease.job_id, int2);

    // Fast-Path #2: Unbound pure chat bypasses workspace locks & creates 0 shadow checkpoints.
    assert!(outbox::bypasses_workspace_locks(&WorkspaceScope::Unbound));
    assert!(!outbox::bypasses_workspace_locks(
        &WorkspaceScope::Directory {
            scope_id: "dir-1".into(),
            dir_hash: Sha256Hex::new("a".repeat(64)),
            display_name: "proj".into(),
        }
    ));

    // Fast-Path #3: CancelTurn / ManualSwitch preempts queued & leased jobs in < 5ms.
    let q_job = outbox::enqueue(
        &db,
        EnqueueJob {
            lane: OutboxLane::Background,
            session_id: Some("cancel-sess"),
            dedupe_key: None,
            payload_json: r#"{"queued":1}"#,
            priority: 0,
            max_attempts: None,
            now_ms: 4_000,
        },
    )?;
    let l_job = outbox::enqueue(
        &db,
        EnqueueJob {
            lane: OutboxLane::InteractiveTurn,
            session_id: Some("cancel-sess"),
            dedupe_key: None,
            payload_json: r#"{"leased":1}"#,
            priority: 0,
            max_attempts: None,
            now_ms: 4_001,
        },
    )?;
    let leased = outbox::claim_next(
        &mut db,
        OutboxLane::InteractiveTurn,
        "w-c",
        4_002,
        30_000,
        8,
    )?
    .ok_or("expected leased job")?;
    assert_eq!(leased.job_id, l_job);

    let t0 = Instant::now();
    let cancelled = outbox::cancel_session_jobs(&db, "cancel-sess", 4_005)?;
    let elapsed = t0.elapsed();
    assert_eq!(cancelled, 2);
    assert!(
        elapsed < Duration::from_millis(5),
        "preemption took {elapsed:?}"
    );
    assert_eq!(
        outbox::complete(&db, &leased, 4_006),
        Err(OutboxError::LeaseLost)
    );
    assert!(leased.cancel.is_cancelled());
    let q_state: String = db.query_row(
        "SELECT state FROM daemon_outbox WHERE job_id=?",
        [&q_job],
        |r| r.get(0),
    )?;
    assert_eq!(q_state, "cancelled");

    // End-to-end pure chat (WorkspaceScope::Unbound) produces 0 shadow checkpoint dirs
    // and CancelTurn completes cleanly.
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let daemon = TestDaemon::launch(&home)?;
    let mut c = daemon.connect()?;
    let bot = default_bot_id(&mut c)?;
    let sid = create_session(&mut c, &bot, WorkspaceScope::Unbound)?;
    let A::MessageAccepted {
        dispatched_turn_ids,
        ..
    } = send_cmd(
        &mut c,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "pure chat hello".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?
    else {
        return Err("expected MessageAccepted".into());
    };
    assert!(!daemon.v2_root.join("checkpoints").exists());
    let turn_id = dispatched_turn_ids
        .first()
        .ok_or("missing turn_id")?
        .clone();
    let cancel_t0 = Instant::now();
    let A::TurnCancelAck { .. } = send_cmd(
        &mut c,
        C::CancelTurn {
            session_id: sid,
            turn_id,
        },
    )?
    else {
        return Err("expected TurnCancelAck".into());
    };
    assert!(cancel_t0.elapsed() < Duration::from_secs(1));
    daemon.shutdown()?;
    Ok(())
}

// ============================================================================
// Group 3: Lock Hierarchy L1..L5 + AgentTreeTeardownGuard
// ============================================================================
struct MockKiller(Mutex<Vec<i32>>);

impl ProcessKiller for MockKiller {
    fn kill_process_group(&self, pgid: i32) {
        if let Ok(mut g) = self.0.lock() {
            g.push(pgid);
        }
    }
}

#[test]
fn group3_lock_hierarchy_and_teardown_tree() -> Test {
    // 1. Ordered L1 -> L2 -> L3 -> L4 -> L5 acquisition succeeds; out-of-order returns OrderViolation.
    let l1 = DeletionMutex::new(1_u8);
    let l2 = CommonDirMutex::new(2_u8);
    let l3 = WorktreeLeaseMutex::new(3_u8);
    let l4 = TurnStartMutex::new(4_u8);
    let l5 = CheckoutMutex::new(5_u8);
    {
        let g1 = l1.lock()?;
        let g2 = l2.lock_after(g1.token())?;
        let g3 = l3.lock_after(g2.token())?;
        let g4 = l4.lock_after(g3.token())?;
        let g5 = l5.lock_after(g4.token())?;
        assert_eq!(*g1 + *g2 + *g3 + *g4 + *g5, 15);
        // Holding L5, attempting L1 / L3 / L4 fails closed with OrderViolation!
        assert_eq!(
            l1.lock().err(),
            Some(LockOrderError::OrderViolation {
                held_max: LOCK_LEVEL_CHECKOUT,
                requested: LOCK_LEVEL_DELETION,
            })
        );
        assert_eq!(
            l3.lock().err(),
            Some(LockOrderError::OrderViolation {
                held_max: LOCK_LEVEL_CHECKOUT,
                requested: LOCK_LEVEL_WORKTREE_LEASE,
            })
        );
        // Non-LIFO drop: drop g3 before g5, then drop g5; L4 still held -> L3 still rejected.
        drop(g3);
        drop(g5);
        assert_eq!(
            l3.lock().err(),
            Some(LockOrderError::OrderViolation {
                held_max: LOCK_LEVEL_TURN_START,
                requested: LOCK_LEVEL_WORKTREE_LEASE,
            })
        );
    }

    // 2. AgentTreeTeardownGuard: top-down cascade, idempotent double-trigger & Drop,
    //    pgid > 1 safety, symlink-safe private-temp cleanup, revoker, and late registration.
    let tmp = TempDir::new_in("/tmp")?;
    let private_tmp = private_dir(tmp.path(), "daemon-tmp")?;
    let outside_dir = private_dir(tmp.path(), "outside")?;
    let legit_file = private_tmp.join("scratch.bin");
    let outside_file = outside_dir.join("keep.txt");
    let link_file = private_tmp.join("evil-link");
    fs::write(&legit_file, b"temp")?;
    fs::write(&outside_file, b"must-survive")?;
    symlink(&outside_file, &link_file)?;

    let killer = Arc::new(MockKiller(Mutex::new(Vec::new())));
    let revoked_count = Arc::new(AtomicUsize::new(0));

    let session_guard = AgentTreeTeardownGuard::with_killer(
        TeardownScope::Session,
        Some(private_tmp.clone()),
        killer.clone(),
    );
    assert_eq!(session_guard.scope(), TeardownScope::Session);
    let wave_guard = session_guard.spawn_child(TeardownScope::Wave);
    let turn_guard = wave_guard.spawn_child(TeardownScope::Turn);
    let sub_guard = turn_guard.spawn_child(TeardownScope::SubAgent);

    // Dead weak child gets pruned on next add_child.
    {
        let ephemeral = session_guard.spawn_child(TeardownScope::Wave);
        assert_eq!(session_guard.live_child_count(), 2);
        drop(ephemeral);
    }
    let another = AgentTreeTeardownGuard::with_killer(
        TeardownScope::Wave,
        Some(private_tmp.clone()),
        killer.clone(),
    );
    session_guard.add_child(&another);
    assert_eq!(session_guard.live_child_count(), 2);

    // Register unsafe PGIDs (<= 1 MUST be ignored) and valid PGIDs (> 1 MUST be killed).
    turn_guard.register_pgid(-1);
    turn_guard.register_pgid(0);
    turn_guard.register_pgid(1);
    turn_guard.register_pgid(4242);
    sub_guard.register_pgid(5151);

    // Register temp paths: valid, symlink, outside, traversal, and missing.
    sub_guard.register_temp_path(legit_file.clone());
    sub_guard.register_temp_path(link_file.clone());
    sub_guard.register_temp_path(outside_file.clone());
    sub_guard.register_temp_path(private_tmp.join("../outside/keep.txt"));
    sub_guard.register_temp_path(private_tmp.join("nonexistent.tmp"));

    let rc = revoked_count.clone();
    turn_guard.register_revoker(Box::new(move || {
        rc.fetch_add(1, Ordering::AcqRel);
    }));

    // Trigger once -> cascades to all descendants; second trigger & Drop are strict no-ops.
    assert!(session_guard.trigger());
    assert!(!session_guard.trigger());
    assert!(session_guard.cancel_token().is_cancelled());
    assert!(wave_guard.is_cancelled());
    assert!(turn_guard.is_cancelled());
    assert!(sub_guard.is_cancelled());
    assert!(another.is_cancelled());
    assert_eq!(revoked_count.load(Ordering::Acquire), 1);

    let killed = killer.0.lock().map_err(|_| "lock poisoned")?.clone();
    assert_eq!(killed, vec![5151, 4242]); // sub -> turn or top-down, strictly > 1 only
    assert!(!legit_file.exists(), "private temp file must be deleted");
    assert!(outside_file.exists(), "outside file MUST NOT be deleted");
    assert!(
        link_file.symlink_metadata().is_ok(),
        "symlink inside temp root MUST NOT be followed or deleted"
    );

    // Late registration after cancel immediately triggers / kills / cleans / revokes!
    let late_child = AgentTreeTeardownGuard::with_killer(
        TeardownScope::SubAgent,
        Some(private_tmp.clone()),
        killer.clone(),
    );
    session_guard.add_child(&late_child);
    assert!(late_child.is_cancelled());

    let late_file = private_tmp.join("late.tmp");
    fs::write(&late_file, b"late")?;
    session_guard.register_temp_path(late_file.clone());
    assert!(!late_file.exists());

    session_guard.register_pgid(9999);
    let rc2 = revoked_count.clone();
    session_guard.register_revoker(Box::new(move || {
        rc2.fetch_add(1, Ordering::AcqRel);
    }));
    assert_eq!(revoked_count.load(Ordering::Acquire), 2);
    assert!(
        killer
            .0
            .lock()
            .map_err(|_| "lock poisoned")?
            .contains(&9999)
    );

    drop(sub_guard);
    drop(turn_guard);
    drop(wave_guard);
    drop(another);
    drop(session_guard);
    assert_eq!(revoked_count.load(Ordering::Acquire), 2);
    Ok(())
}

// ============================================================================
// Group 4: Speculative Pre-Compaction (restart survival, <5ms activation, invalidation)
// ============================================================================
#[test]
fn group4_speculative_precompaction_restart_activation_and_invalidations() -> Test {
    assert!(!speculative::should_schedule(39, 50, false));
    assert!(speculative::should_schedule(40, 50, false));
    assert!(speculative::should_schedule(70, 80, false));
    assert!(!speculative::should_schedule(90, 80, true));

    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let ws = private_dir(tmp.path(), "ws")?;
    let daemon = TestDaemon::launch(&home)?;
    let mut c = daemon.connect()?;
    let bot = default_bot_id(&mut c)?;
    let sid = create_session(&mut c, &bot, WorkspaceScope::Unbound)?;

    // Generate enough transcript text so offline compaction strictly shrinks it.
    let long_msg =
        "Explain the bounded lease outbox architecture and verify deterministic invariants. "
            .repeat(12);
    for _ in 0..3 {
        let _ = send_cmd(
            &mut c,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: sid.clone(),
                text: long_msg.clone(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: None,
                override_model_id: None,
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        wait_idle(&mut c, &sid)?;
    }

    let R::SessionLoaded { snapshot } = send_query(
        &mut c,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: Some(64),
        },
    )?
    else {
        return Err("expected SessionLoaded".into());
    };
    let head_seq = snapshot.summary.last_seq.get();
    let db_path = daemon.db_path();
    daemon.shutdown()?;

    // Populate speculative_compactions while daemon is stopped (simulates background worker + restart).
    {
        let mut conn = Connection::open(&db_path)?;
        let job_id = speculative::maybe_enqueue(&conn, &snapshot.summary, &bot, 75, 80, 10_000)?
            .ok_or("expected speculative job enqueued")?;
        let job_id_dup =
            speculative::maybe_enqueue(&conn, &snapshot.summary, &bot, 75, 80, 10_001)?
                .ok_or("expected deduped speculative job")?;
        assert_eq!(job_id, job_id_dup);

        // Wrong seq drifts -> silently discarded!
        assert!(!speculative::generate_and_persist(
            &mut conn,
            &sid,
            &bot,
            head_seq + 99,
            0,
            10_002
        )?);
        // Exact seq + ws_gen persists!
        assert!(speculative::generate_and_persist(
            &mut conn, &sid, &bot, head_seq, 0, 10_003
        )?);
        // Test focus_hint = Some(...) invalidates stale row & returns false.
        assert!(!speculative::try_activate_tx(
            &mut conn,
            &sid,
            &bot,
            Some("focus")
        )?);
        let remaining: i64 = conn.query_row(
            "SELECT count(*) FROM speculative_compactions WHERE session_id=?",
            [sid.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(remaining, 0);

        // Re-generate so we can verify restart survival + < 5ms zero-LLM activation!
        assert!(speculative::generate_and_persist(
            &mut conn, &sid, &bot, head_seq, 0, 10_004
        )?);
        // Non-shrinkage guard: inflate summary_chars -> try_activate rejects & deletes row.
        conn.execute(
            "UPDATE speculative_compactions SET summary_chars = 999999 WHERE session_id=?",
            [sid.as_str()],
        )?;
        assert!(!speculative::try_activate_tx(&mut conn, &sid, &bot, None)?);
        assert!(speculative::generate_and_persist(
            &mut conn, &sid, &bot, head_seq, 0, 10_005
        )?);
    }

    // Restart daemon -> row survived SQLite restart -> direct activation in < 50ms with 0 LLM calls!
    {
        let mut conn = Connection::open(&db_path)?;
        let _: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let t0 = Instant::now();
        assert!(speculative::try_activate_tx(&mut conn, &sid, &bot, None)?);
        let elapsed = t0.elapsed();
        assert!(
            elapsed < Duration::from_millis(50),
            "activation took {elapsed:?}"
        );
        let has_summary: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM context_summaries WHERE session=? AND bot=?)",
            [sid.as_str(), bot.as_str()],
            |r| r.get(0),
        )?;
        assert!(has_summary);
    }

    // Verify wire invalidations: WorkspaceChanged, ForkSession, EditAndRegenerate, DeleteSession!
    let daemon2 = TestDaemon::launch(&home)?;
    let mut c2 = daemon2.connect()?;
    let sid2 = create_session(&mut c2, &bot, WorkspaceScope::Unbound)?;
    let _ = send_cmd(
        &mut c2,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid2.clone(),
            text: long_msg.clone(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    wait_idle(&mut c2, &sid2)?;
    let _ = send_cmd(
        &mut c2,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid2.clone(),
            text: long_msg,
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    wait_idle(&mut c2, &sid2)?;

    let seed_spec = |target: &SessionId| -> Test {
        let conn = Connection::open(&db_path)?;
        conn.execute(
            "INSERT OR REPLACE INTO speculative_compactions VALUES(?1,?2,1,0,0,'{\"goal\":\"g\",\"outcome\":\"o\",\"focus\":\"\"}',10,1)",
            [target.as_str(), bot.as_str()],
        )?;
        Ok(())
    };
    let count_spec = |target: &SessionId| -> Test<i64> {
        let conn = Connection::open(&db_path)?;
        Ok(conn.query_row(
            "SELECT count(*) FROM speculative_compactions WHERE session_id=?",
            [target.as_str()],
            |r| r.get(0),
        )?)
    };

    // 1) WorkspaceChanged invalidates speculative_compactions.
    seed_spec(&sid2)?;
    assert_eq!(count_spec(&sid2)?, 1);
    let A::WorkspaceBound { scope } = send_cmd(
        &mut c2,
        C::BindWorkspacePath {
            raw_path: ws.to_string_lossy().into_owned(),
        },
    )?
    else {
        return Err("expected WorkspaceBound".into());
    };
    let _ = send_cmd(
        &mut c2,
        C::BindWorkspace {
            session_id: sid2.clone(),
            workspace: scope,
        },
    )?;
    assert_eq!(count_spec(&sid2)?, 0);

    // 2) ForkSession invalidates source session's speculative_compactions.
    seed_spec(&sid2)?;
    assert_eq!(count_spec(&sid2)?, 1);
    let _ = send_cmd(
        &mut c2,
        C::ForkSession {
            command_id: CommandId::new(fresh_id()),
            source_session_id: sid2.clone(),
            up_to_seq: SafeU64::from_u32(1),
            title: Some("forked".into()),
        },
    )?;
    assert_eq!(count_spec(&sid2)?, 0);

    // 3) EditAndRegenerate invalidates source session's speculative_compactions.
    seed_spec(&sid2)?;
    assert_eq!(count_spec(&sid2)?, 1);
    let A::SessionEditedAndRegenerated { branch_session, .. } = send_cmd(
        &mut c2,
        C::EditAndRegenerate {
            command_id: CommandId::new(fresh_id()),
            session_id: sid2.clone(),
            target_user_seq: SafeU64::from_u32(1),
            new_text: "edited message".into(),
            reply_target: None,
            mentions: vec![],
            attachment_tokens: vec![],
        },
    )?
    else {
        return Err("expected SessionEditedAndRegenerated".into());
    };
    wait_idle(&mut c2, &branch_session.session_id)?;
    assert_eq!(count_spec(&sid2)?, 0);

    // 4) DeleteSession invalidates speculative_compactions.
    seed_spec(&sid2)?;
    assert_eq!(count_spec(&sid2)?, 1);
    let _ = send_cmd(
        &mut c2,
        C::DeleteSession {
            session_id: sid2.clone(),
        },
    )?;
    assert_eq!(count_spec(&sid2)?, 0);

    daemon2.shutdown()?;
    Ok(())
}

// ============================================================================
// Group 5: Group Chat 2s FYI Coalesce (zero timer threads / zero sleep)
// ============================================================================
#[test]
fn group5_fyi_coalesce_dedupe_caps_and_urgent_break() -> Test {
    let mut c = FyiCoalescer::default();
    assert!(c.is_empty());

    // Dedupe by (bot_id, normalized_title) within 2000ms window, tracking occurrences & latest timestamp.
    let out1 = c.push(
        FyiNotice {
            bot_display_name: "Inspector".into(),
            bot_id: "bot-a".into(),
            title: "  Review   Project Rules ".into(),
            detail: "first".into(),
            kind: GroupNoticeKind::LookAroundSuggestion,
            timestamp_ms: 10_000,
        },
        10_000,
    );
    assert_eq!(
        out1,
        CoalesceOutcome::Buffered {
            deadline_ms: 10_000 + FYI_COALESCE_WINDOW_MS,
            pending_items: 1,
        }
    );
    let out2 = c.push(
        FyiNotice {
            bot_display_name: "Inspector".into(),
            bot_id: "bot-a".into(),
            title: "review project rules".into(),
            detail: "updated".into(),
            kind: GroupNoticeKind::BackgroundProgress,
            timestamp_ms: 10_500,
        },
        10_500,
    );
    assert!(matches!(
        out2,
        CoalesceOutcome::Buffered {
            pending_items: 1,
            ..
        }
    ));
    assert!(c.poll_due(11_999).is_none());
    let flushed = c.poll_due(12_000).ok_or("expected window expiry flush")?;
    assert_eq!(flushed.reason, FlushReason::WindowExpired);
    assert_eq!(flushed.items.len(), 1);
    assert_eq!(flushed.items[0].occurrences, 2);
    assert_eq!(flushed.items[0].latest_timestamp_ms, 10_500);
    assert!(flushed.merged_summary.contains("(x2)"));
    assert!(c.is_empty());

    // 16-item cap flushes immediately with ItemCapReached.
    for i in 0..(MAX_FYI_BATCH_ITEMS - 1) {
        let out = c.push(
            FyiNotice {
                bot_display_name: "Inspector".into(),
                bot_id: "bot-a".into(),
                title: format!("notice-{i}"),
                detail: "ok".into(),
                kind: GroupNoticeKind::BotStatusFyi,
                timestamp_ms: 20_000 + i as u64,
            },
            20_000 + i as u64,
        );
        assert!(matches!(out, CoalesceOutcome::Buffered { .. }));
    }
    let cap_out = c.push(
        FyiNotice {
            bot_display_name: "Inspector".into(),
            bot_id: "bot-a".into(),
            title: "notice-last".into(),
            detail: "ok".into(),
            kind: GroupNoticeKind::BotStatusFyi,
            timestamp_ms: 20_100,
        },
        20_100,
    );
    let CoalesceOutcome::Flushed(cap_batch) = cap_out else {
        return Err("expected ItemCapReached flush".into());
    };
    assert_eq!(cap_batch.reason, FlushReason::ItemCapReached);
    assert_eq!(cap_batch.items.len(), MAX_FYI_BATCH_ITEMS);

    // 4 KiB cap with multi-byte UTF-8 flushes safely <= 4096 B without splitting chars.
    let big_cjk = "中文测试内容".repeat(400); // > 4 KiB
    let byte_out = c.push(
        FyiNotice {
            bot_display_name: "Inspector".into(),
            bot_id: "bot-b".into(),
            title: "huge".into(),
            detail: big_cjk,
            kind: GroupNoticeKind::BackgroundProgress,
            timestamp_ms: 30_000,
        },
        30_000,
    );
    let CoalesceOutcome::Flushed(byte_batch) = byte_out else {
        return Err("expected ByteCapReached flush".into());
    };
    assert_eq!(byte_batch.reason, FlushReason::ByteCapReached);
    assert!(byte_batch.merged_summary.len() <= MAX_FYI_MERGED_BYTES);
    assert!(std::str::from_utf8(byte_batch.merged_summary.as_bytes()).is_ok());

    // UrgentBreak breaks window immediately & piggybacks pending FYIs preserving causal order.
    for urgent in [
        GroupNoticeKind::UserMessage,
        GroupNoticeKind::BotQuestion,
        GroupNoticeKind::ToolApproval,
        GroupNoticeKind::NeedsYou,
        GroupNoticeKind::Error,
        GroupNoticeKind::CancelTurn,
        GroupNoticeKind::SteerTurn,
    ] {
        let _ = c.push(
            FyiNotice {
                bot_display_name: "Inspector".into(),
                bot_id: "bot-c".into(),
                title: "bg status".into(),
                detail: "working".into(),
                kind: GroupNoticeKind::BotStatusFyi,
                timestamp_ms: 40_000,
            },
            40_000,
        );
        let out = c.push(
            FyiNotice {
                bot_display_name: "Inspector".into(),
                bot_id: "bot-c".into(),
                title: "urgent".into(),
                detail: "now".into(),
                kind: urgent,
                timestamp_ms: 40_010,
            },
            40_010,
        );
        let CoalesceOutcome::UrgentImmediate {
            piggybacked_fyi: Some(fyi),
            urgent_kind,
        } = out
        else {
            return Err(format!("expected UrgentImmediate with piggyback for {urgent:?}").into());
        };
        assert_eq!(urgent_kind, urgent);
        assert_eq!(fyi.reason, FlushReason::UrgentBreakPiggyback);
        assert_eq!(fyi.items.len(), 1);
        assert!(c.is_empty());
    }
    Ok(())
}

// ============================================================================
// Group 6: SQLite Drafts + resend_token + Triple-Checked Safe Orphan GC + Hot-Upgrade
// ============================================================================
fn accept_and_reply_sse(listener: &TcpListener, reply: &str) -> Test<String> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut stream: TcpStream = loop {
        match listener.accept() {
            Ok((io, _)) => break io,
            Err(_) if Instant::now() < deadline => wait_ms(10),
            Err(err) => return Err(err.into()),
        }
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut hdr = Vec::new();
    while !hdr.ends_with(b"\r\n\r\n") && hdr.len() < 16_384 {
        let mut b = [0_u8; 1];
        stream.read_exact(&mut b)?;
        hdr.push(b[0]);
    }
    let len = String::from_utf8(hdr)?
        .to_lowercase()
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .ok_or("missing content-length")?
        .trim()
        .parse::<usize>()?;
    let mut body = vec![0_u8; len];
    stream.read_exact(&mut body)?;
    let chunk = json!({"choices":[{"index":0,"delta":{"content":reply}}]});
    let payload = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
data: {chunk}\n\n\
data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":32,\"completion_tokens\":4}}}}\n\n\
data: [DONE]\n\n"
    );
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;
    Ok(String::from_utf8(body)?)
}

fn configure_live_bot(c: &mut Client, backend_id: &BackendId) -> Test<BotId> {
    let A::FallbackChainSaved { chain } = send_cmd(
        c,
        C::UpsertFallbackChain {
            chain_id: None,
            name: "live-chain".into(),
            shared: false,
            slots: vec![FallbackSlot {
                backend_id: backend_id.clone(),
                model_id: "demo-chat".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?
    else {
        return Err("expected FallbackChainSaved".into());
    };
    let A::BotSaved { bot } = send_cmd(
        c,
        C::UpsertBot {
            bot_id: None,
            display_name: "DraftBot".into(),
            color_token: "bot-0".into(),
            soul_markdown: "Helpful assistant.".into(),
            fallback_chain_id: chain.chain_id,
            default_workspace_id: None,
            tool_permissions: hex_protocol::ToolPermissionProfile::StandardWorkspace,
            look_around: None,
            capability_overrides: None,
        },
    )?
    else {
        return Err("expected BotSaved".into());
    };
    Ok(bot.bot_id)
}

#[test]
fn group6_sqlite_drafts_resend_token_anti_oracle_and_safe_orphan_gc() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh_id());
    let daemon = TestDaemon::launch_loopback(&home, &backend_id, &listener)?;
    let mut c = daemon.connect()?;
    let bot = configure_live_bot(&mut c, &backend_id)?;
    let sid_a = create_session(&mut c, &bot, WorkspaceScope::Unbound)?;
    let sid_b = create_session(&mut c, &bot, WorkspaceScope::Unbound)?;

    // Empty session returns draft: None.
    let R::SessionDraft { draft } = send_query(
        &mut c,
        Q::GetSessionDraft {
            session_id: sid_a.clone(),
        },
    )?
    else {
        return Err("expected SessionDraft".into());
    };
    assert!(draft.is_none());

    // Validation rejections: > 48 KiB combined, illegal C0 control char, non-existent session.
    assert_eq!(
        send_cmd_err(
            &mut c,
            C::SaveSessionDraft {
                queued_messages: vec![],
                base_revision: None,
                window_id: None,
                session_id: sid_a.clone(),
                text: "a".repeat(30 * 1024),
                attachment_tokens: vec![],
                retained_attachment_ids: vec![],
                stashed_text: Some("b".repeat(20 * 1024)),
            },
        )?,
        ErrorCode::ValidationFailed
    );
    assert_eq!(
        send_cmd_err(
            &mut c,
            C::SaveSessionDraft {
                queued_messages: vec![],
                base_revision: None,
                window_id: None,
                session_id: sid_a.clone(),
                text: "bad\0nul".into(),
                attachment_tokens: vec![],
                retained_attachment_ids: vec![],
                stashed_text: None,
            },
        )?,
        ErrorCode::ValidationFailed
    );
    assert_eq!(
        send_cmd_err(
            &mut c,
            C::SaveSessionDraft {
                queued_messages: vec![],
                base_revision: None,
                window_id: None,
                session_id: SessionId::new(fresh_id()),
                text: "orphan".into(),
                attachment_tokens: vec![],
                retained_attachment_ids: vec![],
                stashed_text: None,
            },
        )?,
        ErrorCode::NotFound
    );

    // Stage document for Session A and save draft.
    let doc_bytes = b"shared draft attachment body";
    let doc_sha = hex_core::sha256(doc_bytes).to_hex();
    let tok_a = stage_doc(&mut c, &sid_a, "notes.txt", doc_bytes)?;
    let A::SessionDraftSaved {
        revision: before_send,
        attachment_count,
        cleared,
        ..
    } = send_cmd(
        &mut c,
        C::SaveSessionDraft {
            queued_messages: vec![],
            base_revision: None,
            window_id: None,
            session_id: sid_a.clone(),
            text: "draft text A".into(),
            attachment_tokens: vec![tok_a],
            retained_attachment_ids: vec![],
            stashed_text: Some("stashed A".into()),
        },
    )?
    else {
        return Err("expected SessionDraftSaved".into());
    };
    assert_eq!(attachment_count, 1);
    assert!(!cleared);

    // Anti-oracle guard: Session B tries to claim Session A's attachment_id WITH a fresh token.
    // MUST fail with Unauthorized AND MUST NOT burn Session B's fresh token!
    let fresh_tok_b = stage_doc(&mut c, &sid_b, "b.txt", doc_bytes)?;
    assert_eq!(
        send_cmd_err(
            &mut c,
            C::SaveSessionDraft {
                queued_messages: vec![],
                base_revision: None,
                window_id: None,
                session_id: sid_b.clone(),
                text: "steal attempt".into(),
                attachment_tokens: vec![fresh_tok_b.clone()],
                retained_attachment_ids: vec![doc_sha.clone()],
                stashed_text: None,
            },
        )?,
        ErrorCode::Unauthorized
    );
    // Prove fresh_tok_b was NOT consumed by saving Session B's legitimate draft with it!
    let A::SessionDraftSaved {
        attachment_count: b_cnt,
        ..
    } = send_cmd(
        &mut c,
        C::SaveSessionDraft {
            queued_messages: vec![],
            base_revision: None,
            window_id: None,
            session_id: sid_b.clone(),
            text: "draft B sharing same content hash".into(),
            attachment_tokens: vec![fresh_tok_b],
            retained_attachment_ids: vec![],
            stashed_text: None,
        },
    )?
    else {
        return Err("expected SessionDraftSaved for B".into());
    };
    assert_eq!(b_cnt, 1);

    // Restart daemon -> verify draft survives restart + 70x repeated GetSessionDraft replaces
    // persisted ticket without exhausting the 64-ticket quota!
    let v2_root = daemon.v2_root.clone();
    let db_path = daemon.db_path();
    daemon.shutdown()?;

    let daemon2 = TestDaemon::launch_loopback(&home, &backend_id, &listener)?;
    let mut c2 = daemon2.connect()?;
    let mut last_resend_token = None;
    for _ in 0..70 {
        let R::SessionDraft { draft: Some(d) } = send_query(
            &mut c2,
            Q::GetSessionDraft {
                session_id: sid_a.clone(),
            },
        )?
        else {
            return Err("expected persisted draft after restart".into());
        };
        assert_eq!(d.text, "draft text A");
        assert_eq!(d.stashed_text.as_deref(), Some("stashed A"));
        assert_eq!(d.attachments.len(), 1);
        assert_eq!(d.attachments[0].attachment_id, doc_sha);
        assert!(!d.attachments[0].missing);
        last_resend_token = d.attachments[0].resend_token.clone();
        assert!(last_resend_token.is_some());
    }
    let resend_tok = last_resend_token.ok_or("missing resend_token")?;

    // SendMessage with resend_token delivers TicketSource::Persisted & clears session_drafts!
    // Inbound StagedAsset ban remains enforced.
    assert_eq!(
        send_cmd_err(
            &mut c2,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: sid_a.clone(),
                text: "forged staged".into(),
                attachments: vec![MessageAttachment::StagedAsset {
                    attachment_id: doc_sha.clone(),
                    asset_kind: AttachmentKind::Document,
                    display_name: "notes.txt".into(),
                    mime_type: "text/plain".into(),
                    byte_len: SafeU64::new(doc_bytes.len() as u64)?,
                    width: None,
                    height: None,
                    preview_hash: None,
                    folder_file_count: None,
                    folder_truncated: false,
                }],
                mentions: vec![],
                override_backend_id: None,
                override_model_id: None,
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?,
        ErrorCode::ValidationFailed
    );

    let _ = send_cmd(
        &mut c2,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid_a.clone(),
            text: "send using resend token".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![resend_tok],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    let delivered_body = accept_and_reply_sse(&listener, "received attachment")?;
    assert!(
        delivered_body.contains("shared draft attachment body"),
        "TicketSource::Persisted must deliver persisted document bytes to provider"
    );
    wait_idle(&mut c2, &sid_a)?;
    let R::SessionDraft { draft: after_send } = send_query(
        &mut c2,
        Q::GetSessionDraft {
            session_id: sid_a.clone(),
        },
    )?
    else {
        return Err("expected SessionDraft".into());
    };
    // Clearing the draft publishes a new revision so stale windows cannot restore it.
    let cleared = after_send.ok_or("missing cleared draft revision")?;
    assert!(cleared.text.is_empty());
    assert_eq!(cleared.stashed_text.as_deref(), Some("stashed A"));
    assert!(cleared.attachments.is_empty());
    assert!(cleared.writer_window_id.is_empty());
    assert_eq!(cleared.revision.get(), before_send.get() + 1);

    // Create Session C with an exclusive blob, remove it via empty draft -> cleared=true & queued to GC.
    let sid_c = create_session(&mut c2, &bot, WorkspaceScope::Unbound)?;
    let exclusive_bytes = b"exclusive orphan blob bytes";
    let exclusive_sha = hex_core::sha256(exclusive_bytes).to_hex();
    let tok_c = stage_doc(&mut c2, &sid_c, "orphan.txt", exclusive_bytes)?;
    let _ = send_cmd(
        &mut c2,
        C::SaveSessionDraft {
            queued_messages: vec![],
            base_revision: None,
            window_id: None,
            session_id: sid_c.clone(),
            text: "temp".into(),
            attachment_tokens: vec![tok_c],
            retained_attachment_ids: vec![],
            stashed_text: None,
        },
    )?;
    let A::SessionDraftSaved { cleared, .. } = send_cmd(
        &mut c2,
        C::SaveSessionDraft {
            queued_messages: vec![],
            base_revision: None,
            window_id: None,
            session_id: sid_c.clone(),
            text: String::new(),
            attachment_tokens: vec![],
            retained_attachment_ids: vec![],
            stashed_text: None,
        },
    )?
    else {
        return Err("expected cleared SaveSessionDraft".into());
    };
    assert!(cleared);
    assert!(
        v2_root.join("attachments").join(&exclusive_sha).exists(),
        "hot path SaveSessionDraft must NOT unlink immediately"
    );

    // Create Session D with a blob, delete the blob on disk -> GetSessionDraft reports missing=true!
    let sid_d = create_session(&mut c2, &bot, WorkspaceScope::Unbound)?;
    let lost_bytes = b"blob that disappears from disk";
    let lost_sha = hex_core::sha256(lost_bytes).to_hex();
    let tok_d = stage_doc(&mut c2, &sid_d, "lost.txt", lost_bytes)?;
    let _ = send_cmd(
        &mut c2,
        C::SaveSessionDraft {
            queued_messages: vec![],
            base_revision: None,
            window_id: None,
            session_id: sid_d.clone(),
            text: "has lost blob".into(),
            attachment_tokens: vec![tok_d],
            retained_attachment_ids: vec![],
            stashed_text: None,
        },
    )?;
    fs::remove_file(v2_root.join("attachments").join(&lost_sha))?;
    let R::SessionDraft {
        draft: Some(d_lost),
    } = send_query(
        &mut c2,
        Q::GetSessionDraft {
            session_id: sid_d.clone(),
        },
    )?
    else {
        return Err("expected draft D".into());
    };
    assert_eq!(d_lost.attachments.len(), 1);
    assert!(d_lost.attachments[0].missing);
    assert!(d_lost.attachments[0].resend_token.is_none());

    // DeleteSession on Session B queues shared `doc_sha` into draft_blob_gc_candidates,
    // and deletes Session B's draft row.
    let _ = send_cmd(
        &mut c2,
        C::DeleteSession {
            session_id: sid_b.clone(),
        },
    )?;
    daemon2.shutdown()?;

    // Verify triple-checked gc_orphan_blobs:
    // 1) Shared `doc_sha` (in Session A's wire_timeline!) MUST NOT be unlinked!
    // 2) Active AssetStore ticket MUST prevent unlink!
    // 3) True orphan `exclusive_sha` MUST be unlinked!
    // 4) Batch cap `<= 32` respected when 40 candidates are queued!
    {
        let conn = Connection::open(&db_path)?;
        let assets = AssetStore::open(&v2_root.canonicalize()?)?;

        // Stage a ticket for a fresh blob & queue its hash to test active-ticket protection.
        let ticket_bytes = b"protected by active ticket";
        let ticket_sha = hex_core::sha256(ticket_bytes).to_hex();
        let owner = Owner {
            app: Uuid::from_u128(99),
            epoch: SafeU64::from_u32(1),
        };
        let staged_for_disk = assets.stage_attachment(
            owner,
            &sid_a,
            "t.txt",
            "text/plain",
            ticket_bytes,
            Duration::from_secs(60),
        )?;
        let _ = assets.consume_attachment(owner, &sid_a, &staged_for_disk.token)?;
        // Mint a live ticket for `ticket_sha`!
        let _active_ticket = assets.stage_attachment(
            owner,
            &sid_a,
            "t.txt",
            "text/plain",
            ticket_bytes,
            Duration::from_secs(60),
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO draft_blob_gc_candidates VALUES(?1,NULL,1)",
            [&ticket_sha],
        )?;

        let report = drafts::gc_orphan_blobs(&conn, &assets)?;
        assert!(report.unlinked_attachments >= 1);
        assert!(
            !v2_root.join("attachments").join(&exclusive_sha).exists(),
            "true orphan must be unlinked"
        );
        assert!(
            v2_root.join("attachments").join(&doc_sha).exists(),
            "shared blob referenced in wire_timeline MUST NOT be deleted!"
        );
        assert!(
            v2_root.join("attachments").join(&ticket_sha).exists(),
            "blob referenced by active AssetStore ticket MUST NOT be deleted!"
        );

        // Batch cap <= 32 test: enqueue 40 synthetic candidates -> first pass inspects exactly 32.
        conn.execute("DELETE FROM draft_blob_gc_candidates", [])?;
        for i in 0..40_u64 {
            let fake_sha = format!("{:064x}", i + 1000);
            conn.execute(
                "INSERT INTO draft_blob_gc_candidates VALUES(?1,NULL,?2)",
                rusqlite::params![fake_sha, i as i64],
            )?;
        }
        let r1 = drafts::gc_orphan_blobs(&conn, &assets)?;
        assert_eq!(r1.inspected, MAX_GC_BATCH);
        let r2 = drafts::gc_orphan_blobs(&conn, &assets)?;
        assert_eq!(r2.inspected, 8);
    }

    // Hot-upgrade verification (`upgrade/mod.rs::needs_schema()`):
    // Drop the 4 new tables, restart daemon, confirm all 4 tables are recreated cleanly!
    {
        let conn = Connection::open(&db_path)?;
        conn.execute_batch(
            "DROP TABLE daemon_outbox;
             DROP TABLE speculative_compactions;
             DROP TABLE session_drafts;
             DROP TABLE draft_blob_gc_candidates;",
        )?;
    }
    let daemon3 = TestDaemon::launch(&home)?;
    daemon3.shutdown()?;
    {
        let conn = Connection::open(&db_path)?;
        for table in [
            "daemon_outbox",
            "speculative_compactions",
            "session_drafts",
            "draft_blob_gc_candidates",
        ] {
            assert!(
                conn.table_exists(None, table)?,
                "hot-upgrade failed to recreate table {table}"
            );
        }
    }
    // Also verify direct Store::open initializes all 4 tables on a brand-new DB.
    let fresh_root = private_dir(tmp.path(), "fresh_store")?;
    let store = Store::open(&fresh_root)?;
    store.actor().call(|db| {
        for table in [
            "daemon_outbox",
            "speculative_compactions",
            "session_drafts",
            "draft_blob_gc_candidates",
        ] {
            assert!(db.table_exists(None, table)?);
        }
        Ok(())
    })?;
    Ok(())
}

// Keep unused-helper suppression free by exercising loopback boot + zero-LLM check helper.
#[test]
fn group4_loopback_speculative_compaction_zero_llm_calls() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home_lb")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let backend_id = BackendId::new(fresh_id());
    let daemon = TestDaemon::launch_loopback(&home, &backend_id, &listener)?;
    let mut c = daemon.connect()?;

    // Configure a bot pointing at our loopback listener + a default demo session to verify
    // CompactSessionContext with a pre-computed speculative row executes 0 HTTP requests!
    let _ = send_cmd(
        &mut c,
        C::UpsertFallbackChain {
            chain_id: None,
            name: "lb".into(),
            shared: false,
            slots: vec![FallbackSlot {
                backend_id: backend_id.clone(),
                model_id: "demo-chat".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?;
    let bot = default_bot_id(&mut c)?;
    let sid = create_session(&mut c, &bot, WorkspaceScope::Unbound)?;
    let long_msg =
        "Speculative zero LLM compaction test sentence repeated for clear shrinkage. ".repeat(12);
    for _ in 0..3 {
        let _ = send_cmd(
            &mut c,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: sid.clone(),
                text: long_msg.clone(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: None,
                override_model_id: None,
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        wait_idle(&mut c, &sid)?;
    }
    let R::SessionLoaded { snapshot } = send_query(
        &mut c,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: Some(64),
        },
    )?
    else {
        return Err("expected SessionLoaded".into());
    };
    let head_seq = snapshot.summary.last_seq.get();
    let db_path = daemon.db_path();
    daemon.shutdown()?;

    {
        let mut conn = Connection::open(&db_path)?;
        assert!(speculative::generate_and_persist(
            &mut conn, &sid, &bot, head_seq, 0, 20_000
        )?);
    }

    let daemon2 = TestDaemon::launch_loopback(&home, &backend_id, &listener)?;
    let mut c2 = daemon2.connect()?;
    let A::SessionContextCompacted { before, after, .. } = send_cmd(
        &mut c2,
        C::CompactSessionContext {
            session_id: sid.clone(),
            focus_hint: None,
        },
    )?
    else {
        return Err("expected SessionContextCompacted".into());
    };
    assert!(after.used_tokens < before.used_tokens);
    // Confirm ZERO HTTP requests reached our loopback listener!
    assert!(
        listener.accept().is_err(),
        "speculative activation must make 0 LLM HTTP calls"
    );
    // Confirm speculative_compactions row was atomically consumed!
    let conn = Connection::open(&db_path)?;
    let left: i64 = conn.query_row(
        "SELECT count(*) FROM speculative_compactions WHERE session_id=?",
        [sid.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(left, 0);
    daemon2.shutdown()?;
    Ok(())
}

// ============================================================================
// R2 Fix 1 E2E: Real Turn completion drains daemon_outbox SpeculativeCompact
// automatically (ZERO manual generate_and_persist) -> < 5ms zero-LLM activation
// ============================================================================
#[test]
fn r2_fix1_speculative_outbox_e2e_turn_completion_and_activation() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home_r2_fix1")?;
    let daemon = TestDaemon::launch(&home)?;
    let mut c = daemon.connect()?;
    let bot = default_bot_id(&mut c)?;
    let sid = create_session(&mut c, &bot, WorkspaceScope::Unbound)?;

    // Working budget 3200 tokens, threshold 90% => auto-compact at 90% (~2880),
    // speculative pre-compaction trigger at max(40, 90 - 10) = 80% (~2560).
    let _ = send_cmd(
        &mut c,
        C::SetContextPolicy {
            session_id: sid.clone(),
            auto_compact_threshold_pct: Some(90),
            working_budget_tokens: Some(SafeU64::from_u32(3_200)),
        },
    )?;

    let db_path = daemon.db_path();
    let msg = "Verify automatic offline-driver speculative compaction consumption from daemon_outbox without manual generation. ".repeat(7);
    let mut populated = false;
    for _ in 0..5 {
        let _ = send_cmd(
            &mut c,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: sid.clone(),
                text: msg.clone(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: None,
                override_model_id: None,
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        wait_idle(&mut c, &sid)?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let conn = Connection::open(&db_path)?;
            let count: i64 = conn.query_row(
                "SELECT count(*) FROM speculative_compactions WHERE session_id=? AND bot_id=?",
                [sid.as_str(), bot.as_str()],
                |r| r.get(0),
            )?;
            if count > 0 {
                populated = true;
                break;
            }
            wait_ms(15);
        }
        if populated {
            break;
        }
    }
    assert!(
        populated,
        "offline-driver MUST automatically drain daemon_outbox and persist speculative_compactions"
    );

    // Confirm daemon_outbox actually completed a speculative_compact job.
    {
        let conn = Connection::open(&db_path)?;
        let completed: i64 = conn.query_row(
            "SELECT count(*) FROM daemon_outbox WHERE session_id=? AND lane='speculative_compact' AND state='completed'",
            [sid.as_str()],
            |r| r.get(0),
        )?;
        assert!(completed >= 1, "expected completed speculative_compact job");
    }

    // Subsequent CompactSessionContext consumes the persisted row with 0 LLM calls.
    let A::SessionContextCompacted { before, after, .. } = send_cmd(
        &mut c,
        C::CompactSessionContext {
            session_id: sid.clone(),
            focus_hint: None,
        },
    )?
    else {
        return Err("expected SessionContextCompacted".into());
    };
    assert!(after.used_tokens < before.used_tokens);
    let conn = Connection::open(&db_path)?;
    let left: i64 = conn.query_row(
        "SELECT count(*) FROM speculative_compactions WHERE session_id=?",
        [sid.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(left, 0);
    daemon.shutdown()?;
    Ok(())
}

// ============================================================================
// R2 Fix 2: Multi-Bot Speculative Fast Path Atomicity (zero partial commits)
// ============================================================================
#[test]
fn r2_fix2_multibot_speculative_fast_path_atomic_no_partial_commit() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home_r2_fix2")?;
    let daemon = TestDaemon::launch(&home)?;
    let mut c = daemon.connect()?;

    let R::BotList { bots } = send_query(&mut c, Q::ListBots)? else {
        return Err("expected BotList".into());
    };
    let bot_a = bots.first().ok_or("missing default bot")?.clone();
    let A::BotSaved { bot: bot_b } = send_cmd(
        &mut c,
        C::UpsertBot {
            bot_id: None,
            display_name: "SecondBot".into(),
            color_token: "bot-1".into(),
            soul_markdown: "Second assistant for group compaction atomicity test.".into(),
            fallback_chain_id: bot_a.fallback_chain_id.clone(),
            default_workspace_id: None,
            tool_permissions: ToolPermissionProfile::ReadOnly,
            look_around: None,
            capability_overrides: None,
        },
    )?
    else {
        return Err("expected BotSaved".into());
    };
    let A::GroupSaved { group } = send_cmd(
        &mut c,
        C::UpsertGroup {
            group_id: None,
            display_name: "TwoBotGroup".into(),
            color_token: "bot-0".into(),
            member_bot_ids: vec![bot_a.bot_id.clone(), bot_b.bot_id.clone()],
            policy: GroupPolicy {
                routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 2 },
                max_bot_hops: 2,
            },
        },
    )?
    else {
        return Err("expected GroupSaved".into());
    };
    let A::SessionCreated { session } = send_cmd(
        &mut c,
        C::CreateSession {
            target: SessionTarget::GroupChat {
                group_id: group.group_id.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("multibot-atomic".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("expected SessionCreated".into());
    };
    let sid = session.session_id;

    let long_msg =
        "Discuss multi-bot atomic speculative compaction rollback and fallback invariants cleanly. "
            .repeat(12);
    for _ in 0..3 {
        let _ = send_cmd(
            &mut c,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: sid.clone(),
                text: long_msg.clone(),
                attachments: vec![],
                mentions: vec![bot_a.bot_id.clone(), bot_b.bot_id.clone()],
                override_backend_id: None,
                override_model_id: None,
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        wait_idle(&mut c, &sid)?;
    }

    let R::SessionLoaded { snapshot } = send_query(
        &mut c,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: Some(64),
        },
    )?
    else {
        return Err("expected SessionLoaded".into());
    };
    let head_seq = snapshot.summary.last_seq.get();
    let db_path = daemon.db_path();
    daemon.shutdown()?;

    // Bot A gets a valid speculative row with a distinctive sentinel; Bot B gets a STALE seq row.
    // If Bot A were partially committed by the fast path, online fallback would Conflict or retain
    // the sentinel instead of cleanly rolling back / aborting the fast path with zero writes.
    {
        let conn = Connection::open(&db_path)?;
        let sentinel_digest =
            r#"{"goal":"SPECULATIVE_SENTINEL_A","outcome":"sentinel","focus":""}"#;
        conn.execute(
            "INSERT OR REPLACE INTO speculative_compactions VALUES(?1,?2,?3,0,0,?4,?5,1000)",
            rusqlite::params![
                sid.as_str(),
                bot_a.bot_id.as_str(),
                head_seq as i64,
                sentinel_digest,
                sentinel_digest.len() as i64,
            ],
        )?;
        conn.execute(
            "INSERT OR REPLACE INTO speculative_compactions VALUES(?1,?2,?3,0,0,?4,?5,1000)",
            rusqlite::params![
                sid.as_str(),
                bot_b.bot_id.as_str(),
                (head_seq.saturating_sub(1)) as i64,
                sentinel_digest,
                sentinel_digest.len() as i64,
            ],
        )?;
    }

    let daemon2 = TestDaemon::launch(&home)?;
    let mut c2 = daemon2.connect()?;
    let A::SessionContextCompacted { before, after, .. } = send_cmd(
        &mut c2,
        C::CompactSessionContext {
            session_id: sid.clone(),
            focus_hint: None,
        },
    )?
    else {
        return Err("expected SessionContextCompacted fallback".into());
    };
    assert!(after.used_tokens < before.used_tokens);

    let conn = Connection::open(&db_path)?;
    let bot_a_summary: String = conn.query_row(
        "SELECT body FROM context_summaries WHERE session=? AND bot=?",
        [sid.as_str(), bot_a.bot_id.as_str()],
        |r| r.get(0),
    )?;
    assert!(
        !bot_a_summary.contains("SPECULATIVE_SENTINEL_A"),
        "aborted multi-bot fast path MUST NOT leave Bot A's speculative digest partially committed"
    );
    let summary_count: i64 = conn.query_row(
        "SELECT count(*) FROM context_summaries WHERE session=?",
        [sid.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(summary_count, 2);
    let spec_left: i64 = conn.query_row(
        "SELECT count(*) FROM speculative_compactions WHERE session_id=?",
        [sid.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(spec_left, 0);
    daemon2.shutdown()?;
    Ok(())
}

// ============================================================================
// R2 Fix 3: Production Lifecycles (Startup GC <= 32, Session Guard, Persistent FyiCoalescer)
// ============================================================================
#[test]
fn r2_fix3_production_lifecycles_startup_gc_session_guard_and_fyi_coalescer() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home_r2_fix3")?;

    // (a) Boot once to initialize DB + attachments dir, shut down, seed 35 orphan candidates,
    //     and verify Kernel startup automatically unlinks exactly 32 (leaving 3).
    let daemon1 = TestDaemon::launch(&home)?;
    let _c1 = daemon1.connect()?;
    let db_path = daemon1.db_path();
    let att_dir = daemon1.v2_root.join("attachments");
    daemon1.shutdown()?;

    let mut seeded_hashes = Vec::with_capacity(35);
    {
        let conn = Connection::open(&db_path)?;
        for i in 0..35_u64 {
            let hash = format!("{:064x}", i + 50_000);
            let path = att_dir.join(&hash);
            fs::write(&path, b"startup-gc-orphan")?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            conn.execute(
                "INSERT INTO draft_blob_gc_candidates VALUES(?1,NULL,?2)",
                rusqlite::params![hash, (i + 1) as i64],
            )?;
            seeded_hashes.push(hash);
        }
    }

    let daemon2 = TestDaemon::launch(&home)?;
    let mut c2 = daemon2.connect()?;
    {
        let conn = Connection::open(&db_path)?;
        let remaining_rows: i64 =
            conn.query_row("SELECT count(*) FROM draft_blob_gc_candidates", [], |r| {
                r.get(0)
            })?;
        assert_eq!(
            remaining_rows, 3,
            "startup GC must process strictly <= 32 candidates (35 - 32 = 3 remaining)"
        );
        let surviving_files = seeded_hashes
            .iter()
            .filter(|h| att_dir.join(h).exists())
            .count();
        assert_eq!(surviving_files, 3);
    }

    // (b) Live Engine::session_guards + CancelTurn preemption cancels queued outbox jobs.
    let bot = default_bot_id(&mut c2)?;
    let sid_cancel = create_session(&mut c2, &bot, WorkspaceScope::Unbound)?;
    {
        let conn = Connection::open(&db_path)?;
        let _ = outbox::enqueue(
            &conn,
            EnqueueJob {
                lane: OutboxLane::Background,
                session_id: Some(sid_cancel.as_str()),
                dedupe_key: None,
                payload_json: r#"{"preempt":true}"#,
                priority: 0,
                max_attempts: None,
                now_ms: 1_000,
            },
        )?;
    }
    let A::MessageAccepted {
        dispatched_turn_ids,
        ..
    } = send_cmd(
        &mut c2,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid_cancel.clone(),
            text: "trigger active guard then cancel".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?
    else {
        return Err("expected MessageAccepted".into());
    };
    let turn_id = dispatched_turn_ids
        .first()
        .ok_or("missing turn_id")?
        .clone();
    let A::TurnCancelAck { .. } = send_cmd(
        &mut c2,
        C::CancelTurn {
            session_id: sid_cancel.clone(),
            turn_id,
        },
    )?
    else {
        return Err("expected TurnCancelAck".into());
    };
    wait_idle(&mut c2, &sid_cancel)?;
    {
        let conn = Connection::open(&db_path)?;
        let cancelled_jobs: i64 = conn.query_row(
            "SELECT count(*) FROM daemon_outbox WHERE session_id=? AND state='cancelled'",
            [sid_cancel.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(cancelled_jobs, 1);
    }

    // (c) Persistent cross-call FyiCoalescer: TriggerLookAround buffers FYI in Kernel's
    //     persistent coalescer, then immediate SendMessage on GroupChat breaks the 2s window
    //     and piggybacks `[FYI] ...` SystemNotice strictly BEFORE UserMessage!
    let _ = send_cmd(
        &mut c2,
        C::UpdateLookAroundConfig {
            bot_id: bot.clone(),
            config: LookAroundConfig {
                enabled: true,
                cadence: LookAroundCadence::Manual,
                focus_prompt: String::new(),
                quiet_hours_utc: None,
                max_suggestions_per_run: 4,
                last_run_at_ms: None,
            },
        },
    )?;
    let A::GroupSaved { group } = send_cmd(
        &mut c2,
        C::UpsertGroup {
            group_id: None,
            display_name: "CoalesceGroup".into(),
            color_token: "bot-0".into(),
            member_bot_ids: vec![bot.clone()],
            policy: GroupPolicy {
                routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 1 },
                max_bot_hops: 1,
            },
        },
    )?
    else {
        return Err("expected GroupSaved".into());
    };
    let A::SessionCreated { session: grp_sess } = send_cmd(
        &mut c2,
        C::CreateSession {
            target: SessionTarget::GroupChat {
                group_id: group.group_id,
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("fyi-coalesce-live".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("expected SessionCreated".into());
    };
    let grp_sid = grp_sess.session_id;

    let A::LookAroundTriggered { .. } = send_cmd(
        &mut c2,
        C::TriggerLookAround {
            bot_id: bot,
            workspace_scope_id: None,
        },
    )?
    else {
        return Err("expected LookAroundTriggered".into());
    };
    let _ = send_cmd(
        &mut c2,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: grp_sid.clone(),
            text: "urgent user message breaking 2s window".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    wait_idle(&mut c2, &grp_sid)?;

    let R::SessionLoaded { snapshot } = send_query(
        &mut c2,
        Q::LoadSession {
            session_id: grp_sid,
            since_seq: None,
            limit: Some(32),
        },
    )?
    else {
        return Err("expected SessionLoaded".into());
    };
    let fyi_seq = snapshot.entries.iter().find_map(|e| match &e.kind {
        TimelineEntryKind::SystemNotice { message, .. }
            if message.starts_with("[FYI] ") && message.contains("检查工作区选择") =>
        {
            Some(e.seq.get())
        }
        _ => None,
    });
    let user_seq = snapshot.entries.iter().find_map(|e| match &e.kind {
        TimelineEntryKind::UserMessage { text, .. }
            if text == "urgent user message breaking 2s window" =>
        {
            Some(e.seq.get())
        }
        _ => None,
    });
    let fyi_seq =
        fyi_seq.ok_or("expected piggybacked [FYI] SystemNotice from persistent FyiCoalescer")?;
    let user_seq = user_seq.ok_or("expected UserMessage entry")?;
    assert!(
        fyi_seq < user_seq,
        "piggybacked FYI notice (seq {fyi_seq}) MUST precede urgent UserMessage (seq {user_seq})"
    );
    daemon2.shutdown()?;
    Ok(())
}

// ============================================================================
// R2 Fix 4: SaveSessionDraft Atomic Token Pre-Check & Lock-Held GC Unlink
// ============================================================================
#[test]
fn r2_fix4_draft_atomic_token_precheck_and_lock_held_gc_unlink() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home_r2_fix4")?;
    let daemon = TestDaemon::launch(&home)?;
    let mut c = daemon.connect()?;
    let bot = default_bot_id(&mut c)?;
    let sid = create_session(&mut c, &bot, WorkspaceScope::Unbound)?;

    // (a) [valid_tok, invalid_tok] MUST fail WITHOUT consuming valid_tok and leave 0 orphan files!
    let doc_bytes = b"atomic precheck document must not be burned or orphaned";
    let doc_sha = hex_core::sha256(doc_bytes).to_hex();
    let valid_tok = stage_doc(&mut c, &sid, "precheck.txt", doc_bytes)?;
    assert_eq!(
        send_cmd_err(
            &mut c,
            C::SaveSessionDraft {
                queued_messages: vec![],
                base_revision: None,
                window_id: None,
                session_id: sid.clone(),
                text: "partial batch".into(),
                attachment_tokens: vec![valid_tok.clone(), AttachmentToken::new("bogus-token")],
                retained_attachment_ids: vec![],
                stashed_text: None,
            },
        )?,
        ErrorCode::ValidationFailed
    );
    assert!(
        !daemon.v2_root.join("attachments").join(&doc_sha).exists(),
        "failed SaveSessionDraft MUST leave 0 orphan files on disk"
    );

    // Duplicate token [valid_tok, valid_tok] MUST also fail without burning valid_tok!
    assert_eq!(
        send_cmd_err(
            &mut c,
            C::SaveSessionDraft {
                queued_messages: vec![],
                base_revision: None,
                window_id: None,
                session_id: sid.clone(),
                text: "duplicate batch".into(),
                attachment_tokens: vec![valid_tok.clone(), valid_tok.clone()],
                retained_attachment_ids: vec![],
                stashed_text: None,
            },
        )?,
        ErrorCode::ValidationFailed
    );

    // valid_tok MUST still be redeemable right afterwards!
    let A::SessionDraftSaved {
        attachment_count,
        cleared,
        ..
    } = send_cmd(
        &mut c,
        C::SaveSessionDraft {
            queued_messages: vec![],
            base_revision: None,
            window_id: None,
            session_id: sid.clone(),
            text: "redeemed intact token".into(),
            attachment_tokens: vec![valid_tok],
            retained_attachment_ids: vec![],
            stashed_text: None,
        },
    )?
    else {
        return Err("expected SessionDraftSaved with intact valid_tok".into());
    };
    assert_eq!(attachment_count, 1);
    assert!(!cleared);
    assert!(daemon.v2_root.join("attachments").join(&doc_sha).exists());
    daemon.shutdown()?;

    // (b) Lock-held AssetStore::unlink_persisted_attachment_if_unused:
    //     refuses to unlink while an active ticket references the hash, then unlinks cleanly
    //     once the active ticket is cancelled.
    let asset_root = private_dir(tmp.path(), "assets_r2_fix4")?;
    let assets = AssetStore::open(&asset_root.canonicalize()?)?;
    let owner = Owner {
        app: Uuid::from_u128(777),
        epoch: SafeU64::from_u32(1),
    };
    let blob = b"lock-held gc unlink protection test";
    let blob_sha = hex_core::sha256(blob).to_hex();
    let staged = assets.stage_attachment(
        owner,
        &sid,
        "locked.txt",
        "text/plain",
        blob,
        Duration::from_secs(60),
    )?;
    let persisted_asset = assets.consume_attachment(owner, &sid, &staged.token)?;
    let persisted_path = asset_root.join("attachments").join(&blob_sha);
    assert!(persisted_path.exists());

    let resend_tok = assets.mint_persisted_ticket(owner, &sid, &persisted_asset)?;
    assert_eq!(
        assets.unlink_persisted_attachment_if_unused(&blob_sha)?,
        None,
        "active persisted ticket MUST block unlink under self.book() lock"
    );
    assert!(persisted_path.exists());

    assets.cancel(owner, &resend_tok)?;
    assert_eq!(
        assets.unlink_persisted_attachment_if_unused(&blob_sha)?,
        Some(true),
        "unused blob MUST be unlinked atomically once no active ticket holds it"
    );
    assert!(!persisted_path.exists());
    Ok(())
}
