use hex_core::LogicalTime;
use hex_daemon::pty::{Decoder, Event};
#[test]
fn split_status_probe_exit_and_invalid_controls() {
    let data=b"abc\x1b]7501;?\x07\x1b]7501;state=working:msg=d29ya2luZyBub3c=\x1b\\\x1b]133;D;17\x07\x1b]133;D;999\x07\x1b]133;D;0";
    for n in 1..=data.len() {
        let mut decoder = Decoder::default();
        let mut events = vec![];
        let mut text = vec![];
        for chunk in data.chunks(n) {
            let frame = decoder.feed(chunk, LogicalTime::new(1));
            events.extend(frame.events);
            text.extend(frame.text);
        }
        assert_eq!(text, b"abc");
        assert!(
            matches!(events.as_slice(),[Event::Probe, Event::Status(s),Event::Finished(17)] if s.update.status_text()=="working now")
        );
    }
}
use hex_daemon::{
    auth::{AppKey, AuthGate, Op},
    platform::Cleanup,
    pty::{RestoredReadonly, Terminal},
    store::Store,
};
use std::time::{Duration, Instant};
use uuid::Uuid;
type Test = Result<(), Box<dyn std::error::Error>>;
#[test]
fn real_pty_backpressure_express_keys_exit_and_restart() -> Test {
    let dir = tempfile::Builder::new()
        .permissions(<std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700))
        .tempdir()?;
    let id = Uuid::now_v7();
    let gate = AuthGate::new([7; 32]);
    let c = gate.challenge()?;
    let proof = AppKey::new([7; 32]).prove(c.bytes());
    let s = gate.accept(c, &proof)?;
    let issue = |op| gate.issue(&s, id, op, Duration::from_secs(10));
    let store = Store::open(dir.path())?;
    assert!(Terminal::open(&store, &gate, &s, id, issue(Op::Read)?).is_err());
    let mut p = Terminal::open(&store, &gate, &s, id, issue(Op::Run)?)?;
    let keys = p.input()?;
    keys.send(b"yes z | head -n 80000; read n; printf 'last:%s\\n' \"$n\"; exit 12\n")?;
    std::thread::sleep(Duration::from_millis(60));
    keys.send(b"hello\n")?;
    let mut size = 0;
    let end = Instant::now() + Duration::from_secs(10);
    while let Some(frame) = p.next_frame(Duration::from_secs(2))? {
        assert!(Instant::now() < end);
        assert!(frame.text.len() <= 65536);
        size += frame.text.len();
    }
    assert!(size > 160000);
    let report = p.stop()?;
    assert_eq!(report.group_cleanup, Cleanup::Confirmed);
    assert_eq!(report.leader_exit.and_then(|e| e.code()), Some(12));
    assert!(keys.send(b"exit\n").is_err());
    drop(p);
    drop(store);
    let restored =
        RestoredReadonly::load(&Store::open(dir.path())?, &gate, &s, id, issue(Op::Read)?)?;
    assert!(restored.text.len() <= 65536 && restored.text.lines().count() <= 1024);
    assert!(restored.text.contains("last:hello"));
    assert!(!restored.text.contains("exit 12"));
    Ok(())
}
#[test]
fn cancelled_or_disconnected_pty_reaps_term_resistant_descendant() -> Test {
    let dir = tempfile::Builder::new()
        .permissions(<std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700))
        .tempdir()?;
    let gate = AuthGate::new([7; 32]);
    let c = gate.challenge()?;
    let proof = AppKey::new([7; 32]).prove(c.bytes());
    let s = gate.accept(c, &proof)?;
    let store = Store::open(dir.path())?;
    for disconnect in [true, false] {
        let id = Uuid::now_v7();
        let mut p = Terminal::open(
            &store,
            &gate,
            &s,
            id,
            gate.issue(&s, id, Op::Run, Duration::from_secs(10))?,
        )?;
        p.input()?
            .send(b"(trap '' TERM; echo PID=$$; exec sleep 60) & echo CHILD=$!\n")?;
        let mut bytes = vec![];
        while !bytes.windows(4).any(|b| b == b"PID=") || !bytes.windows(6).any(|b| b == b"CHILD=") {
            bytes.extend(p.next_frame(Duration::from_secs(2))?.ok_or("eof")?.text);
        }
        let pid = String::from_utf8(bytes)?
            .split("CHILD=")
            .nth(1)
            .ok_or("child")?
            .lines()
            .next()
            .ok_or("pid")?
            .trim()
            .parse::<i32>()?;
        if !disconnect {
            assert_eq!(p.stop()?.group_cleanup, Cleanup::Confirmed);
        }
        drop(p);
        assert_eq!(
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None),
            Err(nix::errno::Errno::ESRCH)
        );
    }
    Ok(())
}

