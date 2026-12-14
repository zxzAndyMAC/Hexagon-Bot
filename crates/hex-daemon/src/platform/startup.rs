use serde::{Deserialize, Serialize};
use std::{cell::Cell, time::Instant};

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Policy,
    Workspace,
    Barrier,
    Grant,
    Import,
    Recheck,
    Consume,
    Spawn,
    Initialize,
    Protocol,
    Restore,
    Commit,
}

pub(crate) struct Startup {
    pub start: Instant,
    phase: Cell<Phase>,
    marks: Cell<[u64; 12]>,
}
impl Startup {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
            phase: Cell::new(Phase::Policy),
            marks: Cell::new([0; 12]),
        }
    }
    pub fn mark(&self, next: Phase) {
        let mut marks = self.marks.get();
        marks[self.phase.replace(next) as usize] = self.start.elapsed().as_micros() as u64;
        self.marks.set(marks)
    }
    pub fn sample(&self) -> (Phase, [u64; 12]) {
        let phase = self.phase.get();
        self.mark(phase);
        (phase, self.marks.get())
    }
}
