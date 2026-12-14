//! Primitive 1: `AgentBackend` and D09 three-axis orthogonal state model.
//!
//! Enforces Z0-AGENT & D09 invariants:
//! - `InstallationAxis x AuthAxis x ProtocolAxis` plus independent `SessionReadyAxis`.
//! - `Configured`, `exit 0`, or ACP `initialize` NEVER implies `Authenticated` or `SessionReady::Ready` (A02).
//! - `AuthAxis::Unknown` NEVER triggers auto-login.
//! - ACP failure NEVER silently downgrades to CLI (A01).
//! - View 3 4-state UI mapping (`Ready | Unauthenticated | NotInstalled | CoolingDown`)
//!   with abnormal sub-badge (`Ambiguous | Blocked | Degraded | Broken | Unknown`) NEVER masquerades as `Ready`.

use crate::id::{BackendId, ExecutionHostId};
use crate::time::{LogicalTime, TimestampMs};

/// Unified backend transport family (upper layers never branch on vendor brand names).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BackendTransport {
    Acp,
    Cli,
    DirectLlm,
}

/// Explicit 9-flag capability bitmask for an [`AgentBackend`].
///
/// Unverified capabilities are treated as absent (fail-closed).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CapabilityMask(u16);

impl CapabilityMask {
    pub const STREAMING: Self = Self(1 << 0);
    pub const NATIVE_TOOLS: Self = Self(1 << 1);
    pub const MCP_INJECTION: Self = Self(1 << 2);
    pub const SESSION_RESUME: Self = Self(1 << 3);
    pub const MULTIMODAL_VISION: Self = Self(1 << 4);
    pub const EXACT_USAGE_TOKENS: Self = Self(1 << 5);
    pub const QUOTA_PROBE: Self = Self(1 << 6);
    pub const CUA_COMPATIBLE: Self = Self(1 << 7);
    pub const CANCEL_INFLIGHT: Self = Self(1 << 8);

    const ALL_BITS: u16 = (1 << 9) - 1;

    #[must_use]
    pub const fn empty() -> Self {
        Self(0)
    }

    #[must_use]
    pub const fn all() -> Self {
        Self(Self::ALL_BITS)
    }

    #[must_use]
    pub const fn from_bits_truncate(bits: u16) -> Self {
        Self(bits & Self::ALL_BITS)
    }

    #[must_use]
    pub const fn bits(self) -> u16 {
        self.0
    }

    #[must_use]
    pub const fn contains(self, required: Self) -> bool {
        (self.0 & required.0) == required.0
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self((self.0 | other.0) & Self::ALL_BITS)
    }

    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }
}

/// Side-effect visibility and mediation boundary of a backend driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExecutionMode {
    /// Host mediates every tool call through `AgentHostPort`.
    HostMediated,
    /// Host enforces read-only execution (no autonomous writes).
    EnforcedReadOnly,
    /// External black-box CLI capable of autonomous writes outside host interception.
    Opaque,
}

/// D09 Axis 1: local installation discovery state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InstallationAxis {
    Missing,
    Ambiguous,
    Blocked,
    Available,
}

/// D09 Axis 2: authentication evidence state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AuthAxis {
    Unknown,
    SignedOut,
    Configured,
    Authenticated,
    Expired,
    NotRequired,
}

/// D09 Axis 3: protocol handshake negotiation state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProtocolAxis {
    Unknown,
    Cli,
    Acp,
    Incompatible,
}

/// Independent session-level readiness verification axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SessionReadyAxis {
    Unknown,
    Ready,
    NotReady,
}

/// Probe provenance binding. Any change in binary fingerprint, profile, or
/// adapter version invalidates prior probe observations immediately.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProbeBinding {
    pub binary_fingerprint: String,
    pub profile_id: String,
    pub adapter_version: String,
    pub observed_at: TimestampMs,
}

impl ProbeBinding {
    #[must_use]
    pub fn matches_identity(&self, other: &Self) -> bool {
        self.binary_fingerprint == other.binary_fingerprint
            && self.profile_id == other.profile_id
            && self.adapter_version == other.adapter_version
    }
}

/// Full D09 observation snapshot supplied by platform probe adapters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendObservation {
    pub installation: InstallationAxis,
    pub auth: AuthAxis,
    pub protocol: ProtocolAxis,
    pub session_ready: SessionReadyAxis,
    pub binding: ProbeBinding,
    pub reason: Option<String>,
}

/// View 3 primary 4-state UI mapping (`Z0-SPEC` / `D09`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum View3BackendState {
    Ready,
    Unauthenticated,
    NotInstalled,
    CoolingDown,
}

/// Abnormal diagnostic sub-badge shown alongside View 3 state.
/// Any non-`None` abnormal badge prevents reporting `View3BackendState::Ready`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AbnormalBadge {
    Ambiguous,
    Blocked,
    Degraded,
    Broken,
    Unknown,
}

