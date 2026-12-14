//! The only allowlist. Neither the caller's intent nor a successful AX result
//! is evidence of identity, focus, or a committed effect.
use crate::Dispatch;
use hex_core::SecretRedactor;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppIdentity {
    OwnedAppKit,
    OwnedSwiftUi,
    Terminal,
    Editor,
    SystemCredentials,
    Other,
    Unknown,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlRole {
    Button,
    TextField,
    Password,
    Terminal,
    Editor,
    SystemCredentials,
    Other,
    Unknown,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subrole {
    ActionButton,
    PlainText,
    Secure,
    Other,
    Unknown,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemanticAction {
    Press,
    SetValue,
    Other,
}

pub struct Action {
    pub role: ControlRole,
    pub kind: SemanticAction,
    value: Option<String>,
}
impl Action {
    pub fn press(role: ControlRole) -> Self {
        Self {
            role,
            kind: SemanticAction::Press,
            value: None,
        }
    }
    pub fn write(role: ControlRole, value: impl Into<String>) -> Self {
        Self {
            role,
            kind: SemanticAction::SetValue,
            value: Some(value.into()),
        }
    }
    /// For trusted platform implementations only. Never log, persist or echo.
    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }
    pub(crate) fn validate(&self, redactor: &SecretRedactor) -> Result<(), Denial> {
        match (self.role, self.kind, self.value()) {
            (ControlRole::Button, SemanticAction::Press, None) => Ok(()),
            (ControlRole::TextField, SemanticAction::SetValue, Some(s)) => {
                if s.is_empty() || s.len() > 512 || s.chars().any(char::is_control) {
                    return Err(Denial::Bounds);
                }
                redactor.inspect(s).map_err(|_| Denial::Sensitive)
            }
            _ => Err(Denial::Unsupported),
        }
    }
}
impl fmt::Debug for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Action")
            .field("role", &self.role)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExclusiveCheck {
    VisibleWindowColors,
    FineFocus,
    PermissionDenialAndRevocation,
    InFlightTakeover,
    SwiftUiCommit,
    CancelWhileOpening,
    VisibleShellSelection,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Evidence {
    PendingExclusiveMac,
}
pub struct CapabilityGate;
impl CapabilityGate {
    pub const EXCLUSIVE: [(ExclusiveCheck, Evidence); 7] = [
        (
            ExclusiveCheck::VisibleWindowColors,
            Evidence::PendingExclusiveMac,
        ),
        (ExclusiveCheck::FineFocus, Evidence::PendingExclusiveMac),
        (
            ExclusiveCheck::PermissionDenialAndRevocation,
            Evidence::PendingExclusiveMac,
        ),
        (
            ExclusiveCheck::InFlightTakeover,
            Evidence::PendingExclusiveMac,
        ),
        (ExclusiveCheck::SwiftUiCommit, Evidence::PendingExclusiveMac),
        (
            ExclusiveCheck::CancelWhileOpening,
            Evidence::PendingExclusiveMac,
        ),
        (
            ExclusiveCheck::VisibleShellSelection,
            Evidence::PendingExclusiveMac,
        ),
    ];
    pub const fn general_background() -> Result<(), Denial> {
        Err(Denial::Unsupported)
    }
    pub const fn listed(app: AppIdentity, role: ControlRole, kind: SemanticAction) -> bool {
        matches!(
            (app, role, kind),
            (
                AppIdentity::OwnedAppKit,
                ControlRole::Button,
                SemanticAction::Press
            ) | (
                AppIdentity::OwnedAppKit,
                ControlRole::TextField,
                SemanticAction::SetValue
            ) | (
                AppIdentity::OwnedSwiftUi,
                ControlRole::Button,
                SemanticAction::Press
            )
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denial {
    Unsupported,
    Permission,
    Identity,
    Bounds,
    Offline,
    NotImplemented,
    UnknownRole,
    UnknownSubrole,
    UnknownFocus,
    Sensitive,
    Disturbed,
    Drift,
    NotSettable,
    Busy,
    Expired,
    Quarantined,
    Replay,
    Timeout,
    Unconfirmed,
    AxError,
    CannotComplete,
    AlreadyApplied,
    PlatformFault,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepResult {
    Rejected(Denial),
    Verified,
    OutcomeUnknown(Denial),
}
impl StepResult {
    /// Only closed vocabulary escapes. Never summarize the content or its hash.
    pub fn diagnostic(self, redactor: &SecretRedactor) -> Result<String, Denial> {
        let text = format!("{self:?}");
        redactor.inspect(&text).map_err(|_| Denial::Sensitive)?;
        Ok(text)
    }
}

/// Opaque comparison tokens from a trusted adapter. The macOS adapter retains
/// the actual AX handles and compares them locally instead of exporting them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub app: AppIdentity,
    pub pid: u32,
    pub launch: u64,
    pub window: u64,
    pub element: u64,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Observation {
    pub binding: Binding,
    pub role: Option<ControlRole>,
    pub subrole: Option<Subrole>,
    pub focused: Option<bool>,
    pub system_focus: Option<u64>,
    pub foreground_pid: u32,
    pub cursor: Option<(u64, u64)>,
    pub authorized: bool,
    pub trusted: bool,
    pub in_bounds: bool,
    pub enabled: bool,
}
impl Observation {
    pub(crate) fn check(&self, action: &Action) -> Result<(), Denial> {
        let b = self.binding;
        if !self.trusted || !self.authorized {
            return Err(Denial::Permission);
        }
        if b.pid == 0 || b.launch == 0 || b.window == 0 || b.element == 0 {
            return Err(Denial::Identity);
        }
        if !self.in_bounds {
            return Err(Denial::Bounds);
        }
        if !self.enabled {
            return Err(Denial::NotSettable);
        }
        if matches!(self.role, None | Some(ControlRole::Unknown)) {
            return Err(Denial::UnknownRole);
        }
        if matches!(self.subrole, None | Some(Subrole::Unknown)) {
            return Err(Denial::UnknownSubrole);
        }
        if matches!(self.subrole, Some(Subrole::Secure))
            || matches!(
                self.role,
                Some(ControlRole::Password | ControlRole::SystemCredentials)
            )
        {
            return Err(Denial::Sensitive);
        }
        if self.role != Some(action.role)
            || !CapabilityGate::listed(b.app, action.role, action.kind)
            || !matches!(
                (action.role, self.subrole),
                (ControlRole::Button, Some(Subrole::ActionButton))
                    | (ControlRole::TextField, Some(Subrole::PlainText))
            )
        {
            return Err(Denial::Unsupported);
        }
        if self.focused.is_none() || matches!(self.system_focus, None | Some(0)) {
            return Err(Denial::UnknownFocus);
        }
        if self.focused != Some(false)
            || self.cursor.is_none()
            || self.foreground_pid == 0
            || self.foreground_pid == b.pid
        {
            return Err(Denial::Disturbed);
        }
        Ok(())
    }
}

/// Equality only. Never transfer the existing field value to the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Counter(u64),
    TextMatches(bool),
}
impl Effect {
    pub(crate) fn validate_before(self, kind: SemanticAction) -> Result<(), Denial> {
        match (self, kind) {
            (Self::Counter(n), SemanticAction::Press) if n < u64::MAX => Ok(()),
            (Self::TextMatches(false), SemanticAction::SetValue) => Ok(()),
            (Self::TextMatches(true), SemanticAction::SetValue) => Err(Denial::AlreadyApplied),
            _ => Err(Denial::Unconfirmed),
        }
    }
    pub(crate) fn verified(self, after: Self) -> bool {
        match (self, after) {
            (Self::Counter(a), Self::Counter(b)) => a.checked_add(1) == Some(b),
            (Self::TextMatches(false), Self::TextMatches(true)) => true,
            _ => false,
        }
    }
}

/// Trusted implementation seam, not an IPC interface. An injected implementation
/// has no access to the private native adapter, its pipes or its launch authority.
/// Observe metadata only. Compare values only on the pinned, revalidated target.
/// Call Dispatch::issue exactly once at the irreversible send boundary.
pub trait AxPlatform: Send + 'static {
    fn observe(&mut self, role: ControlRole) -> Result<Observation, Denial>;
    fn effect(&mut self, action: &Action) -> Result<Effect, Denial>;
    fn act(&mut self, action: &Action, dispatch: &mut Dispatch<'_>) -> Result<(), Denial>;
    fn cleanup(&mut self) -> Result<(), Denial>;
}
