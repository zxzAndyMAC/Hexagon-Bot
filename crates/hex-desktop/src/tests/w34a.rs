//! Wave 3.4A desktop unit tests: channel buckets, validation, RPC pairing,
//! `StreamTopic::AppUpdate`, host approval receipt binding, `upgrade_launcher`
//! atomic swap & 30s TrialBoot rollback, `notices` on-demand loader, and `Host::restart`.

use super::*;
use crate::{
    notices::{self, MAX_NOTICES_BYTES, NoticePackage, ThirdPartyNotices},
    upgrade_launcher::{
        self, ApplyUpgradeOutcome, ApplyUpgradeRequest, DiskUpgradeState, LauncherOps,
        PreparedUpgrade, SpawnedApp, SwapContext, SwapLifecycle,
    },
};
use hex_protocol::*;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::Mutex as StdMutex,
    time::Duration,
};

fn v7_sid() -> SessionId {
    SessionId::new(uuid::Uuid::now_v7().to_string())
}

fn sha(ch: char) -> Sha256Hex {
    Sha256Hex::new(std::iter::repeat_n(ch, 64).collect::<String>())
}

fn qf(query: QueryRequest) -> ClientFrame {
    ClientFrame::Query {
        request_id: RequestId::new("req-w34a-q"),
        query,
    }
}

fn cf(command: CommandRequest) -> ClientFrame {
    ClientFrame::Command {
        request_id: RequestId::new("req-w34a-c"),
        command,
    }
}

#[test]
fn w34a_channel_buckets_and_reply_budgets() {
    // 10s zero-blocking read/control bucket (MUST NOT enter execution()).
    let fast_frames = vec![
        qf(QueryRequest::GetUiResumeState),
        qf(QueryRequest::GetStorageSummary),
        qf(QueryRequest::QueryAuditLog {
            filter: AuditLogFilter::default(),
            before_ms: None,
            limit: 50,
        }),
        qf(QueryRequest::ExportConfigBackup),
        qf(QueryRequest::ListSlashCommands {
            workspace_scope_id: None,
            bot_id: None,
        }),
        cf(CommandRequest::SaveUiResumeState {
            state: UiResumeState {
                active_session_id: Some(v7_sid()),
                open_session_ids: vec![v7_sid()],
                split_session_id: None,
                updated_at_ms: SafeU64::from_u32(100),
            },
        }),
        cf(CommandRequest::StartAppUpdateDownload {
            target_version: "3.5.0".into(),
            expected_sha256: sha('a'),
        }),
        cf(CommandRequest::CancelAppUpdate),
        cf(CommandRequest::ExpandSlashCommand {
            workspace_scope_id: None,
            bot_id: None,
            command: "review".into(),
            raw_arguments: "main".into(),
        }),
    ];
    for frame in &fast_frames {
        assert!(
            !bridge::execution(frame),
            "expected fast lane for {frame:?}"
        );
        assert_eq!(bridge::reply_budget(frame), wire::LIMIT);
    }

    // 30s execution bucket (MUST enter execution()).
    let exec_frames = vec![
        qf(QueryRequest::CheckAppUpdate),
        qf(QueryRequest::RefreshQuotaWindows { backend_id: None }),
        qf(QueryRequest::PreviewConfigBackupImport {
            payload_json: r#"{"schema_version":1}"#.into(),
            mode: ConfigImportMode::Merge,
        }),
        qf(QueryRequest::ScanEcosystemConfigs {
            workspace_scope_id: None,
        }),
        cf(CommandRequest::PrepareAppUpdateRestart {
            target_version: "3.5.0".into(),
            expected_sha256: sha('a'),
            host_approval_receipt_id: None,
        }),
        cf(CommandRequest::CleanStorage {
            targets: vec![StorageCleanupTarget::SpoolCache],
        }),
        cf(CommandRequest::ApplyConfigBackupImport {
            payload_json: r#"{"schema_version":1}"#.into(),
            mode: ConfigImportMode::Merge,
            host_approval_receipt_id: None,
        }),
        cf(CommandRequest::ApplyEcosystemImport {
            workspace_scope_id: None,
            selected_item_ids: vec!["item-1".into()],
            overwrite_conflicts: false,
            host_approval_receipt_id: None,
        }),
    ];
    for frame in &exec_frames {
        assert!(
            bridge::execution(frame),
            "expected execution() lane for {frame:?}"
        );
        assert_eq!(bridge::reply_budget(frame), Duration::from_secs(30));
    }
}

