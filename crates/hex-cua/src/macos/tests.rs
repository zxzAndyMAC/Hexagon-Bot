use super::*;
use crate::tests::{id, key};

#[test]
fn malformed_or_unpinned_metadata_is_never_filled_in() -> Result<(), Denial> {
    let p = Native::new(ControlledApp::AppKit);
    let line = "observed kit AXButton HexActionButton 1 2 3 4 5 6 7 8 false true true true true";
    let action = Action::press(ControlRole::Button);
    p.parse(line)?.check(&action)?;
    for invalid in [
        line.replace("kit", "swift"),
        line.replace("AXButton", "AXUnknown"),
        line.replace("HexActionButton", "AXUnknown"),
        line.replace("false", "?"),
        line.replace("false", "true"),
        line.replace(" true", " false"),
        format!("{line} extra"),
        line.replace("false ", ""),
    ] {
        assert!(p.parse(&invalid).and_then(|o| o.check(&action)).is_err());
    }
    Ok(())
}

#[test]
fn native_adapter_blocks_unlisted_actions_without_launch() -> Result<(), Denial> {
    let c = Controller::testing(Duration::from_secs(1), Duration::from_secs(2));
    let guard = c.acquire_macos(key(), ControlledApp::SwiftUi, SecretRedactor::new())?;
    for role in [
        ControlRole::Password,
        ControlRole::Terminal,
        ControlRole::Editor,
        ControlRole::SystemCredentials,
        ControlRole::Unknown,
    ] {
        assert_eq!(
            guard.execute(id(1), Action::press(role)),
            StepResult::Rejected(Denial::Unsupported)
        );
    }
    let mut p = Native::new(ControlledApp::SwiftUi);
    assert!(matches!(
        p.observe(ControlRole::TextField),
        Err(Denial::Unsupported)
    ));
    assert!(p.helper.is_none());
    assert_eq!(
        guard.stop().wait(Duration::from_secs(3))?.outcome,
        StopOutcome::Stopped
    );
    Ok(())
}

const WAIT: Duration = Duration::from_secs(3);
fn kit() -> Native {
    Native::new(ControlledApp::AppKit)
}

#[test]
fn offscreen_panel_contract_is_wired_to_host() -> Result<(), Denial> {
    let out = Command::new(concat!(env!("OUT_DIR"), "/hex-cua-ax"))
        .arg("panel-contract")
        .env_clear()
        .output()
        .map_err(|_| Denial::Offline)?;
    assert!(out.status.success());
    assert_eq!(out.stdout, b"panel-contract 14\n");

    // Also pin the AppKit wiring that a value-only test cannot instantiate.
    let host = include_str!("../../native/Host.swift")
        .split_whitespace()
        .collect::<String>();
    for required in [
        "app.setActivationPolicy(PanelGuard.policy),app.activationPolicy()==PanelGuard.policy",
        "panel=FixturePanel(contentRect:rect,styleMask:PanelGuard.style,",
        "overridevarcanBecomeKey:Bool{false}",
        "overridevarcanBecomeMain:Bool{false}",
        "panel.ignoresMouseEvents=true",
        "NSApplication.willBecomeActiveNotification",
        "safety.accepts(.init(policy:app.activationPolicy(),style:panel.styleMask,active:app.isActive,",
        "guardself.safe(ordered:false)else{exit(4)}self.panel.orderBack(nil)guardself.safe()",
        "if!self.safe(){self.panel.orderOut(nil)",
    ] {
        assert!(host.contains(required), "missing host guard: {required}");
    }
    Ok(())
}

