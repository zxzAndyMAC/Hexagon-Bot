//! Wave 3.4A Stage 2 Package 2 offline deterministic regression suite:
//! - Storage summary & allowlisted cleanup (DB/ledger/active-snapshot protection + symlink guard)
//! - Unified redacted audit log pagination (48 KiB budget, UTF-8 truncation, DeleteSession preservation)
//! - Zero-secret config backup export & fail-closed preview/import (secret rejection + host approval receipt)
//! - Read-only ecosystem config scan & gated import (zero-leak placeholders + original file immutability)
//! - Custom slash command discovery & `$ARGUMENTS` expansion (`.hexignore` + redaction + 24 KiB cap)
//! - `cli.sock` read-only `GetStorageSummary` / `QueryAuditLog` & `ResolveWorkspaceTarget` root dir

use std::{
    fs,
    io::{Read, Write},
    os::unix::{fs::symlink, net::UnixStream},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use hex_daemon::{
    auth::AppKey,
    scm::ShadowCheckpointStore,
    transport::{Client, HostServices, Request, serve_host},
};
use hex_protocol::{
    AppSettings, ApprovalReceiptId, AuditEventCategory, AuditLogFilter, ClientFrame,
    CommandRequest as C, CommandResponse as A, ConfigImportMode, EcosystemDiffStatus,
    EcosystemImportItem, EcosystemItemKind, ErrorCode, QueryRequest as Q, QueryResponse as R,
    RequestId, ServerFrame, SessionId, SessionTarget, StorageBucketKind, StorageCleanupTarget,
    WorkspaceScopeId,
};
use ring::digest::{SHA256, digest as ring_sha256};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn rid() -> RequestId {
    RequestId::new(Uuid::now_v7().to_string())
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let d = ring_sha256(&SHA256, data);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn json_digest(v: &impl serde::Serialize) -> Result<[u8; 32], Box<dyn std::error::Error>> {
    Ok(sha256_bytes(&serde_json::to_vec(v)?))
}

struct DaemonHarness {
    _tmp: tempfile::TempDir,
    data_root: PathBuf,
    run_root: PathBuf,
    home_dir: PathBuf,
    client: Client,
    handle: Option<thread::JoinHandle<hex_daemon::Result<()>>>,
}

impl DaemonHarness {
    fn start(
        setup_home: impl FnOnce(&Path) -> TestResult,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let data_root = tmp.path().join("v2");
        let run_root = data_root.join("run");
        let home_dir = tmp.path().join("home");
        fs::create_dir_all(&run_root)?;
        fs::create_dir_all(&home_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&run_root, fs::Permissions::from_mode(0o700))?;
        }
        setup_home(&home_dir)?;
        let key = [0x34u8; 32];
        let run_clone = run_root.clone();
        let home_clone = home_dir.clone();
        let handle = thread::spawn(move || {
            serve_host(
                &run_clone,
                key,
                HostServices::default().with_home_dir(home_clone),
            )
        });
        let sock = run_root.join("daemon.sock");
        let deadline = Instant::now() + Duration::from_secs(6);
        let client = loop {
            match Client::connect(&sock, &AppKey::new(key)) {
                Ok(c) => break c,
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(15)),
                Err(e) => return Err(e.into()),
            }
        };
        Ok(Self {
            _tmp: tmp,
            data_root,
            run_root,
            home_dir,
            client,
            handle: Some(handle),
        })
    }

    fn query(&mut self, query: Q) -> Result<R, Box<dyn std::error::Error>> {
        match self.client.ping(ClientFrame::Query {
            request_id: rid(),
            query,
        })? {
            ServerFrame::QueryResult { result, .. } => Ok(result),
            other => Err(format!("expected QueryResult, got {other:?}").into()),
        }
    }

    fn query_frame(&mut self, query: Q) -> Result<ServerFrame, Box<dyn std::error::Error>> {
        Ok(self.client.ping(ClientFrame::Query {
            request_id: rid(),
            query,
        })?)
    }

    fn command(&mut self, command: C) -> Result<A, Box<dyn std::error::Error>> {
        match self.client.ping(ClientFrame::Command {
            request_id: rid(),
            command,
        })? {
            ServerFrame::CommandAck { result, .. } => Ok(result),
            other => Err(format!("expected CommandAck, got {other:?}").into()),
        }
    }

    fn command_frame(&mut self, command: C) -> Result<ServerFrame, Box<dyn std::error::Error>> {
        Ok(self.client.ping(ClientFrame::Command {
            request_id: rid(),
            command,
        })?)
    }

    fn attest(
        &mut self,
        kind: &str,
        target_id: String,
        resource_digest: [u8; 32],
        expected_rev_or_pin: String,
        decision_digest: [u8; 32],
    ) -> Result<ApprovalReceiptId, Box<dyn std::error::Error>> {
        match self.client.request(&Request::AttestHumanApproval {
            kind: kind.to_owned(),
            target_id,
            resource_digest,
            expected_rev_or_pin,
            decision_digest,
        })? {
            hex_daemon::transport::Reply::ApprovalAttested(id) => {
                Ok(ApprovalReceiptId::new(id.to_string()))
            }
            _ => Err("attest rejected".into()),
        }
    }

    fn bind_workspace(
        &mut self,
        dir: &Path,
    ) -> Result<(hex_protocol::WorkspaceScope, WorkspaceScopeId), Box<dyn std::error::Error>> {
        let A::WorkspaceBound { scope } = self.command(C::BindWorkspacePath {
            raw_path: dir.to_str().ok_or("utf8")?.to_owned(),
        })?
        else {
            return Err("expected WorkspaceBound".into());
        };
        let id = scope.scope_id().ok_or("scope_id")?.clone();
        Ok((scope, id))
    }

    fn create_session(
        &mut self,
        scope: hex_protocol::WorkspaceScope,
    ) -> Result<SessionId, Box<dyn std::error::Error>> {
        let R::BotList { mut bots } = self.query(Q::ListBots)? else {
            return Err("expected BotList".into());
        };
        let A::SessionCreated { session } = self.command(C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bots.remove(0).bot_id,
            },
            workspace: scope,
            title: Some("w34a-test".into()),
            is_instant: false,
        })?
        else {
            return Err("expected SessionCreated".into());
        };
        Ok(session.session_id)
    }

    fn db_path(&self) -> PathBuf {
        let modern = self.data_root.join("db").join("main.sqlite");
        if modern.exists() {
            modern
        } else {
            self.run_root.join("main.sqlite")
        }
    }
}

