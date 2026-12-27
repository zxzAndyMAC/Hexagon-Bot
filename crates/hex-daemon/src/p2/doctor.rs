use crate::{
    Result,
    platform::{Auth, Protocol, probe, probe_cache},
};
use hex_core::{AllowlistedFixId, DoctorCheck, DoctorDomain, DoctorSeverity, SecretRedactor};
use rusqlite::Connection;

pub struct Observations {
    pub runtime_ready: bool,
    pub git_signed_in: bool,
    pub secrets_unlocked: bool,
    pub free_bytes: u64,
    pub reachable: bool,
}

pub fn cached_report(
    db: &Connection,
    key: &probe_cache::Key,
    obs: &Observations,
    redactor: &SecretRedactor,
) -> Result<[DoctorCheck; 6]> {
    Ok(report(key.load(db)?.as_ref(), obs, redactor))
}

pub fn report(
    probe: Option<&probe::ProbeReport>,
    obs: &Observations,
    redactor: &SecretRedactor,
) -> [DoctorCheck; 6] {
    let ready = probe.is_some_and(|p| {
        matches!(p.protocol, Protocol::Cli | Protocol::Acp)
            && matches!(
                p.auth,
                Auth::Authenticated | Auth::Configured | Auth::NotRequired
            )
    });
    aggregate(ready, obs, redactor)
}

pub fn aggregate(ready: bool, obs: &Observations, redactor: &SecretRedactor) -> [DoctorCheck; 6] {
    use DoctorDomain::*;
    DoctorDomain::ALL.map(|domain| {
        let (ok, detail) = match domain {
            RuntimeAndSandbox => (obs.runtime_ready, "The app needs to restart."),
            GitSshAuth => (obs.git_signed_in, "Sign in to sync changes."),
            CliAcpEngines => (ready, "Check the installed coding tool and sign in."),
            KeychainAndSecrets => (obs.secrets_unlocked, "Unlock saved passwords."),
            DiskAndBuildCache => (
                obs.free_bytes >= hex_core::MIN_COW_FREE_BYTES,
                "Free up space before building.",
            ),
            NetworkAndProxy => (obs.reachable, "Check your connection."),
        };
        if ok {
            domain.check(DoctorSeverity::Ok, "", redactor)
        } else {
            domain.check(DoctorSeverity::Warning, detail, redactor)
        }
    })
}

pub fn apply(
    check: &DoctorCheck,
    id: AllowlistedFixId,
    run: impl FnOnce(AllowlistedFixId) -> Result<()>,
) -> Result<()> {
    if check.suggested_fix_id != Some(id) {
        return Err(crate::Error::Denied);
    }
    run(id)
}