#[test]
fn compiled_host_contract_and_controller_agree() -> Result<(), Denial> {
    // The contract branch exits before any NSApplication or AX client exists.
    let out = Command::new(concat!(env!("OUT_DIR"), "/hex-cua-ax"))
        .arg("contract")
        .env_clear()
        .output()
        .map_err(|_| Denial::Offline)?;
    assert!(out.status.success());
    let published = std::str::from_utf8(&out.stdout).map_err(|_| Denial::PlatformFault)?;
    let rows: Vec<_> = published.lines().collect();
    assert_eq!(rows.len(), 3);
    for (index, attributes) in rows.iter().enumerate() {
        let line = format!(
            "observed {} {attributes} 1 2 3 4 5 6 7 8 false true true true true",
            if index == 1 { "swift" } else { "kit" }
        );
        let action = if index == 2 {
            Action::write(ControlRole::TextField, "fixture")
        } else {
            Action::press(ControlRole::Button)
        };
        let app = if index == 1 {
            ControlledApp::SwiftUi
        } else {
            ControlledApp::AppKit
        };
        Native::new(app).parse(&line)?.check(&action)?;
    }
    let swift = Native::new(ControlledApp::SwiftUi);
    for bad in [rows[0], rows[2], "AXButton AXUnknown", "AXButton"] {
        let line = format!("observed swift {bad} 1 2 3 4 5 6 7 8 false true true true true");
        assert!(swift.parse(&line).is_err());
    }
    Ok(())
}

#[test]
fn preflight_stage_order_and_messaging_failure() -> Result<(), Denial> {
    let prefix = "budget,0,1 trust,-,1 front,-,1 cursor,-,1 appRef,0,1 appOwner,0,1";
    for us in [1, 250_000, 300_000] {
        let trace = Preflight::parse(&format!("preflight false {prefix} focusRef,-25204,{us}"))?;
        assert!(!trace.complete);
        assert_eq!(trace.stages.last(), Some(&("focusRef", Some(-25204), us)));
    }
    assert_eq!(failure("cannotComplete"), Some(Denial::CannotComplete));
    assert_eq!(failure("timeout"), Some(Denial::Timeout));
    for malformed in [
        "preflight true budget,0,1",
        "preflight false front,-,1",
        "preflight false budget,1,2",
        "preflight false budget,0,1 extra,-,1",
    ] {
        assert!(Preflight::parse(malformed).is_err());
    }
    Ok(())
}

fn interrupted_start(
    start: fn(ControlledApp) -> Result<Helper, Denial>,
    phase: Phase,
) -> Result<(), Denial> {
    let c = Controller::testing(WAIT, WAIT);
    let mut p = kit();
    p.start = start;
    let mut guard = c.acquire(key(), p, SecretRedactor::new())?;
    assert!(matches!(
        guard.execute(id(0), Action::press(ControlRole::Button)),
        StepResult::Rejected(_)
    ));
    guard.join_worker()?;
    assert_eq!(c.snapshot().phase, phase);
    if phase == Phase::Quarantined {
        assert!(matches!(
            c.acquire(key(), kit(), SecretRedactor::new()),
            Err(Denial::Quarantined)
        ));
    }
    Ok(())
}
#[test]
fn reader_and_spawn_failure_before_launch_are_vacant() -> Result<(), Denial> {
    use std::sync::atomic::{AtomicBool, Ordering};
    static READER_ATTEMPTED: AtomicBool = AtomicBool::new(false);
    // An unexecutable command makes the ordering observable. Spawn-first
    // would fail before invoking the reader factory at all.
    interrupted_start(
        |_| {
            Helper::connect(Command::new("/dev/null"), None, |_, _| {
                READER_ATTEMPTED.store(true, Ordering::SeqCst);
                Err(io::Error::other("reader"))
            })
        },
        Phase::Stopped,
    )?;
    assert!(READER_ATTEMPTED.load(Ordering::SeqCst));
    interrupted_start(
        |_| Helper::connect(Command::new("/dev/null"), None, start_reader),
        Phase::Stopped,
    )
}

#[test]
fn lost_reader_or_unconfirmed_child_during_handshake_quarantines() -> Result<(), Denial> {
    interrupted_start(
        |_| {
            Helper::connect(Command::new("/usr/bin/true"), None, |_, _| {
                thread::Builder::new().spawn(|| Err(Denial::Offline))
            })
        },
        Phase::Quarantined,
    )?;
    // Even a zero exit status from the controller proves nothing about the
    // host without an explicit positive close frame and a working reader.
    interrupted_start(
        |_| {
            let mut cmd = Command::new("/usr/bin/printf");
            cmd.arg("preflight false budget,0,4 trust,-,2\nerror permission\n");
            Helper::connect(cmd, None, start_reader)
        },
        Phase::Quarantined,
    )?;
    interrupted_start(
        |_| {
            let mut cmd = Command::new("/usr/bin/printf");
            cmd.arg("broken\nclosed false true true false true true true 1 0 0 0\n");
            Helper::connect(cmd, None, start_reader)
        },
        Phase::Quarantined,
    )
}

