use crate::{
    fake::{Event, FakeAxPlatform},
    *,
};
use AppIdentity::{OwnedAppKit, OwnedSwiftUi};
use ControlRole::{Button, TextField};
use StepResult::{OutcomeUnknown, Rejected, Verified};
use hex_core::{ActionId, CuaRunId, SecretRedactor, UuidV7};
use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_secs(3);
pub(crate) fn key() -> RunKey {
    RunKey {
        session: SessionId::from_uuid(UuidV7::from_parts(1, 0, [0; 8])),
        run: CuaRunId::from_uuid(UuidV7::from_parts(2, 0, [0; 8])),
    }
}
pub(crate) fn id(n: u16) -> ActionId {
    ActionId::from_uuid(UuidV7::from_parts(3, n, [0; 8]))
}
fn controller() -> Controller {
    Controller::testing(WAIT, WAIT)
}
fn acquire(c: &Controller, p: impl AxPlatform) -> Result<CuaLeaseGuard, Denial> {
    c.acquire(key(), p, SecretRedactor::new())
}
fn button() -> FakeAxPlatform {
    FakeAxPlatform::new(OwnedAppKit, Button)
}
fn field() -> FakeAxPlatform {
    FakeAxPlatform::new(OwnedAppKit, TextField)
}
fn press() -> Action {
    Action::press(Button)
}
fn write() -> Action {
    Action::write(TextField, "ordinary fixture")
}
fn receive<T>(rx: &mpsc::Receiver<T>) -> Result<T, Denial> {
    rx.recv_timeout(WAIT).map_err(|_| Denial::Timeout)
}
fn terminal(c: &Controller) -> Result<Snapshot, Denial> {
    let (tx, rx) = mpsc::channel();
    c.subscribe(move |s| {
        if matches!(s.phase, Phase::Stopped | Phase::Quarantined) {
            let _ = tx.send(s);
            false
        } else {
            true
        }
    })
    .map_err(|_| Denial::PlatformFault)?;
    receive(&rx)
}
fn run(fake: FakeAxPlatform, action: Action) -> Result<(StepResult, Vec<Event>), Denial> {
    let trace = fake.trace.clone();
    let c = controller();
    let guard = acquire(&c, fake)?;
    let result = guard.execute(id(0), action);
    drop(guard);
    assert_eq!(terminal(&c)?.phase, Phase::Stopped);
    Ok((result, trace.events()))
}

#[test]
fn closed_matrix_and_seven_unmet_exclusive_gates() {
    let mut listed = vec![];
    for app in [
        OwnedAppKit,
        OwnedSwiftUi,
        AppIdentity::Editor,
        AppIdentity::Terminal,
        AppIdentity::SystemCredentials,
        AppIdentity::Unknown,
        AppIdentity::Other,
    ] {
        for role in [
            Button,
            TextField,
            ControlRole::Password,
            ControlRole::Terminal,
            ControlRole::Editor,
            ControlRole::SystemCredentials,
            ControlRole::Other,
            ControlRole::Unknown,
        ] {
            for kind in [
                SemanticAction::Press,
                SemanticAction::SetValue,
                SemanticAction::Other,
            ] {
                let mut a = if kind == SemanticAction::SetValue {
                    Action::write(role, "fixture")
                } else {
                    Action::press(role)
                };
                a.kind = kind;
                let accepted = CapabilityGate::listed(app, role, kind);
                assert_eq!(
                    FakeAxPlatform::new(app, role).baseline().check(&a).is_ok(),
                    accepted
                );
                if accepted {
                    listed.push((app, role, kind))
                }
            }
        }
    }
    assert_eq!(
        listed,
        [
            (OwnedAppKit, Button, SemanticAction::Press),
            (OwnedAppKit, TextField, SemanticAction::SetValue),
            (OwnedSwiftUi, Button, SemanticAction::Press)
        ]
    );
    assert_eq!(
        CapabilityGate::general_background(),
        Err(Denial::Unsupported)
    );
    for (index, (check, status)) in CapabilityGate::EXCLUSIVE.iter().enumerate() {
        assert_eq!(*status, Evidence::PendingExclusiveMac);
        assert!(
            !CapabilityGate::EXCLUSIVE[..index]
                .iter()
                .any(|(old, _)| old == check)
        );
    }
}