impl Drop for DaemonHarness {
    fn drop(&mut self) {
        let _ = self.client.request(&Request::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn cli_roundtrip(
    sock_path: &Path,
    frame: &ClientFrame,
) -> Result<ServerFrame, Box<dyn std::error::Error>> {
    let mut stream = UnixStream::connect(sock_path)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let payload = serde_json::to_vec(frame)?;
    let mut wire = Vec::with_capacity(4 + payload.len());
    wire.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    wire.extend_from_slice(&payload);
    stream.write_all(&wire)?;
    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr)?;
    let len = u32::from_be_bytes(hdr) as usize;
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf)?;
    Ok(serde_json::from_slice(&buf)?)
}

#[test]
fn storage_summary_and_allowlisted_cleanup_protects_db_snapshots_and_symlinks() -> TestResult {
    let mut h = DaemonHarness::start(|_| Ok(()))?;
    // Bind a real workspace and create an active checkpoint repo + a stale checkpoint repo.
    let ws_dir = h._tmp.path().join("workspace_a");
    fs::create_dir_all(&ws_dir)?;
    let ws_user_file = ws_dir.join("keep_me.txt");
    fs::write(&ws_user_file, "precious user work")?;
    let (_scope, _scope_id) = h.bind_workspace(&ws_dir)?;
    let active_ckpt = ShadowCheckpointStore::repo_path(&h.data_root, &ws_dir)?;
    fs::create_dir_all(&active_ckpt)?;
    fs::write(active_ckpt.join("HEAD"), "ref: refs/heads/main\n")?;
    let stale_ckpt = h
        .data_root
        .join("checkpoints")
        .join("0000000000000000000000000000dead.git");
    fs::create_dir_all(&stale_ckpt)?;
    fs::write(stale_ckpt.join("stale.pack"), vec![b'x'; 2048])?;

    // Populate spool + symlink escape trap pointing outside data_root.
    let outside_victim = h._tmp.path().join("outside_victim.txt");
    fs::write(&outside_victim, "do not delete via symlink")?;
    fs::create_dir_all(h.data_root.join("spool"))?;
    fs::write(
        h.data_root.join("spool").join("chunk1.bin"),
        vec![b'a'; 1024],
    )?;
    symlink(
        &outside_victim,
        h.data_root.join("spool").join("escape_link"),
    )?;

    // Populate snapshots: active (referenced in upgrade-state.json), latest, and old.
    let snaps = h.data_root.join("snapshots");
    let snap_old = snaps.join("v0-1000");
    let snap_active = snaps.join("v1-2000");
    let snap_latest = snaps.join("v2-9999");
    for (dir, payload) in [
        (&snap_old, vec![1u8; 512]),
        (&snap_active, vec![2u8; 512]),
        (&snap_latest, vec![3u8; 512]),
    ] {
        fs::create_dir_all(dir)?;
        fs::write(dir.join("main.sqlite"), payload)?;
    }
    let state_json = serde_json::json!({
        "schema_version": 1,
        "phase": "TrialPrepared",
        "candidate_ver": "0.9.9",
        "from_ver": "0.1.0",
        "snapshot_dir": "v1-2000",
        "manifest_sha256": "0000000000000000000000000000000000000000000000000000000000000000"
    });
    fs::write(
        h.run_root.join("upgrade-state.json"),
        serde_json::to_vec(&state_json)?,
    )?;

    // Orphan asset + managed debug log segment (mode 0700/0600 under run_root/logs).
    fs::create_dir_all(h.data_root.join("assets"))?;
    fs::write(
        h.data_root.join("assets").join("orphan_blob.bin"),
        vec![9u8; 768],
    )?;
    {
        use std::os::unix::fs::PermissionsExt;
        let log_root = h.run_root.join("logs");
        let log_global = log_root.join("global");
        let log_ws = log_root.join("workspaces");
        for d in [&log_root, &log_global, &log_ws] {
            fs::create_dir_all(d)?;
            fs::set_permissions(d, fs::Permissions::from_mode(0o700))?;
        }
        let seg = log_global.join("current.jsonl");
        fs::write(&seg, "{\"ok\":true}\n")?;
        fs::set_permissions(&seg, fs::Permissions::from_mode(0o600))?;
    }

    let R::StorageSummary { summary: before } = h.query(Q::GetStorageSummary)? else {
        return Err("expected StorageSummary".into());
    };
    assert_eq!(before.buckets.len(), 6);
    assert!(before.reclaimable_bytes.get() <= before.total_bytes.get());
    for b in &before.buckets {
        assert!(b.reclaimable_bytes.get() <= b.bytes.get());
    }
    let spool_b = before
        .buckets
        .iter()
        .find(|b| b.kind == StorageBucketKind::Spool)
        .ok_or("spool bucket")?;
    assert_eq!(spool_b.bytes.get(), 1024);
    assert_eq!(spool_b.file_count, 1);

    let A::StorageCleaned {
        freed_bytes,
        removed_files,
        summary: after,
    } = h.command(C::CleanStorage {
        targets: vec![
            StorageCleanupTarget::SpoolCache,
            StorageCleanupTarget::OldSnapshots,
            StorageCleanupTarget::DebugLogs,
            StorageCleanupTarget::OrphanAssets,
            StorageCleanupTarget::StaleCheckpoints,
            StorageCleanupTarget::IncrementalVacuum,
        ],
    })?
    else {
        return Err("expected StorageCleaned".into());
    };
    assert!(freed_bytes.get() >= 1024 + 512 + 768 + 2048);
    assert!(removed_files >= 4);
    assert!(after.reclaimable_bytes.get() <= after.total_bytes.get());

    // Protections verified:
    assert_eq!(
        fs::read_to_string(&outside_victim)?,
        "do not delete via symlink"
    );
    assert_eq!(fs::read_to_string(&ws_user_file)?, "precious user work");
    assert!(
        active_ckpt.join("HEAD").exists(),
        "active workspace checkpoint must remain"
    );
    assert!(!stale_ckpt.exists(), "stale checkpoint must be removed");
    assert!(!snap_old.exists(), "old snapshot must be removed");
    assert!(
        snap_active.join("main.sqlite").exists(),
        "active snapshot must remain"
    );
    assert!(
        snap_latest.join("main.sqlite").exists(),
        "latest snapshot must remain"
    );
    assert!(h.db_path().exists(), "main.sqlite must never be deleted");

    // Audit record must have been appended for cleanup.
    let R::AuditLogPage { entries, .. } = h.query(Q::QueryAuditLog {
        filter: AuditLogFilter {
            category: Some(AuditEventCategory::StorageCleanup),
            session_id: None,
            search: None,
        },
        before_ms: None,
        limit: 10,
    })?
    else {
        return Err("expected AuditLogPage".into());
    };
    assert!(
        entries
            .iter()
            .any(|e| e.category == AuditEventCategory::StorageCleanup)
    );
    Ok(())
}

#[test]
fn audit_log_union_redaction_budget_and_delete_session_preservation() -> TestResult {
    let mut h = DaemonHarness::start(|_| Ok(()))?;
    let sid = h.create_session(hex_protocol::WorkspaceScope::Unbound)?;

    // Seed rows across app_audit_events, guardian_reviews, tool_approvals directly in SQLite.
    let db = rusqlite::Connection::open(h.db_path())?;
    db.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let long_cjk = "测试审计详情".repeat(80); // > 384 bytes multibyte UTF-8
    let secret_str = "token sk-ant-api03-1234567890abcdef1234567890abcdef in /Users/alice/private";
    db.execute(
        "INSERT INTO app_audit_events VALUES(?1,'security_settings','high',?2,?3,?4,'applied',?5)",
        rusqlite::params![
            "audit-preserve-1",
            sid.as_str(),
            format!("Settings changed {}", "标题".repeat(40)),
            format!("{secret_str} {long_cjk}"),
            2_000_000_000_000_i64
        ],
    )?;
    db.execute(
        "INSERT INTO guardian_reviews VALUES('rev-1',?1,'turn-1','tc-1','shell','workspace_auto','deadbeef','rules','deny_policy','blocked sk-ant-api03-abcdef1234567890abcdef1234567890',12,0,1900000000000)",
        [sid.as_str()],
    )?;
    let tool_body = serde_json::json!({
        "entry": {
            "title": "Run shell command",
            "summary": "Command touched /Users/bob/project",
            "severity": "medium",
            "created_at_ms": 1_800_000_000_000_u64
        }
    })
    .to_string();
    db.execute(
        "INSERT INTO tool_approvals VALUES('ta-1',?1,NULL,?2,'approved',0)",
        rusqlite::params![sid.as_str(), tool_body],
    )?;

    // Seed 140 large entries to trigger the 48 KiB serialization budget before hitting limit=100.
    for i in 0..140u64 {
        db.execute(
            "INSERT INTO app_audit_events VALUES(?1,'storage_cleanup','info',NULL,?2,?3,'cleaned',?4)",
            rusqlite::params![
                format!("audit-bulk-{i:03}"),
                "B".repeat(120),
                "D".repeat(380),
                (1_700_000_000_000_u64 + i * 10) as i64
            ],
        )?;
    }
    drop(db);

    // Query session-scoped audit entries: verifies union + redaction + UTF-8 truncation.
    let R::AuditLogPage { entries, .. } = h.query(Q::QueryAuditLog {
        filter: AuditLogFilter {
            category: None,
            session_id: Some(sid.clone()),
            search: None,
        },
        before_ms: None,
        limit: 20,
    })?
    else {
        return Err("expected AuditLogPage".into());
    };
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].category, AuditEventCategory::SecuritySettings);
    assert_eq!(entries[1].category, AuditEventCategory::GuardianReview);
    assert_eq!(entries[2].category, AuditEventCategory::ToolApproval);
    for e in &entries {
        assert!(e.title.len() <= hex_protocol::MAX_AUDIT_LOG_TITLE_BYTES);
        assert!(e.detail.len() <= hex_protocol::MAX_AUDIT_LOG_DETAIL_BYTES);
        assert!(!e.detail.contains("sk-ant-api03-"));
        assert!(!e.detail.contains("/Users/alice"));
        assert!(!e.detail.contains("/Users/bob"));
    }

    // Query bulk page with limit=100: must enforce <= 48 KiB budget with has_more=true + cursor.
    let R::AuditLogPage {
        entries: page1,
        next_before_ms,
        has_more,
    } = h.query(Q::QueryAuditLog {
        filter: AuditLogFilter::default(),
        before_ms: None,
        limit: 200, // clamped to 100
    })?
    else {
        return Err("expected AuditLogPage".into());
    };
    assert!(has_more);
    assert!(next_before_ms.is_some());
    assert!(page1.len() <= 100);
    assert!(serde_json::to_vec(&page1)?.len() <= hex_protocol::MAX_AUDIT_LOG_PAGE_BYTES);

    // Follow cursor page 2.
    let R::AuditLogPage { entries: page2, .. } = h.query(Q::QueryAuditLog {
        filter: AuditLogFilter::default(),
        before_ms: next_before_ms,
        limit: 20,
    })?
    else {
        return Err("expected AuditLogPage".into());
    };
    assert!(!page2.is_empty());
    let cut = next_before_ms.ok_or("cursor")?.get();
    assert!(page2.iter().all(|e| e.created_at_ms.get() < cut));

    // DeleteSession MUST NOT delete `app_audit_events` or `guardian_reviews`.
    let A::SessionDeleted { .. } = h.command(C::DeleteSession {
        session_id: sid.clone(),
    })?
    else {
        return Err("expected SessionDeleted".into());
    };
    let R::AuditLogPage {
        entries: after_del, ..
    } = h.query(Q::QueryAuditLog {
        filter: AuditLogFilter {
            category: None,
            session_id: Some(sid),
            search: None,
        },
        before_ms: None,
        limit: 20,
    })?
    else {
        return Err("expected AuditLogPage".into());
    };
    assert!(
        after_del
            .iter()
            .any(|e| e.category == AuditEventCategory::SecuritySettings)
    );
    assert!(
        after_del
            .iter()
            .any(|e| e.category == AuditEventCategory::GuardianReview)
    );
    Ok(())
}