#[test]
fn w34a_validation_and_forged_receipt_rejection() {
    let forged = Some(ApprovalReceiptId::new(uuid::Uuid::now_v7().to_string()));

    // PrepareAppUpdateRestart is ALWAYS blocked on renderer_command (even with None).
    for receipt in [None, forged.clone()] {
        let cmd = CommandRequest::PrepareAppUpdateRestart {
            target_version: "3.5.0".into(),
            expected_sha256: sha('a'),
            host_approval_receipt_id: receipt,
        };
        assert!(matches!(
            bridge::renderer_command(&cmd),
            Err(ref e) if e.code == ErrorCode::Unauthorized
        ));
    }

    // Forged receipts rejected on ApplyConfigBackupImport and ApplyEcosystemImport.
    for cmd in [
        CommandRequest::ApplyConfigBackupImport {
            payload_json: r#"{"schema_version":1}"#.into(),
            mode: ConfigImportMode::Merge,
            host_approval_receipt_id: forged.clone(),
        },
        CommandRequest::ApplyEcosystemImport {
            workspace_scope_id: None,
            selected_item_ids: vec!["eco-1".into()],
            overwrite_conflicts: false,
            host_approval_receipt_id: forged,
        },
    ] {
        assert!(matches!(
            bridge::renderer_command(&cmd),
            Err(ref e) if e.code == ErrorCode::Unauthorized
        ));
    }

    // Boundary rejections fail closed.
    let too_many_tabs = UiResumeState {
        active_session_id: None,
        open_session_ids: (0..=MAX_UI_RESUME_OPEN_SESSIONS)
            .map(|_| v7_sid())
            .collect(),
        split_session_id: None,
        updated_at_ms: SafeU64::from_u32(1),
    };
    assert!(
        Lane::Command
            .validate(&cf(CommandRequest::SaveUiResumeState {
                state: too_many_tabs
            }))
            .is_err()
    );
    assert!(
        Lane::Command
            .validate(&cf(CommandRequest::StartAppUpdateDownload {
                target_version: "../evil".into(),
                expected_sha256: sha('a'),
            }))
            .is_err()
    );
    assert!(
        Lane::Command
            .validate(&cf(CommandRequest::StartAppUpdateDownload {
                target_version: "3.5.0".into(),
                expected_sha256: Sha256Hex::new("not-a-sha"),
            }))
            .is_err()
    );
    assert!(
        Lane::Query
            .validate(&qf(QueryRequest::QueryAuditLog {
                filter: AuditLogFilter::default(),
                before_ms: None,
                limit: 0,
            }))
            .is_err()
    );
    assert!(
        Lane::Query
            .validate(&qf(QueryRequest::QueryAuditLog {
                filter: AuditLogFilter::default(),
                before_ms: None,
                limit: MAX_AUDIT_LOG_PAGE_LIMIT + 1,
            }))
            .is_err()
    );
    assert!(
        Lane::Query
            .validate(&qf(QueryRequest::PreviewConfigBackupImport {
                payload_json: "x".repeat(MAX_CONFIG_BACKUP_PAYLOAD_BYTES + 1),
                mode: ConfigImportMode::Merge,
            }))
            .is_err()
    );
    assert!(
        Lane::Command
            .validate(&cf(CommandRequest::CleanStorage { targets: vec![] }))
            .is_err()
    );
    assert!(
        Lane::Command
            .validate(&cf(CommandRequest::ApplyEcosystemImport {
                workspace_scope_id: None,
                selected_item_ids: vec![],
                overwrite_conflicts: false,
                host_approval_receipt_id: None,
            }))
            .is_err()
    );
    // P1-2: duplicate selected_item_ids MUST fail closed, distinct IDs MUST pass.
    assert!(
        Lane::Command
            .validate(&cf(CommandRequest::ApplyEcosystemImport {
                workspace_scope_id: None,
                selected_item_ids: vec!["eco-1".into(), "eco-1".into()],
                overwrite_conflicts: false,
                host_approval_receipt_id: None,
            }))
            .is_err()
    );
    assert!(
        Lane::Command
            .validate(&cf(CommandRequest::ApplyEcosystemImport {
                workspace_scope_id: None,
                selected_item_ids: vec!["eco-1".into(), "eco-2".into()],
                overwrite_conflicts: false,
                host_approval_receipt_id: None,
            }))
            .is_ok()
    );
}

#[test]
fn w34a_rpc_pairing_and_app_update_stream_checks() {
    let digest = sha('d');
    assert!(pair::query(
        &QueryRequest::ExportConfigBackup,
        &QueryResponse::ConfigBackupExported {
            backup: ConfigBackupExport {
                schema_version: 1,
                exported_at_ms: SafeU64::from_u32(10),
                checksum_sha256: digest.clone(),
                redacted: true,
                secret_fields_omitted: true,
                payload_json: "{}".into(),
            },
        }
    ));
    // Unredacted backup MUST fail pairing.
    assert!(!pair::query(
        &QueryRequest::ExportConfigBackup,
        &QueryResponse::ConfigBackupExported {
            backup: ConfigBackupExport {
                schema_version: 1,
                exported_at_ms: SafeU64::from_u32(10),
                checksum_sha256: digest.clone(),
                redacted: false,
                secret_fields_omitted: true,
                payload_json: "{}".into(),
            },
        }
    ));
    // PrepareAppUpdateRestart echoes target_version + expected_sha256.
    let precheck = UpgradeSnapshotPrecheckSummary {
        verified: true,
        main_db_bytes: SafeU64::from_u32(1024),
        required_disk_bytes: SafeU64::from_u32(2560),
        available_disk_bytes: SafeU64::from_u32(100_000),
        main_sha256: Some(digest.clone()),
        has_wal_digest: false,
        has_shm_digest: false,
    };
    assert!(pair::command(
        &CommandRequest::PrepareAppUpdateRestart {
            target_version: "3.5.0".into(),
            expected_sha256: digest.clone(),
            host_approval_receipt_id: None,
        },
        &CommandResponse::AppUpdateRestartPrepared {
            target_version: "3.5.0".into(),
            binary_digest: digest.clone(),
            snapshot_precheck: precheck.clone(),
        }
    ));
    assert!(!pair::command(
        &CommandRequest::PrepareAppUpdateRestart {
            target_version: "3.5.0".into(),
            expected_sha256: digest,
            host_approval_receipt_id: None,
        },
        &CommandResponse::AppUpdateRestartPrepared {
            target_version: "3.5.0".into(),
            binary_digest: sha('e'),
            snapshot_precheck: precheck,
        }
    ));
    // settings::terminal exports all 3 pinned terminals.
    assert_eq!(
        crate::settings::terminal("ghostty"),
        Some("com.mitchellh.ghostty")
    );
    assert_eq!(
        crate::settings::terminal("iterm2"),
        Some("com.googlecode.iterm2")
    );
    assert_eq!(
        crate::settings::terminal("terminal"),
        Some("com.apple.Terminal")
    );
    assert_eq!(crate::settings::terminal("sh"), None);
}