#[test]
fn only_listed_targets_reach_dispatch_and_are_verified() -> Result<(), Denial> {
    use Event::*;
    for app in [OwnedAppKit, OwnedSwiftUi] {
        let (result, events) = run(FakeAxPlatform::new(app, Button), press())?;
        assert_eq!(result, Verified);
        assert_eq!(
            events,
            [
                Observe, Counter, Observe, Counter, Dispatch, Observe, Counter, Cleanup
            ]
        );
    }
    let (result, events) = run(field(), write())?;
    assert_eq!(result, Verified);
    assert_eq!(
        events,
        [
            Observe,
            CompareText,
            Observe,
            CompareText,
            Dispatch,
            Observe,
            CompareText,
            Cleanup
        ]
    );
    Ok(())
}

#[test]
fn metadata_before_effect_and_password_zero_reads() -> Result<(), Denial> {
    let base = field().baseline();
    for denied in [
        Observation { role: None, ..base },
        Observation {
            role: Some(ControlRole::Unknown),
            ..base
        },
        Observation {
            subrole: None,
            ..base
        },
        Observation {
            subrole: Some(Subrole::Unknown),
            ..base
        },
        Observation {
            subrole: Some(Subrole::Other),
            ..base
        },
        Observation {
            subrole: Some(Subrole::Secure),
            ..base
        },
        Observation {
            role: Some(ControlRole::Password),
            ..base
        },
        Observation {
            focused: None,
            ..base
        },
        Observation {
            focused: Some(true),
            ..base
        },
        Observation {
            system_focus: None,
            ..base
        },
        Observation {
            system_focus: Some(0),
            ..base
        },
        Observation {
            foreground_pid: base.binding.pid,
            ..base
        },
        Observation {
            foreground_pid: 0,
            ..base
        },
        Observation {
            cursor: None,
            ..base
        },
        Observation {
            in_bounds: false,
            ..base
        },
        Observation {
            enabled: false,
            ..base
        },
        Observation {
            authorized: false,
            ..base
        },
        Observation {
            trusted: false,
            ..base
        },
        Observation {
            binding: Binding {
                launch: 0,
                ..base.binding
            },
            ..base
        },
        Observation {
            binding: Binding {
                window: 0,
                ..base.binding
            },
            ..base
        },
        Observation {
            binding: Binding {
                element: 0,
                ..base.binding
            },
            ..base
        },
        FakeAxPlatform::new(OwnedSwiftUi, TextField).baseline(),
        FakeAxPlatform::new(AppIdentity::Terminal, TextField).baseline(),
        FakeAxPlatform::new(AppIdentity::Editor, TextField).baseline(),
        FakeAxPlatform::new(AppIdentity::SystemCredentials, TextField).baseline(),
    ]
    .into_iter()
    .map(Ok)
    .chain([
        Err(Denial::NotImplemented),
        Err(Denial::Offline),
        Err(Denial::Permission),
    ]) {
        let mut fake = field();
        fake.observations.push_back(denied);
        let (result, trace) = run(fake, write())?;
        assert!(matches!(result, Rejected(_)));
        assert_eq!(trace, [Event::Observe, Event::Cleanup]);
    }
    let (result, trace) = run(field(), Action::write(ControlRole::Password, "fixture"))?;
    assert_eq!(result, Rejected(Denial::Unsupported));
    assert_eq!(trace, [Event::Cleanup]);
    Ok(())
}

