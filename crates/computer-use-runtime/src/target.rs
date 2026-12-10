use super::Controller;
use serde_json::Value;
use std::time::Instant;

/// Selected by the embedding host. An isolated browser tab includes the
/// process, window and profile; a recycled tab number alone is ambiguous.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub enum Scope {
    Window,
    IsolatedTab { profile: String, tab: String },
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct TargetId {
    pub app: String,
    pub process: u64,
    pub window: u64,
    pub scope: Scope,
}

pub(crate) fn valid_label(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control)
}

impl TargetId {
    pub(crate) fn valid(&self) -> bool {
        self.process != 0
            && self.window != 0
            && valid_label(&self.app)
            && match &self.scope {
                Scope::Window => true,
                Scope::IsolatedTab { profile, tab } => valid_label(profile) && valid_label(tab),
            }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub origin_x: i32,
    pub origin_y: i32,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub scale_milli: u32,
}

// JSON Schema integer is a numerical value: 2.0 and 2e0 must match 2.
// C01 bounds all generations and coordinates within the exact integer range.
pub(crate) fn schema_integer(value: &Value) -> Option<u64> {
    if let Some(n) = value.as_u64() {
        return Some(n);
    }
    let n = value.as_f64()?;
    (n.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&n)).then_some(n as u64)
}

impl Geometry {
    fn contains(&self, p: &Value) -> bool {
        schema_integer(&p["x"]).is_some_and(|x| x < u64::from(self.pixel_width))
            && schema_integer(&p["y"]).is_some_and(|y| y < u64::from(self.pixel_height))
    }

    pub(crate) fn permits(&self, action: &Value) -> bool {
        match action["type"].as_str() {
            Some("drag") => action["path"]
                .as_array()
                .is_some_and(|path| path.iter().all(|p| self.contains(p))),
            Some("move" | "click" | "double_click" | "scroll") => self.contains(action),
            Some("keypress" | "type") => true,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub id: TargetId,
    pub generation: u64,
    pub geometry: Geometry,
    pub focused: bool,
    pub capable: bool,
}

impl Target {
    pub(crate) fn usable(&self) -> bool {
        self.focused
            && self.capable
            && (1..=9_007_199_254_740_991).contains(&self.generation)
            && (1..=16384).contains(&self.geometry.pixel_width)
            && (1..=16384).contains(&self.geometry.pixel_height)
            && self.geometry.scale_milli > 0
    }
}

/// Read the currently selected target from the adapter. An absent target is
/// never reconstructed from a client's window, tab or native operation ID.
pub trait TargetProbe {
    fn current(&mut self) -> Option<Target>;
    /// Sample identity, geometry and RGBA pixels together. Default capability is absent.
    fn capture(&mut self, _selected: &Target) -> Option<(Target, Vec<u8>)> {
        None
    }
    /// Verify this exact mutation's postcondition against its selected target.
    /// A successful ABI return alone does not confirm a desktop effect.
    fn verify_effect(&mut self, _observation: &Observation, _arguments: &Value) -> bool {
        false
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Owner {
    pub project: String,
    pub principal: String,
    pub host_generation: u64,
}

#[derive(Clone, Debug)]
pub struct Observation {
    pub id: String,
    pub session_id: String,
    pub controller_id: String,
    pub owner: Owner,
    pub target: Target,
    pub(crate) stamp: crate::approval::Stamp,
    pub created: Instant,
    pub expires: Instant,
}

/// Runtime-checked dispatch for the C02 lane. An adapter must compare the
/// bound target and expiry at its final dispatch boundary, or decline start.
/// No public action, screenshot or observation ID can construct this path.
pub struct Dispatch {
    pub(crate) observation: Observation,
    pub(crate) controller: Controller,
    pub(crate) arguments: Value,
    pub(crate) reservation: crate::approval::Reservation,
    pub(crate) host_operation: std::sync::Mutex<Option<crate::approval::HostOperation>>,
    pub(crate) committed: std::sync::atomic::AtomicBool,
    pub(crate) permit: crate::approval::Permit,
}

impl Dispatch {
    pub fn observation(&self) -> &Observation {
        &self.observation
    }
    pub fn arguments(&self) -> &Value {
        &self.arguments
    }

    fn claim(&self, target: &Target) -> bool {
        self.controller.admitted().is_ok()
            && self.observation.target == *target
            && Instant::now() < self.observation.expires
            && !self
                .committed
                .swap(true, std::sync::atomic::Ordering::SeqCst)
    }
    /// Standalone backend enqueue. A host sharing an OS lane requires
    /// enqueue_cancellable so it can stop the actual operation until drain.
    pub fn commit_if_current<T>(&self, target: &Target, apply: impl FnOnce() -> T) -> Option<T> {
        if self.permit.authority().requires_registered_enqueue() {
            return None;
        }
        let mut run = Some(apply);
        let mut result = None;
        self.permit.commit(&self.arguments, &mut || {
            if self.claim(target) {
                result = run.take().map(|f| f());
            }
        });
        result
    }
    /// Create a host registration under the same lock as the bounded enqueue.
    /// The callback cancels this native ID on this backend incarnation.
    pub fn enqueue_cancellable(
        &self,
        target: &Target,
        start: impl FnOnce() -> std::num::NonZeroU64,
        cancel: impl Fn(std::num::NonZeroU64) -> Result<(), computer_use_worker::lane::Disconnected>
            + Send
            + Sync
            + 'static,
    ) -> Option<std::num::NonZeroU64> {
        let mut callbacks = Some((start, cancel));
        let mut id = None;
        self.permit
            .enqueue(&self.reservation, &self.arguments, &mut || {
                if !self.claim(target) {
                    return None;
                }
                let (start, cancel) = callbacks.take()?;
                let operation = crate::approval::HostOperation::new(start(), cancel);
                id = Some(operation.id());
                *self
                    .host_operation
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(operation.clone());
                Some(operation)
            });
        id
    }
    /// Advisory check for this attempt. The private reservation allows only
    /// this caller to inspect its held lane. The enqueue checks again.
    pub fn is_current(&self, target: &Target) -> bool {
        let mut current = false;
        self.permit
            .enqueue(&self.reservation, &self.arguments, &mut || {
                current = self.controller.admitted().is_ok()
                    && self.observation.target == *target
                    && Instant::now() < self.observation.expires;
                None
            });
        current
    }
}

impl std::fmt::Debug for Dispatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Dispatch(<private>)")
    }
}
