//! Host-supplied observations only. No process execution or free-form fixes.
use crate::SecretRedactor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoctorDomain {
    RuntimeAndSandbox,
    GitSshAuth,
    CliAcpEngines,
    KeychainAndSecrets,
    DiskAndBuildCache,
    NetworkAndProxy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllowlistedFixId {
    PruneDiagCache,
    RefreshProbeCache,
    OpenKeychainAccessGuide,
    ReinitWorktreePoolSlot,
    ResetStaleSocket,
    OpenCliLoginEscapeHatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoctorSeverity {
    Ok,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DoctorCheck {
    pub check_id: &'static str,
    pub domain: DoctorDomain,
    pub severity: DoctorSeverity,
    pub plain_cause_i18n_key: &'static str,
    pub impact_i18n_key: &'static str,
    pub suggested_fix_id: Option<AllowlistedFixId>,
    pub detail_redacted: String,
}

impl DoctorDomain {
    pub const ALL: [Self; 6] = [
        Self::RuntimeAndSandbox,
        Self::GitSshAuth,
        Self::CliAcpEngines,
        Self::KeychainAndSecrets,
        Self::DiskAndBuildCache,
        Self::NetworkAndProxy,
    ];

    /// Only a human summary is suitable for display. Discard raw platform
    /// failures in their entirety, including paths and codes in nested errors.
    pub fn check(
        self,
        severity: DoctorSeverity,
        detail: &str,
        redactor: &SecretRedactor,
    ) -> DoctorCheck {
        use AllowlistedFixId::*;
        use DoctorDomain::*;
        let (check_id, cause, impact, fix) = match self {
            RuntimeAndSandbox => (
                "runtime",
                "doctor.appUnavailable",
                "doctor.cannotStart",
                Some(ResetStaleSocket),
            ),
            GitSshAuth => (
                "repository",
                "doctor.signInNeeded",
                "doctor.cannotSync",
                Some(OpenCliLoginEscapeHatch),
            ),
            CliAcpEngines => (
                "tools",
                "doctor.toolMissing",
                "doctor.cannotRunTasks",
                Some(RefreshProbeCache),
            ),
            KeychainAndSecrets => (
                "credentials",
                "doctor.accessLocked",
                "doctor.cannotSignIn",
                Some(OpenKeychainAccessGuide),
            ),
            DiskAndBuildCache => (
                "space",
                "doctor.spaceLow",
                "doctor.cannotSave",
                Some(PruneDiagCache),
            ),
            NetworkAndProxy => (
                "connection",
                "doctor.unreachable",
                "doctor.cannotConnect",
                None,
            ),
        };
        let ok = severity == DoctorSeverity::Ok;
        let raw = detail
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| {
                word.len() > 2
                    && word.starts_with('E')
                    && word
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            });
        let lower = detail.to_ascii_lowercase();
        let detail_redacted = if raw
            || [
                "osstatus", "os error", "errno", "eacces", "enoent", "/users/", "/home/",
            ]
            .iter()
            .any(|prefix| lower.contains(prefix))
            || detail
                .as_bytes()
                .windows(2)
                .any(|w| w[0] == b'-' && w[1].is_ascii_digit())
            || detail.chars().any(char::is_control)
            || redactor.inspect(detail).is_err()
        {
            String::new()
        } else {
            detail.chars().take(256).collect()
        };
        DoctorCheck {
            check_id,
            domain: self,
            severity,
            plain_cause_i18n_key: if ok { "doctor.ready" } else { cause },
            impact_i18n_key: if ok { "doctor.noImpact" } else { impact },
            suggested_fix_id: if ok { None } else { fix },
            detail_redacted,
        }
    }
}
