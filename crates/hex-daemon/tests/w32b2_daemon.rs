//! W32B2-DAEMON deterministic offline subsystem regression suites:
//! - Suite 2: Safe Large-Output Spool (0700/0600/O_NOFOLLOW, SecretRedactor, 16 MiB cap, eviction)
//! - Suite 5b: O(1) TopicByteIndex 8 MiB lag budget tracking
//! - Suite 6: PTY 10ms / 65,533 B burst coalescing & Express Lane input
//! - Suite 7: SQLite auto_vacuum = INCREMENTAL, 0ms legacy startup, VACUUM INTO upgrade & 10% reclaim

use hex_core::{SecretRedactor, condenser::SPOOL_THRESHOLD_BYTES};
use hex_daemon::{
    Error,
    auth::{AppKey, AuthGate, Op},
    platform::Cleanup,
    pty::Terminal,
    spool::{
        MAX_SPOOL_FILE_BYTES, MAX_SPOOL_FILES, MAX_SPOOL_TOTAL_BYTES, REDACTED_OMITTED_SUMMARY,
        SPOOL_TTL, SpoolOutcome, SpoolPolicy, SpoolStore,
    },
    store::{
        Store,
        maintenance::{
            FREELIST_START_THRESHOLD, FREELIST_STOP_THRESHOLD, IDLE_MIGRATION_DELAY,
            MIN_BATCH_COOLDOWN, MaintenanceState, batch_cooldown, maybe_idle_migrate,
            run_reclaim_round, vacuum_status,
        },
    },
    transport::{LAG_RESYNC_REASON, MAX_SUBSCRIBER_LAG_BYTES, TopicByteIndex},
};
use rusqlite::Connection;
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn wait_ms(ms: u64) {
    let (_tx, rx) = mpsc::channel::<()>();
    let _ = rx.recv_timeout(Duration::from_millis(ms));
}

fn private_root(base: &Path, name: &str) -> Test<std::path::PathBuf> {
    let p = base.join(name);
    fs::create_dir_all(&p)?;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700))?;
    Ok(p)
}

#[test]
fn spool_permissions_nofollow_and_idempotent_sha256_write() -> Test {
    let dir = tempfile::tempdir()?;
    let root = private_root(dir.path(), "v2root")?;
    let store = SpoolStore::open(&root)?;

    let spool_dir = root.join("spool");
    let dir_meta = spool_dir.symlink_metadata()?;
    assert!(dir_meta.is_dir());
    assert!(!dir_meta.file_type().is_symlink());
    assert_eq!(dir_meta.mode() & 0o7777, 0o700);
    assert_eq!(dir_meta.uid(), nix::unistd::geteuid().as_raw());

    let redactor = SecretRedactor::new();
    let payload = "alpha beta gamma delta\n".repeat(600);
    assert!(payload.len() > SPOOL_THRESHOLD_BYTES);

    let SpoolOutcome::Spooled {
        summary,
        sha256_hex,
        truncated,
    } = store.ingest(&payload, &redactor)?
    else {
        return Err("expected Spooled outcome".into());
    };
    assert!(!truncated);
    assert!(summary.text.len() <= 4_096);
    assert!(summary.text.contains("spool="));
    assert!(!summary.text.contains(&root.display().to_string()));
    assert!(!summary.text.contains("/tmp"));
    assert!(!summary.text.contains("/var"));
    assert_eq!(sha256_hex.len(), 64);
    assert!(
        sha256_hex
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    );
    assert!(
        summary
            .text
            .contains(&format!("spool={}", &sha256_hex[..16]))
    );

    let file_path = spool_dir.join(&sha256_hex);
    let file_meta = file_path.symlink_metadata()?;
    assert!(file_meta.is_file());
    assert!(!file_meta.file_type().is_symlink());
    assert_eq!(file_meta.mode() & 0o7777, 0o600);
    assert_eq!(file_meta.nlink(), 1);
    assert_eq!(fs::read_to_string(&file_path)?, payload);
    assert_eq!(store.read_object(&sha256_hex)?, payload.as_bytes());

    // Identical payload reuses existing content-addressed file idempotently.
    let SpoolOutcome::Spooled {
        sha256_hex: second_hash,
        ..
    } = store.ingest(&payload, &redactor)?
    else {
        return Err("expected idempotent Spooled".into());
    };
    assert_eq!(second_hash, sha256_hex);
    assert_eq!(fs::read_dir(&spool_dir)?.count(), 1);

    // Symlinked spool directory must be rejected fail-closed.
    let bad_root = private_root(dir.path(), "badroot")?;
    let target = private_root(dir.path(), "real_target")?;
    symlink(&target, bad_root.join("spool"))?;
    assert!(matches!(SpoolStore::open(&bad_root), Err(Error::Denied)));
    Ok(())
}

