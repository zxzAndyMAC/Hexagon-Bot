//! Single-owner adapter for the native v1 mailbox contract. A runtime owns
//! the lane; these methods neither establish a controller nor accept approval.
use serde::Deserialize;
use std::num::NonZeroU64;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disconnected;

/// Buffer ownership transfers on a non-null poll. free is paired with that
/// poll even if decoding or version validation fails. start returning None
/// is the native zero sentinel and guarantees no dispatch.
pub trait ActionAbi {
    type Request;
    type Buffer: AsRef<[u8]>;
    fn start(&mut self, request: &Self::Request) -> Result<Option<NonZeroU64>, Disconnected>;
    fn poll(&mut self, id: NonZeroU64) -> Result<Option<Self::Buffer>, Disconnected>;
    fn free(&mut self, buffer: Self::Buffer);
    fn cancel(&mut self, id: NonZeroU64) -> Result<(), Disconnected>;
}

#[derive(Debug, Clone)]
pub struct Operation(Arc<()>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Uncertain {
    LostWorker,
    IncompatibleAbi,
    InvalidReceipt,
    Unconfirmed,
    LateResultAfterCancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Busy,
    Closed,
    NotExecuted,
    UnknownOperation,
    OutcomeUnknown(Uncertain),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    /// A successful ABI return. The runtime still owns effect verification.
    Returned,
    Failed,
    CancelledBeforeDispatch,
}

struct Active {
    token: Operation,
    native_id: NonZeroU64,
    cancelling: bool,
}

enum State {
    Idle,
    Active(Active),
    Closed,
}

pub struct Lane<B> {
    backend: B,
    state: State,
}

#[derive(Deserialize)]
struct Receipt {
    protocol_version: u32,
    ok: bool,
    cancelled: bool,
    outcome_unknown: bool,
}

fn decode(bytes: &[u8], cancelling: bool) -> Result<Completion, Uncertain> {
    // C02/native PROTOCOL.md: a missing receipt after start costs a fresh
    // observation; accepting it as no effect risks replay of a mutation.
    if bytes.len() > 8 * 1024 * 1024 {
        return Err(Uncertain::InvalidReceipt);
    }
    let receipt: Receipt = serde_json::from_slice(bytes).map_err(|_| Uncertain::InvalidReceipt)?;
    if receipt.protocol_version != 1 {
        return Err(Uncertain::IncompatibleAbi);
    }
    if receipt.outcome_unknown {
        return Err(Uncertain::Unconfirmed);
    }
    if receipt.cancelled {
        if receipt.ok {
            return Err(Uncertain::InvalidReceipt);
        }
        return Ok(Completion::CancelledBeforeDispatch);
    }
    if cancelling {
        return Err(Uncertain::LateResultAfterCancel);
    }
    Ok(if receipt.ok {
        Completion::Returned
    } else {
        Completion::Failed
    })
}

impl<B: ActionAbi> Lane<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            state: State::Idle,
        }
    }

    /// The owner supplies its already-authorized request. The C02 private
    /// debug host has no native action route; tests supply a synthetic ABI.
    pub fn start(&mut self, request: &B::Request) -> Result<Operation, Error> {
        match self.state {
            State::Active(_) => return Err(Error::Busy),
            State::Closed => return Err(Error::Closed),
            State::Idle => {}
        }
        let id = match self.backend.start(request) {
            Ok(Some(id)) => id,
            Ok(None) => return Err(Error::NotExecuted),
            Err(_) => return Err(self.retire(Uncertain::LostWorker)),
        };
        // C02: native IDs may repeat after a restart. An object capability is
        // local to this exact operation and cannot revive an old generation.
        let token = Operation(Arc::new(()));
        self.state = State::Active(Active {
            token: token.clone(),
            native_id: id,
            cancelling: false,
        });
        Ok(token)
    }

    fn active(&mut self, token: &Operation) -> Result<&mut Active, Error> {
        match &mut self.state {
            State::Active(a) if Arc::ptr_eq(&a.token.0, &token.0) => Ok(a),
            State::Closed => Err(Error::Closed),
            _ => Err(Error::UnknownOperation),
        }
    }

    pub fn cancel(&mut self, token: &Operation) -> Result<(), Error> {
        self.cancel_with(token, |backend, id| backend.cancel(id))
    }

    /// A shared host may already have sent cancel through the same operation
    /// capability. Preserve normal drain semantics without sending it twice.
    pub fn cancel_with(
        &mut self,
        token: &Operation,
        send: impl FnOnce(&mut B, NonZeroU64) -> Result<(), Disconnected>,
    ) -> Result<(), Error> {
        let active = self.active(token)?;
        if active.cancelling {
            return Ok(());
        }
        active.cancelling = true;
        let id = active.native_id;
        send(&mut self.backend, id).map_err(|_| self.retire(Uncertain::LostWorker))
    }

    pub fn matches_backend_id(&self, token: &Operation, id: NonZeroU64) -> bool {
        matches!(&self.state,State::Active(a) if Arc::ptr_eq(&a.token.0,&token.0) && a.native_id==id)
    }

    /// Poll also drains a cancelled operation. Pending retains the lane. The
    /// native ABI uses null for both pending and unknown, so validate the
    /// caller's operation before polling (C02 / native PROTOCOL.md).
    pub fn poll(&mut self, token: &Operation) -> Result<Option<Completion>, Error> {
        let active = self.active(token)?;
        let (id, cancelling) = (active.native_id, active.cancelling);
        let buffer = match self.backend.poll(id) {
            Ok(None) => return Ok(None),
            Ok(Some(buffer)) => buffer,
            Err(_) => return Err(self.retire(Uncertain::LostWorker)),
        };
        let result = decode(buffer.as_ref(), cancelling);
        self.backend.free(buffer);
        match result {
            Ok(done) => {
                self.state = State::Idle;
                Ok(Some(done))
            }
            Err(cause) => Err(self.retire(cause)),
        }
    }

    fn retire(&mut self, cause: Uncertain) -> Error {
        self.state = State::Closed;
        Error::OutcomeUnknown(cause)
    }

    /// The supervisor calls this on crash or loss of the private pipe.
    pub fn disconnected(&mut self) -> Result<(), Error> {
        let pending = matches!(self.state, State::Active(_));
        self.state = State::Closed;
        if pending {
            Err(Error::OutcomeUnknown(Uncertain::LostWorker))
        } else {
            Ok(())
        }
    }

    pub fn close(&mut self) -> Result<(), Error> {
        if matches!(self.state, State::Active(_)) {
            return Err(Error::Busy);
        }
        self.state = State::Closed;
        Ok(())
    }
}