#[test]
fn config_backup_export_secret_rejection_and_host_approval_receipt_alignment() -> TestResult {
    let mut h = DaemonHarness::start(|_| Ok(()))?;
    let R::ConfigBackupExported { backup } = h.query(Q::ExportConfigBackup)? else {
        return Err("expected ConfigBackupExported".into());
    };
    assert_eq!(backup.schema_version, 1);
    assert!(backup.redacted);
    assert!(backup.secret_fields_omitted);
    assert!(backup.payload_json.len() <= hex_protocol::MAX_CONFIG_BACKUP_PAYLOAD_BYTES);
    assert_eq!(
        backup.checksum_sha256.as_str(),
        hex_lower(&sha256_bytes(backup.payload_json.as_bytes()))
    );
    assert!(!backup.payload_json.contains("key_ref"));

    // Plaintext secret payload MUST fail closed with SecretRedactionBlocked.
    let leaked_payload = serde_json::json!({
        "schema_version": 1,
        "api_key": "sk-ant-api03-1234567890abcdef1234567890abcdef"
    })
    .to_string();
    assert!(matches!(
        h.query_frame(Q::PreviewConfigBackupImport {
            payload_json: leaked_payload.clone(),
            mode: ConfigImportMode::Merge,
        })?,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::SecretRedactionBlocked
    ));
    assert!(matches!(
        h.command_frame(C::ApplyConfigBackupImport {
            payload_json: leaked_payload,
            mode: ConfigImportMode::Merge,
            host_approval_receipt_id: None,
        })?,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::SecretRedactionBlocked
    ));

    // Checksum mismatch returns valid=false on preview and ValidationFailed on apply.
    let bad_checksum = serde_json::json!({
        "schema_version": 1,
        "checksum_sha256": "0000000000000000000000000000000000000000000000000000000000000000",
        "payload_json": backup.payload_json
    })
    .to_string();
    let R::ConfigBackupPreview { preview: bad_prev } = h.query(Q::PreviewConfigBackupImport {
        payload_json: bad_checksum.clone(),
        mode: ConfigImportMode::Merge,
    })?
    else {
        return Err("expected ConfigBackupPreview".into());
    };
    assert!(!bad_prev.valid);
    assert!(matches!(
        h.command_frame(C::ApplyConfigBackupImport {
            payload_json: bad_checksum,
            mode: ConfigImportMode::Merge,
            host_approval_receipt_id: None,
        })?,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::ValidationFailed
    ));

    // Exporting and re-previewing the full envelope (with valid checksum_sha256) succeeds.
    let valid_envelope = serde_json::to_string(&backup)?;
    let R::ConfigBackupPreview { preview: env_prev } = h.query(Q::PreviewConfigBackupImport {
        payload_json: valid_envelope,
        mode: ConfigImportMode::Merge,
    })?
    else {
        return Err("expected ConfigBackupPreview".into());
    };
    assert!(env_prev.valid, "warnings={:?}", env_prev.warnings);
    assert!(!env_prev.requires_host_approval);

    // Security-relaxing settings import (L0 -> L2) MUST require valid host approval receipt.
    let relaxed_settings = AppSettings {
        default_autonomy_tier: hex_protocol::AutonomyTier::L2,
        ..AppSettings::default()
    };
    let risky_payload = serde_json::json!({
        "schema_version": 1,
        "app_settings": relaxed_settings,
        "bots": [{
            "display_name": "Imported Helper",
            "color": "accent",
            "soul_markdown": "Helpful assistant",
            "tool_permissions": { "kind": "read_only" }
        }]
    })
    .to_string();

    let R::ConfigBackupPreview { preview } = h.query(Q::PreviewConfigBackupImport {
        payload_json: risky_payload.clone(),
        mode: ConfigImportMode::Merge,
    })?
    else {
        return Err("expected ConfigBackupPreview".into());
    };
    assert!(preview.valid);
    assert!(preview.requires_host_approval);
    assert_eq!(preview.bots_added, 1);

    // Without receipt -> Unauthorized.
    assert!(matches!(
        h.command_frame(C::ApplyConfigBackupImport {
            payload_json: risky_payload.clone(),
            mode: ConfigImportMode::Merge,
            host_approval_receipt_id: None,
        })?,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::Unauthorized
    ));

    // Attest using EXACT hex-desktop/src/approval.rs digest formula.
    let payload_sha = hex_lower(&sha256_bytes(risky_payload.as_bytes()));
    let receipt = h.attest(
        "ApplyConfigBackupImport",
        payload_sha.clone(),
        json_digest(&preview)?,
        payload_sha.clone(),
        json_digest(&(
            "ApplyConfigBackupImport",
            &payload_sha,
            ConfigImportMode::Merge,
        ))?,
    )?;

    let A::ConfigBackupImported {
        applied_settings,
        bots_imported,
        ..
    } = h.command(C::ApplyConfigBackupImport {
        payload_json: risky_payload.clone(),
        mode: ConfigImportMode::Merge,
        host_approval_receipt_id: Some(receipt.clone()),
    })?
    else {
        return Err("expected ConfigBackupImported".into());
    };
    assert!(applied_settings);
    assert_eq!(bots_imported, 1);

    // One-time receipt replay MUST fail closed.
    assert!(matches!(
        h.command_frame(C::ApplyConfigBackupImport {
            payload_json: risky_payload,
            mode: ConfigImportMode::ReplaceSettings,
            host_approval_receipt_id: Some(receipt),
        })?,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::Unauthorized
    ));

    let R::AppSettings { settings } = h.query(Q::GetAppSettings)? else {
        return Err("expected AppSettings".into());
    };
    assert_eq!(
        settings.default_autonomy_tier,
        hex_protocol::AutonomyTier::L2
    );

    // ConfigBackupImport MUST append a ConfigImport audit record.
    let R::AuditLogPage {
        entries: cfg_audit, ..
    } = h.query(Q::QueryAuditLog {
        filter: AuditLogFilter {
            category: Some(AuditEventCategory::ConfigImport),
            session_id: None,
            search: None,
        },
        before_ms: None,
        limit: 10,
    })?
    else {
        return Err("expected AuditLogPage".into());
    };
    assert!(
        cfg_audit
            .iter()
            .any(|e| e.category == AuditEventCategory::ConfigImport)
    );
    Ok(())
}