/// UI-facing backend status summary derived deterministically from D09 axes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendUiStatus {
    pub primary: View3BackendState,
    pub abnormal_badge: Option<AbnormalBadge>,
}

/// Primitive 1: unified `AgentBackend` domain entity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentBackend {
    pub id: BackendId,
    pub host_id: ExecutionHostId,
    pub display_name: String,
    pub transport: BackendTransport,
    pub capabilities: CapabilityMask,
    pub execution_mode: ExecutionMode,
    pub context_window_tokens: u32,
    pub installation: InstallationAxis,
    pub auth: AuthAxis,
    pub protocol: ProtocolAxis,
    pub session_ready: SessionReadyAxis,
    pub probe_binding: Option<ProbeBinding>,
    pub cooling_until: Option<LogicalTime>,
    pub degraded_reason: Option<String>,
    pub broken_reason: Option<String>,
    pub last_reason: Option<String>,
}

impl AgentBackend {
    #[must_use]
    pub fn new(
        id: BackendId,
        host_id: ExecutionHostId,
        display_name: impl Into<String>,
        transport: BackendTransport,
        capabilities: CapabilityMask,
        execution_mode: ExecutionMode,
        context_window_tokens: u32,
    ) -> Self {
        Self {
            id,
            host_id,
            display_name: display_name.into(),
            transport,
            capabilities,
            execution_mode,
            context_window_tokens,
            installation: InstallationAxis::Missing,
            auth: AuthAxis::Unknown,
            protocol: ProtocolAxis::Unknown,
            session_ready: SessionReadyAxis::Unknown,
            probe_binding: None,
            cooling_until: None,
            degraded_reason: None,
            broken_reason: None,
            last_reason: None,
        }
    }

    /// Applies a probe observation while enforcing fail-closed D09 invariants.
    ///
    /// Cost model: false negative requires an explicit re-probe or login;
    /// false positive (`Ready` when unauthenticated or incompatible) causes
    /// broken dispatches and silent auto-login attempts.
    pub fn apply_probe_observation(&mut self, obs: BackendObservation) {
        // ACP transport must never silently downgrade to CLI protocol.
        let effective_protocol = match (self.transport, obs.protocol) {
            (BackendTransport::Acp, ProtocolAxis::Cli) => ProtocolAxis::Incompatible,
            (_, proto) => proto,
        };

        let auth_permits_session =
            matches!(obs.auth, AuthAxis::Authenticated | AuthAxis::NotRequired);
        let protocol_permits_session = match self.transport {
            BackendTransport::DirectLlm => effective_protocol != ProtocolAxis::Incompatible,
            BackendTransport::Acp => effective_protocol == ProtocolAxis::Acp,
            BackendTransport::Cli => effective_protocol == ProtocolAxis::Cli,
        };
        let install_permits_session = obs.installation == InstallationAxis::Available;

        // Enforce A02: `Configured` / `SignedOut` / `Unknown` / `Expired` can NEVER produce `Ready`.
        let effective_session_ready = match obs.session_ready {
            SessionReadyAxis::Ready
                if install_permits_session && auth_permits_session && protocol_permits_session =>
            {
                SessionReadyAxis::Ready
            }
            SessionReadyAxis::Ready => SessionReadyAxis::NotReady,
            other => other,
        };

        self.installation = obs.installation;
        self.auth = obs.auth;
        self.protocol = effective_protocol;
        self.session_ready = effective_session_ready;
        self.probe_binding = Some(obs.binding);
        self.last_reason = obs.reason;
    }

    /// Records a bare CLI `exit 0` event.
    ///
    /// Rationale (Z0-AGENT A02): `exit 0` from a CLI binary only proves process exit,
    /// NEVER authentication or session readiness. If auth is `SignedOut` or `Configured`,
    /// `auth` stays unchanged and `session_ready` remains `NotReady`.
    pub fn record_cli_exit_zero(&mut self) {
        if !matches!(self.auth, AuthAxis::Authenticated | AuthAxis::NotRequired) {
            self.session_ready = SessionReadyAxis::NotReady;
        }
    }

    /// Records a successful ACP `initialize` handshake.
    ///
    /// Rationale (Z0-AGENT A01): `initialize` confirms protocol compatibility (`ProtocolAxis::Acp`)
    /// but NEVER implies `Authenticated` or `SessionReadyAxis::Ready`.
    pub fn record_acp_initialize_ok(&mut self) {
        if self.transport == BackendTransport::Acp {
            self.protocol = ProtocolAxis::Acp;
            if !matches!(self.auth, AuthAxis::Authenticated | AuthAxis::NotRequired) {
                self.session_ready = SessionReadyAxis::Unknown;
            }
        }
    }