#[test]
fn vt_rewrites_dirty_rows_without_leaking_partial_utf8_or_controls() {
    let mut d = Decoder::default();
    let at = LogicalTime::new(1);
    let a = d.feed(b"one\r\ntwo\x1b[1A\r\x1b[2K\xe4", at);
    assert!(a.dirty.iter().any(|(y, line)| *y == 1 && line == "two"));
    let b = d.feed(b"\xb8\xad\x1b[31m!\x1b[m", at);
    assert_eq!(b.dirty, [(0, "中!".to_string())]);
}
#[test]
fn osc_rejects_invalid_fields_and_does_not_reflect_its_own_reply() {
    for payload in [
        "state=working:progress=101",
        "state=idle:progress=1",
        "state=idle:kind=permission",
        "state=done:id=bad//name",
        "state=done:id=a/b/c/d/e/f/g/h/i",
        "state=error:msg=/w==",
        "state=idle:state=done",
        "?:states=idle,working,done,blocked,error:kinds=permission,question,auth",
        "state=done:exit=0",
        "state=clear:unknown=a",
    ] {
        let f = Decoder::default().feed(
            format!("\x1b]7501;{payload}\x07ok").as_bytes(),
            LogicalTime::new(0),
        );
        assert!(f.events.is_empty());
        assert_eq!(f.text, b"ok");
    }
    let data = format!("\x1b]7501;state=done:msg={}\x07visible", "A".repeat(5000));
    let f = Decoder::default().feed(data.as_bytes(), LogicalTime::new(0));
    assert!(f.events.is_empty());
    assert_eq!(f.text, b"visible");
}
use proptest::prelude::*;
proptest! {
 #![proptest_config(ProptestConfig{cases:128,rng_seed:proptest::test_runner::RngSeed::Fixed(0x7501_2026),..Default::default()})]
 #[test]
 fn bounded_status_only_accepts_valid_progress(progress in 0u16..500,step in 1usize..48,blocked in any::<bool>()){
 let mut d=Decoder::default();let state=if blocked{"blocked"}else{"idle"};
 let bytes=format!("\x1b]7501;state={state}:progress={progress}:id=a/b\x1b\\");
 let events=bytes.as_bytes().chunks(step).flat_map(|c|d.feed(c,LogicalTime::new(2)).events).collect::<Vec<_>>();
 prop_assert_eq!(events.len(),usize::from(blocked&&progress<=100));
 }
}
#[test]
fn raw_probe_replies_once_and_tail_rejects_cross_block_secrets() -> Test {
    let dir = tempfile::Builder::new()
        .permissions(<std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700))
        .tempdir()?;
    let gate = AuthGate::new([7; 32]);
    let c = gate.challenge()?;
    let proof = AppKey::new([7; 32]).prove(c.bytes());
    let s = gate.accept(c, &proof)?;
    let store = Store::open(dir.path())?;
    let id = Uuid::now_v7();
    let mut p = Terminal::open(
        &store,
        &gate,
        &s,
        id,
        gate.issue(&s, id, Op::Run, Duration::from_secs(10))?,
    )?;
    let response =
        b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";
    let cmd = format!(
        r#"stty raw -echo; printf '\033]7501;?\007\033]7501;?\007'; dd bs=1 count={} 2>/dev/null | od -An -tx1 -v | tr -d ' \n'; printf '\nextra='; stty min 0 time 1; dd bs=1 count=1 2>/dev/null | wc -c | tr -d ' '; stty sane -echo; printf 'pass'; sleep .05; printf 'word: synthetic\nokay\n'; exit 0
"#,
        response.len()
    );
    p.input()?.send(cmd.as_bytes())?;
    let mut out = Vec::new();
    while let Some(frame) = p.next_frame(Duration::from_secs(2))? {
        out.extend(frame.text);
    }
    let out = String::from_utf8(out)?;
    let exact = response
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    assert!(out.starts_with(&format!("{exact}\nextra=0\n")), "{out:?}");
    let tail = RestoredReadonly::load(
        &store,
        &gate,
        &s,
        id,
        gate.issue(&s, id, Op::Read, Duration::from_secs(1))?,
    )?;
    assert!(tail.text.contains("okay") && !tail.text.contains("synthetic"));
    Ok(())
}

