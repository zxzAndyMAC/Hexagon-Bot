use super::*;

#[test]
fn qa_osc_done() -> Test {
    let h = home()?;
    let d = desktop(h.path())?;
    let id = terminal(&mut d.client()?, Some(d.client()?.direct()?), None)?;
    let mut p = output(&d, &id)?;
    write(
        &mut d.client()?,
        &id,
        r#"printf 'one\n\033]7501;do'; sleep .06; printf 'ne\007\033]7501;done;0\033'; sleep .06; printf '\\\033]7501;done;7\007\033]7501;state=done\033\\\033]7501;state=done:msg=b2s=\007'; printf '\033]7501;done;256\007\033]7501;done;-1\007\033]7501;done;7;8\007\033]7501;done;bad\007\033]7501;done;\007'; printf 'two\n'; exit 9
"#,
    )?;
    assert!(matches!(pty_event(&mut p,1)?,E::OutputChunk{data,..} if data=="one\r\n"));
    for (n, code) in [None, Some(0), Some(7), None, None].into_iter().enumerate() {
        let event = pty_event(&mut p, 2 + n as u64)?;
        writeln!(std::io::stderr(), "completion {n} {event:?}")?;
        let E::Osc7501 { event, .. } = event else {
            return Err("missing completion".into());
        };
        assert_eq!(event.phase, Osc7501CommandPhase::CommandCompleted);
        assert_eq!(event.exit_code, code);
        assert_eq!(event.command_label, None);
        assert_eq!(event.duration_ms, None);
        if n == 4 {
            assert!(event.status_text.contains("done") && event.status_text.contains("ok"));
        }
    }
    assert!(matches!(pty_event(&mut p,7)?,E::OutputChunk{data,..} if data=="two\r\n"));
    assert!(matches!(
        pty_event(&mut p, 8)?,
        E::Exited {
            exit_code: Some(9),
            cleanup: ProcessCleanupStatus::Confirmed,
            ..
        }
    ));
    d.stop()
}
#[test]
fn qa_pty_exit() -> Test {
    let h = home()?;
    let d = desktop(h.path())?;
    let marker = h.path().join("trapped");
    let trap = format!(
        "trap 'printf trapped > \"{}\"; exit 0' TERM; sleep 90\n",
        marker.display()
    );
    for (script, expected) in [
        ("exit 0\n", Some(0)),
        ("exit 7\n", Some(7)),
        ("sleep 90\n", None),
        (trap.as_str(), None),
    ] {
        let id = terminal(&mut d.client()?, Some(d.client()?.direct()?), None)?;
        let mut p = output(&d, &id)?;
        write(&mut d.client()?, &id, script)?;
        if expected.is_none() {
            let started = Instant::now();
            let mut group = children(d.0.id())?;
            while group.len() < 2 && started.elapsed() < Duration::from_secs(2) {
                std::thread::sleep(Duration::from_millis(10));
                group = children(d.0.id())?;
            }
            assert_eq!(group.len(), 2);
            let begin = Instant::now();
            let ack = d.client()?.cmd(C::TerminatePtySession {
                pty_session_id: id.clone(),
                force: false,
            })?;
            writeln!(
                std::io::stderr(),
                "group={group:?} {:?} {}",
                begin.elapsed(),
                serde_json::to_string(&ack)?
            )?;
            assert!(matches!(
                ack,
                A::PtySessionTerminated {
                    cleanup: ProcessCleanupStatus::Confirmed,
                    ..
                }
            ));
            assert!(begin.elapsed() < Duration::from_secs(2));
            gone(&group, &h.path().join(".hexagon/v2/run"))?;
            if script == trap {
                assert_eq!(fs::read_to_string(&marker)?, "trapped");
            } else {
                assert!(!marker.exists());
            }
        }
        let event = pty_event(&mut p, 1)?;
        writeln!(std::io::stderr(), "{}", serde_json::to_string(&event)?)?;
        assert!(
            matches!(event,E::Exited{exit_code,cleanup:ProcessCleanupStatus::Confirmed,..} if exit_code==expected)
        );
        if expected.is_some() {
            d.client()?.cmd(C::TerminatePtySession {
                pty_session_id: id.clone(),
                force: false,
            })?;
            assert_eq!(pty_event(&mut output(&d, &id)?, 1)?, event);
        }
    }
    d.stop()
}
