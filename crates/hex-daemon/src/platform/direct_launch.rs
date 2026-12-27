//! Only a current, approved direct lease may use the host login environment.
#![forbid(unsafe_code)]
use super::{Agent, AgentRef, TrustTier};
use super::{
    Auth,
    probe_cache::{Handshake, InferenceLease, InferenceTarget, Live, NativeLaunchMode},
};
use crate::{Error, Result};
use hex_agent::live::{NativeBinding, NativeProtocol};
use nix::unistd::{User, geteuid};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::time::{Duration, Instant};
use std::{
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
};
#[derive(Clone)]
pub(super) struct DirectHome(std::path::PathBuf);
pub(super) struct ActiveBudget {
    until: Instant,
    waiting: Option<(Instant, usize)>,
}

pub(crate) struct HumanWait<'a>(&'a std::sync::Mutex<ActiveBudget>);
impl Drop for HumanWait<'_> {
    fn drop(&mut self) {
        if let Ok(mut budget) = self.0.lock()
            && let Some((start, count)) = budget.waiting
        {
            if count == 1 {
                budget.until += start.elapsed();
                budget.waiting = None;
            } else {
                budget.waiting = Some((start, count - 1));
            }
        }
    }
}

impl InferenceLease {
    pub fn new(
        target: &InferenceTarget,
        expires: Instant,
        revoked: hex_agent::live::TurnCancel,
    ) -> Self {
        Self {
            budget: None,
            launch_mode: NativeLaunchMode::Tier1Confined,
            host_home: None,
            target: std::sync::Arc::new(target.clone()),
            expires,
            revoked,
        }
    }

    pub(super) fn limit_active_time(&mut self, active: Duration) {
        self.budget = Some(std::sync::Arc::new(std::sync::Mutex::new(ActiveBudget {
            until: Instant::now() + active,
            waiting: None,
        })));
    }
    pub(crate) fn pause_for_human(&self) -> Result<Option<HumanWait<'_>>> {
        let Some(lock) = &self.budget else {
            return Ok(None);
        };
        let mut b = lock.lock().map_err(|_| Error::Stopped)?;
        let now = Instant::now();
        if let Some((_, count)) = &mut b.waiting {
            *count += 1;
        } else if now < b.until {
            b.waiting = Some((now, 1));
        } else {
            return Err(Error::Stale);
        }
        Ok(Some(HumanWait(lock)))
    }
    pub(crate) fn current(&self) -> bool {
        let now = Instant::now();
        now < self.expires
            && !self.revoked.is_cancelled()
            && self
                .budget
                .as_ref()
                .is_none_or(|b| b.lock().is_ok_and(|b| b.waiting.is_some() || now < b.until))
    }

    pub(crate) fn direct_home(&self) -> Option<&std::path::Path> {
        match self.launch_mode {
            NativeLaunchMode::Tier1Confined => None,
            NativeLaunchMode::Tier2LocalLoginDirect => {
                self.host_home.as_ref().map(|home| home.0.as_path())
            }
        }
    }
    pub(crate) fn direct_revocation(&self) -> Option<&hex_agent::live::TurnCancel> {
        (self.launch_mode == NativeLaunchMode::Tier2LocalLoginDirect).then_some(&self.revoked)
    }
    pub(crate) fn expires(&self) -> Instant {
        self.expires
    }
}
pub(crate) struct Execution {
    pub home: std::path::PathBuf,
}
impl AgentRef {
    pub(crate) fn direct_local_login(
        &self,
        binding: &NativeBinding,
        mut cmd: Command,
        home: &Path,
    ) -> Result<Command> {
        self.verify_content()?;
        let program = self.verified_node().map_or(self.path(), |n| &n.path);
        let root = binding.root.symlink_metadata()?;
        let private = binding.private_home.symlink_metadata()?;
        if !self.in_controlled_root()
            || self.trust_tier() == TrustTier::UserLocalUnsigned
            || cmd.get_program() != program.as_os_str()
            || binding.binary != self.binary_sha256()
            || binding.ade.as_ref().is_some_and(|(p, h)| {
                !crate::mcp::ade_server::is_verified_session_control_launcher(p, h)
            })
            || cmd.get_current_dir() != Some(&binding.root)
            || !root.is_dir()
            || (root.dev(), root.ino()) != binding.identity
            || binding.root.canonicalize()? != binding.root
            || !private.is_dir()
            || private.mode() & 0o7777 != 0o700
            || private.uid() != geteuid().as_raw()
            || binding.private_home.canonicalize()? != binding.private_home
            || home.canonicalize()? != home
            || !home.is_dir()
            || cmd.get_args().any(|v| v == "--bare")
        {
            return Err(Error::Denied);
        }
        let user = User::from_uid(geteuid())
            .map_err(|_| Error::Denied)?
            .ok_or(Error::Denied)?;
        cmd.env_clear()
            .env("HOME", home)
            .env("USER", &user.name)
            .env("LOGNAME", &user.name)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("TMPDIR", &binding.private_home)
            .env("NO_COLOR", "1")
            .env("LANG", "en_US.UTF-8");
        if self.agent() == Agent::Claude {
            cmd.env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
        }
        binding.account_env(&mut cmd).map_err(|_| Error::Denied)?;
        if self.agent() == Agent::Codex && binding.protocol == NativeProtocol::CodexAppServer {
            if let Some(config) = &binding.account_home_override {
                disable_codex_mcp_from(&mut cmd, &config.join("config.toml"));
            } else {
                append_codex_mcp_disables(&mut cmd, home);
            }
        }
        cmd.current_dir(&binding.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0);
        Ok(cmd)
    }
}