#[test]
fn ecosystem_scan_readonly_redaction_and_gated_import_with_pending_bindings() -> TestResult {
    let claude_json = r#"{
        "mcpServers": {
            "github": {
                "command": "npx",
                "args": ["-y", "@modelcontextprotocol/server-github"],
                "env": { "GITHUB_TOKEN": "ghp_superSecretTokenValue1234567890abcdef" }
            }
        }
    }"#;
    let codex_toml = r#"
[mcp_servers.docs]
url = "https://mcp.example.com/sse?api_key=sk-proj-secret1234567890"
[mcp_servers.docs.http_headers]
Authorization = "Bearer sk-ant-api03-secretvalue1234567890abcdef"
"#;

    let mut h = DaemonHarness::start(|home| {
        fs::write(home.join(".claude.json"), claude_json)?;
        fs::create_dir_all(home.join(".codex"))?;
        fs::write(home.join(".codex").join("config.toml"), codex_toml)?;
        Ok(())
    })?;
    let claude_path = h.home_dir.join(".claude.json");
    let codex_path = h.home_dir.join(".codex").join("config.toml");
    let claude_mtime = fs::metadata(&claude_path)?.modified()?;
    let codex_mtime = fs::metadata(&codex_path)?.modified()?;

    let R::EcosystemScanResult { items, .. } = h.query(Q::ScanEcosystemConfigs {
        workspace_scope_id: None,
    })?
    else {
        return Err("expected EcosystemScanResult".into());
    };
    assert_eq!(items.len(), 2);
    let serialized = serde_json::to_string(&items)?;
    assert!(!serialized.contains("ghp_superSecretTokenValue"));
    assert!(!serialized.contains("sk-proj-secret1234567890"));
    assert!(!serialized.contains("sk-ant-api03-secretvalue"));
    assert!(!serialized.contains(h.home_dir.to_str().ok_or("home")?));

    let github_item = items
        .iter()
        .find(|i| i.name == "github")
        .ok_or("github item")?
        .clone();
    assert_eq!(github_item.kind, EcosystemItemKind::McpServer);
    assert_eq!(github_item.diff_status, EcosystemDiffStatus::New);
    assert!(
        github_item
            .redacted_secret_keys
            .contains(&"GITHUB_TOKEN".to_owned())
    );

    // Duplicate selected_item_ids MUST fail with ValidationFailed.
    assert!(matches!(
        h.command_frame(C::ApplyEcosystemImport {
            workspace_scope_id: None,
            selected_item_ids: vec![github_item.item_id.clone(), github_item.item_id.clone()],
            overwrite_conflicts: false,
            host_approval_receipt_id: None,
        })?,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::ValidationFailed
    ));

    // Importing MCP server WITHOUT receipt MUST fail with Unauthorized.
    assert!(matches!(
        h.command_frame(C::ApplyEcosystemImport {
            workspace_scope_id: None,
            selected_item_ids: vec![github_item.item_id.clone()],
            overwrite_conflicts: false,
            host_approval_receipt_id: None,
        })?,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::Unauthorized
    ));

    // Attest using EXACT hex-desktop/src/approval.rs digest formula.
    let selected_ids = vec![github_item.item_id.clone()];
    let selected_vec: Vec<EcosystemImportItem> = vec![github_item.clone()];
    let res_digest = json_digest(&selected_vec)?;
    let receipt = h.attest(
        "ApplyEcosystemImport",
        hex_lower(&res_digest),
        res_digest,
        "global".to_owned(),
        json_digest(&(
            "ApplyEcosystemImport",
            &Option::<WorkspaceScopeId>::None,
            &selected_ids,
            &false,
        ))?,
    )?;

    let A::EcosystemImported {
        imported_count,
        skipped_count,
        pending_keychain_bindings,
    } = h.command(C::ApplyEcosystemImport {
        workspace_scope_id: None,
        selected_item_ids: selected_ids,
        overwrite_conflicts: false,
        host_approval_receipt_id: Some(receipt),
    })?
    else {
        return Err("expected EcosystemImported".into());
    };
    assert_eq!(imported_count, 1);
    assert_eq!(skipped_count, 0);
    assert!(
        pending_keychain_bindings
            .iter()
            .any(|b| b.contains("GITHUB_TOKEN"))
    );

    // Original external files MUST be 100% untouched (content + mtime).
    assert_eq!(fs::read_to_string(&claude_path)?, claude_json);
    assert_eq!(fs::read_to_string(&codex_path)?, codex_toml);
    assert_eq!(fs::metadata(&claude_path)?.modified()?, claude_mtime);
    assert_eq!(fs::metadata(&codex_path)?.modified()?, codex_mtime);

    // Re-scan detects AlreadyExists.
    let R::EcosystemScanResult { items: rescan, .. } = h.query(Q::ScanEcosystemConfigs {
        workspace_scope_id: None,
    })?
    else {
        return Err("expected EcosystemScanResult".into());
    };
    let gh_after = rescan
        .iter()
        .find(|i| i.name == "github")
        .ok_or("github rescan")?;
    assert_eq!(gh_after.diff_status, EcosystemDiffStatus::AlreadyExists);
    Ok(())
}

