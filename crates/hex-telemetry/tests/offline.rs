mod support;
use hex_core::{AttemptId, DeterministicIdGen, ExecutionHostId, PoolId, UsageEventOrigin};
use hex_core::{
    BasisPoints, CounterBasis as Basis, MeasurementSource as SourceKind, Revision, SampleId,
    TokenCounts,
};
use hex_telemetry::{
    local::*,
    quota::{self, BillingScope, Enforcement, Freshness, Metric, QuotaBook, Window},
    timing::*,
    usage::*,
};
use serde_json::json;
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};
use support::*;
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
    assert_eq!(
        s.scan_delta(Source::Claude, &path, &cache),
        Err(Error::Changed)
    );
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
    scope("a")
}
#[test]
fn provider_windows_are_independent_and_time_bounded() {
    let target = identity();
    let claude = quota::parse(
        target.clone(),
        quota::Source::StatusLine,
        &json!({"rate_limits":{"five_hour":{"used_percentage":93.5,"resets_at":20}}}),
        at(1),
        hex_core::TimestampMs::new(1000),
        60000,
        Revision::new(1),
    );
    assert_eq!(claude.windows[0].duration_secs, Some(18000));
    assert_eq!(
        claude.windows[0].remaining_bps().map(BasisPoints::as_u16),
        Some(650)
    );
    assert_eq!(
        quota::freshness(&claude.windows[0], at(20)),
        Freshness::Unknown
    );
    let codex = quota::parse(
        target.clone(),
        quota::Source::AppServer,
        &json!({"primary":{"usedPercent":100},"secondary":{"usedPercent":2,"windowDurationMins":7}}),
        at(3),
        hex_core::TimestampMs::new(3000),
        4000,
        Revision::new(2),
    );
    assert_eq!(codex.windows[0].duration_secs, None);
    assert_eq!(codex.windows[1].duration_secs, Some(420));
    let mut book = QuotaBook::default();
    book.ingest(Metric::Subscription, codex);
    let v = book.view(&target, at(4));
    assert!(v.low && !v.hard_skip);
    assert!(!book.view(&target, at(7)).low);
}
#[test]
fn hard_skip_needs_scope_enforcement_authority_and_freshness() {
    let target = identity();
    let mut book = QuotaBook::default();
    let window = Window {
        valid_until: at(10),
        used_bps: Some(BasisPoints::FULL),
        enforcement: Enforcement::HardStop,
        ..window(5)
    };
    let estimated = snap(target.clone(), SourceKind::Estimated, window.clone());
    assert!(!estimated.authoritative);
    book.ingest(Metric::Tokens, estimated);
    assert!(!book.view(&target, at(6)).hard_skip);
    book.ingest(
        Metric::Tokens,
        snap(target.clone(), SourceKind::Exact, window.clone()),
    );
    assert!(book.view(&target, at(6)).hard_skip);
    assert!(!book.view(&target, at(10)).hard_skip);
    for other in [
        BillingScope {
            host_id: ExecutionHostId::remote("other"),
            ..identity()
        },
        BillingScope {
            pool_id: PoolId::new("other"),
            ..identity()
        },
        BillingScope {
            account_key: String::new(),
            ..identity()
        },
        BillingScope {
            account_key: "other".into(),
            ..identity()
        },
    ] {
        assert!(!book.view(&other, at(6)).hard_skip);
    }
    let mut old = window;
    old.observed_at = at(4);
    old.enforcement = Enforcement::SoftWarn;
    book.ingest(Metric::Tokens, snap(target.clone(), SourceKind::Exact, old));
    assert!(book.view(&target, at(7)).hard_skip)
}
#[test]
fn accounting_replay_and_late_correction() {
    let mut meter = UsageProjector::default();
    let mut ids = DeterministicIdGen::new(1, 1);
    let key = request("r");
    let sample = |n: u64| UsageDelta {
        sample_id: Some(SampleId::new(n.to_string())),
        counts: TokenCounts {
            output: Some(5),
            ..Default::default()
        },
        ..key.clone()
    };
    let mut add = |d| {
        meter
            .ingest(d)
            .ok()
            .filter(|o| !o.deduplicated)
            .map(|o| o.billable_output_delta)
    };
    assert_eq!(add(sample(5)), Some(5));
    assert_eq!(add(sample(5)), None);
    assert_eq!(add(sample(4)), Some(5));
    assert_eq!(
        add(UsageDelta {
            origin: UsageEventOrigin::Replay,
            ..sample(6)
        }),
        None
    );
    assert_eq!(
        add(UsageDelta {
            basis: Basis::Final,
            counts: TokenCounts {
                output: Some(8),
                ..Default::default()
            },
            ..sample(7)
        }),
        Some(-2)
    );
    assert_eq!(add(sample(8)), None);
    assert!(
        meter
            .record(&UsageDelta {
                attempt_id: AttemptId::generate(&mut ids),
                ..key.clone()
            })
            .is_none()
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

#[test]
fn account_plane_rejects_false_authority_and_anchors_epoch_reset() {
    let scope = identity();
    let s = quota::parse(
        scope.clone(),
        quota::Source::AppServer,
        &json!({"primary":{"usedPercent":100,"resetsAt":1700000001}}),
        at(5),
        hex_core::TimestampMs::new(1_700_000_000_000),
        60_000,
        Revision::new(1),
    );
    assert_eq!(s.windows[0].reset_at, Some(at(6)));
    let mut book = QuotaBook::default();
    for source in [SourceKind::Estimated, SourceKind::ObservedLocal] {
        let mut row = s.clone();
        row.measurement_source = source;
        row.windows[0].enforcement = Enforcement::HardStop;
        book.ingest(Metric::Tokens, row);
        let v = book.view(&scope, at(5));
        assert!(!v.hard_skip && !v.windows[0].snapshot.authoritative);
        assert_eq!(v.windows[0].window().enforcement, Enforcement::SoftWarn);
    }
    book.ingest(Metric::Tokens, s);
    assert!(!book.view(&scope, at(5)).hard_skip);
    assert_eq!(
        book.view(&scope, at(6)).windows[0].freshness,
        Freshness::Unknown
    );
}

#[test]
fn inv_usage_08_cumulative_detail_is_monotone_and_never_finalizes_early() {
    let mut meter = UsageProjector::default();
    let mut d = request("generation");
    d.measurement_source = SourceKind::Exact;
    d.basis = Basis::Cumulative;
    d.counts = TokenCounts {
        input: Some(10),
        output: Some(3),
        cache_read: Some(5),
        cache_write: Some(1),
        reasoning: Some(1),
        cache_read_included_in_input: true,
        reasoning_included_in_output: true,
    };
    assert_eq!(
        meter.ingest(d.clone()).map(|x| x.billable_output_delta),
        Ok(3)
    );
    for n in 2..=5 {
        d.counts.cache_read = Some(n + 4);
        d.counts.reasoning = Some(n);
        d.counts.cache_write = Some(n);
        d.counts.output = Some(n + 2);
        assert_eq!(
            meter.ingest(d.clone()).map(|x| x.billable_output_delta),
            Ok(1)
        );
        assert_eq!(meter.ingest(d.clone()).map(|x| x.deduplicated), Ok(true));
        assert_eq!(meter.record(&d).map(|r| r.counts), Some(d.counts));
    }
    for counts in [
        TokenCounts {
            cache_read: Some(1),
            ..d.counts
        },
        TokenCounts {
            cache_write: Some(1),
            ..d.counts
        },
        TokenCounts {
            reasoning: Some(1),
            ..d.counts
        },
        TokenCounts {
            cache_read_included_in_input: false,
            ..d.counts
        },
        TokenCounts {
            reasoning_included_in_output: false,
            ..d.counts
        },
    ] {
        assert_eq!(
            meter.ingest(UsageDelta {
                counts,
                ..d.clone()
            }),
            Err(UsageError::UnsupportedCorrection)
        );
    }
    assert_eq!(
        meter.ingest(UsageDelta {
            basis: Basis::Delta,
            ..d.clone()
        }),
        Err(UsageError::UnsupportedCorrection)
    );
    d.basis = Basis::Final;
    assert_eq!(
        meter.ingest(d.clone()).map(|x| x.billable_output_delta),
        Ok(0)
    );
    assert_eq!(meter.record(&d).map(|r| r.counts), Some(d.counts));
}

#[test]
fn usage_keeps_late_cost_on_original_request_and_rejects_scope_drift() {
    let mut meter = UsageProjector::default();
    let mut d = request("generation");
    d.counts.output = Some(7);
    d.basis = Basis::Cumulative;
    d.measurement_source = SourceKind::ObservedLocal;
    assert!(meter.ingest(d.clone()).is_ok());
    assert_eq!(meter.ledger().total_temporary_observed_output(), 7);
    d.origin = UsageEventOrigin::Reconcile;
    d.basis = Basis::Final;
    d.sample_id = Some(SampleId::new("final"));
    d.counts.output = Some(6);
    d.measurement_source = SourceKind::Exact;
    assert_eq!(
        meter.ingest(d.clone()).map(|o| o.billable_output_delta),
        Ok(-1)
    );
    assert_eq!(meter.ledger().total_temporary_observed_output(), 0);
    for variant in [
        UsageDelta {
            host_id: ExecutionHostId::remote("peer"),
            ..d.clone()
        },
        UsageDelta {
            attributed_account: Some("another".into()),
            ..d.clone()
        },
        UsageDelta {
            attempt_epoch: hex_core::ExecutionEpoch::new(2),
            ..d.clone()
        },
    ] {
        assert_eq!(meter.ingest(variant), Err(UsageError::IdentityConflict));
    }
    assert_eq!(
        meter.ingest(UsageDelta {
            scope: hex_core::CounterScope::Session,
            ..d.clone()
        }),
        Err(UsageError::Scope)
    );
    assert_eq!(
        meter.ingest(UsageDelta {
            measurement_source: SourceKind::Estimated,
            ..d.clone()
        }),
        Err(UsageError::UnsupportedCorrection)
    );
    assert_eq!(
        meter.record(&d).map(|r| r.measurement_source),
        Some(SourceKind::Exact)
    );
    assert_eq!(meter.ledger().total_output_tokens(), 6);
    assert!(
        meter
            .ingest(UsageDelta {
                sample_id: None,
                ..d
            })
            .is_ok_and(|o| o.marked_uncertain)
    );
    assert_eq!(meter.ledger().uncertain_records().len(), 1);
    assert_eq!(meter.ledger().total_output_tokens(), 6);
}

#[test]
fn request_effects_keep_wall_clock_and_reconciliation_out_of_window() {
    let mut g = Generation::new(0);
    let mut delta = request("direct");
    g.effect(
        hex_core::LogicalTime::new(100),
        &hex_core::DomainEffect::EmitVisibleText {
            epoch: delta.attempt_epoch,
            text: "hi".into(),
        },
    );
    delta.basis = Basis::Cumulative;
    delta.counts.output = Some(4);
    g.effect(
        at(1),
        &hex_core::DomainEffect::RecordUsage {
            delta: Box::new(delta.clone()),
            late_fenced: false,
        },
    );
    g.effect(
        at(2),
        &hex_core::DomainEffect::RecordUsage {
            delta: Box::new(delta.clone()),
            late_fenced: true,
        },
    );
    delta.origin = UsageEventOrigin::Reconcile;
    delta.counts.output = Some(80);
    g.record_usage(at(2), &delta);
    assert_eq!(g.metrics().window_tok_s, None);
    delta.origin = UsageEventOrigin::Live;
    delta.basis = Basis::Final;
    delta.counts.output = Some(18);
    g.record_usage(at(3), &delta);
    assert_eq!(g.metrics().window_tok_s, Some(7.0));
    assert_eq!(g.metrics().ttft_ms, Some(100));
    g.record(4100, Phase::Stop);
    assert_eq!(g.metrics().window_tok_s, None);
}

#[test]
fn inv_v416_sec8b_01_02_cursor_matches_scanned_anchor_across_blocks() -> Test {
    let home = tempfile::tempdir()?;
    let cache = home.path().join("cache");
    let path = home.path().join("history.jsonl");
    let mut seed = 0x41608_u32;
    for n in 0..32 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let offset = 1 + seed as usize % 2048;
        let mut bytes = vec![b' '; offset];
        bytes[offset - 1] = b'\n';
        bytes.resize(
            offset
                + match n {
                    0 => 0,
                    1 => 65535,
                    2 => 65536,
                    _ => seed as usize % 200000,
                },
            b'x',
        );
        fs::write(&path, bytes)?;
        let c = watermark_cursor(&path, &cache)?;
        let mut scan = Scanner::new(1);
        assert!(scan.scan(Source::Claude, &path, &cache)?.is_empty());
        assert_eq!(c.offset, offset as u64);
        assert_eq!(
            c.anchor,
            scan.cursor(Source::Claude, &path).ok_or("cursor")?.anchor
        );
    }
    fs::write(&path, b"")?;
    assert_eq!(watermark_cursor(&path, &cache)?.offset, 0);
    fs::File::create(&path)?.set_len((8 << 20) + 1)?;
    assert!(matches!(watermark_cursor(&path, &cache), Err(Error::Limit)));
    assert_eq!(
        Scanner::new(0).scan(Source::Codex, &path, &cache),
        Err(Error::Limit)
    );
    Ok(())
}
