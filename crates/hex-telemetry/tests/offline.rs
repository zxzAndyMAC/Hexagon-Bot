use hex_core::{AttemptEpoch, BotId, DeterministicIdGen, SessionId, TurnId};
use hex_telemetry::{
    local::*,
    quota::{self, BillingScope, Enforcement, Freshness, Metric, QuotaBook, QuotaSnapshot, Window},
    timing::*,
    usage::*,
};
use serde_json::json;
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};
type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn real_layouts_and_private_fields() -> Test {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut scan = Scanner::new(7);
    for (source, file) in [
        (Source::Claude, "claude.jsonl"),
        (Source::Codex, "codex.jsonl"),
        (Source::OpenCode, "opencode.db"),
        (Source::Antigravity, "antigravity.db"),
        (Source::Gemini, "session-gemini.json"),
    ] {
        let path = root.join(file);
        let entries = scan.scan(source, &path, &root.join("cache"))?;
        assert_eq!(entries.len(), 1, "{file}");
        let e = &entries[0].entry;
        assert_eq!(e.host, 7);
        assert_eq!(e.source, source);
        assert_eq!(e.counts.total(), 20);
        assert_eq!(e.counts.input, 10);
        assert_eq!(e.counts.output, 5);
        if source != Source::Claude {
            assert_eq!(e.counts.reasoning, 2)
        }
        let debug = format!("{entries:?}");
        for marker in ["PRIVATE_BODY", "/private", "@", "msg-a", "req-a"] {
            assert!(!debug.contains(marker))
        }
        assert!(scan.scan(source, &path, &root.join("cache"))?.is_empty());
    }
    for (source, file) in [
        (Source::OpenCode, "msg.json"),
        (Source::Antigravity, "antigravity.jsonl"),
    ] {
        assert!(
            scan.scan(source, &root.join(file), &root.join("cache"))?
                .is_empty()
        );
    }
    assert_eq!(scan.unattributed(), 100);
    Ok(())
}
#[test]
fn checkpoint_partial_utf8_rotation_and_truncation() -> Test {
    let root = tempfile::tempdir()?;
    let path = root.path().join("file.jsonl");
    let cache = root.path().join("cache");
    let mut s = Scanner::new(9);
    let row = include_str!("fixtures/claude.jsonl");
    let next = row.replace("req-a", "req-b").replace("PRIVATE_BODY", "字");
    let split = next.find('字').ok_or("fixture")? + 1;
    let mut f = fs::File::create(&path)?;
    f.write_all(row.as_bytes())?;
    f.write_all(&next.as_bytes()[..split])?;
    assert_eq!(s.scan(Source::Claude, &path, &cache)?.len(), 1);
    let cursor = s.cursor(Source::Claude, &path).ok_or("cursor")?.clone();
    assert_eq!(cursor.offset, row.len() as u64);
    let mut s = Scanner::restore(s.checkpoint());
    f.write_all(&next.as_bytes()[split..])?;
    assert_eq!(s.scan(Source::Claude, &path, &cache)?.len(), 1);
    fs::write(&path, row.replace("req-a", "req-c"))?;
    assert_eq!(s.scan(Source::Claude, &path, &cache)?.len(), 1);
    fs::rename(&path, root.path().join("rotated.jsonl"))?;
    fs::write(&path, format!("{row}{}", row.replace("req-a", "req-d")))?;
    assert_eq!(s.scan(Source::Claude, &path, &cache)?.len(), 1);
    #[cfg(unix)]
    assert_ne!(
        s.cursor(Source::Claude, &path).ok_or("cursor")?.stamp.inode,
        cursor.stamp.inode
    );
    assert_eq!(s.unattributed(), 80);
    fs::write(&path, "{broken}\n")?;
    assert_eq!(s.scan(Source::Claude, &path, &cache), Err(Error::Format));
    assert_eq!(s.unattributed(), 80);
    Ok(())
}
#[test]
fn native_compressed_rollout_is_idempotent() -> Test {
    let root = tempfile::tempdir()?;
    let raw = include_bytes!("fixtures/codex.jsonl");
    let input = zstd::encode_all(raw.as_slice(), 1)?;
    let path = root.path().join("rollout.jsonl.zst");
    fs::write(&path, [input.clone(), input].concat())?;
    let mut s = Scanner::new(7);
    assert_eq!(
        s.scan(Source::Codex, &path, &root.path().join("cache"))?
            .len(),
        1
    );
    assert_eq!(s.unattributed(), 20);
    Ok(())
}
#[test]
fn compressed_and_output_hard_caps_and_frame_limit() -> Test {
    assert_eq!(COMPRESSED_LIMIT, 32 * 1024 * 1024);
    assert_eq!(EXPANDED_LIMIT, 64 * 1024 * 1024);
    assert_eq!(
        unpack(&vec![0; COMPRESSED_LIMIT as usize + 1]),
        Err(Error::Limit)
    );
    let bomb = zstd::encode_all(std::io::repeat(0).take(EXPANDED_LIMIT + 1), 1)?;
    assert_eq!(unpack(&bomb), Err(Error::Limit));
    assert!(unpack(&bomb[..bomb.len() - 1]).is_err());
    let frame = zstd::encode_all("".as_bytes(), 1)?;
    assert_eq!(unpack(&frame.repeat(4097)), Err(Error::Limit));
    Ok(())
}
#[test]
fn watch_filter() {
    for p in [
        "ledger.db-shm",
        "ledger.db-wal",
        "antigravity-cache/ledger.jsonl",
        "private/cache/foo.db",
        "../x.jsonl",
        "anything.log",
    ] {
        assert!(!watchable(Path::new(p), Path::new("private/cache")));
    }
    assert!(watchable(
        Path::new("sessions/a.jsonl.zst"),
        Path::new("cache")
    ));
}
#[test]
fn nested_waits_and_stop_seal() {
    let mut t = hex_telemetry::timing::Generation::new(0);
    use Phase::*;
    use Wait::*;
    for (ms, phase) in [
        (0, Phase::Generation),
        (10, Begin(Paused)),
        (20, Begin(Cooling)),
        (25, Begin(Cooling)),
        (30, End(Paused)),
        (40, Begin(BlockingTool(2))),
        (50, End(Cooling)),
        (60, End(BlockingTool(2))),
        (70, Output(2)),
        (70, Stop),
        (1000, Visible(50)),
    ] {
        t.record(ms, phase);
    }
    assert_eq!(t.metrics().active_generation_ms, 20);
    assert_eq!(t.metrics().wall_ms, 70);
    assert_eq!(t.metrics().live_tok_s, Some(100.0));
    assert_eq!(t.metrics().ttft_ms, None);
}
#[test]
fn paired_zero_and_rollback() {
    let mut r = TimedRate::default();
    for (n, d, expected) in [
        (10, 10, None),
        (11, 10, None),
        (13, 20, Some(200.)),
        (2, 30, None),
        (5, 3, None),
        (15, 103, Some(100.)),
    ] {
        assert_eq!(r.sample(n, d), expected)
    }
}
fn identity() -> BillingScope {
    BillingScope {
        host: 10,
        account_key: Some(2),
        pool_kind: 3,
        provider: 4,
        model_set: 5,
        project: 6,
    }
}
#[test]
fn provider_windows_are_independent_and_time_bounded() {
    let target = identity();
    let claude = QuotaSnapshot::parse(
        target.clone(),
        quota::Source::StatusLine,
        &json!({"rate_limits":{"five_hour":{"used_percentage":93.5,"resets_at":20}}}),
        1,
        60,
    );
    assert_eq!(claude[0].window.duration_s, Some(18000));
    assert_eq!(claude[0].window.remaining_bps, Some(650));
    assert_eq!(claude[0].window.freshness(20), Freshness::Unknown);
    let codex = QuotaSnapshot::parse(
        target.clone(),
        quota::Source::AppServer,
        &json!({"primary":{"usedPercent":100},"secondary":{"usedPercent":2,"windowDurationMins":7}}),
        3,
        4,
    );
    assert_eq!(codex[0].window.duration_s, None);
    assert_eq!(codex[1].window.duration_s, Some(420));
    let mut book = QuotaBook::default();
    for s in codex {
        book.ingest(s)
    }
    let v = book.view(&target, 4);
    assert!(v.low && !v.hard_skip);
    assert!(!book.view(&target, 7).low);
}
#[test]
fn hard_skip_needs_scope_enforcement_authority_and_freshness() {
    let target = identity();
    let mut book = QuotaBook::default();
    let window = Window {
        id: 1,
        metric: Metric::Tokens,
        duration_s: None,
        observed_s: 5,
        valid_until_s: 10,
        reset_s: None,
        remaining_units: None,
        remaining_bps: Some(0),
        enforcement: Enforcement::ConfirmedHardStop,
    };
    let estimated = QuotaSnapshot::new(target.clone(), quota::Source::Estimate, window.clone());
    assert!(!estimated.authoritative);
    book.ingest(estimated);
    assert!(!book.view(&target, 6).hard_skip);
    book.ingest(QuotaSnapshot::new(
        target.clone(),
        quota::Source::Provider,
        window.clone(),
    ));
    assert!(book.view(&target, 6).hard_skip);
    assert!(!book.view(&target, 10).hard_skip);
    for other in [
        BillingScope {
            host: 2,
            ..identity()
        },
        BillingScope {
            pool_kind: 4,
            ..identity()
        },
        BillingScope {
            account_key: None,
            ..identity()
        },
        BillingScope {
            account_key: Some(7),
            ..identity()
        },
    ] {
        assert!(!book.view(&other, 6).hard_skip);
    }
    let mut old = window;
    old.observed_s = 4;
    old.enforcement = Enforcement::Informational;
    book.ingest(QuotaSnapshot::new(
        target.clone(),
        quota::Source::Provider,
        old,
    ));
    assert!(book.view(&target, 7).hard_skip)
}
#[test]
fn accounting_replay_and_late_correction() {
    let mut meter = UsageProjector::default();
    let mut ids = DeterministicIdGen::new(1, 1);
    let key = UsageRecord {
        host: 1,
        session_id: SessionId::generate(&mut ids),
        bot_id: BotId::generate(&mut ids),
        turn_id: TurnId::generate(&mut ids),
        epoch: AttemptEpoch::initial(),
        attempt: 1,
        request: "r".into(),
        counter_domain: 0,
        billing_scope: 0,
    };
    let s = Sample {
        quality: Quality::Protocol,
        source: 1,
        seq: 5,
        value: 5,
        basis: Basis::Delta,
        replay: false,
    };
    assert_eq!(meter.ingest(&key, s), Some(5));
    assert_eq!(meter.ingest(&key, s), None);
    assert_eq!(meter.ingest(&key, Sample { seq: 4, ..s }), Some(5));
    assert_eq!(
        meter.ingest(
            &key,
            Sample {
                seq: 6,
                replay: true,
                ..s
            }
        ),
        None
    );
    assert_eq!(
        meter.ingest(
            &key,
            Sample {
                seq: 7,
                basis: Basis::Final,
                value: 8,
                ..s
            }
        ),
        Some(-2)
    );
    assert_eq!(meter.ingest(&key, Sample { seq: 8, ..s }), None);
    assert_eq!(
        meter.total(&UsageRecord {
            attempt: 2,
            ..key.clone()
        }),
        0
    );
    let mut session = SessionCounter::default();
    assert_eq!(session.delta(1, 1000), None);
    assert_eq!(session.delta(3, 1010), Some(10));
    assert_eq!(session.delta(2, 1005), None);
    assert_eq!(session.delta(4, 10), None);
}