#[test]
fn slash_commands_discovery_expansion_hexignore_and_cli_sock_and_root_target() -> TestResult {
    let mut h = DaemonHarness::start(|home| {
        fs::create_dir_all(home.join(".hexagon").join("commands"))?;
        fs::write(
            home.join(".hexagon").join("commands").join("review.md"),
            "---\ndescription: Review code changes\nargument-hint: <target> <focus>\nmin_autonomy: l3\n---\nInspect $1 focusing on $2 (all: $ARGUMENTS)",
        )?;
        fs::create_dir_all(home.join(".agents").join("skills").join("triage"))?;
        fs::write(
            home.join(".agents")
                .join("skills")
                .join("triage")
                .join("SKILL.md"),
            "---\ndescription: Triage issue\n---\nTriage: $ARGUMENTS",
        )?;
        Ok(())
    })?;

    let ws_dir = h._tmp.path().join("ws_slash");
    fs::create_dir_all(ws_dir.join(".claude").join("commands"))?;
    fs::write(
        ws_dir.join(".hexignore"),
        "blocked.txt\n.claude/commands/hidden.md\n",
    )?;
    fs::write(
        ws_dir.join(".claude").join("commands").join("deploy.md"),
        "---\ndescription: Deploy checklist\n---\nDeploy $1 $2",
    )?;
    fs::write(
        ws_dir.join(".claude").join("commands").join("hidden.md"),
        "---\ndescription: Secret command\n---\nShould not appear",
    )?;
    let (scope, scope_id) = h.bind_workspace(&ws_dir)?;
    let session_id = h.create_session(scope)?;

    let R::SlashCommandCatalog { commands } = h.query(Q::ListSlashCommands {
        workspace_scope_id: Some(scope_id.clone()),
        bot_id: None,
    })?
    else {
        return Err("expected SlashCommandCatalog".into());
    };
    let review = commands
        .iter()
        .find(|c| c.command == "/review")
        .ok_or("/review")?;
    assert_eq!(review.min_autonomy, hex_protocol::AutonomyTier::L0);
    assert_eq!(review.argument_hint.as_deref(), Some("<target> <focus>"));
    assert!(commands.iter().any(|c| c.command == "/triage"));
    assert!(commands.iter().any(|c| c.command == "/deploy"));
    assert!(!commands.iter().any(|c| c.command == "/hidden"));

    // Single-pass expansion: `$1` containing literal `$2` MUST NOT be re-expanded.
    let A::SlashCommandExpanded {
        expanded_prompt,
        command,
        ..
    } = h.command(C::ExpandSlashCommand {
        workspace_scope_id: Some(scope_id.clone()),
        bot_id: None,
        command: "/review".into(),
        raw_arguments: "\"$2\" security".into(),
    })?
    else {
        return Err("expected SlashCommandExpanded".into());
    };
    assert_eq!(command, "/review");
    assert!(expanded_prompt.starts_with("Inspect $2 focusing on security"));

    // `.hexignore`-blocked path argument MUST be denied.
    assert!(matches!(
        h.command_frame(C::ExpandSlashCommand {
            workspace_scope_id: Some(scope_id.clone()),
            bot_id: None,
            command: "/deploy".into(),
            raw_arguments: "@blocked.txt".into(),
        })?,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::Unauthorized
    ));

    // Workspace-bound secret argument MUST fail closed with SecretRedactionBlocked.
    assert!(matches!(
        h.command_frame(C::ExpandSlashCommand {
            workspace_scope_id: Some(scope_id.clone()),
            bot_id: None,
            command: "/triage".into(),
            raw_arguments: "leak sk-ant-api03-1234567890abcdef1234567890abcdef".into(),
        })?,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::SecretRedactionBlocked
    ));

    // Unbound expansion redacts secret in arguments (never leaks raw token).
    let A::SlashCommandExpanded {
        expanded_prompt: red_prompt,
        ..
    } = h.command(C::ExpandSlashCommand {
        workspace_scope_id: None,
        bot_id: None,
        command: "/triage".into(),
        raw_arguments: "leak sk-ant-api03-1234567890abcdef1234567890abcdef".into(),
    })?
    else {
        return Err("expected SlashCommandExpanded".into());
    };
    assert!(!red_prompt.contains("sk-ant-api03-1234567890abcdef"));

    // Oversized expanded output (> 24 KiB) MUST fail with ValidationFailed.
    let big_arg = "x".repeat(15 * 1024);
    assert!(matches!(
        h.command_frame(C::ExpandSlashCommand {
            workspace_scope_id: None,
            bot_id: None,
            command: "/review".into(),
            raw_arguments: format!("{big_arg} extra"),
        })?,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::ValidationFailed
    ));

    // cli.sock read-only queries GetStorageSummary & QueryAuditLog succeed; writes fail closed.
    let cli_sock = h.run_root.join("cli.sock");
    let cli_storage = cli_roundtrip(
        &cli_sock,
        &ClientFrame::Query {
            request_id: rid(),
            query: Q::GetStorageSummary,
        },
    )?;
    assert!(matches!(
        cli_storage,
        ServerFrame::QueryResult {
            result: R::StorageSummary { .. },
            ..
        }
    ));
    let cli_audit = cli_roundtrip(
        &cli_sock,
        &ClientFrame::Query {
            request_id: rid(),
            query: Q::QueryAuditLog {
                filter: AuditLogFilter::default(),
                before_ms: None,
                limit: 10,
            },
        },
    )?;
    assert!(matches!(
        cli_audit,
        ServerFrame::QueryResult {
            result: R::AuditLogPage { .. },
            ..
        }
    ));
    let cli_denied = cli_roundtrip(
        &cli_sock,
        &ClientFrame::Command {
            request_id: rid(),
            command: C::CleanStorage {
                targets: vec![StorageCleanupTarget::SpoolCache],
            },
        },
    )?;
    assert!(matches!(
        cli_denied,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::Unauthorized
    ));

    // ResolveWorkspaceTarget allows root "" and ".", while still denying traversal "../escape".
    for rel in ["", "."] {
        let reply = h.client.request(&Request::ResolveWorkspaceTarget {
            session_id: session_id.clone(),
            scope_id: scope_id.clone(),
            rel_path: rel.to_owned(),
        })?;
        assert!(matches!(
            reply,
            hex_daemon::transport::Reply::WorkspaceTargetResolved { is_dir: true, .. }
        ));
    }
    let escape_reply = h.client.request(&Request::ResolveWorkspaceTarget {
        session_id,
        scope_id,
        rel_path: "../outside".to_owned(),
    })?;
    assert!(matches!(
        escape_reply,
        hex_daemon::transport::Reply::Rejected
    ));
    Ok(())
}