impl Live {
    pub(crate) fn direct(&self) -> bool {
        self.execution.is_some() && self.inference.is_none()
    }
    fn check_direct_eligibility(&self, target: &InferenceTarget) -> Result<&Execution> {
        let execution = self.execution.as_ref().ok_or(Error::Denied)?;
        if !self.direct_live()
            || self.installation.agent() != target.agent
            || !matches!(
                target.agent,
                Agent::Agy | Agent::Codex | Agent::Claude | Agent::Gemini | Agent::OpenCode
            )
            || !self.installation.in_controlled_root()
            || self.installation.trust_tier() == super::TrustTier::UserLocalUnsigned
        {
            return Err(Error::Denied);
        }
        self.installation
            .recheck()
            .inspect_err(|_| self.request_refresh())?;
        match self.report.auth {
            Auth::Authenticated => Ok(execution),
            Auth::SignedOut | Auth::Expired => {
                self.request_refresh();
                Err(Error::Rpc(hex_protocol::ErrorCode::AuthExpired))
            }
            Auth::Unknown => {
                self.request_refresh();
                Err(Error::Rpc(hex_protocol::ErrorCode::BackendUnavailable))
            }
            _ => Err(Error::Denied),
        }
    }
    pub(crate) fn direct_lease(
        &self,
        target: &InferenceTarget,
        generation: u128,
    ) -> Result<InferenceLease> {
        let execution = self.check_direct_eligibility(target)?;
        self.record(generation, Handshake::default())?;
        let mut lease = InferenceLease::new(
            target,
            // Match the immutable native driver ceiling. Only active time consumes the 900s budget.
            Instant::now() + Duration::from_secs(1800),
            self.direct_revoked.clone(),
        );
        lease.limit_active_time(Duration::from_secs(900));
        lease.launch_mode = NativeLaunchMode::Tier2LocalLoginDirect;
        lease.host_home = Some(DirectHome(execution.home.clone()));
        Ok(lease)
    }
    /// Short-lived, read-only Tier 2 direct lease for internal AI utility turns
    /// (hiring, compose, semantic compaction, voice polish).
    /// NEVER calls `self.record(...)` or mutates `Live::negotiated`.
    pub(crate) fn direct_ephemeral_lease(
        &self,
        target: &InferenceTarget,
        ttl: Duration,
    ) -> Result<InferenceLease> {
        if ttl.is_zero()
            || ttl > Duration::from_secs(120)
            || target.mode != hex_core::SessionPermissionMode::ReadOnlyPlan
        {
            return Err(Error::Denied);
        }
        let execution = self.check_direct_eligibility(target)?;
        let mut lease =
            InferenceLease::new(target, Instant::now() + ttl, self.direct_revoked.clone());
        lease.launch_mode = NativeLaunchMode::Tier2LocalLoginDirect;
        lease.host_home = Some(DirectHome(execution.home.clone()));
        Ok(lease)
    }
}