#[test]
fn spool_redactor_blocks_raw_secret_writes_on_disk() -> Test {
    let dir = tempfile::tempdir()?;
    let root = private_root(dir.path(), "v2root")?;
    let store = SpoolStore::open(&root)?;
    let redactor = SecretRedactor::new();

    let secret = "sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    assert!(redactor.inspect(secret).is_err());

    let mut raw = "diagnostic log line\n".repeat(500);
    raw.push_str("token=");
    raw.push_str(secret);
    raw.push('\n');

    let outcome = store.ingest(&raw, &redactor)?;
    match &outcome {
        SpoolOutcome::Spooled { summary, .. } => {
            assert!(summary.text.len() <= 4_096);
            assert!(!summary.text.contains(secret));
        }
        SpoolOutcome::RedactedOmitted(msg) => {
            assert_eq!(msg, REDACTED_OMITTED_SUMMARY);
        }
        SpoolOutcome::Inline(s) => {
            assert!(!s.contains(secret));
        }
    }

    // Verify the raw secret NEVER landed on disk in any file inside spool/.
    for entry in fs::read_dir(root.join("spool"))? {
        let content = fs::read_to_string(entry?.path())?;
        assert!(
            !content.contains(secret),
            "raw secret must never be written to spool directory"
        );
    }
    Ok(())
}

