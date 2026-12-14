//! In-memory adapter. No OS calls, raw values, host handles or native evidence.
use crate::*;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Observe,
    Counter,
    CompareText,
    Dispatch,
    Cleanup,
}

#[derive(Clone, Default)]
pub struct Trace(Arc<Mutex<Vec<Event>>>);
impl Trace {
    pub fn events(&self) -> Vec<Event> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
    fn record(&self, event: Event) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).push(event)
    }
}

pub struct FakeAxPlatform {
    pub observations: VecDeque<Result<Observation, Denial>>,
    pub effects: VecDeque<Result<Effect, Denial>>,
    pub result: Result<(), Denial>,
    pub cleanup_result: Result<(), Denial>,
    pub apply: bool,
    pub trace: Trace,
    fallback: Observation,
    counter: u64,
    text: Option<String>,
}
impl FakeAxPlatform {
    pub fn new(app: AppIdentity, role: ControlRole) -> Self {
        let fallback = Observation {
            binding: Binding {
                app,
                pid: 1,
                launch: 2,
                window: 3,
                element: 4,
            },
            role: Some(role),
            subrole: Some(match role {
                ControlRole::Button => Subrole::ActionButton,
                ControlRole::TextField => Subrole::PlainText,
                ControlRole::Password => Subrole::Secure,
                _ => Subrole::Unknown,
            }),
            focused: Some(false),
            system_focus: Some(5),
            foreground_pid: 6,
            cursor: Some((7, 8)),
            authorized: true,
            trusted: true,
            in_bounds: true,
            enabled: true,
        };
        Self {
            observations: VecDeque::new(),
            effects: VecDeque::new(),
            result: Ok(()),
            cleanup_result: Ok(()),
            apply: true,
            trace: Trace::default(),
            fallback,
            counter: 0,
            text: None,
        }
    }
    pub fn baseline(&self) -> Observation {
        self.fallback
    }
}
impl AxPlatform for FakeAxPlatform {
    fn observe(&mut self, _: ControlRole) -> Result<Observation, Denial> {
        self.trace.record(Event::Observe);
        self.observations.pop_front().unwrap_or(Ok(self.fallback))
    }
    fn effect(&mut self, action: &Action) -> Result<Effect, Denial> {
        let observed = if action.value().is_some() {
            self.trace.record(Event::CompareText);
            Effect::TextMatches(self.text.as_deref() == action.value())
        } else {
            self.trace.record(Event::Counter);
            Effect::Counter(self.counter)
        };
        self.effects.pop_front().unwrap_or(Ok(observed))
    }
    fn act(&mut self, a: &Action, dispatch: &mut Dispatch<'_>) -> Result<(), Denial> {
        dispatch.issue()?;
        self.trace.record(Event::Dispatch);
        if self.apply {
            if a.value().is_some() {
                self.text = a.value().map(str::to_owned)
            } else {
                self.counter += 1
            }
        }
        self.result
    }
    fn cleanup(&mut self) -> Result<(), Denial> {
        self.trace.record(Event::Cleanup);
        self.cleanup_result
    }
}