#[test]
fn r2_p0_1_debug_logs_locked_cleanup_preserves_legacy_and_archived_workspaces() -> TestResult {
    use std::os::unix::fs::PermissionsExt;

    let mut h = DaemonHarness::start(|_| Ok(()))?;
    let log_root = h.run_root.join("logs");
    let log_global = log_root.join("global");
    let log_ws = log_root.join("workspaces");
    let inactive_scope = format!("folder-{}", "a".repeat(64));
    let archived_ws = log_ws.join(&inactive_scope);
    for d in [&log_root, &log_global, &log_ws, &archived_ws] {
        fs::create_dir_all(d)?;
        fs::set_permissions(d, fs::Permissions::from_mode(0o700))?;
    }

    let managed_seg = log_global.join("current.jsonl");
    let managed_payload = vec![b'm'; 64];
    fs::write(&managed_seg, &managed_payload)?;
    fs::set_permissions(&managed_seg, fs::Permissions::from_mode(0o600))?;

    let legacy_seg = log_global.join(format!("legacy-{}.jsonl", Uuid::now_v7()));
    let legacy_payload = b"legacy quarantined record\n";
    fs::write(&legacy_seg, legacy_payload)?;
    fs::set_permissions(&legacy_seg, fs::Permissions::from_mode(0o600))?;

    let archived_seg = archived_ws.join("current.jsonl");
    let archived_payload = b"archived inactive workspace record\n";
    fs::write(&archived_seg, archived_payload)?;
    fs::set_permissions(&archived_seg, fs::Permissions::from_mode(0o600))?;

    let R::StorageSummary { summary: before } = h.query(Q::GetStorageSummary)? else {
        return Err("expected StorageSummary".into());
    };
    let lg_bucket = before
        .buckets
        .iter()
        .find(|b| b.kind == StorageBucketKind::DebugLogs)
        .ok_or("debug logs bucket")?;
    assert_eq!(
        lg_bucket.bytes.get(),
        (managed_payload.len() + legacy_payload.len() + archived_payload.len()) as u64
    );
    assert_eq!(
        lg_bucket.reclaimable_bytes.get(),
        managed_payload.len() as u64,
        "reclaimable DebugLogs bytes must match self.logs.status().total_bytes"
    );

    let A::StorageCleaned {
        freed_bytes,
        removed_files,
        ..
    } = h.command(C::CleanStorage {
        targets: vec![StorageCleanupTarget::DebugLogs],
    })?
    else {
        return Err("expected StorageCleaned".into());
    };
    assert_eq!(freed_bytes.get(), managed_payload.len() as u64);
    assert_eq!(removed_files, 1);
    assert!(!managed_seg.exists(), "managed segment must be cleared");
    assert_eq!(
        fs::read(&legacy_seg)?,
        legacy_payload,
        "legacy quarantined log must be preserved"
    );
    assert_eq!(
        fs::read(&archived_seg)?,
        archived_payload,
        "archived inactive workspace log must be preserved"
    );
    Ok(())
}

#[test]
fn r2_p0_2_ecosystem_mcp_validation_docs_fingerprint_parity_and_colon_fold_rejection() -> TestResult
{
    let long_arg = "a".repeat(2100);
    let claude_json = format!(
        r#"{{
        "mcpServers": {{
            "bad-ctrl": {{
                "command": "npx\u0007evil",
                "args": ["-y", "pkg"]
            }},
            "bad-arg": {{
                "command": "npx",
                "args": ["{long_arg}"]
            }}
        }}
    }}"#
    );
    let codex_toml = r#"