#[test]
fn spool_16mib_cap_eviction_and_startup_orphan_sweep() -> Test {
    assert_eq!(SPOOL_THRESHOLD_BYTES, 8_192);
    assert_eq!(MAX_SPOOL_FILE_BYTES, 16 * 1024 * 1024);
    assert_eq!(MAX_SPOOL_FILES, 512);
    assert_eq!(MAX_SPOOL_TOTAL_BYTES, 128 * 1024 * 1024);
    assert_eq!(SPOOL_TTL, Duration::from_secs(7 * 86_400));

    let dir = tempfile::tempdir()?;
    let root = private_root(dir.path(), "v2root")?;
    let redactor = SecretRedactor::new();

    // Verify 16 MiB cap truncates cleanly on a UTF-8 char boundary.
    let store = SpoolStore::open(&root)?;
    let mut oversized = String::with_capacity(MAX_SPOOL_FILE_BYTES + 128);
    oversized.push_str(&"a".repeat(MAX_SPOOL_FILE_BYTES - 1));
    oversized.push_str("éééééééé");
    let SpoolOutcome::Spooled {
        summary,
        sha256_hex,
        truncated,
    } = store.ingest(&oversized, &redactor)?
    else {
        return Err("expected Spooled for 16 MiB+".into());
    };
    assert!(truncated);
    assert!(summary.text.len() <= 4_096);
    let on_disk = fs::read(root.join("spool").join(&sha256_hex))?;
    assert!(on_disk.len() <= MAX_SPOOL_FILE_BYTES);
    assert!(std::str::from_utf8(&on_disk).is_ok());

    // Deterministic FIFO eviction on max_files and max_total_bytes.
    let evict_root = private_root(dir.path(), "evict")?;
    let policy = SpoolPolicy {
        max_files: 3,
        max_total_bytes: 32 * 1024,
        ttl: Duration::from_secs(3600),
    };
    let bounded = SpoolStore::open_with_policy(&evict_root, policy)?;
    let mut digests = Vec::new();
    for i in 0..5 {
        let body = format!("record-{i}-{}", "x".repeat(9_000));
        let SpoolOutcome::Spooled { sha256_hex, .. } = bounded.ingest(&body, &redactor)? else {
            return Err("expected Spooled".into());
        };
        digests.push(sha256_hex);
        wait_ms(15);
    }
    let remaining: Vec<String> = fs::read_dir(evict_root.join("spool"))?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(remaining.len() <= 3);
    let total_bytes: u64 = fs::read_dir(evict_root.join("spool"))?
        .filter_map(|e| e.ok())
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum();
    assert!(total_bytes <= 32 * 1024);
    assert!(remaining.contains(digests.last().ok_or("last")?));
    assert!(!remaining.contains(&digests[0]));

    // Startup synchronous sweep removes orphan .part-* files and TTL-expired files.
    let ttl_root = private_root(dir.path(), "ttl")?;
    let ttl_policy = SpoolPolicy {
        max_files: 16,
        max_total_bytes: 1024 * 1024,
        ttl: Duration::from_secs(1),
    };
    let ttl_store = SpoolStore::open_with_policy(&ttl_root, ttl_policy)?;
    let SpoolOutcome::Spooled {
        sha256_hex: expired_name,
        ..
    } = ttl_store.ingest(&"z".repeat(9_000), &redactor)?
    else {
        return Err("expected Spooled".into());
    };
    let orphan = ttl_root.join("spool").join(".part-orphan-sweep-test");
    fs::write(&orphan, b"partial")?;
    wait_ms(1_150);

    let _reopened = SpoolStore::open_with_policy(&ttl_root, ttl_policy)?;
    assert!(!orphan.exists(), "orphan .part-* must be swept on startup");
    assert!(
        !ttl_root.join("spool").join(expired_name).exists(),
        "expired spool file must be swept on startup"
    );
    Ok(())
}

#[test]
fn topic_byte_index_tracks_8mib_lag_in_o1() {
    assert_eq!(MAX_SUBSCRIBER_LAG_BYTES, 8 * 1024 * 1024);
    assert!(LAG_RESYNC_REASON.contains("8 MiB"));

    let mut idx = TopicByteIndex::default();
    let chunk = 1024 * 1024u64;
    for seq in 1..=8 {
        idx.record(seq, chunk);
    }
    assert_eq!(idx.head_seq(), 8);
    assert_eq!(idx.head_cum_bytes(), 8 * chunk);
    assert_eq!(idx.cum_bytes_at(0), Some(0));
    assert_eq!(idx.cum_bytes_at(4), Some(4 * chunk));
    assert_eq!(idx.lag_bytes(0), 8 * chunk);
    assert!(idx.lag_bytes(0) <= MAX_SUBSCRIBER_LAG_BYTES as u64);

    // One more byte pushes lag over the 8 MiB circuit breaker budget.
    idx.record(9, 1);
    assert!(idx.lag_bytes(0) > MAX_SUBSCRIBER_LAG_BYTES as u64);
    assert_eq!(idx.lag_bytes(idx.cum_bytes_at(8).unwrap_or(0)), 1);
}

