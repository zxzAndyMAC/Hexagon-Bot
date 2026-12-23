//! Only a current, approved direct lease may use the host login environment.
#![forbid(unsafe_code)]
use super::{Agent, AgentRef, TrustTier};
use super::{
    Auth,
    probe_cache::{Handshake, InferenceLease, InferenceTarget, Live, NativeLaunchMode},
};
use crate::{Error, Result};
use hex_agent::live::{NativeBinding, NativeProtocol, TurnCancel};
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
impl InferenceLease {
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
            || binding.ade.is_some()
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
        if self.agent() == Agent::Codex && binding.protocol == NativeProtocol::CodexAppServer {
            append_codex_mcp_disables(&mut cmd, home);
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
    pub(crate) fn direct_lease(
        &self,
        target: &InferenceTarget,
        generation: u128,
    ) -> Result<InferenceLease> {
        let execution = self.execution.as_ref().ok_or(Error::Denied)?;
        if !self.direct()
            || !self.current()
            || self.report.auth != Auth::Authenticated
            || self.installation.agent() != target.agent
            || !matches!(
                target.agent,
                Agent::Agy | Agent::Codex | Agent::Claude | Agent::Gemini
            )
            || !self.installation.in_controlled_root()
            || self.installation.trust_tier() == super::TrustTier::UserLocalUnsigned
        {
            return Err(Error::Denied);
        }
        self.record(generation, Handshake::default())?;
        let mut lease = InferenceLease::new(
            target,
            Instant::now() + Duration::from_secs(900),
            TurnCancel::default(),
        );
        lease.launch_mode = NativeLaunchMode::Tier2LocalLoginDirect;
        lease.host_home = Some(DirectHome(execution.home.clone()));
        Ok(lease)
    }
}

/// Read-only scan of `<home>/.codex/config.toml` to emit `--config mcp_servers.<name>.enabled=false`
/// for every unmanaged user MCP server so direct Codex app-server sessions cannot spawn external
/// side-channel MCP processes (e.g., `node_repl`) while keeping user auth and model settings intact.
fn append_codex_mcp_disables(cmd: &mut Command, home: &Path) {
    const MAX_CONFIG_BYTES: u64 = 256 * 1024;
    let Ok(file) = File::open(home.join(".codex/config.toml")) else {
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
}