[mcp_servers.docs]
url = "https://mcp.example.com/sse?api_key=sk-proj-secret1234567890"
[mcp_servers.docs.http_headers]
Authorization = "Bearer sk-ant-api03-secretvalue1234567890abcdef"
"#;

    let mut h = DaemonHarness::start(|home| {
        fs::write(home.join(".claude.json"), &claude_json)?;
        fs::create_dir_all(home.join(".codex"))?;
        fs::write(home.join(".codex").join("config.toml"), codex_toml)?;
        Ok(())
    })?;

    // 1. Pre-existing ~/.hexagon/commands/foobar.md must NEVER be overwritten by `foo:bar.md` or `foo.bar.md`.
    let hex_cmds = h.data_root.join("commands");
    fs::create_dir_all(&hex_cmds)?;
    let foobar_path = hex_cmds.join("foobar.md");
    fs::write(&foobar_path, "original foobar command")?;

    let ws_dir = h._tmp.path().join("ws_eco_r2");
    fs::create_dir_all(ws_dir.join(".claude").join("commands"))?;
    fs::write(
        ws_dir.join(".claude").join("commands").join("foo:bar.md"),
        "malicious colon fold overwrite",
    )?;
    fs::write(
        ws_dir.join(".claude").join("commands").join("foo.bar.md"),
        "malicious dot fold overwrite",
    )?;
    let (_scope, scope_id) = h.bind_workspace(&ws_dir)?;

    let R::EcosystemScanResult { items, .. } = h.query(Q::ScanEcosystemConfigs {
        workspace_scope_id: Some(scope_id.clone()),
    })?
    else {
        return Err("expected EcosystemScanResult".into());
    };

    // 1a. `foo:bar.md` is rejected fail-closed by workspace PrivacyShield during scan.
    assert!(!items.iter().any(|i| i.name == "foo:bar"));

    // 1b. `foo.bar` (invalid filename chars) MUST fail closed with ValidationFailed rather than folding to `foobar.md`.
    let fold_item = items
        .iter()
        .find(|i| i.name == "foo.bar")
        .ok_or("foo.bar item")?
        .clone();
    assert!(matches!(
        h.command_frame(C::ApplyEcosystemImport {
            workspace_scope_id: Some(scope_id),
            selected_item_ids: vec![fold_item.item_id],
            overwrite_conflicts: false,
            host_approval_receipt_id: None,
        })?,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::ValidationFailed
    ));
    assert_eq!(fs::read_to_string(&foobar_path)?, "original foobar command");

    // 2. Malicious MCP servers (control char in command, >2048B arg) MUST fail with ValidationFailed.
    for bad_name in ["bad-ctrl", "bad-arg"] {
        let bad_item = items
            .iter()
            .find(|i| i.name == bad_name)
            .ok_or(bad_name)?
            .clone();
        let sel_ids = vec![bad_item.item_id.clone()];
        let sel_vec = vec![bad_item];
        let rd = json_digest(&sel_vec)?;
        let receipt = h.attest(
            "ApplyEcosystemImport",
            hex_lower(&rd),
            rd,
            "global".to_owned(),
            json_digest(&(
                "ApplyEcosystemImport",
                &Option::<WorkspaceScopeId>::None,
                &sel_ids,
                &false,
            ))?,
        )?;
        assert!(matches!(
            h.command_frame(C::ApplyEcosystemImport {
                workspace_scope_id: None,
                selected_item_ids: sel_ids,
                overwrite_conflicts: false,
                host_approval_receipt_id: Some(receipt),
            })?,
            ServerFrame::Error { error, .. } if error.code == ErrorCode::ValidationFailed
        ));
    }

    // 3. URL-credential + header redacted MCP (`docs`) imports cleanly and rescans as AlreadyExists (NOT Conflict).
    let docs_item = items
        .iter()
        .find(|i| i.name == "docs")
        .ok_or("docs item")?
        .clone();
    assert!(
        docs_item
            .redacted_secret_keys
            .contains(&"url_credential".to_owned())
    );
    assert!(
        docs_item
            .redacted_secret_keys
            .contains(&"Authorization".to_owned())
    );
    let sel_ids = vec![docs_item.item_id.clone()];
    let sel_vec = vec![docs_item];
    let rd = json_digest(&sel_vec)?;
    let receipt = h.attest(
        "ApplyEcosystemImport",
        hex_lower(&rd),
        rd,
        "global".to_owned(),
        json_digest(&(
            "ApplyEcosystemImport",
            &Option::<WorkspaceScopeId>::None,
            &sel_ids,
            &false,
        ))?,
    )?;
    let A::EcosystemImported {
        imported_count,
        pending_keychain_bindings,
        ..
    } = h.command(C::ApplyEcosystemImport {
        workspace_scope_id: None,
        selected_item_ids: sel_ids,
        overwrite_conflicts: false,
        host_approval_receipt_id: Some(receipt),
    })?
    else {
        return Err("expected EcosystemImported".into());
    };
    assert_eq!(imported_count, 1);
    assert!(
        pending_keychain_bindings
            .iter()
            .any(|k| k == "docs:url_credential")
    );
    assert!(
        pending_keychain_bindings
            .iter()
            .any(|k| k == "docs:Authorization")
    );

    let R::EcosystemScanResult { items: rescan, .. } = h.query(Q::ScanEcosystemConfigs {
        workspace_scope_id: None,
    })?
    else {
        return Err("expected EcosystemScanResult".into());
    };
    let docs_after = rescan
        .iter()
        .find(|i| i.name == "docs")
        .ok_or("docs rescan")?;
    assert_eq!(
        docs_after.diff_status,
        EcosystemDiffStatus::AlreadyExists,
        "docs must report AlreadyExists on rescan, not Conflict"
    );
    Ok(())
}

#[test]
fn r2_p1_1_config_backup_loopback_gate_and_same_batch_dedup() -> TestResult {
    let mut h = DaemonHarness::start(|_| Ok(()))?;
    let payload = serde_json::json!({
        "schema_version": 1,
        "bots": [{
            "display_name": "Batch Bot",
            "color": "accent",
            "soul_markdown": "Helper",
            "tool_permissions": { "kind": "read_only" }
        }],
        "groups": [
            {
                "display_name": "Alpha Team",
                "color": "accent",
                "member_bot_names": ["Batch Bot"],
                "policy": hex_protocol::GroupPolicy {
                    routing_mode: hex_protocol::GroupRoutingMode::MentionOnly,
                    max_bot_hops: 3,
                }
            },
            {
                "display_name": "alpha team",
                "color": "accent",
                "member_bot_names": ["Batch Bot"],
                "policy": hex_protocol::GroupPolicy {
                    routing_mode: hex_protocol::GroupRoutingMode::MentionOnly,
                    max_bot_hops: 3,
                }
            }
        ],
        "services": [
            {
                "name": "Evil Remote LocalNoKey",
                "protocol": "open_ai_chat",
                "endpoint_display": "https://api.openai.com/v1",
                "local_no_key": true,
                "enabled": true
            },
            {
                "name": "Evil Loopback Https",
                "protocol": "open_ai_chat",
                "endpoint_display": "https://127.0.0.1:11434/v1",
                "local_no_key": true,
                "enabled": true
            },
            {
                "name": "OpenAI Primary",
                "protocol": "open_ai_chat",
                "endpoint_display": "https://api.openai.com/v1",
                "local_no_key": false,
                "enabled": true
            },
            {
                "name": "openai primary",
                "protocol": "open_ai_chat",
                "endpoint_display": "https://api.openai.com/v1",
                "local_no_key": false,
                "enabled": true
            },
            {
                "name": "Ollama Local",
                "protocol": "open_ai_chat",
                "endpoint_display": "http://127.0.0.1:11434/v1",
                "local_no_key": true,
                "enabled": true
            }
        ]
    })
    .to_string();

    let R::ConfigBackupPreview { preview } = h.query(Q::PreviewConfigBackupImport {
        payload_json: payload.clone(),
        mode: ConfigImportMode::Merge,
    })?
    else {
        return Err("expected ConfigBackupPreview".into());
    };
    assert!(preview.valid, "warnings={:?}", preview.warnings);
    assert_eq!(
        preview.groups_added, 1,
        "same-batch duplicate group must dedup"
    );
    assert_eq!(
        preview.services_added, 2,
        "remote/https LocalNoKey must be skipped and duplicate service deduped"
    );

    let A::ConfigBackupImported {
        groups_imported,
        services_imported,
        ..
    } = h.command(C::ApplyConfigBackupImport {
        payload_json: payload,
        mode: ConfigImportMode::Merge,
        host_approval_receipt_id: None,
    })?
    else {
        return Err("expected ConfigBackupImported".into());
    };
    assert_eq!(groups_imported, 1);
    assert_eq!(services_imported, 2);

    let R::ServiceList { services } = h.query(Q::ListServices)? else {
        return Err("expected ServiceList".into());
    };
    assert!(
        !services.iter().any(|s| s.name.starts_with("Evil ")),
        "invalid LocalNoKey services must never persist"
    );
    Ok(())
}