#[tokio::test]
async fn w34a_app_update_stream_subscription_and_validation() -> Test {
    let m = mock()?;
    let streams = streams::Streams::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let emit =
        Arc::new(move |frame: &ServerFrame| tx.send(frame.clone()).map_err(|_| unavailable()));
    let id = SubscriptionId::new(uuid::Uuid::now_v7().to_string());
    let server = tokio::spawn({
        let m = m.clone();
        let id = id.clone();
        async move {
            let mut io = m.accept(true).await?;
            let sub = read(&mut io).await?;
            assert!(matches!(
                sub,
                ClientFrame::Subscribe {
                    topic: StreamTopic::AppUpdate,
                    ..
                }
            ));
            let event = AppUpdateProgressEvent {
                status: UpgradeStatusSnapshot {
                    current_version: "3.4.0".into(),
                    phase: UpgradePhase::Downloading {
                        target_version: "3.5.0".into(),
                        started_at_ms: SafeU64::from_u32(10),
                    },
                    trial_timeout_ms: SafeU64::from_u32(30_000),
                    snapshot_precheck: None,
                    updated_at_ms: SafeU64::from_u32(20),
                },
                downloaded_bytes: SafeU64::from_u32(512),
                total_bytes: Some(SafeU64::from_u32(1024)),
                timestamp_ms: SafeU64::from_u32(20),
            };
            send(
                &mut io,
                &ServerFrame::StreamEvent {
                    subscription_id: id,
                    daemon_instance_epoch: SafeU64::ZERO,
                    seq: SafeU64::from_u32(1),
                    payload: StreamPayload::AppUpdateProgress { event },
                },
            )
            .await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(io)
        }
    });
    let sub_id = streams
        .subscribe(
            m.clone(),
            emit,
            Some(StreamTopic::AppUpdate),
            None,
            Some(id.clone()),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(sub_id, id);
    let received = timeout(wire::LIMIT, rx.recv()).await?.ok_or("no frame")?;
    assert!(matches!(
        received,
        ServerFrame::StreamEvent {
            payload: StreamPayload::AppUpdateProgress { .. },
            ..
        }
    ));
    let _io = server.await??;
    streams.close().await;
    Ok(())
}

// ---- Deterministic offline unit tests for `upgrade_launcher` ----

struct FakeChild {
    exit_after: Option<usize>,
    polls: usize,
    terminated: Arc<AtomicBool>,
}

impl SpawnedApp for FakeChild {
    fn try_exited(&mut self) -> Result<Option<i32>> {
        self.polls += 1;
        if let Some(n) = self.exit_after
            && self.polls >= n
        {
            return Ok(Some(1));
        }
        Ok(None)
    }

    fn terminate(&mut self) {
        self.terminated.store(true, Ordering::SeqCst);
    }
}

struct FakeLauncher {
    writable: bool,
    same_vol: bool,
    fail_first_rename: bool,
    codesign_ok: bool,
    spawn_ok: bool,
    exit_after: Option<usize>,
    states: StdMutex<VecDeque<Option<DiskUpgradeState>>>,
    events: StdMutex<Vec<String>>,
    terminated: Arc<AtomicBool>,
}

impl FakeLauncher {
    fn new(states: Vec<Option<DiskUpgradeState>>) -> Self {
        Self {
            writable: true,
            same_vol: true,
            fail_first_rename: false,
            codesign_ok: true,
            spawn_ok: true,
            exit_after: None,
            states: StdMutex::new(states.into()),
            events: StdMutex::new(Vec::new()),
            terminated: Arc::new(AtomicBool::new(false)),
        }
    }

    fn record(&self, msg: String) {
        if let Ok(mut guard) = self.events.lock() {
            guard.push(msg);
        }
    }

    fn take_events(&self) -> Vec<String> {
        self.events.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

#[derive(Default)]
struct FakeLifecycle {
    suspended: AtomicBool,
    resumed: AtomicBool,
    committed_exit: AtomicBool,
}

impl SwapLifecycle for FakeLifecycle {
    fn suspend_daemon(&self) -> Result<()> {
        self.suspended.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn resume_old_daemon(&self) -> Result<()> {
        self.resumed.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn on_committed_exit(&self) {
        self.committed_exit.store(true, Ordering::SeqCst);
    }
}

impl LauncherOps for FakeLauncher {
    fn is_readonly_mount(&self, _path: &Path) -> bool {
        false
    }

    fn is_dir_writable(&self, _dir: &Path) -> bool {
        self.writable
    }

    fn same_volume(&self, _a: &Path, _b: &Path) -> Result<bool> {
        Ok(self.same_vol)
    }

    fn verify_codesign(&self, app_bundle: &Path) -> Result<()> {
        self.record(format!("codesign:{}", app_bundle.display()));
        self.codesign_ok.then_some(()).ok_or_else(denied)
    }

    fn rename_path(&self, from: &Path, to: &Path) -> Result<()> {
        let from_name = from.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let to_name = to.file_name().and_then(|s| s.to_str()).unwrap_or("");
        self.record(format!("rename:{from_name}->{to_name}"));
        if self.fail_first_rename && from_name == "Hexagon.app" && to_name == "Hexagon.app.prev" {
            return Err(unavailable());
        }
        fs::rename(from, to).map_err(|_| unavailable())
    }

    fn remove_dir_all(&self, path: &Path) -> Result<()> {
        self.record(format!(
            "remove:{}",
            path.file_name().and_then(|s| s.to_str()).unwrap_or("")
        ));
        if path.symlink_metadata().is_err() {
            return Ok(());
        }
        fs::remove_dir_all(path).map_err(|_| unavailable())
    }

    fn spawn_app(&self, app_bundle: &Path, args: &[&str]) -> Result<Box<dyn SpawnedApp>> {
        self.record(format!(
            "spawn:{}:{}",
            app_bundle
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(""),
            args.join(",")
        ));
        if !self.spawn_ok && !args.is_empty() {
            return Err(unavailable());
        }
        Ok(Box::new(FakeChild {
            exit_after: self.exit_after,
            polls: 0,
            terminated: self.terminated.clone(),
        }))
    }

    fn read_upgrade_state(&self, _run_dir: &Path) -> Result<Option<DiskUpgradeState>> {
        let mut guard = self.states.lock().map_err(|_| unavailable())?;
        if guard.len() > 1 {
            Ok(guard.pop_front().flatten())
        } else {
            Ok(guard.front().cloned().flatten())
        }
    }

    fn sleep_poll(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

fn setup_fake_bundles(root: &Path, ver: &str) -> std::io::Result<(PathBuf, PathBuf, PathBuf)> {
    let apps = root.join("Applications");
    let active = apps.join("Hexagon.app");
    let exe = active.join("Contents/MacOS/hex-desktop");
    fs::create_dir_all(active.join("Contents/MacOS"))?;
    fs::write(&exe, b"old-binary")?;

    let run_dir = root.join("run");
    let staged = run_dir
        .join("upgrade-staging")
        .join(ver)
        .join("Hexagon.app");
    fs::create_dir_all(staged.join("Contents/MacOS"))?;
    fs::write(staged.join("Contents/MacOS/hex-desktop"), b"new-binary")?;
    Ok((exe, run_dir, active))
}

#[test]
fn upgrade_launcher_rejects_readonly_volumes_and_unwritable_dir() -> Test {
    let dmg_exe = Path::new("/Volumes/Hexagon/Hexagon.app/Contents/MacOS/hex-desktop");
    let err =
        upgrade_launcher::validate_install_bundle(dmg_exe, &upgrade_launcher::SystemLauncherOps)
            .err()
            .ok_or("expected /Volumes rejection")?;
    assert_eq!(err.code, ErrorCode::PolicyHardRefusal);
    assert!(err.message.contains("/Applications"));

    let temp = tempfile::tempdir()?;
    let (exe, _, _) = setup_fake_bundles(&temp.path().canonicalize()?, "3.5.0")?;
    let mut ro = FakeLauncher::new(vec![]);
    ro.writable = false;
    let err = upgrade_launcher::validate_install_bundle(&exe, &ro)
        .err()
        .ok_or("expected non-writable rejection")?;
    assert_eq!(err.code, ErrorCode::PolicyHardRefusal);
    Ok(())
}

#[test]
fn upgrade_launcher_commits_and_cleans_prev_bundle() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (exe, run_dir, active) = setup_fake_bundles(&root, "3.5.0")?;
    let digest = sha('f');
    let req = ApplyUpgradeRequest {
        target_version: "3.5.0".into(),
        binary_digest: digest.clone(),
    };
    let prepared = PreparedUpgrade {
        target_version: "3.5.0".into(),
        binary_digest: digest,
    };
    let ops = FakeLauncher::new(vec![
        Some(DiskUpgradeState::TrialPrepared {
            candidate_ver: "3.5.0".into(),
        }),
        Some(DiskUpgradeState::TrialPrepared {
            candidate_ver: "3.5.0".into(),
        }),
        Some(DiskUpgradeState::Committed {
            active_ver: "3.5.0".into(),
        }),
    ]);
    let lifecycle = FakeLifecycle::default();
    let ctx = SwapContext {
        current_exe: &exe,
        run_dir: &run_dir,
        require_codesign: true,
        trial_timeout: Duration::from_secs(2),
        poll_interval: Duration::from_millis(5),
    };
    let outcome =
        upgrade_launcher::execute_swap_sync(&req, Some(&prepared), &ctx, &ops, &lifecycle)
            .map_err(|e| format!("{e:?}"))?;

    assert_eq!(
        outcome,
        ApplyUpgradeOutcome::Committed {
            active_version: "3.5.0".into()
        }
    );
    assert!(lifecycle.suspended.load(Ordering::SeqCst));
    assert!(!lifecycle.resumed.load(Ordering::SeqCst));
    assert!(lifecycle.committed_exit.load(Ordering::SeqCst));
    assert_eq!(fs::read(&exe)?, b"new-binary");
    assert!(!active.with_extension("app.prev").exists());
    let events = ops.take_events();
    assert!(events.iter().any(|e| e.starts_with("codesign:")));
    assert!(
        events
            .iter()
            .any(|e| e == "spawn:Hexagon.app:--trial-upgrade")
    );
    assert!(events.iter().any(|e| e == "remove:Hexagon.app.prev"));
    Ok(())
}

#[test]
fn upgrade_launcher_rolls_back_and_restarts_old_daemon_in_place_on_timeout() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (exe, run_dir, active) = setup_fake_bundles(&root, "3.5.0")?;
    let digest = sha('1');
    let req = ApplyUpgradeRequest {
        target_version: "3.5.0".into(),
        binary_digest: digest.clone(),
    };
    let prepared = PreparedUpgrade {
        target_version: "3.5.0".into(),
        binary_digest: digest,
    };
    let ops = FakeLauncher::new(vec![Some(DiskUpgradeState::TrialPrepared {
        candidate_ver: "3.5.0".into(),
    })]);
    let lifecycle = FakeLifecycle::default();
    let ctx = SwapContext {
        current_exe: &exe,
        run_dir: &run_dir,
        require_codesign: false,
        trial_timeout: Duration::from_millis(25),
        poll_interval: Duration::from_millis(5),
    };
    let outcome =
        upgrade_launcher::execute_swap_sync(&req, Some(&prepared), &ctx, &ops, &lifecycle)
            .map_err(|e| format!("{e:?}"))?;

    assert_eq!(
        outcome,
        ApplyUpgradeOutcome::RolledBack {
            reason: "trial_timeout".into()
        }
    );
    assert!(ops.terminated.load(Ordering::SeqCst));
    assert!(lifecycle.suspended.load(Ordering::SeqCst));
    assert!(lifecycle.resumed.load(Ordering::SeqCst));
    assert!(!lifecycle.committed_exit.load(Ordering::SeqCst));
    assert_eq!(fs::read(&exe)?, b"old-binary");
    assert!(!active.with_extension("app.prev").exists());
    let events = ops.take_events();
    assert!(
        events
            .iter()
            .any(|e| e == "rename:Hexagon.app.prev->Hexagon.app")
    );
    // Must NEVER spawn a duplicate old app instance on rollback.
    assert!(!events.iter().any(|e| e == "spawn:Hexagon.app:"));
    Ok(())
}

#[test]
fn upgrade_launcher_rolls_back_on_spawn_failure() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (exe, run_dir, _) = setup_fake_bundles(&root, "3.5.0")?;
    let digest = sha('2');
    let req = ApplyUpgradeRequest {
        target_version: "3.5.0".into(),
        binary_digest: digest.clone(),
    };
    let prepared = PreparedUpgrade {
        target_version: "3.5.0".into(),
        binary_digest: digest,
    };
    let mut ops = FakeLauncher::new(vec![Some(DiskUpgradeState::TrialPrepared {
        candidate_ver: "3.5.0".into(),
    })]);
    ops.spawn_ok = false;
    let lifecycle = FakeLifecycle::default();
    let ctx = SwapContext {
        current_exe: &exe,
        run_dir: &run_dir,
        require_codesign: false,
        trial_timeout: Duration::from_secs(1),
        poll_interval: Duration::from_millis(5),
    };
    let outcome =
        upgrade_launcher::execute_swap_sync(&req, Some(&prepared), &ctx, &ops, &lifecycle)
            .map_err(|e| format!("{e:?}"))?;

    assert_eq!(
        outcome,
        ApplyUpgradeOutcome::RolledBack {
            reason: "trial_spawn_failed".into()
        }
    );
    assert!(lifecycle.resumed.load(Ordering::SeqCst));
    assert!(!lifecycle.committed_exit.load(Ordering::SeqCst));
    assert_eq!(fs::read(&exe)?, b"old-binary");
    Ok(())
}

#[test]
fn upgrade_launcher_rejects_symlink_staging_ancestor_and_cross_volume() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (exe, run_dir, _) = setup_fake_bundles(&root, "3.5.0")?;
    let digest = sha('3');
    let req = ApplyUpgradeRequest {
        target_version: "3.5.0".into(),
        binary_digest: digest.clone(),
    };
    let prepared = PreparedUpgrade {
        target_version: "3.5.0".into(),
        binary_digest: digest,
    };

    // 1. Cross-volume staged bundle fails closed BEFORE suspend_daemon or rename!
    let mut cross_vol_ops = FakeLauncher::new(vec![Some(DiskUpgradeState::TrialPrepared {
        candidate_ver: "3.5.0".into(),
    })]);
    cross_vol_ops.same_vol = false;
    let lifecycle = FakeLifecycle::default();
    let ctx = SwapContext {
        current_exe: &exe,
        run_dir: &run_dir,
        require_codesign: false,
        trial_timeout: Duration::from_secs(1),
        poll_interval: Duration::from_millis(5),
    };
    let err = upgrade_launcher::execute_swap_sync(
        &req,
        Some(&prepared),
        &ctx,
        &cross_vol_ops,
        &lifecycle,
    )
    .err()
    .ok_or("expected cross-volume refusal")?;
    assert_eq!(err.code, ErrorCode::PolicyHardRefusal);
    assert!(!lifecycle.suspended.load(Ordering::SeqCst));
    assert!(cross_vol_ops.take_events().is_empty());

    // 2. Symlink ancestor (`upgrade-staging/<ver>`) fails closed BEFORE suspend_daemon!
    let ver_dir = run_dir.join("upgrade-staging/3.5.0");
    let real_target = root.join("external-ver");
    fs::rename(&ver_dir, &real_target)?;
    symlink(&real_target, &ver_dir)?;
    let sym_ops = FakeLauncher::new(vec![Some(DiskUpgradeState::TrialPrepared {
        candidate_ver: "3.5.0".into(),
    })]);
    let err =
        upgrade_launcher::execute_swap_sync(&req, Some(&prepared), &ctx, &sym_ops, &lifecycle)
            .err()
            .ok_or("expected symlink staging ancestor refusal")?;
    assert_eq!(err.code, ErrorCode::Unauthorized);
    assert!(!lifecycle.suspended.load(Ordering::SeqCst));
    Ok(())
}

#[test]
fn upgrade_launcher_read_state_rejects_hardlinked_state_file() -> Test {
    let temp = tempfile::tempdir()?;
    let run_dir = temp.path().canonicalize()?;
    let state_path = run_dir.join("upgrade-state.json");
    let json =
        r#"{"schema_version":1,"phase":"Committed","active_ver":"3.5.0","committed_at_ms":1}"#;
    fs::write(&state_path, json)?;
    assert_eq!(
        upgrade_launcher::read_disk_upgrade_state(&run_dir).map_err(|e| format!("{e:?}"))?,
        Some(DiskUpgradeState::Committed {
            active_ver: "3.5.0".into(),
        })
    );
    fs::hard_link(&state_path, run_dir.join("upgrade-state-link.json"))?;
    assert!(upgrade_launcher::read_disk_upgrade_state(&run_dir).is_err());
    Ok(())
}

// ---- On-demand `notices.rs` tests ----

#[test]
fn notices_reads_bundled_rejects_oversized_symlink_and_supports_dev_fallback() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let app = root.join("Hexagon.app");
    let macos = app.join("Contents/MacOS");
    let resources = app.join("Contents/Resources");
    fs::create_dir_all(&macos)?;
    fs::create_dir_all(&resources)?;
    let exe = macos.join("hex-desktop");
    fs::write(&exe, b"bin")?;

    let valid_notices = ThirdPartyNotices {
        schema_version: 1,
        generated_from_lock_sha256: sha('9').into_inner(),
        source: "bundled".into(),
        rust_crates: vec![NoticePackage {
            name: "ring".into(),
            version: "0.17.0".into(),
            license: "ISC".into(),
            repository: Some("https://github.com/briansmith/ring".into()),
        }],
        npm_packages: vec![NoticePackage {
            name: "react".into(),
            version: "19.0.0".into(),
            license: "MIT".into(),
            repository: None,
        }],
    };
    let notices_path = resources.join("THIRD-PARTY-NOTICES.json");
    fs::write(&notices_path, serde_json::to_vec(&valid_notices)?)?;

    // Normal bundled read succeeds.
    let loaded = notices::read_for_exe(&exe, true).map_err(|e| format!("{e:?}"))?;
    assert_eq!(loaded, valid_notices);

    // Oversized (> 1 MiB) fails closed.
    fs::write(&notices_path, vec![b' '; MAX_NOTICES_BYTES + 1])?;
    assert!(notices::read_for_exe(&exe, true).is_err());

    // Symlink fails closed (`O_NOFOLLOW`).
    fs::remove_file(&notices_path)?;
    let target = root.join("outside.json");
    fs::write(&target, serde_json::to_vec(&valid_notices)?)?;
    symlink(&target, &notices_path)?;
    assert!(notices::read_for_exe(&exe, true).is_err());

    // Non-packaged debug dev exe returns minimal read-only fallback, while embedded fails closed.
    let dev_exe = root.join("target/debug/hex-desktop");
    let fallback = notices::read_for_exe(&dev_exe, false).map_err(|e| format!("{e:?}"))?;
    assert_eq!(fallback, ThirdPartyNotices::dev_fallback());
    assert!(notices::read_for_exe(&dev_exe, true).is_err());
    Ok(())
}

#[tokio::test]
async fn host_restart_fails_closed_after_begin_close_and_suspend_is_non_terminal() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let host = Host::new(root.clone(), root.join("missing-daemon"));
    // Non-terminal suspend succeeds when idle without setting `closing = true`.
    host.suspend_for_upgrade()
        .await
        .map_err(|e| format!("{e:?}"))?;
    host.suspend_for_upgrade()
        .await
        .map_err(|e| format!("{e:?}"))?;
    host.begin_close();
    assert!(matches!(
        host.suspend_for_upgrade().await,
        Err(ProtocolError {
            code: ErrorCode::BackendUnavailable,
            ..
        })
    ));
    assert!(matches!(
        host.restart().await,
        Err(ProtocolError {
            code: ErrorCode::BackendUnavailable,
            ..
        })
    ));
    Ok(())
}

#[tokio::test]
async fn host_suspend_blocks_peer_reconnect_and_first_rename_failure_resumes() -> Test {
    // 1. Host::suspend_for_upgrade() sets suspended=true so peer()/reconnect_loop() fail closed.
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let host = Host::new(root.clone(), root.join("missing-daemon"));
    assert!(!host.is_suspended());
    host.suspend_for_upgrade()
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(host.is_suspended());
    assert!(matches!(
        host.peer().await,
        Err(ProtocolError {
            code: ErrorCode::BackendUnavailable,
            ..
        })
    ));
    // Calling restart() clears suspended under lock when !closing (even if missing-daemon fails bootstrap).
    let _ = host.restart().await;
    assert!(!host.is_suspended());

    // Once closing=true, restart() MUST NOT clear suspended.
    host.suspend_for_upgrade()
        .await
        .map_err(|e| format!("{e:?}"))?;
    host.begin_close();
    assert!(matches!(
        host.restart().await,
        Err(ProtocolError {
            code: ErrorCode::BackendUnavailable,
            ..
        })
    ));
    assert!(host.is_suspended());

    // 2. First rename (active -> prev) failure MUST invoke resume_old_daemon() so Host never stays stuck suspended.
    let (exe, run_dir, _) = setup_fake_bundles(&root, "3.5.0")?;
    let digest = sha('4');
    let req = ApplyUpgradeRequest {
        target_version: "3.5.0".into(),
        binary_digest: digest.clone(),
    };
    let prepared = PreparedUpgrade {
        target_version: "3.5.0".into(),
        binary_digest: digest,
    };
    let mut ops = FakeLauncher::new(vec![Some(DiskUpgradeState::TrialPrepared {
        candidate_ver: "3.5.0".into(),
    })]);
    ops.fail_first_rename = true;
    let lifecycle = FakeLifecycle::default();
    let ctx = SwapContext {
        current_exe: &exe,
        run_dir: &run_dir,
        require_codesign: false,
        trial_timeout: Duration::from_secs(1),
        poll_interval: Duration::from_millis(5),
    };
    let err = upgrade_launcher::execute_swap_sync(&req, Some(&prepared), &ctx, &ops, &lifecycle)
        .err()
        .ok_or("expected first rename failure")?;
    assert_eq!(err.code, ErrorCode::BackendUnavailable);
    assert!(lifecycle.suspended.load(Ordering::SeqCst));
    assert!(lifecycle.resumed.load(Ordering::SeqCst));
    assert!(!lifecycle.committed_exit.load(Ordering::SeqCst));
    assert_eq!(fs::read(&exe)?, b"old-binary");
    Ok(())
}

#[test]
fn desktop_prepared_upgrade_binds_page_and_epoch_and_clears_on_navigation() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let host = Arc::new(Host::new(root.clone(), root.join("daemon")));
    let state = Desktop::new(host, Shortcut::new());
    let prepared = PreparedUpgrade {
        target_version: "3.5.0".into(),
        binary_digest: sha('a'),
    };
    let page = state.page();
    let epoch = SafeU64::from_u32(7);

    // Wrong page fails closed and consumes/clears stale entry.
    state.record_prepared_upgrade(page, epoch, prepared.clone());
    assert!(state.take_prepared_upgrade(page + 1, epoch).is_none());

    // Wrong peer epoch fails closed.
    state.record_prepared_upgrade(page, epoch, prepared.clone());
    assert!(
        state
            .take_prepared_upgrade(page, SafeU64::from_u32(8))
            .is_none()
    );

    // Explicit clear (navigation / daemon restart) discards entry.
    state.record_prepared_upgrade(page, epoch, prepared.clone());
    state.clear_prepared_upgrade();
    assert!(state.take_prepared_upgrade(page, epoch).is_none());

    // Exact (page, epoch) succeeds once and is one-time consumed.
    state.record_prepared_upgrade(page, epoch, prepared.clone());
    assert_eq!(state.take_prepared_upgrade(page, epoch), Some(prepared));
    assert!(state.take_prepared_upgrade(page, epoch).is_none());
    Ok(())
}