struct PipeResult {
    reply: Option<&'static str>,
    pause: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
    inner: crate::fake::FakeAxPlatform,
}
impl PipeResult {
    fn new(reply: Option<&'static str>) -> Self {
        Self {
            reply,
            pause: None,
            inner: crate::fake::FakeAxPlatform::new(AppIdentity::OwnedAppKit, ControlRole::Button),
        }
    }
}
impl AxPlatform for PipeResult {
    fn observe(&mut self, role: ControlRole) -> Result<Observation, Denial> {
        self.inner.observe(role)
    }
    fn effect(&mut self, a: &Action) -> Result<Effect, Denial> {
        self.inner.effect(a)
    }
    fn act(&mut self, _: &Action, d: &mut Dispatch<'_>) -> Result<(), Denial> {
        d.reserve_native()?;
        if let Some((tx, rx)) = &self.pause {
            tx.send(()).map_err(|_| Denial::Offline)?;
            rx.recv_timeout(WAIT).map_err(|_| Denial::Timeout)?;
        }
        settle(d, 1, self.reply.ok_or(Denial::Offline)?)
    }
    fn cleanup(&mut self) -> Result<(), Denial> {
        Ok(())
    }
}

#[test]
fn only_exact_unsent_proof_releases_id() -> Result<(), Denial> {
    use StepResult::{OutcomeUnknown, Rejected};
    for (reply, result) in [
        (Some("unsent 1 disturbed"), Rejected(Denial::Disturbed)),
        (
            Some("unsent 1 cannotComplete"),
            Rejected(Denial::CannotComplete),
        ),
        (
            Some("unsent 2 disturbed"),
            OutcomeUnknown(Denial::Unconfirmed),
        ),
        (Some("unsent 1 ok"), OutcomeUnknown(Denial::Unconfirmed)),
        (
            Some("unsent 1 unknown"),
            OutcomeUnknown(Denial::Unconfirmed),
        ),
        (
            Some("sent 1 cannotComplete"),
            OutcomeUnknown(Denial::CannotComplete),
        ),
        (Some("sent 1 ok"), OutcomeUnknown(Denial::Unconfirmed)),
        (None, OutcomeUnknown(Denial::Offline)),
    ] {
        let c = Controller::testing(WAIT, WAIT);
        let mut guard = c.acquire(key(), PipeResult::new(reply), SecretRedactor::new())?;
        assert_eq!(
            guard.execute(id(1), Action::press(ControlRole::Button)),
            result
        );
        guard.join_worker()?;
        let next = c.acquire(key(), PipeResult::new(None).inner, SecretRedactor::new())?;
        let res = next.execute(id(1), Action::press(ControlRole::Button));
        assert_eq!(
            res,
            if matches!(result, Rejected(_)) {
                StepResult::Verified
            } else {
                Rejected(Denial::Replay)
            }
        );
    }
    Ok(())
}

#[test]
fn late_unsent_does_not_retract_takeover_unknown() -> Result<(), Denial> {
    let c = Controller::testing(WAIT, WAIT);
    let mut p = PipeResult::new(Some("unsent 1 disturbed"));
    let (tx, entered) = mpsc::channel();
    let (release, rx) = mpsc::channel();
    p.pause = Some((tx, rx));
    let mut guard = c.acquire(key(), p, SecretRedactor::new())?;
    let response = guard.submit(id(1), Action::press(ControlRole::Button))?;
    entered.recv_timeout(WAIT).map_err(|_| Denial::Timeout)?;
    let view = c.snapshot();
    assert!(view.dispatch_pending && !view.issued);
    let stop = guard.stop();
    assert_eq!(
        response.recv_timeout(WAIT),
        Ok(StepResult::OutcomeUnknown(Denial::Expired))
    );
    release.send(()).map_err(|_| Denial::Offline)?;
    guard.join_worker()?;
    assert_eq!(stop.wait(WAIT)?.outcome, StopOutcome::Stopped);
    let next = c.acquire(key(), PipeResult::new(None).inner, SecretRedactor::new())?;
    assert_eq!(
        next.execute(id(1), Action::press(ControlRole::Button)),
        StepResult::Rejected(Denial::Replay)
    );
    Ok(())
}