/// Read-only scan of `<home>/.codex/config.toml` to emit `--config mcp_servers.<name>.enabled=false`
/// for every unmanaged user MCP server so direct Codex app-server sessions cannot spawn external
/// side-channel MCP processes (e.g., `node_repl`) while keeping user auth and model settings intact.
fn append_codex_mcp_disables(cmd: &mut Command, home: &Path) {
    disable_codex_mcp_from(cmd, &home.join(".codex/config.toml"));
}
fn disable_codex_mcp_from(cmd: &mut Command, path: &Path) {
    use std::os::unix::fs::OpenOptionsExt;
    const MAX_CONFIG_BYTES: u64 = 256 * 1024;
    let Ok(file) = File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
    else {
        return;
    };
    let mut raw = Vec::new();
    if file
        .take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut raw)
        .is_err()
        || raw.len() > MAX_CONFIG_BYTES as usize
    {
        return;
    }
    let Ok(text) = std::str::from_utf8(&raw) else {
        return;
    };
    for name in parse_codex_mcp_server_names(text) {
        cmd.arg("--config").arg(format_codex_mcp_disable(&name));
    }
}

fn strip_toml_comment(line: &str) -> &str {
    let mut q: Option<char> = None;
    let mut escaped = false;
    for (i, ch) in line.char_indices() {
        if let Some(active) = q {
            if active == '"' && !escaped && ch == '\\' {
                escaped = true;
                continue;
            }
            if !escaped && ch == active {
                q = None;
            }
            escaped = false;
        } else if matches!(ch, '"' | '\'') {
            q = Some(ch);
        } else if ch == '#' {
            return &line[..i];
        }
    }
    line
}

fn split_unquoted_eq(line: &str) -> Option<(&str, &str)> {
    let mut q: Option<char> = None;
    let mut escaped = false;
    for (i, ch) in line.char_indices() {
        if let Some(active) = q {
            if active == '"' && !escaped && ch == '\\' {
                escaped = true;
                continue;
            }
            if !escaped && ch == active {
                q = None;
            }
            escaped = false;
        } else if matches!(ch, '"' | '\'') {
            q = Some(ch);
        } else if ch == '=' {
            return Some((&line[..i], &line[i + 1..]));
        }
    }
    None
}

fn extract_mcp_server_key(path: &str) -> Option<&str> {
    let rest = path.trim().strip_prefix("mcp_servers")?;
    let rest = rest.trim_start().strip_prefix('.')?.trim_start();
    let (key, tail) = if let Some(inner) = rest.strip_prefix('"') {
        let q_end = inner.find('"')?;
        (&inner[..q_end], inner[q_end + 1..].trim_start())
    } else if let Some(inner) = rest.strip_prefix('\'') {
        let q_end = inner.find('\'')?;
        (&inner[..q_end], inner[q_end + 1..].trim_start())
    } else {
        match rest.find('.') {
            Some(dot) => (rest[..dot].trim(), &rest[dot..]),
            None => (rest.trim(), ""),
        }
    };
    if !tail.is_empty() && !tail.starts_with('.') {
        return None;
    }
    if key.is_empty()
        || key.len() > 128
        || key
            .chars()
            .any(|c| c.is_control() || matches!(c, '"' | '\\' | '\''))
    {
        return None;
    }
    Some(key)
}