#[test]
fn redaction_and_bounds_fail_before_adapter() -> Result<(), Denial> {
    let mut redactor = SecretRedactor::new();
    redactor.register_canary("fixture");
    let fake = field();
    let trace = fake.trace.clone();
    let c = controller();
    let guard = c.acquire(key(), fake, redactor.clone())?;
    let action = write();
    assert!(!format!("{action:?}").contains("ordinary"));
    let result = guard.execute(id(0), action);
    assert_eq!(result, Rejected(Denial::Sensitive));
    assert!(!result.diagnostic(&redactor)?.contains("fixture"));
    redactor.register_canary("Rejected");
    assert_eq!(result.diagnostic(&redactor), Err(Denial::Sensitive));
    for value in ["", "bad\ncommand", &"a".repeat(513)] {
        assert_eq!(
            guard.execute(id(1), Action::write(TextField, value)),
            Rejected(Denial::Bounds)
        );
    }
    assert!(trace.events().is_empty());
    Ok(())
}

#[test]
fn drift_before_send_refuses_after_send_is_unknown() -> Result<(), Denial> {
    let o = field().baseline();
    for changed in [
        Ok(Observation {
            system_focus: Some(56),
            ..o
        }),
        Ok(Observation {
            cursor: Some((20, 1)),
            ..o
        }),
        Ok(Observation {
            foreground_pid: 7,
            ..o
        }),
        Ok(Observation {
            trusted: false,
            ..o
        }),
        Ok(Observation {
            authorized: false,
            ..o
        }),
        Ok(Observation {
            binding: Binding {
                pid: 89,
                ..o.binding
            },
            ..o
        }),
        Ok(Observation {
            binding: Binding {
                launch: 98,
                ..o.binding
            },
            ..o
        }),
        Ok(Observation {
            binding: Binding {
                window: 99,
                ..o.binding
            },
            ..o
        }),
        Ok(Observation {
            binding: Binding {
                element: 100,
                ..o.binding
            },
            ..o
        }),
        Ok(Observation {
            subrole: Some(Subrole::Secure),
            ..o
        }),
        Err(Denial::Offline),
        Err(Denial::NotImplemented),
        Err(Denial::Timeout),
    ] {
        for post in [false, true] {
            let mut f = field();
            f.observations.push_back(Ok(o));
            if post {
                f.observations.push_back(Ok(o))
            }
            f.observations.push_back(changed);
            let (result, trace) = run(f, write())?;
            assert_eq!(trace.contains(&Event::Dispatch), post);
            assert_eq!(
                trace.iter().filter(|e| **e == Event::CompareText).count(),
                1 + usize::from(post)
            );
            assert!(matches!(
                (result, post),
                (OutcomeUnknown(_), true) | (Rejected(_), false)
            ));
        }
    }
    Ok(())
}

#[test]
fn contradictions_and_already_equal_text() -> Result<(), Denial> {
    let mut f = field();
    f.apply = false;
    assert_eq!(run(f, write())?.0, OutcomeUnknown(Denial::Unconfirmed));
    let mut f = button();
    f.result = Err(Denial::AxError);
    let (result, events) = run(f, press())?;
    assert_eq!(result, OutcomeUnknown(Denial::AxError));
    assert_eq!(events.iter().filter(|e| **e == Event::Counter).count(), 3);
    let mut f = button();
    f.effects.extend([
        Ok(Effect::Counter(0)),
        Ok(Effect::Counter(0)),
        Ok(Effect::Counter(2)),
    ]);
    assert_eq!(run(f, press())?.0, OutcomeUnknown(Denial::Unconfirmed));
    let mut f = field();
    f.effects.push_back(Ok(Effect::TextMatches(true)));
    assert_eq!(run(f, write())?.0, Rejected(Denial::AlreadyApplied));
    Ok(())
}

#[test]
fn identity_is_pinned_between_steps() -> Result<(), Denial> {
    let mut f = button();
    let baseline = f.baseline();
    f.observations.extend([Ok(baseline); 3]);
    f.observations.push_back(Ok(Observation {
        cursor: Some((1, 2)),
        ..baseline
    }));
    let c = controller();
    let g = acquire(&c, f)?;
    assert_eq!(g.execute(id(0), press()), Verified);
    assert_eq!(g.execute(id(1), press()), Rejected(Denial::Disturbed));
    Ok(())
}