#[test]
fn pty_burst_coalescing_utf8_and_express_lane_input() -> Test {
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let id = Uuid::now_v7();
    let gate = AuthGate::new([9; 32]);
    let c = gate.challenge()?;
    let proof = AppKey::new([9; 32]).prove(c.bytes());
    let s = gate.accept(c, &proof)?;
    let store = Store::open(dir.path())?;
    let mut p = Terminal::open(
        &store,
        &gate,
        &s,
        id,
        gate.issue(&s, id, Op::Run, Duration::from_secs(15))?,
    )?;
    let keys = p.input()?;

    // Emit a multi-byte UTF-8 burst and verify coalescing + valid UTF-8 + 65,533 B cap.
    keys.send(b"LC_ALL=C; i=0; while [ $i -lt 600 ]; do printf '\\344\\270\\255\\346\\226\\207-%04d-abcdefghij\\n' $i; i=$((i+1)); done; read tok; printf 'ECHO:%s\\n' \"$tok\"; exit 0\n")?;

    let mut frame_count = 0usize;
    let mut max_frame_len = 0usize;
    let mut combined = Vec::new();
    let mut sent_express = false;
    let deadline = Instant::now() + Duration::from_secs(10);

    while let Some(frame) = p.next_frame(Duration::from_secs(2))? {
        assert!(Instant::now() < deadline);
        assert!(
            frame.text.len() <= 65_533,
            "burst frame exceeded 65,533 B: {}",
            frame.text.len()
        );
        let text = std::str::from_utf8(&frame.text)?;
        frame_count += 1;
        max_frame_len = max_frame_len.max(frame.text.len());
        combined.extend_from_slice(text.as_bytes());

        if !sent_express && combined.len() > 2_000 {
            let t0 = Instant::now();
            keys.send(b"express-ok\n")?;
            let elapsed = t0.elapsed();
            assert!(
                elapsed < Duration::from_millis(50),
                "Express Lane Input::send stalled: {elapsed:?}"
            );
            sent_express = true;
        }
    }
    if !sent_express {
        keys.send(b"express-ok\n")?;
    }
    let full = String::from_utf8(combined)?;
    assert!(full.contains("中文-0000-abcdefghij"));
    assert!(full.contains("中文-0599-abcdefghij"));
    assert!(full.contains("ECHO:express-ok"));
    assert!(
        frame_count < 300,
        "expected burst coalescing (< 300 frames for 600 lines), got {frame_count}"
    );
    assert!(max_frame_len > 100);

    let report = p.stop()?;
    assert_eq!(report.group_cleanup, Cleanup::Confirmed);

    // terminal.sqlite opened for the new store must use auto_vacuum = INCREMENTAL (2).
    let term_db = Connection::open(dir.path().join("terminal.sqlite"))?;
    let av: i64 = term_db.query_row("PRAGMA auto_vacuum", [], |r| r.get(0))?;
    assert_eq!(
        av, 2,
        "new terminal.sqlite must have auto_vacuum = INCREMENTAL"
    );
    Ok(())
}

fn create_legacy_db(root: &Path, user_version: i64) -> Test {
    let db = Connection::open(root.join("main.sqlite"))?;
    db.execute_batch("PRAGMA auto_vacuum = NONE;")?;
    db.execute_batch(include_str!("../src/store/main.sql"))?;
    db.pragma_update(None, "application_id", i32::from_be_bytes(*b"HXDB"))?;
    db.execute_batch(&format!(
        "PRAGMA user_version={user_version}; CREATE TABLE keep(x); INSERT INTO keep VALUES(7);"
    ))?;
    Ok(())
}