fn record(line: String) -> Result<(), Denial> {
    SecretRedactor::new()
        .inspect(&line)
        .map_err(|_| Denial::Sensitive)?;
    writeln!(std::io::stdout().lock(), "{line}").map_err(|_| Denial::Offline)
}
fn effect_proof(app: ControlledApp, effects: &[Effect]) -> bool {
    use Effect::{Counter, TextMatches};
    let [Counter(before), Counter(recheck), Counter(after), rest @ ..] = effects else {
        return false;
    };
    before == recheck
        && before.checked_add(1) == Some(*after)
        && match app {
            ControlledApp::AppKit => {
                rest == [TextMatches(false), TextMatches(false), TextMatches(true)]
            }
            ControlledApp::SwiftUi => rest.is_empty(),
        }
}
fn accepts(app: ControlledApp, stats: &Stats, verified: u64, effects: &[Effect]) -> bool {
    let required = if app == ControlledApp::AppKit { 2 } else { 1 };
    stats.closed
        && stats.host_started
        && stats.trusted
        && stats.front_available
        && stats.cursor_available
        && stats.focus_available
        && stats.stable
        && stats.samples == stats.completed
        && stats.completed >= 3
        && stats.dispatches == required
        && verified == required
        && effect_proof(app, effects)
}

#[test]
fn strict_criteria_exclude_partial_samples_or_effects() -> Result<(), Denial> {
    use Effect::{Counter, TextMatches};
    let mut stats = Stats::parse("closed true true true true true true true 10 10 34 2")?;
    let effects = [
        Counter(0),
        Counter(0),
        Counter(1),
        TextMatches(false),
        TextMatches(false),
        TextMatches(true),
    ];
    let app = ControlledApp::AppKit;
    assert!(accepts(app, &stats, 2, &effects));
    assert!(!accepts(app, &stats, 2, &effects[..3]));
    assert!(!accepts(app, &stats, 1, &effects));
    stats.dispatches = 1;
    assert!(!accepts(app, &stats, 2, &effects));
    let swift = ControlledApp::SwiftUi;
    assert!(accepts(swift, &stats, 1, &effects[..3]));
    assert!(!accepts(
        swift,
        &stats,
        1,
        &[Counter(0), Counter(0), Counter(2)]
    ));
    stats.completed = 9;
    assert!(!accepts(swift, &stats, 1, &effects[..3]));
    stats.completed = 10;
    stats.closed = false;
    assert!(!accepts(swift, &stats, 1, &effects[..3]));
    Ok(())
}