fn parse_codex_mcp_server_names(text: &str) -> BTreeSet<String> {
    const MAX_SERVERS: usize = 64;
    let mut names = BTreeSet::new();
    let mut in_top_level = true;
    for line in text.lines() {
        let trimmed = strip_toml_comment(line).trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') {
            in_top_level = false;
            if trimmed.starts_with("[[") {
                continue;
            }
            if let Some(header) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
                && let Some(key) = extract_mcp_server_key(header)
            {
                names.insert(key.to_owned());
                if names.len() >= MAX_SERVERS {
                    break;
                }
            }
            continue;
        }
        if in_top_level
            && let Some((lhs, _)) = split_unquoted_eq(trimmed)
            && let Some(key) = extract_mcp_server_key(lhs)
        {
            names.insert(key.to_owned());
            if names.len() >= MAX_SERVERS {
                break;
            }
        }
    }
    names
}

fn format_codex_mcp_disable(key: &str) -> String {
    if !key.starts_with('-')
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        format!("mcp_servers.{key}.enabled=false")
    } else {
        format!("mcp_servers.\"{key}\".enabled=false")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_mcp_toml_scanner_handles_tables_quoted_keys_top_level_and_comments() {
        let toml = r#"
# Full-line comment
mcp_servers.top_srv.url = "https://example.invalid/mcp" # inline comment
mcp_servers."inline.srv" = { command = "node" }
mcp_servers.'spaced top'.command = "node"

[mcp_servers.bare_srv]
command = "node"

[mcp_servers."my.dotted.server".env]
FOO = "bar"

[mcp_servers.'my spaced server'] # trailing comment
command = "node"

[mcp_servers."-dash-key"]
command = "node"

[other_table]
mcp_servers.not_top_level.url = "https://ignored.invalid"
"#;
        let names = parse_codex_mcp_server_names(toml);
        let formatted: Vec<String> = names.iter().map(|k| format_codex_mcp_disable(k)).collect();
        assert_eq!(
            formatted,
            vec![
                "mcp_servers.\"-dash-key\".enabled=false",
                "mcp_servers.bare_srv.enabled=false",
                "mcp_servers.\"inline.srv\".enabled=false",
                "mcp_servers.\"my spaced server\".enabled=false",
                "mcp_servers.\"my.dotted.server\".enabled=false",
                "mcp_servers.\"spaced top\".enabled=false",
                "mcp_servers.top_srv.enabled=false",
            ]
        );
    }

    #[test]
    fn codex_mcp_disables_gracefully_noop_on_missing_malformed_or_oversized() {
        let tmp = tempfile::tempdir_in("/private/tmp").ok();
        if let Some(dir) = tmp {
            let mut cmd = Command::new("codex");
            append_codex_mcp_disables(&mut cmd, dir.path());
            assert_eq!(cmd.get_args().count(), 0);

            let codex_dir = dir.path().join(".codex");
            let _ = std::fs::create_dir_all(&codex_dir);
            let _ = std::fs::write(codex_dir.join("config.toml"), b"\xff\xfe[broken");
            let mut cmd2 = Command::new("codex");
            append_codex_mcp_disables(&mut cmd2, dir.path());
            assert_eq!(cmd2.get_args().count(), 0);

            let _ = std::fs::write(codex_dir.join("config.toml"), "x".repeat(300 * 1024));
            let mut cmd3 = Command::new("codex");
            append_codex_mcp_disables(&mut cmd3, dir.path());
            assert_eq!(cmd3.get_args().count(), 0);
        }
    }

    #[test]
    fn direct_ephemeral_lease_bounds_isolation_and_revocation() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::Builder::new()
            .prefix("hx-d77-eph-")
            .tempdir_in("/private/tmp")?;
        let base = tmp.path().canonicalize()?;
        let home = base.join("home");
        let bin = home.join(".local/bin");
        std::fs::create_dir_all(&bin)?;
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(home.join(".local"), std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700))?;
        let codex_bin = bin.join("codex");
        std::fs::write(&codex_bin, "#!/bin/sh\necho 0.177.4\n")?;
        std::fs::set_permissions(&codex_bin, std::fs::Permissions::from_mode(0o700))?;
        let opencode_bin = bin.join("opencode");
        std::fs::write(&opencode_bin, "#!/bin/sh\necho 1.0.0\n")?;
        std::fs::set_permissions(&opencode_bin, std::fs::Permissions::from_mode(0o700))?;

        let id = uuid::Uuid::now_v7();
        let inst = crate::platform::inspect(
            Agent::Codex,
            &home,
            std::ffi::OsStr::new(""),
            id.try_into()?,
            1,
            None,
        )?
        .selected()?;
        let report = crate::platform::probe::ProbeReport {
            legacy_codex: false,
            version: Some("0.177.4".into()),
            auth: Auth::Authenticated,
            protocol: crate::platform::Protocol::Cli,
            available_models: vec!["gpt-5.4".into()],
            model_catalog: vec![],
            observed: Instant::now(),
        };
        let mut live = Live::new(
            inst.clone(),
            report.clone(),
            crate::platform::probe::cache_epoch(),
        );
        live.execution = Some(Execution { home: home.clone() });

        let mk_target = |agent: Agent, mode: hex_core::SessionPermissionMode| InferenceTarget {
            agent,
            backend: id.to_string(),
            model: "gpt-5.4".into(),
            session: "s1".into(),
            subject: "b1".into(),
            request: "r1".into(),
            protocol: NativeProtocol::CodexAppServer,
            mode,
            binary: inst.binary_sha256(),
            installation: inst.identity_stamp(),
            root: (1, 1),
        };
        let ro_target = mk_target(Agent::Codex, hex_core::SessionPermissionMode::ReadOnlyPlan);

        // Pre-seed Live::negotiated via a chat direct_lease + handshake record.
        let chat_lease = live.direct_lease(&ro_target, 10)?;
        // Simulate 901s elapsed without introducing a real-time scheduling dependency.
        let wait = chat_lease.pause_for_human()?.ok_or(Error::Invalid)?;
        {
            let mut b = wait.0.lock().map_err(|_| Error::Stopped)?;
            b.until -= Duration::from_secs(901);
            b.waiting.as_mut().ok_or(Error::Invalid)?.0 -= Duration::from_secs(901);
        }
        assert!(chat_lease.clone().current());
        drop(wait);
        assert!(chat_lease.current());
        live.record(
            10,
            Handshake {
                channel: Some(chat_lease.clone()),
                tools: true,
                resume: true,
                mcp: false,
                steer: true,
                acp: false,
            },
        )?;

        // Reject zero TTL, > 120s TTL, non-ReadOnlyPlan mode, and OpenCode.
        assert!(
            live.direct_ephemeral_lease(&ro_target, Duration::ZERO)
                .is_err()
        );
        assert!(
            live.direct_ephemeral_lease(&ro_target, Duration::from_secs(121))
                .is_err()
        );
        let write_target = mk_target(Agent::Codex, hex_core::SessionPermissionMode::WorkspaceAuto);
        assert!(
            live.direct_ephemeral_lease(&write_target, Duration::from_secs(30))
                .is_err()
        );
        let oc_target = mk_target(
            Agent::OpenCode,
            hex_core::SessionPermissionMode::ReadOnlyPlan,
        );
        assert!(
            live.direct_ephemeral_lease(&oc_target, Duration::from_secs(30))
                .is_err()
        );

        // Valid ephemeral lease succeeds and NEVER mutates Live::negotiated.
        let eph = live.direct_ephemeral_lease(&ro_target, Duration::from_secs(120))?;
        assert!(eph.current());
        assert!(eph.direct_home().is_some());
        let hs = live.handshake()?;
        assert!(
            hs.tools && hs.resume && hs.steer,
            "Live::negotiated must stay untouched"
        );

        // Tier 2 -> Tier 1 downgrade immediately revokes in-flight ephemeral leases.
        live.revoke_direct();
        assert!(!eph.current(), "revoke_direct must cancel ephemeral lease");
        assert!(
            !chat_lease.current(),
            "revoke_direct must cancel direct lease"
        );
        assert!(
            live.direct_ephemeral_lease(&ro_target, Duration::from_secs(30))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn d78_tier2_direct_eligibility_tolerates_stale_ttl_and_maps_auth_honestly() -> Result<()> {
        use hex_protocol::ErrorCode;
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::Builder::new()
            .prefix("hx-d78-dl-")
            .tempdir_in("/private/tmp")?;
        let base = tmp.path().canonicalize()?;
        let home = base.join("home");
        let bin = home.join(".local/bin");
        std::fs::create_dir_all(&bin)?;
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(home.join(".local"), std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700))?;
        let codex_bin = bin.join("codex");
        std::fs::write(&codex_bin, "#!/bin/sh\necho 0.177.4\n")?;
        std::fs::set_permissions(&codex_bin, std::fs::Permissions::from_mode(0o700))?;

        let id = uuid::Uuid::now_v7();
        let inst = crate::platform::inspect(
            Agent::Codex,
            &home,
            std::ffi::OsStr::new(""),
            id.try_into()?,
            1,
            None,
        )?
        .selected()?;
        let stale_observed = Instant::now()
            .checked_sub(Duration::from_secs(60))
            .ok_or(Error::Stale)?;
        let mk_live = |auth: Auth| {
            let report = crate::platform::probe::ProbeReport {
                legacy_codex: false,
                version: Some("0.177.4".into()),
                auth,
                protocol: crate::platform::Protocol::Cli,
                available_models: vec!["gpt-5.4".into()],
                model_catalog: vec![],
                observed: stale_observed,
            };
            let mut live = Live::new(inst.clone(), report, crate::platform::probe::cache_epoch());
            live.execution = Some(Execution { home: home.clone() });
            live
        };
        let target = InferenceTarget {
            agent: Agent::Codex,
            backend: id.to_string(),
            model: "gpt-5.4".into(),
            session: "s1".into(),
            subject: "b1".into(),
            request: "r1".into(),
            protocol: NativeProtocol::CodexAppServer,
            mode: hex_core::SessionPermissionMode::ReadOnlyPlan,
            binary: inst.binary_sha256(),
            installation: inst.identity_stamp(),
            root: (1, 1),
        };

        // Past 25s CACHE_TTL, Tier 2 direct_lease & direct_ephemeral_lease still succeed!
        let live_ok = mk_live(Auth::Authenticated);
        assert!(!live_ok.current(), "probe must be past 25s CACHE_TTL");
        assert!(live_ok.direct_live());
        let lease = live_ok.direct_lease(&target, 1)?;
        assert!(lease.current());
        assert!(
            live_ok
                .direct_ephemeral_lease(&target, Duration::from_secs(30))
                .is_ok()
        );

        // SignedOut & Expired map honestly to AuthExpired (not PolicyHardRefusal/Denied).
        for auth in [Auth::SignedOut, Auth::Expired] {
            let live_auth = mk_live(auth);
            assert!(matches!(
                live_auth.direct_lease(&target, 2),
                Err(Error::Rpc(ErrorCode::AuthExpired))
            ));
        }

        // Unknown maps honestly to BackendUnavailable.
        let live_unk = mk_live(Auth::Unknown);
        assert!(matches!(
            live_unk.direct_lease(&target, 3),
            Err(Error::Rpc(ErrorCode::BackendUnavailable))
        ));

        // Retired or revoked immediately fails closed.
        let live_ret = mk_live(Auth::Authenticated);
        live_ret.retire();
        assert!(matches!(
            live_ret.direct_lease(&target, 4),
            Err(Error::Denied)
        ));

        let live_rev = mk_live(Auth::Authenticated);
        live_rev.revoke_direct();
        assert!(matches!(
            live_rev.direct_lease(&target, 5),
            Err(Error::Denied)
        ));

        // Binary tamper on disk fails closed immediately!
        std::fs::write(&codex_bin, "#!/bin/sh\necho tampered\n")?;
        assert!(live_ok.direct_lease(&target, 6).is_err());
        Ok(())
    }
}