#[test]
fn issued_ids_cannot_replay_across_leases() -> Result<(), Denial> {
    let c = controller();
    let mut f = button();
    f.apply = false;
    let old = acquire(&c, f)?;
    assert_eq!(
        old.execute(id(1), press()),
        OutcomeUnknown(Denial::Unconfirmed)
    );
    assert_eq!(terminal(&c)?.phase, Phase::Stopped);
    let new = acquire(&c, button())?;
    assert_eq!(new.execute(id(1), press()), Rejected(Denial::Replay));
    assert_eq!(new.execute(id(2), press()), Verified);
    assert_eq!(new.execute(id(2), press()), Rejected(Denial::Replay));
    Ok(())
}

#[test]
fn independent_handles_and_stale_generations() -> Result<(), Denial> {
    let a = Controller::default();
    let b = Controller::default();
    assert_eq!(a.emergency_stop().accepted.outcome, StopOutcome::Rejected);
    let old = acquire(&a, button())?;
    let generation = old.generation();
    assert_eq!(b.snapshot().source, Some(Source::Injected));
    assert!(b.check_ready(&key().session).is_ok());
    assert!(matches!(acquire(&b, button()), Err(Denial::Busy)));
    let ticket = b.emergency_stop();
    assert_eq!(ticket.accepted.outcome, StopOutcome::Draining);
    assert_eq!(ticket.wait(WAIT)?.outcome, StopOutcome::Stopped);
    let new = acquire(&b, button())?;
    assert_ne!(generation, new.generation());
    assert_eq!(old.execute(id(1), press()), Rejected(Denial::Expired));
    assert_eq!(
        b.stop_generation(generation).accepted.outcome,
        StopOutcome::Rejected
    );
    drop(old);
    assert_eq!(new.execute(id(2), press()), Verified);
    assert_eq!(new.stop().wait(WAIT)?.outcome, StopOutcome::Stopped);
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    Observe,
    Before,
    After,
    Cleanup,
}
struct Blocking {
    fake: FakeAxPlatform,
    point: Block,
    entered: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}
impl Blocking {
    fn new(point: Block) -> (Self, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered, rx) = mpsc::channel();
        let (tx, release) = mpsc::channel();
        (
            Self {
                fake: button(),
                point,
                entered,
                release,
            },
            rx,
            tx,
        )
    }
    fn pause(&self, point: Block) -> Result<(), Denial> {
        if self.point == point {
            self.entered.send(()).map_err(|_| Denial::Offline)?;
            receive(&self.release)?;
        }
        Ok(())
    }
}
impl AxPlatform for Blocking {
    fn observe(&mut self, role: ControlRole) -> Result<Observation, Denial> {
        self.pause(Block::Observe)?;
        self.fake.observe(role)
    }
    fn effect(&mut self, a: &Action) -> Result<Effect, Denial> {
        self.fake.effect(a)
    }
    fn act(&mut self, a: &Action, d: &mut Dispatch<'_>) -> Result<(), Denial> {
        self.pause(Block::Before)?;
        self.fake.act(a, d)?;
        self.pause(Block::After)
    }
    fn cleanup(&mut self) -> Result<(), Denial> {
        self.pause(Block::Cleanup)?;
        self.fake.cleanup()
    }
}

#[test]
fn concurrent_stop_drop_drains_without_waiting_for_platform() -> Result<(), Denial> {
    for point in [Block::Observe, Block::Before, Block::After] {
        let c = controller();
        let (p, entered, release) = Blocking::new(point);
        let trace = p.fake.trace.clone();
        let guard = acquire(&c, p)?;
        let rx = guard.submit(id(1), press())?;
        receive(&entered)?;
        assert!(matches!(guard.submit(id(2), press()), Err(Denial::Busy)));
        let start = Instant::now();
        let dropper = thread::spawn(move || drop(guard));
        let first = c.emergency_stop();
        let second = c.emergency_stop();
        dropper.join().map_err(|_| Denial::PlatformFault)?;
        assert!(start.elapsed() < Duration::from_millis(200));
        assert_eq!(first.accepted.outcome, StopOutcome::Draining);
        assert_eq!(second.accepted.outcome, StopOutcome::Draining);
        assert!(c.snapshot().in_flight);
        assert_eq!(c.snapshot().active_count(), 1);
        assert!(matches!(acquire(&c, button()), Err(Denial::Busy)));
        assert_eq!(
            receive(&rx)?,
            if point == Block::After {
                OutcomeUnknown(Denial::Expired)
            } else {
                Rejected(Denial::Expired)
            }
        );
        release.send(()).map_err(|_| Denial::Offline)?;
        for ack in [first.wait(WAIT)?, second.wait(WAIT)?] {
            assert_eq!(ack.outcome, StopOutcome::Stopped);
            assert_eq!(ack.snapshot.active_count(), 0)
        }
        assert_eq!(
            trace.events().contains(&Event::Dispatch),
            point == Block::After
        );
        assert_eq!(trace.events().last(), Some(&Event::Cleanup));
    }
    Ok(())
}