#[tokio::test]
async fn approval_dispatch_attests_prepare_upgrade_and_records_prepared_state() -> Test {
    let m = mock()?;
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let host = Arc::new(Host::new(root.clone(), root.join("daemon")));
    let state = Desktop::new(host, Shortcut::new());
    let digest = sha('a');
    let receipt_id = ApprovalReceiptId::new(uuid::Uuid::now_v7().to_string());
    let status = UpgradeStatusSnapshot {
        current_version: "3.4.0".into(),
        phase: UpgradePhase::StagedVerified {
            target_version: "3.5.0".into(),
            binary_digest: digest.clone(),
        },
        trial_timeout_ms: SafeU64::from_u32(30_000),
        snapshot_precheck: None,
        updated_at_ms: SafeU64::from_u32(10),
    };
    let precheck = UpgradeSnapshotPrecheckSummary {
        verified: true,
        main_db_bytes: SafeU64::from_u32(1024),
        required_disk_bytes: SafeU64::from_u32(2560),
        available_disk_bytes: SafeU64::from_u32(100_000),
        main_sha256: Some(digest.clone()),
        has_wal_digest: false,
        has_shm_digest: false,
    };

    let server = tokio::spawn({
        let m = m.clone();
        let digest = digest.clone();
        let receipt_id = receipt_id.clone();
        async move {
            // 1. First GetUpgradeStatus query (before confirm) + 2. Second GetUpgradeStatus (TOCTOU recheck).
            // P1-1: volatile updated_at_ms & available_disk_bytes drift between reads MUST still pass!
            let mut rpc_io = m.accept(true).await?;
            for poll_idx in 0..2u32 {
                let frame = read(&mut rpc_io).await?;
                let ClientFrame::Query {
                    request_id,
                    query: QueryRequest::GetUpgradeStatus,
                } = frame
                else {
                    return Err("expected GetUpgradeStatus".into());
                };
                let mut polled_status = status.clone();
                polled_status.updated_at_ms = SafeU64::from_u32(10 + poll_idx * 500);
                polled_status.snapshot_precheck = Some(UpgradeSnapshotPrecheckSummary {
                    verified: true,
                    main_db_bytes: SafeU64::from_u32(1024),
                    required_disk_bytes: SafeU64::from_u32(2560),
                    available_disk_bytes: SafeU64::from_u32(100_000 - poll_idx * 10_000),
                    main_sha256: Some(digest.clone()),
                    has_wal_digest: false,
                    has_shm_digest: false,
                });
                send(
                    &mut rpc_io,
                    &ServerFrame::QueryResult {
                        request_id,
                        result: QueryResponse::UpgradeStatus {
                            status: polled_status,
                        },
                    },
                )
                .await?;
            }
            // Private control socket for AttestHumanApproval.
            let mut priv_io = m.accept(true).await?;
            let n = timeout(wire::LIMIT, priv_io.read_u32()).await??;
            let mut buf = vec![0; n as usize];
            priv_io.read_exact(&mut buf).await?;
            let v: serde_json::Value = serde_json::from_slice(&buf)?;
            assert_eq!(
                v.pointer("/AttestHumanApproval/kind")
                    .and_then(|x| x.as_str()),
                Some("PrepareAppUpdateRestart")
            );
            send(
                &mut priv_io,
                &serde_json::json!({ "ApprovalAttested": receipt_id }),
            )
            .await?;

            // Command arrives on isolated execution() socket with injected receipt_id!
            let mut exec_io = m.accept(true).await?;
            let cmd_frame = read(&mut exec_io).await?;
            let ClientFrame::Command {
                request_id,
                command:
                    CommandRequest::PrepareAppUpdateRestart {
                        target_version,
                        expected_sha256,
                        host_approval_receipt_id,
                    },
            } = cmd_frame
            else {
                return Err("expected PrepareAppUpdateRestart".into());
            };
            assert_eq!(target_version, "3.5.0");
            assert_eq!(expected_sha256, digest);
            assert_eq!(host_approval_receipt_id, Some(receipt_id));
            send(
                &mut exec_io,
                &ServerFrame::CommandAck {
                    request_id,
                    result: CommandResponse::AppUpdateRestartPrepared {
                        target_version,
                        binary_digest: digest,
                        snapshot_precheck: precheck,
                    },
                },
            )
            .await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((rpc_io, priv_io, exec_io))
        }
    });

    let body = tauri::ipc::InvokeBody::Json(serde_json::json!({
        "frame": {
            "type": "command",
            "request_id": "req-prep-1",
            "command": {
                "op": "prepare_app_update_restart",
                "target_version": "3.5.0",
                "expected_sha256": digest,
                "host_approval_receipt_id": null
            }
        }
    }));
    let intent = approval::intent("hex_native_command", &body).map_err(|e| format!("{e:?}"))?;
    let confirmed = Arc::new(AtomicBool::new(false));
    let confirmed_flag = confirmed.clone();
    let reply = approval::dispatch(
        &state,
        &m.peer,
        intent,
        || true,
        move |prompt| {
            confirmed_flag.store(true, Ordering::SeqCst);
            async move {
                assert!(prompt.contains("3.5.0"));
                Ok(())
            }
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;

    assert!(confirmed.load(Ordering::SeqCst));
    assert!(matches!(
        reply,
        ServerFrame::CommandAck {
            result: CommandResponse::AppUpdateRestartPrepared { .. },
            ..
        }
    ));
    let recorded = state
        .take_prepared_upgrade(state.page(), m.peer.epoch)
        .ok_or("expected recorded PreparedUpgrade")?;
    assert_eq!(recorded.target_version, "3.5.0");
    assert_eq!(recorded.binary_digest, digest);
    let _ = server.await??;
    Ok(())
}

#[tokio::test]
async fn approval_dispatch_rejects_binary_digest_drift_on_recheck() -> Test {
    let m = mock()?;
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let host = Arc::new(Host::new(root.clone(), root.join("daemon")));
    let state = Desktop::new(host, Shortcut::new());
    let digest = sha('a');
    let tampered = sha('b');

    let server = tokio::spawn({
        let m = m.clone();
        let digest = digest.clone();
        async move {
            let mut rpc_io = m.accept(true).await?;
            for poll_idx in 0..2u32 {
                let frame = read(&mut rpc_io).await?;
                let ClientFrame::Query {
                    request_id,
                    query: QueryRequest::GetUpgradeStatus,
                } = frame
                else {
                    return Err("expected GetUpgradeStatus".into());
                };
                let binary_digest = if poll_idx == 0 {
                    digest.clone()
                } else {
                    tampered.clone()
                };
                send(
                    &mut rpc_io,
                    &ServerFrame::QueryResult {
                        request_id,
                        result: QueryResponse::UpgradeStatus {
                            status: UpgradeStatusSnapshot {
                                current_version: "3.4.0".into(),
                                phase: UpgradePhase::StagedVerified {
                                    target_version: "3.5.0".into(),
                                    binary_digest,
                                },
                                trial_timeout_ms: SafeU64::from_u32(30_000),
                                snapshot_precheck: None,
                                updated_at_ms: SafeU64::from_u32(10 + poll_idx),
                            },
                        },
                    },
                )
                .await?;
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(rpc_io)
        }
    });

    let body = tauri::ipc::InvokeBody::Json(serde_json::json!({
        "frame": {
            "type": "command",
            "request_id": "req-prep-tamper",
            "command": {
                "op": "prepare_app_update_restart",
                "target_version": "3.5.0",
                "expected_sha256": digest,
                "host_approval_receipt_id": null
            }
        }
    }));
    let intent = approval::intent("hex_native_command", &body).map_err(|e| format!("{e:?}"))?;
    let err = approval::dispatch(&state, &m.peer, intent, || true, |_| async { Ok(()) })
        .await
        .err()
        .ok_or("expected rejection when binary_digest changes between confirm and recheck")?;
    assert_eq!(err.code, ErrorCode::Unauthorized);
    assert!(
        state
            .take_prepared_upgrade(state.page(), m.peer.epoch)
            .is_none()
    );
    let _ = server.await??;
    Ok(())
}
