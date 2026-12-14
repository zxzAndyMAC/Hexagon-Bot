use hex_agent::*;
use hex_core::{
    AttemptEpoch, BotId, PlatformHandlePair, SecretHandle, SeededEntropy, SessionId, TurnId, UuidV7,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
pub fn epoch(n: u64) -> AttemptEpoch {
    (0..n).fold(AttemptEpoch::initial(), |e, _| e.next().unwrap_or(e))
}
// Keep vector labels stable across attempts, with a separate sequence per ID type.
fn fixture_uuid(sequence: u16, label: &str) -> UuidV7 {
    let mut tail = [0; 8];
    tail.copy_from_slice(&hex_core::sha256(label.as_bytes()).as_bytes()[..8]);
    UuidV7::from_parts(1, sequence, tail)
}
pub fn session_id(room: &str) -> SessionId {
    SessionId::from_uuid(fixture_uuid(1, room))
}
fn bot_id(bot: &str) -> BotId {
    BotId::from_uuid(fixture_uuid(2, bot))
}
pub fn spec(bot: &str, n: u64) -> OpenSpec {
    let (issuer, verifier) = PlatformHandlePair::bootstrap(&mut SeededEntropy::from_seed(1));
    let handle = issuer.mint_secret_handle("reference");
    assert!(verifier.verify_secret_handle(&handle).is_ok());
    OpenSpec {
        run: RunRef(n),
        credential_ref: Some(handle),
        ready: true,
        deadline_ms: 1000,
        prompt: HandoffCapsule {
            goal: "verify".into(),
            ..Default::default()
        },
        fence: TurnDispatch {
            session_id: session_id("room"),
            bot_id: bot_id(bot),
            turn_id: TurnId::from_uuid(fixture_uuid(3, "1")),
            epoch: epoch(n),
            slot: n,
            attempt: n,
            request: 1,
            membership_revision: 1,
        },
    }
}
#[derive(Default)]
pub struct Host {
    pub starts: Vec<TurnDispatch>,
    pub epochs: HashMap<String, u64>,
    pub stopped: bool,
    pub sent: Vec<Outbound>,
    pub events: Vec<Payload>,
    pub late: usize,
    pub writes: u64,
    pub decisions: u64,
    pub ledger: HashMap<u64, (Value, Receipt)>,
    pub unknown: bool,
    pub charged: HashMap<TurnDispatch, u64>,
    pub permits: HashSet<u64>,
}
impl ResourcePort for Host {
    fn read(&mut self, _: &TurnDispatch, _: ScopedRead) -> Result<String> {
        Err(AgentError::Denied)
    }
}
impl AgentHostPort for Host {
    fn claim_start(&mut self, f: &TurnDispatch, _: RunRef) -> Result<()> {
        if !self.current(f) {
            return Err(AgentError::Denied);
        }
        let prior = self
            .starts
            .iter()
            .filter(|s| {
                s.session_id == f.session_id
                    && s.bot_id == f.bot_id
                    && s.turn_id == f.turn_id
                    && s.slot == f.slot
            })
            .collect::<Vec<_>>();
        if prior.len() >= 3
            || prior
                .iter()
                .any(|s| s.attempt != f.attempt || s.epoch != f.epoch || s.request == f.request)
        {
            return Err(AgentError::Conflict);
        }
        self.starts.push(f.clone());
        Ok(())
    }
    fn workspace(&self, _: RunRef) -> Result<String> {
        Ok("/fixture".into())
    }
    fn current(&self, f: &TurnDispatch) -> bool {
        !self.stopped
            && self
                .epochs
                .iter()
                .all(|(bot, n)| bot_id(bot) != f.bot_id || *n == f.epoch.get())
            && !self.ledger.values().any(|(_, s)| *s == Receipt::Uncertain)
    }
    fn send(
        &mut self,
        _: RunRef,
        f: &TurnDispatch,
        _: Option<&SecretHandle>,
        io: Outbound,
    ) -> Result<()> {
        if !self.current(f) && !matches!(io, Outbound::Cancel) {
            return Err(AgentError::Stale);
        }
        self.sent.push(io);
        Ok(())
    }
    fn emit(&mut self, event: Event) -> Result<()> {
        if event.origin == Origin::Reconcile {
            self.late += 1;
        } else if !self.current(&event.fence) {
            return Err(AgentError::Stale);
        }
        match event.payload {
            Payload::Usage {
                output: Some(n), ..
            } => {
                self.charged.insert(event.fence, n);
            }
            Payload::ReceiptConfirmed(id) | Payload::WriteUnknown(id) => {
                if let Some((_, state)) = self.ledger.get_mut(&id)
                    && matches!(state, Receipt::Dispatching | Receipt::Uncertain)
                {
                    *state = if matches!(event.payload, Payload::WriteUnknown(_)) {
                        Receipt::Uncertain
                    } else {
                        Receipt::Committed(id)
                    };
                }
            }
            _ => {}
        }
        self.events.push(event.payload);
        Ok(())
    }
    fn decide(&mut self, f: &TurnDispatch, _: &ActionIntent) -> Result<u64> {
        if !self.current(f) {
            return Err(AgentError::Denied);
        }
        self.decisions += 1;
        self.permits.insert(self.decisions);
        Ok(self.decisions)
    }
    fn execute(&mut self, permit: ApprovedAction) -> Result<Receipt> {
        let (f, a, id) = permit.consume();
        if !self.current(&f) || !self.permits.remove(&id) || self.lookup(&f, &a)? != Receipt::New {
            return Err(AgentError::Denied);
        }
        self.writes += 1;
        let state = if self.unknown {
            Receipt::Dispatching
        } else {
            Receipt::Committed(a.action_ref)
        };
        self.ledger.insert(a.action_ref, (a.args, state));
        Ok(state)
    }
    fn lookup(&self, _: &TurnDispatch, a: &ActionIntent) -> Result<Receipt> {
        match self.ledger.get(&a.action_ref) {
            Some((args, _)) if args != &a.args => Err(AgentError::Conflict),
            Some((_, s)) => Ok(*s),
            None => Ok(Receipt::New),
        }
    }
    fn reconcile(&mut self, _: &TurnDispatch, id: u64) -> Result<Receipt> {
        let (_, s) = self.ledger.get_mut(&id).ok_or(AgentError::Denied)?;
        if *s == Receipt::Dispatching {
            *s = Receipt::Uncertain
        }
        Ok(*s)
    }
}
impl Host {
    pub fn visible(&self) -> String {
        let mut items = Vec::<(String, String)>::new();
        for e in &self.events {
            if let Payload::Delta(k, s) | Payload::Snapshot(k, s) = e {
                let i = items.iter().position(|(id, _)| id == k).unwrap_or_else(|| {
                    items.push((k.clone(), String::new()));
                    items.len() - 1
                });
                if matches!(e, Payload::Snapshot(..)) {
                    items[i].1.clear()
                }
                items[i].1 += s;
            }
        }
        items.into_iter().map(|(_, s)| s).collect()
    }
    pub fn terminals(&self) -> usize {
        self.events
            .iter()
            .filter(|p| matches!(p, Payload::Terminal(_)))
            .count()
    }
    pub fn actions(&self) -> usize {
        self.events
            .iter()
            .filter(|p| matches!(p, Payload::Intent { .. }))
            .count()
            + self.writes as usize
    }
}
pub fn line(s: &mut Session, h: &mut Host, v: Value) -> Result<()> {
    s.feed(h, format!("{v}\n").as_bytes())
}
pub fn sse(s: &mut Session, h: &mut Host, v: Value) -> Result<()> {
    s.feed(h, format!("data: {v}\n\n").as_bytes())
}
pub fn api(api: Api) -> DirectLlmBackend {
    DirectLlmBackend {
        api,
        model: "fixture".into(),
        max_tokens: 128,
        tools: ["check", "write"]
            .into_iter()
            .map(|name| ToolDefinition {
                name: name.to_string(),
                schema: json!({"type":"object"}),
            })
            .collect(),
    }
}
pub fn action(id: u64, target: &str) -> ActionIntent {
    ActionIntent {
        action_ref: id,
        tool: "issue".into(),
        args: json!({"target":target}),
    }
}