#[test]
fn review_osc_invalid_escape_recovers_and_limits_whole_frames() {
    let broken = b"\x1b]7501;state=done\x1b\x07visible\x1b]7501;state=working\x07";
    let mut d = Decoder::default();
    let mut text = vec![];
    let mut events = vec![];
    for byte in broken {
        let f = d.feed(&[*byte], LogicalTime::new(0));
        text.extend(f.text);
        events.extend(f.events);
    }
    assert_eq!(text, b"visible");
    assert!(matches!(events.as_slice(),[Event::Status(s)] if s.state=="working"));
    for end in ["\x07", "\x1b\\"] {
        for n in [4096, 4097] {
            let start = "\x1b]7501;state=working:progress=";
            let raw = format!("{start}{}{end}ok", "0".repeat(n - start.len() - end.len()));
            let f = Decoder::default().feed(raw.as_bytes(), LogicalTime::new(1));
            assert_eq!(f.events.len(), usize::from(n == 4096));
            assert_eq!(f.text, b"ok");
        }
    }
}

#[test]
fn revision_invalid_double_escape_st_preserves_visible_suffix() {
    let raw = b"\x1b]7501;state=done\x1b\x1b\\visible\x1b]7501;state=working\x07";
    for size in 1..=raw.len() {
        let mut decoder = Decoder::default();
        let mut events = vec![];
        let mut text = vec![];
        for part in raw.chunks(size) {
            let frame = decoder.feed(part, LogicalTime::new(1));
            events.extend(frame.events);
            text.extend(frame.text);
        }
        assert_eq!(text, b"visible");
        assert!(matches!(events.as_slice(),[Event::Status(s)] if s.state=="working"));
    }
}

#[test]
fn history_checks_parent_mode_and_preserves_private_wal_on_reopen() -> Test {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("terminal.sqlite");
    let gate = AuthGate::new([19; 32]);
    let challenge = gate.challenge()?;
    let proof = AppKey::new([19; 32]).prove(challenge.bytes());
    let session = gate.accept(challenge, &proof)?;
    let id = Uuid::now_v7();
    let permit = || gate.issue(&session, id, Op::Run, Duration::from_secs(5));
    for mode in [0o755, 0o700, 0o700] {
        let db = Store::open(dir.path())?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode))?;
        let terminal = Terminal::open(&db, &gate, &session, id, permit()?);
        assert_eq!(dir.path().metadata()?.permissions().mode() & 0o777, mode);
        if mode != 0o700 {
            assert!(terminal.is_err() && !file.exists());
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        } else {
            let mut terminal = terminal?;
            assert_eq!(file.metadata()?.permissions().mode() & 0o777, 0o600);
            let mode: String =
                rusqlite::Connection::open(&file)?
                    .query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
            assert_eq!(mode, "wal");
            terminal.stop()?;
        }
    }
    let db = Store::open(dir.path())?;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644))?;
    assert!(Terminal::open(&db, &gate, &session, id, permit()?).is_err());
    assert_eq!(file.metadata()?.permissions().mode() & 0o777, 0o644);
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 1024, rng_seed: proptest::test_runner::RngSeed::Fixed(0x7501_d00e), ..Default::default() })]
    #[test]
    fn completion_suffix_is_exact_and_independent_of_fragmentation(
        step in 1usize..32, st in any::<bool>(),
        code in prop_oneof![Just(None), (0i32..256).prop_map(Some), (-1000i32..1000).prop_map(Some)]
    ) {
        let end=if st {"\x1b\\"}else{"\x07"};
        let suffix=code.map_or_else(String::new,|v|format!(";{v}"));
        let bytes=format!("\x1b]7501;done{suffix}{end}\x1b]7501;done;X{end}X");
        let mut d=Decoder::default();
        let mut text=vec![];
        let mut events=vec![];
        for chunk in bytes.as_bytes().chunks(step) {
            let frame=d.feed(chunk,LogicalTime::new(1));
            text.extend(frame.text);
            events.extend(frame.events);
        }
        prop_assert_eq!(text,b"X");
        match code {
            None => prop_assert!(matches!(&events[..],[Event::Status(s)] if s.state=="done" && s.progress.is_none() && s.title.is_empty())),
            Some(n) if (0..=255).contains(&n) => prop_assert!(matches!(&events[..],[Event::Finished(v)] if i32::from(*v)==n)),
            _ => prop_assert!(events.is_empty()),
        }
    }
}