    /// Records an ACP handshake/protocol failure.
    ///
    /// Rationale (D09 / A01): ACP failure NEVER silently downgrades to CLI.
    pub fn record_acp_failure(&mut self, reason: impl Into<String>) {
        self.protocol = ProtocolAxis::Incompatible;
        self.session_ready = SessionReadyAxis::NotReady;
        let msg = reason.into();
        self.broken_reason = Some(msg.clone());
        self.last_reason = Some(msg);
    }

    /// Validates cached probe observations against a newly observed [`ProbeBinding`].
    ///
    /// Returns `true` if the binding remained valid; returns `false` and invalidates
    /// cached axes when binary fingerprint, profile, or adapter version changed.
    pub fn validate_binding(&mut self, current: &ProbeBinding) -> bool {
        match &self.probe_binding {
            Some(existing) if existing.matches_identity(current) => true,
            _ => {
                self.auth = AuthAxis::Unknown;
                self.protocol = ProtocolAxis::Unknown;
                self.session_ready = SessionReadyAxis::Unknown;
                self.probe_binding = None;
                false
            }
        }
    }

    pub fn mark_cooling_down(&mut self, until: LogicalTime, reason: impl Into<String>) {
        self.cooling_until = Some(until);
        self.last_reason = Some(reason.into());
    }

    pub fn clear_cooling_if_elapsed(&mut self, now: LogicalTime) {
        if let Some(until) = self.cooling_until
            && now >= until
        {
            self.cooling_until = None;
        }
    }

    pub fn mark_auth_expired(&mut self, reason: impl Into<String>) {
        self.auth = AuthAxis::Expired;
        self.session_ready = SessionReadyAxis::NotReady;
        self.last_reason = Some(reason.into());
    }

    pub fn mark_degraded(&mut self, reason: impl Into<String>) {
        self.degraded_reason = Some(reason.into());
    }

    pub fn mark_broken(&mut self, reason: impl Into<String>) {
        self.session_ready = SessionReadyAxis::NotReady;
        self.broken_reason = Some(reason.into());
    }

    pub fn clear_fault_markers(&mut self) {
        self.degraded_reason = None;
        self.broken_reason = None;
    }

    /// D09 rule: `AuthAxis::Unknown` (or any auth state) NEVER triggers automatic login.
    #[must_use]
    pub const fn should_auto_login(&self) -> bool {
        false
    }

    /// Returns `true` only when all D09 axes confirm safe dispatch readiness and no
    /// active cooldown or fault marker is present.
    #[must_use]
    pub fn is_dispatch_ready(&self, now: LogicalTime) -> bool {
        let cooling_active = self.cooling_until.is_some_and(|until| now < until);
        let auth_ok = matches!(self.auth, AuthAxis::Authenticated | AuthAxis::NotRequired);
        let proto_ok = match self.transport {
            BackendTransport::DirectLlm => self.protocol != ProtocolAxis::Incompatible,
            BackendTransport::Acp => self.protocol == ProtocolAxis::Acp,
            BackendTransport::Cli => self.protocol == ProtocolAxis::Cli,
        };
        self.installation == InstallationAxis::Available
            && auth_ok
            && proto_ok
            && self.session_ready == SessionReadyAxis::Ready
            && !cooling_active
            && self.broken_reason.is_none()
            && self.degraded_reason.is_none()
    }