#[test]
fn callback_fifo_and_reentrant_stop() -> Result<(), Denial> {
    let c = controller();
    let listener = c.clone();
    let (tx, rx) = mpsc::channel();
    c.subscribe(move |event| {
        let _ = listener.snapshot();
        if event.phase == Phase::Running {
            listener.stop_generation(event.generation);
        }
        let _ = tx.send(event.phase);
        event.phase != Phase::Stopped
    })
    .map_err(|_| Denial::PlatformFault)?;
    let _guard = acquire(&c, button())?;
    for phase in [Phase::Idle, Phase::Running, Phase::Draining, Phase::Stopped] {
        assert_eq!(receive(&rx)?, phase)
    }
    Ok(())
}

#[test]
fn hung_call_or_cleanup_never_publishes_stopped() -> Result<(), Denial> {
    for point in [Block::Cleanup, Block::After] {
        let c = Controller::testing(WAIT, Duration::from_millis(60));
        let (p, entered, release) = Blocking::new(point);
        let mut g = acquire(&c, p)?;
        if point == Block::After {
            let _pending = g.submit(id(0), press())?;
            receive(&entered)?
        }
        let ticket = g.stop();
        if point == Block::Cleanup {
            receive(&entered)?
        }
        let ack = ticket.wait(WAIT)?;
        assert_eq!(ack.outcome, StopOutcome::Quarantined);
        assert_eq!(ack.snapshot.active_count(), 1);
        assert_eq!(ack.snapshot.in_flight, point == Block::After);
        release.send(()).map_err(|_| Denial::Offline)?;
        g.join_worker()?;
        assert_eq!(c.snapshot(), ack.snapshot);
        assert_eq!(g.stop().accepted.outcome, StopOutcome::Quarantined);
        assert!(matches!(acquire(&c, button()), Err(Denial::Quarantined)));
    }
    Ok(())
}

#[test]
fn stage_budget_is_enforced_even_without_stop() -> Result<(), Denial> {
    for point in [Block::Observe, Block::After] {
        let c = Controller::testing(Duration::from_millis(100), WAIT);
        let (p, entered, release) = Blocking::new(point);
        let mut g = acquire(&c, p)?;
        let rx = g.submit(id(1), press())?;
        receive(&entered)?;
        let result = receive(&rx)?;
        assert_eq!(
            result,
            if point == Block::After {
                OutcomeUnknown(Denial::Timeout)
            } else {
                Rejected(Denial::Timeout)
            }
        );
        assert_eq!(c.snapshot().phase, Phase::Draining);
        release.send(()).map_err(|_| Denial::Offline)?;
        g.join_worker()?;
        assert_eq!(terminal(&c)?.phase, Phase::Stopped);
    }
    Ok(())
}

#[test]
fn cleanup_failure_quarantines_even_on_drop() -> Result<(), Denial> {
    let c = controller();
    let mut f = button();
    f.cleanup_result = Err(Denial::PlatformFault);
    drop(acquire(&c, f)?);
    assert_eq!(terminal(&c)?.phase, Phase::Quarantined);
    assert_eq!(
        c.emergency_stop().accepted.outcome,
        StopOutcome::Quarantined
    );
    assert!(matches!(acquire(&c, button()), Err(Denial::Quarantined)));
    Ok(())
}
