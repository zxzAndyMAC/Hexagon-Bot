//! R11/H02. Only these local adapter implementations expose a final handoff point.
//! An opaque provider cannot claim one by advertising a route or is_scripted().
use super::{
    ChatRequest, ChatResponse, HttpProvider, ModelProvider, ProviderError, ScriptedProvider,
    StreamSink,
};
use std::sync::{Arc, Mutex, Weak};

use crate::turn::outbound::{LocalReceipt, LocalTransfer};
pub(crate) trait Boundary {
    /// A closed local receiver consumes the immutable copy in the same critical
    /// section as authority validation. A missing receipt keeps the attempt unknown.
    fn receive_local(
        &mut self,
        take: Box<dyn FnOnce(LocalTransfer) -> Option<LocalReceipt> + '_>,
    ) -> Result<(), ProviderError>;
}

pub(crate) enum Adapter {
    Script(Arc<ScriptedProvider>),
    Http(Arc<HttpProvider>),
    #[cfg(test)]
    Fixture(Arc<dyn FixtureReceiver>),
}

#[cfg(test)]
pub(crate) trait FixtureReceiver: ModelProvider {
    fn receive(
        &self,
        sink: &mut StreamSink<'_>,
        edge: &mut dyn Boundary,
    ) -> Result<ChatResponse, ProviderError>;
}

enum Registered {
    Script(Weak<ScriptedProvider>),
    Http(Weak<HttpProvider>),
    #[cfg(test)]
    Fixture(Weak<dyn FixtureReceiver>),
}

static ADAPTERS: Mutex<Vec<Registered>> = Mutex::new(Vec::new());
impl Registered {
    fn upgrade(&self) -> Option<Adapter> {
        match self {
            Self::Script(p) => p.upgrade().map(Adapter::Script),
            Self::Http(p) => p.upgrade().map(Adapter::Http),
            #[cfg(test)]
            Self::Fixture(p) => p.upgrade().map(Adapter::Fixture),
        }
    }
}
fn register(entry: Registered) {
    let mut adapters = ADAPTERS.lock().expect("adapter registry");
    adapters.retain(|a| a.upgrade().is_some());
    adapters.push(entry);
}

pub(crate) fn remember_http(p: &Arc<HttpProvider>) {
    register(Registered::Http(Arc::downgrade(p)));
}
pub(crate) fn remember_script(p: &Arc<ScriptedProvider>) {
    register(Registered::Script(Arc::downgrade(p)));
}
#[cfg(test)]
pub(crate) fn remember_fixture(p: Arc<dyn FixtureReceiver>) {
    register(Registered::Fixture(Arc::downgrade(&p)));
}

impl Adapter {
    pub(crate) fn find(p: &dyn ModelProvider) -> Option<Self> {
        ADAPTERS
            .lock()
            .ok()?
            .iter()
            .filter_map(Registered::upgrade)
            .find(|candidate| {
                let same: &dyn ModelProvider = match candidate {
                    Self::Script(x) => x.as_ref(),
                    Self::Http(x) => x.as_ref(),
                    #[cfg(test)]
                    Self::Fixture(x) => x.as_ref(),
                };
                // Vtable addresses may differ across codegen units for the same live Arc.
                std::ptr::addr_eq(same, p)
            })
    }
    pub(crate) fn stream(
        &self,
        sink: &mut StreamSink<'_>,
        edge: &mut dyn Boundary,
    ) -> Result<ChatResponse, ProviderError> {
        match self {
            Self::Script(p) => p.receive_local(sink, edge),
            Self::Http(_) => Err(ProviderError::Unsupported(
                "protected HTTP has no atomic authorized receiver".into(),
            )),
            #[cfg(test)]
            Self::Fixture(p) => p.receive(sink, edge),
        }
    }
}

pub(crate) fn sha256<T: serde::Serialize>(value: &T) -> Result<String, ProviderError> {
    use sha2::{Digest, Sha256};
    Ok(format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(value)
                .map_err(|_| ProviderError::Refused("outbound serialization failed".into()))?
        )
    ))
}

/// The local responder receives a native ChatRequest. Its public serialization
/// deliberately omits live pixels and host provenance, which must never be stored
/// as checkpoints. Include them in the private receipt fingerprint only.
pub(crate) fn scripted_receipt(req: &ChatRequest) -> Result<String, ProviderError> {
    use super::ContentBlock;
    #[derive(serde::Serialize)]
    enum Live<'a> {
        Screen(&'a str, u64),
        Tool(Option<&'a str>, Vec<bool>),
    }
    let mut live = Vec::new();
    for (message, item) in req.messages.iter().enumerate() {
        for (part, block) in item.content.iter().enumerate() {
            let value = match block {
                ContentBlock::ComputerImage {
                    data, generation, ..
                } => Live::Screen(data, *generation),
                ContentBlock::ToolResult {
                    load_action,
                    images,
                    ..
                } => Live::Tool(
                    load_action.as_deref(),
                    images.iter().map(|i| i.computer_screenshot).collect(),
                ),
                _ => continue,
            };
            live.push((message, part, value));
        }
    }
    sha256(&("scripted-request-receipt/v1", req, live))
}

/// Preserve identity at Workbench registration before the model trait erases the concrete type.
#[doc(hidden)]
pub trait RegisterModel {
    fn into_registered(self) -> Arc<dyn ModelProvider>;
}
impl<T: ModelProvider + 'static> RegisterModel for Arc<T> {
    fn into_registered(self) -> Arc<dyn ModelProvider> {
        let concrete: &dyn std::any::Any = &self;
        if let Some(p) = concrete.downcast_ref::<Arc<ScriptedProvider>>() {
            remember_script(p);
        }
        if let Some(p) = concrete.downcast_ref::<Arc<HttpProvider>>() {
            remember_http(p);
        }
        self
    }
}
impl RegisterModel for Arc<dyn ModelProvider> {
    fn into_registered(self) -> Arc<dyn ModelProvider> {
        self
    }
}