#[test]
fn committed_wal_is_read_only_and_not_a_watch_target() -> Test {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("opencode.db");
    let wal = dir.path().join("opencode.db-wal");
    let cache = dir.path().join("cache");
    let db = include_bytes!("fixtures/opencode.db");
    let overlay = include_bytes!("fixtures/committed.wal");
    fs::write(&path, db)?;
    let mut scanner = Scanner::new(7);
    assert_eq!(scanner.scan(Source::OpenCode, &path, &cache)?.len(), 1);
    fs::write(&wal, overlay)?;
    assert!(!watchable(&wal, &cache));
    assert_eq!(scanner.scan(Source::OpenCode, &path, &cache)?.len(), 1);
    assert_eq!(scanner.unattributed(), 40);
    assert!(scanner.scan(Source::OpenCode, &path, &cache)?.is_empty());
    assert!(!dir.path().join("opencode.db-shm").exists());
    assert_eq!(&fs::read(path)?, db);
    assert_eq!(&fs::read(wal)?, overlay);
    Ok(())
}
#[test]
fn changed_rows_replace_and_unchanged_rows_do_not_rebill() -> Test {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("session-1.jsonl");
    let cache = dir.path().join("cache");
    let mut s = Scanner::new(9);
    let message = json!({"type":"gemini","id":"m","tokens":{"input":10,"cached":2,"output":4,"thoughts":1,"total":15}});
    fs::write(&path, format!("{message}\n"))?;
    assert_eq!(s.scan(Source::Gemini, &path, &cache)?.len(), 1);
    let changed = json!({"type":"gemini","id":"m","tokens":{"input":10,"cached":2,"output":8,"thoughts":1,"total":19}});
    fs::write(&path, format!("{message}\n{changed}\n"))?;
    let changes = s.scan(Source::Gemini, &path, &cache)?;
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].previous.ok_or("prior")?.total(), 15);
    assert_eq!(s.unattributed(), 19);
    Ok(())
}
