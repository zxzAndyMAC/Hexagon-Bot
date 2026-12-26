use super::*;
use hex_daemon::transport::{LoopbackControls, LoopbackStage, serve_observed_loopback};
use std::net::TcpListener;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};

#[test]
fn dispatch_after_claim_does_not_wait_for_another_turns_telemetry_write() -> Test {
    let home = home()?;
    let root = home.path().join(".hexagon/v2/run");
    let socket = root.join("daemon.sock");
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let routes = [live::direct(&listener)?];
    let data = serde_json::to_vec(&routes)?;
    let claims = AtomicUsize::new(0);
    let (arrive, blocked) = mpsc::sync_channel(1);
    let (resume, wait) = mpsc::sync_channel(1);
    let wait = Mutex::new(wait);
    let controls = LoopbackControls {
        clock: Default::default(),
        hook: std::sync::Arc::new(move |stage| {
            if matches!(stage, LoopbackStage::Claimed) && claims.fetch_add(1, Ordering::SeqCst) == 1
            {
                arrive.send(()).map_err(|_| hex_daemon::Error::Stopped)?;
                wait.lock()
                    .map_err(|_| hex_daemon::Error::Stopped)?
                    .recv_timeout(Duration::from_secs(6))
                    .map_err(|_| hex_daemon::Error::Timeout)?;
            }
            Ok(())
        }),
    };
    std::fs::create_dir_all(root.parent().ok_or("root")?)?;
    let host =
        std::thread::spawn(move || serve_observed_loopback(&root, [42; 32], &data, controls));
    let mut c = Peer::connect(&socket)?;
    let first = live::configure(&mut c, &routes)?;
    let second = c.direct()?;
    let mut a = Peer::connect(&socket)?;
    let mut b = Peer::connect(&socket)?;
    a.sub("a", timeline(&first), None)?;
    b.sub("b", timeline(&second), None)?;
    c.chat(&first, "first")?;
    let mut io = live::accept(&listener)?;
    c.chat(&second, "second")?;
    blocked.recv_timeout(Duration::from_secs(3))?;
    // Only the telemetry writer is occupied. The second turn has already
    // passed synchronous preparation and must still enforce its dispatch CAS.
    let db = rusqlite::Connection::open(home.path().join(".hexagon/v2/db/telemetry.sqlite"))?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"first answer"}))?;
    live::done(&mut io)?;
    assert!(matches!(
        a.turn("a", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    resume.send(())?;
    let mut dispatched = live::accept(&listener);
    db.execute_batch("ROLLBACK")?;
    if let Ok(io) = dispatched.as_mut() {
        live::headers(io)?;
        live::delta(io, json!({"content":"second answer"}))?;
        live::done(io)?;
        assert!(matches!(
            b.turn("b", 1)?.last(),
            Some(StreamDeltaEvent::TurnCompleted { .. })
        ));
    }
    c.send(&"Shutdown")?;
    assert_eq!(c.read::<String>()?, "Ok");
    host.join().map_err(|_| "host")??;
    dispatched?;
    Ok(())
}

#[test]
fn replaced_workspace_after_claim_is_not_launched_or_billed_on_restart() -> Test {
    let h = tempfile::tempdir()?;
    let (daemon, route) = live::native(h.path(), hex_daemon::platform::Agent::Codex)?;
    let mut c = daemon.client()?;
    let session_id = live::read_only_native(&mut c, &route)?;
    let dir = project(&h)?;
    let workspace = c.bind(&dir)?;
    c.cmd(C::BindWorkspace {
        session_id: session_id.clone(),
        workspace,
    })?;
    let mut stream = daemon.client()?;
    stream.sub("native", timeline(&session_id), None)?;
    std::fs::write(h.path().join("invalid-probe"), "barrier")?;
    c.chat(&session_id, "native request")?;
    let start = Instant::now();
    while !h.path().join("at-dispatch").exists() {
        assert!(start.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(5));
    }
    let moved = h.path().join("moved");
    std::fs::rename(&dir, &moved)?;
    std::os::unix::fs::symlink(&moved, &dir)?;
    std::fs::write(h.path().join("release"), [])?;
    assert!(matches!(
        stream.turn("native", 1)?.last(),
        Some(StreamDeltaEvent::TurnFailed { .. })
    ));
    daemon.stop()?;
    assert!(!h.path().join("native-start").exists());
    let d = Daemon::launch(h.path(), false)?;
    let R::UsageExport { export } = d.client()?.query(Q::ExportUsageReport {
        window: UsageWindow::OneHour,
        format: UsageExportFormat::Csv,
    })?
    else {
        return Err("usage".into());
    };
    assert_eq!(export.row_count, 0, "local rejection preceded submission");
    d.stop()
}

#[test]
fn acp_followups_share_one_subscription_reservation() -> Test {
    let h = tempfile::tempdir()?;
    let (daemon, route) = live::native(h.path(), hex_daemon::platform::Agent::Agy)?;
    let pool = uuid::Uuid::parse_str(route["id"].as_str().ok_or("id")?)?;
    let mut c = daemon.client()?;
    let session = live::configure(&mut c, &[route])?;
    let dir = h.path().join(".hexagon/v2/db");
    let ledger = rusqlite::Connection::open(dir.join("telemetry.sqlite"))?;
    ledger.execute_batch(
        "CREATE TABLE subscription_samples(pool BLOB PRIMARY KEY, observed INTEGER NOT NULL,
         remaining INTEGER NOT NULL, reset INTEGER, hard_skip INTEGER NOT NULL)",
    )?;
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    ledger.execute(
        "INSERT INTO subscription_samples VALUES(?,?,6000,NULL,0)",
        rusqlite::params![pool, at],
    )?;
    let mut stream = daemon.client()?;
    stream.sub("acp", timeline(&session), None)?;
    c.chat(&session, "multi-frame ACP")?;
    let events = stream.turn("acp", 1)?;
    assert!(
        events
            .iter()
            .any(|e| matches!(e,StreamDeltaEvent::TextDelta{delta,..} if delta=="native hello"))
    );
    assert!(matches!(
        events.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    daemon.stop()?;
    let db = rusqlite::Connection::open(dir.join("main.sqlite"))?;
    let totals: (i64, i64) = db.query_row(
        "SELECT count(*),count(*) FILTER(WHERE source='subscription') FROM turn_spend",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(totals, (1, 1));
    Ok(())
}

#[test]
fn expiry_fences_the_next_send_without_reclassifying_known_or_unknown_usage() -> Test {
    use std::sync::{Arc, atomic::AtomicU64};
    let h = home()?;
    let root = h.path().join(".hexagon/v2/run");
    let socket = root.join("daemon.sock");
    let server = TcpListener::bind("127.0.0.1:0")?;
    let mut route = live::direct(&server)?;
    route["output_micro_usd_per_1m"] = json!(1_000_000);
    route["verified_until_ms"] = json!(100);
    let data = serde_json::to_vec(&[&route])?;
    let clock = Arc::new(AtomicU64::new(99));
    let controls = LoopbackControls {
        clock: clock.clone(),
        hook: Arc::new(|_| Ok(())),
    };
    std::fs::create_dir_all(root.parent().ok_or("root")?)?;
    let host =
        std::thread::spawn(move || serve_observed_loopback(&root, [42; 32], &data, controls));
    let mut c = Peer::connect(&socket)?;
    let id = live::configure(&mut c, &[route])?;
    let mut p = Peer::connect(&socket)?;
    p.sub("priced", timeline(&id), None)?;

    c.chat(&id, "exact")?;
    let mut io = live::accept(&server)?;
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"answer"}))?;
    live::done(&mut io)?;
    let exact = p.turn("priced", 1)?;
    assert!(matches!(
        exact.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    c.chat(&id, "connection lost")?;
    let mut io = live::accept(&server)?;
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"partial"}))?;
    drop(io);
    let lost = p.turn("priced", 1 + exact.len() as u64)?;
    assert!(matches!(
        lost.last(),
        Some(StreamDeltaEvent::TurnFailed { .. })
    ));

    clock.store(100, Ordering::SeqCst);
    c.chat(&id, "expired")?;
    let expired = p.turn("priced", 1 + (exact.len() + lost.len()) as u64)?;
    assert!(matches!(
        expired.last(),
        Some(StreamDeltaEvent::TurnFailed { .. })
    ));
    assert!(matches!(server.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    let R::UsageExport { export } = c.query(Q::ExportUsageReport {
        window: UsageWindow::OneHour,
        format: UsageExportFormat::Json,
    })?
    else {
        return Err("missing usage".into());
    };
    let rows: Value = serde_json::from_str(&export.content)?;
    assert_eq!(rows["kpi"]["estimated_cost_usd"], 0.000004);
    let unknown = rows["unpriced"].as_array().ok_or("unknown usage")?;
    assert_eq!(unknown.len(), 1);
    assert_eq!(unknown[0]["billing"], "unknown_pricing");
    assert_eq!(unknown[0].get("usd"), Some(&Value::Null));
    c.send(&"Shutdown")?;
    assert_eq!(c.read::<String>()?, "Ok");
    host.join().map_err(|_| "host")??;
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    let charges: (i64, i64, i64) = db.query_row(
        "SELECT count(*),sum(actual),count(*) FILTER(WHERE actual IS NULL AND reserved>0)
         FROM turn_spend WHERE source='api'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(charges, (2, 4, 1));
    Ok(())
}