fn trial(c: &Controller, app: ControlledApp, ordinal: &mut u16) -> Result<bool, Denial> {
    let mut p = Native::new(app);
    let (tx, rx) = mpsc::channel();
    p.report = Some(tx);
    let guard = c.acquire_from(key(), p, SecretRedactor::new(), Source::OwnedMac)?;
    let mut denied = 0;
    for action in [
        Action::press(ControlRole::Unknown),
        Action::write(ControlRole::Password, "fixture"),
        Action::press(ControlRole::Editor),
        Action::press(ControlRole::Terminal),
        Action::press(ControlRole::SystemCredentials),
    ] {
        if guard.execute(id(*ordinal), action) != StepResult::Rejected(Denial::Unsupported) {
            guard.stop().wait(WAIT)?;
            return Err(Denial::PlatformFault);
        }
        denied += 1;
    }
    let mut attempts = Vec::new();
    let mut actions = vec![Action::press(ControlRole::Button)];
    if app == ControlledApp::AppKit {
        actions.push(Action::write(ControlRole::TextField, "synthetic sample"));
    }
    for action in actions {
        *ordinal += 1;
        let kind = action.kind;
        let start = Instant::now();
        let result = guard.execute(id(*ordinal), action);
        attempts.push((*ordinal, kind, result, start.elapsed().as_micros()));
        if result != StepResult::Verified {
            break;
        }
    }
    let stop = guard.stop();
    let accepted = stop.accepted.outcome;
    let terminal = stop.wait(WAIT);
    let view = c.snapshot();
    let mut complete = false;
    let mut effects = Vec::new();
    let mut end = None;
    for event in rx.try_iter() {
        match event {
            ProbeEvent::Start(trace) => {
                for (stage, ax, us) in trace.stages {
                    let code = match ax {
                        Some(-25204) => "cannotComplete(-25204)".to_owned(),
                        Some(0) => "success(0)".to_owned(),
                        Some(n) => format!("AXError({n})"),
                        None => "na".to_owned(),
                    };
                    record(format!("stage={stage} ax={code} elapsed_us={us}"))?;
                }
                complete = trace.complete;
                record(format!("preflight_complete={complete}"))?;
            }
            ProbeEvent::Effect(effect) => effects.push(effect),
            ProbeEvent::End(stats) => end = Some(stats),
        }
    }
    for (n, kind, result, us) in &attempts {
        record(format!(
            "fixture={app:?} attempt={n} action={kind:?} result={result:?} elapsed_us={us}"
        ))?;
    }
    let verified = attempts
        .iter()
        .filter(|a| a.2 == StepResult::Verified)
        .count() as u64;
    let proven = effect_proof(app, &effects);
    if let [
        Effect::Counter(before),
        Effect::Counter(recheck),
        Effect::Counter(after),
        rest @ ..,
    ] = effects.as_slice()
    {
        let button_plus_one = before == recheck && before.checked_add(1) == Some(*after);
        record(format!("button_plus_one={button_plus_one}"))?;
        if !rest.is_empty() {
            let unequal_to_equal = rest
                == [
                    Effect::TextMatches(false),
                    Effect::TextMatches(false),
                    Effect::TextMatches(true),
                ];
            record(format!("unequal_to_equal={unequal_to_equal}"))?;
        }
    }
    record(format!(
        "denied={denied} verified={verified} effect_proof={proven} stop={accepted:?} phase={:?}",
        view.phase
    ))?;
    terminal?;
    let stats = end.ok_or(Denial::Offline)?;
    record(format!("{stats:?}"))?;
    if view.phase != Phase::Stopped
        || view.source != Some(Source::OwnedMac)
        || !stats.closed
        || attempts
            .iter()
            .any(|a| matches!(a.2, StepResult::OutcomeUnknown(_)))
        || stats.dispatches != verified
    {
        return Err(Denial::Unconfirmed);
    }
    Ok(complete && accepts(app, &stats, verified, &effects))
}

fn native_run(mode: &str) -> Result<bool, Denial> {
    if std::env::var("HEX_CUA_NATIVE").as_deref() != Ok(mode) {
        return Err(Denial::Permission);
    }
    let c = Controller::default();
    let mut ordinal = 0;
    for app in [ControlledApp::AppKit, ControlledApp::SwiftUi] {
        if !trial(&c, app, &mut ordinal)? {
            record("strict_acceptance=false".to_owned())?;
            return Ok(false);
        }
    }
    record("strict_acceptance=true".to_owned())?;
    Ok(true)
}

#[test]
#[ignore = "explicit observation only, a safe refusal can pass"]
fn real_macos_probe() -> Result<(), Denial> {
    native_run("owned-offscreen-probe").map(|_| ())
}

#[test]
#[ignore = "strict acceptance requires all three real effects"]
fn real_macos_strict() -> Result<(), Denial> {
    if native_run("owned-offscreen-strict")? {
        Ok(())
    } else {
        Err(Denial::Unconfirmed)
    }
}