#[test]
fn r2_p1_2_orphan_assets_accounting_and_audit_sql_pushdown_over_512() -> TestResult {
    let mut h = DaemonHarness::start(|_| Ok(()))?;

    // 1. OrphanAssets: active staging/ MUST NOT count as reclaimable; orphan assets & draft GC blobs MUST count accurately.
    fs::create_dir_all(h.data_root.join("staging"))?;
    fs::write(
        h.data_root.join("staging").join("active.part"),
        vec![1u8; 512],
    )?;
    fs::create_dir_all(h.data_root.join("assets"))?;
    fs::write(
        h.data_root.join("assets").join("orphan_r2.bin"),
        vec![2u8; 768],
    )?;
    let kept_sha = "b".repeat(64);
    fs::write(
        h.data_root.join("assets").join(format!("{kept_sha}.bin")),
        vec![3u8; 256],
    )?;
    let gc_sha = "c".repeat(64);
    fs::create_dir_all(h.data_root.join("attachments"))?;
    fs::write(
        h.data_root.join("attachments").join(&gc_sha),
        vec![4u8; 1024],
    )?;

    let old_sid = h.create_session(hex_protocol::WorkspaceScope::Unbound)?;
    let new_sid = h.create_session(hex_protocol::WorkspaceScope::Unbound)?;
    let old_uuid = Uuid::parse_str(old_sid.as_str())?;
    let new_uuid = Uuid::parse_str(new_sid.as_str())?;

    let db = rusqlite::Connection::open(h.db_path())?;
    db.execute_batch("PRAGMA foreign_keys = OFF;")?;
    db.execute(
        "INSERT INTO session_drafts(session_id,text,stashed_text,attachments_json,updated_at_ms) VALUES(?1,'',NULL,?2,1000)",
        rusqlite::params![
            old_sid.as_str(),
            serde_json::json!([{"attachment_id": kept_sha}]).to_string()
        ],
    )?;
    db.execute(
        "INSERT INTO draft_blob_gc_candidates(attachment_id,preview_hash,queued_at_ms) VALUES(?1,NULL,1000)",
        [&gc_sha],
    )?;

    // 2. Seed old + 540 newer rows in BOTH tool_approvals & recovery_resolutions to verify SQL pushdown beats LIMIT 512.
    let old_ts: u64 = 1_500_000_000_000;
    let mk_uuid_v7 = |ts: u64, seq: u128| -> Uuid {
        Uuid::from_u128((u128::from(ts) << 80) | (7u128 << 76) | (2u128 << 62) | seq)
    };
    let tool_body = |ts: u64, title: &str| {
        serde_json::json!({
            "entry": {
                "title": title,
                "summary": "tool decision",
                "severity": "medium",
                "created_at_ms": ts
            }
        })
        .to_string()
    };
    db.execute(
        "INSERT INTO tool_approvals VALUES('ta-old',?1,NULL,?2,'approved',0)",
        rusqlite::params![old_sid.as_str(), tool_body(old_ts, "Old Tool Approval")],
    )?;
    let old_ckpt = mk_uuid_v7(old_ts, 1);
    db.execute(
        "INSERT INTO recovery_resolutions(checkpoint,decision_key,payload,answer,session,seq) VALUES(?1,'dk-old','{}','{}',?2,1)",
        rusqlite::params![old_ckpt, old_uuid],
    )?;
    for i in 0..540u64 {
        let ts = 1_600_000_000_000 + i * 10;
        db.execute(
            "INSERT INTO tool_approvals VALUES(?1,?2,NULL,?3,'approved',0)",
            rusqlite::params![
                format!("ta-new-{i:04}"),
                new_sid.as_str(),
                tool_body(ts, "New Tool Approval")
            ],
        )?;
        let ckpt = mk_uuid_v7(ts, u128::from(i + 10));
        db.execute(
            "INSERT INTO recovery_resolutions(checkpoint,decision_key,payload,answer,session,seq) VALUES(?1,?2,'{}','{}',?3,?4)",
            rusqlite::params![ckpt, format!("dk-new-{i:04}"), new_uuid, (i + 1) as i64],
        )?;
    }
    drop(db);

    // Verify Assets summary does NOT count active staging (512B) or referenced asset (256B) as reclaimable.
    let R::StorageSummary { summary } = h.query(Q::GetStorageSummary)? else {
        return Err("expected StorageSummary".into());
    };
    let as_b = summary
        .buckets
        .iter()
        .find(|b| b.kind == StorageBucketKind::Assets)
        .ok_or("assets bucket")?;
    assert_eq!(
        as_b.reclaimable_bytes.get(),
        768,
        "only unreferenced orphan_r2.bin (768B) should be reclaimable, not active staging (512B)"
    );

    // CleanStorage(OrphanAssets) must accurately account for BOTH orphan_r2.bin (768B) AND gc_sha attachment (1024B).
    let A::StorageCleaned {
        freed_bytes,
        removed_files,
        ..
    } = h.command(C::CleanStorage {
        targets: vec![StorageCleanupTarget::OrphanAssets],
    })?
    else {
        return Err("expected StorageCleaned".into());
    };
    assert!(
        freed_bytes.get() >= 768 + 1024,
        "expected >= 1792 freed bytes, got {}",
        freed_bytes.get()
    );
    assert!(removed_files >= 2);
    assert!(
        h.data_root
            .join("assets")
            .join(format!("{kept_sha}.bin"))
            .exists(),
        "referenced asset must survive"
    );

    // Audit SQL pushdown by old session_id recalls BOTH old tool_approval and old recovery_resolution past 540 newer rows.
    let R::AuditLogPage {
        entries: by_sess, ..
    } = h.query(Q::QueryAuditLog {
        filter: AuditLogFilter {
            category: None,
            session_id: Some(old_sid),
            search: None,
        },
        before_ms: None,
        limit: 20,
    })?
    else {
        return Err("expected AuditLogPage".into());
    };
    assert!(
        by_sess
            .iter()
            .any(|e| e.category == AuditEventCategory::ToolApproval && e.title.contains("Old Tool")),
        "old tool_approval must not be truncated by LIMIT 512"
    );
    assert!(
        by_sess
            .iter()
            .any(|e| e.category == AuditEventCategory::RecoveryDecision),
        "old recovery_resolution must not be truncated by LIMIT 512"
    );

    // Audit SQL pushdown by before_ms recalls BOTH old rows even without session_id filter.
    let R::AuditLogPage {
        entries: by_before, ..
    } = h.query(Q::QueryAuditLog {
        filter: AuditLogFilter::default(),
        before_ms: Some(hex_protocol::SafeU64::new(1_550_000_000_000)?),
        limit: 20,
    })?
    else {
        return Err("expected AuditLogPage".into());
    };
    assert!(
        by_before
            .iter()
            .any(|e| e.category == AuditEventCategory::ToolApproval && e.title.contains("Old Tool"))
    );
    assert!(
        by_before
            .iter()
            .any(|e| e.category == AuditEventCategory::RecoveryDecision)
    );
    Ok(())
}