#[test]
fn sqlite_incremental_vacuum_legacy_zero_ms_upgrade_and_duty_cycle_reclaim() -> Test {
    // 1. New DB opens with auto_vacuum == 2 at ~0ms cost.
    let fresh_dir = tempfile::tempdir()?;
    let t0 = Instant::now();
    let fresh = Store::open(fresh_dir.path())?;
    assert!(t0.elapsed() < Duration::from_secs(2));
    assert!(fresh.actor().incremental_vacuum_enabled());
    let (mode, _) = vacuum_status(fresh.actor())?;
    assert_eq!(mode, 2);

    // 2. Deleting rows creates >= 64 freelist pages; 10% duty-cycle reclaim lowers freelist < 16.
    fresh.actor().write(|db| {
        db.execute_batch("CREATE TABLE IF NOT EXISTS churn(id INTEGER PRIMARY KEY, blob TEXT);")?;
        for i in 0..180 {
            db.execute(
                "INSERT INTO churn(id, blob) VALUES(?1, ?2)",
                rusqlite::params![i, "p".repeat(2_048)],
            )?;
        }
        Ok(())
    })?;
    fresh.actor().write(|db| {
        db.execute("DELETE FROM churn", [])?;
        Ok(())
    })?;
    let (_, free_before) = vacuum_status(fresh.actor())?;
    assert!(
        free_before >= FREELIST_START_THRESHOLD,
        "expected >= 64 freelist pages, got {free_before}"
    );

    // Active turns must cause immediate yield (0 batches run).
    let yielded = run_reclaim_round(fresh.actor(), || true, |_| {})?;
    assert_eq!(yielded.batches_run, 0);

    // When idle, incremental_vacuum(4) reclaims down to < 16 with cooldown >= max(2ms, d * 9).
    let cooldowns = std::cell::RefCell::new(Vec::new());
    let report = run_reclaim_round(fresh.actor(), || false, |d| cooldowns.borrow_mut().push(d))?;
    assert!(report.batches_run > 0);
    assert!(report.freelist_before >= FREELIST_START_THRESHOLD);
    assert!(
        report.freelist_after < FREELIST_STOP_THRESHOLD,
        "expected freelist < 16, got {}",
        report.freelist_after
    );
    assert!(cooldowns.borrow().iter().all(|&c| c >= MIN_BATCH_COOLDOWN));
    assert_eq!(
        batch_cooldown(Duration::from_millis(1)),
        Duration::from_millis(9)
    );
    assert_eq!(
        batch_cooldown(Duration::from_micros(50)),
        MIN_BATCH_COOLDOWN
    );
    drop(fresh);

    // 3. Existing current-schema DB with auto_vacuum == 0 starts in ~0ms WITHOUT startup VACUUM.
    let legacy_v2_dir = tempfile::tempdir()?;
    drop(Store::open(legacy_v2_dir.path())?);
    {
        let db = Connection::open(legacy_v2_dir.path().join("main.sqlite"))?;
        db.execute_batch("PRAGMA auto_vacuum = NONE; VACUUM;")?;
        assert_eq!(
            db.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0))?,
            0
        );
    }
    let t_legacy = Instant::now();
    let legacy_store = Store::open(legacy_v2_dir.path())?;
    assert!(t_legacy.elapsed() < Duration::from_secs(2));
    assert!(
        !legacy_store.actor().incremental_vacuum_enabled(),
        "legacy auto_vacuum==0 DB must not run blocking startup VACUUM"
    );
    let (legacy_mode, _) = vacuum_status(legacy_store.actor())?;
    assert_eq!(legacy_mode, 0);

    // Bounded idle migration (<= 32 MiB) waits >= 30s idle before switching to auto_vacuum == 2.
    let mut mstate = MaintenanceState::default();
    let base_t = Instant::now();
    assert!(!maybe_idle_migrate(
        &mut mstate,
        legacy_store.actor(),
        false,
        base_t
    )?);
    assert!(!maybe_idle_migrate(
        &mut mstate,
        legacy_store.actor(),
        false,
        base_t + Duration::from_secs(10)
    )?);
    assert!(maybe_idle_migrate(
        &mut mstate,
        legacy_store.actor(),
        false,
        base_t + IDLE_MIGRATION_DELAY + Duration::from_secs(1)
    )?);
    assert!(legacy_store.actor().incremental_vacuum_enabled());
    assert_eq!(vacuum_status(legacy_store.actor())?.0, 2);
    drop(legacy_store);

    // 4. Hot-upgrade VACUUM INTO transitions legacy user_version=1 (auto_vacuum==0) DB to 2.
    let upgrade_dir = tempfile::tempdir()?;
    create_legacy_db(upgrade_dir.path(), 1)?;
    let upgraded = Store::open(upgrade_dir.path())?;
    assert!(upgraded.actor().incremental_vacuum_enabled());
    let (up_mode, _) = vacuum_status(upgraded.actor())?;
    assert_eq!(
        up_mode, 2,
        "VACUUM INTO hot-upgrade must transition legacy DB to auto_vacuum == 2"
    );
    Ok(())
}