    /// Maps the internal D09 orthogonal state to View 3's 4-state UI summary plus
    /// abnormal sub-badge. Abnormal/ambiguous/blocked/degraded/broken/unknown states
    /// NEVER masquerade as `View3BackendState::Ready`.
    #[must_use]
    pub fn ui_status(&self, now: LogicalTime) -> BackendUiStatus {
        match self.installation {
            InstallationAxis::Missing => {
                return BackendUiStatus {
                    primary: View3BackendState::NotInstalled,
                    abnormal_badge: None,
                };
            }
            InstallationAxis::Ambiguous => {
                return BackendUiStatus {
                    primary: View3BackendState::NotInstalled,
                    abnormal_badge: Some(AbnormalBadge::Ambiguous),
                };
            }
            InstallationAxis::Blocked => {
                return BackendUiStatus {
                    primary: View3BackendState::NotInstalled,
                    abnormal_badge: Some(AbnormalBadge::Blocked),
                };
            }
            InstallationAxis::Available => {}
        }

        if self.broken_reason.is_some() || self.protocol == ProtocolAxis::Incompatible {
            return BackendUiStatus {
                primary: View3BackendState::Unauthenticated,
                abnormal_badge: Some(AbnormalBadge::Broken),
            };
        }

        match self.auth {
            AuthAxis::SignedOut | AuthAxis::Configured | AuthAxis::Expired => {
                return BackendUiStatus {
                    primary: View3BackendState::Unauthenticated,
                    abnormal_badge: None,
                };
            }
            AuthAxis::Unknown => {
                return BackendUiStatus {
                    primary: View3BackendState::Unauthenticated,
                    abnormal_badge: Some(AbnormalBadge::Unknown),
                };
            }
            AuthAxis::Authenticated | AuthAxis::NotRequired => {}
        }

        if self.cooling_until.is_some_and(|until| now < until) {
            return BackendUiStatus {
                primary: View3BackendState::CoolingDown,
                abnormal_badge: None,
            };
        }

        if self.degraded_reason.is_some() {
            return BackendUiStatus {
                primary: View3BackendState::Unauthenticated,
                abnormal_badge: Some(AbnormalBadge::Degraded),
            };
        }

        if self.session_ready != SessionReadyAxis::Ready {
            let badge = match self.session_ready {
                SessionReadyAxis::Unknown => Some(AbnormalBadge::Unknown),
                SessionReadyAxis::NotReady => Some(AbnormalBadge::Degraded),
                SessionReadyAxis::Ready => None,
            };
            return BackendUiStatus {
                primary: View3BackendState::Unauthenticated,
                abnormal_badge: badge,
            };
        }

        let proto_valid = match self.transport {
            BackendTransport::DirectLlm => true,
            BackendTransport::Acp => self.protocol == ProtocolAxis::Acp,
            BackendTransport::Cli => self.protocol == ProtocolAxis::Cli,
        };
        if !proto_valid {
            return BackendUiStatus {
                primary: View3BackendState::Unauthenticated,
                abnormal_badge: Some(AbnormalBadge::Unknown),
            };
        }

        BackendUiStatus {
            primary: View3BackendState::Ready,
            abnormal_badge: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::DeterministicIdGen;

    fn sample_binding(fp: &str) -> ProbeBinding {
        ProbeBinding {
            binary_fingerprint: fp.to_owned(),
            profile_id: "default".to_owned(),
            adapter_version: "1.0.0".to_owned(),
            observed_at: TimestampMs::new(1_700_000_000_000),
        }
    }

    #[test]
    fn configured_and_exit_zero_never_imply_ready() {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 1);
        let mut backend = AgentBackend::new(
            BackendId::generate(&mut id_gen),
            ExecutionHostId::local_host(),
            "CLI Backend",
            BackendTransport::Cli,
            CapabilityMask::STREAMING,
            ExecutionMode::Opaque,
            128_000,
        );
        backend.apply_probe_observation(BackendObservation {
            installation: InstallationAxis::Available,
            auth: AuthAxis::Configured,
            protocol: ProtocolAxis::Cli,
            session_ready: SessionReadyAxis::Ready, // deliberately over-optimistic input
            binding: sample_binding("sha256:aaa"),
            reason: None,
        });
        assert_eq!(backend.session_ready, SessionReadyAxis::NotReady);
        assert!(!backend.is_dispatch_ready(LogicalTime::new(0)));
        assert_eq!(
            backend.ui_status(LogicalTime::new(0)).primary,
            View3BackendState::Unauthenticated
        );

        backend.record_cli_exit_zero();
        assert_eq!(backend.auth, AuthAxis::Configured);
        assert_eq!(backend.session_ready, SessionReadyAxis::NotReady);
    }

    #[test]
    fn binding_change_invalidates_ready_state() {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 2);
        let mut backend = AgentBackend::new(
            BackendId::generate(&mut id_gen),
            ExecutionHostId::local_host(),
            "ACP Backend",
            BackendTransport::Acp,
            CapabilityMask::STREAMING.union(CapabilityMask::NATIVE_TOOLS),
            ExecutionMode::HostMediated,
            200_000,
        );
        backend.apply_probe_observation(BackendObservation {
            installation: InstallationAxis::Available,
            auth: AuthAxis::Authenticated,
            protocol: ProtocolAxis::Acp,
            session_ready: SessionReadyAxis::Ready,
            binding: sample_binding("sha256:v1"),
            reason: None,
        });
        assert!(backend.is_dispatch_ready(LogicalTime::new(10)));
        assert_eq!(
            backend.ui_status(LogicalTime::new(10)),
            BackendUiStatus {
                primary: View3BackendState::Ready,
                abnormal_badge: None
            }
        );

        assert!(!backend.validate_binding(&sample_binding("sha256:v2")));
        assert_eq!(backend.auth, AuthAxis::Unknown);
        assert_eq!(backend.session_ready, SessionReadyAxis::Unknown);
        assert!(!backend.is_dispatch_ready(LogicalTime::new(11)));
        assert_ne!(
            backend.ui_status(LogicalTime::new(11)).primary,
            View3BackendState::Ready
        );
    }
}
