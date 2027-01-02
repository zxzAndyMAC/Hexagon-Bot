use super::*;
use hex_core::{
    PrivacyShield, SecretRedactor, autonomy_hooks::*, sha256, shell_env_policy::ShellEnvPolicy,
};
use nix::{
    errno::Errno,
    poll::{PollFd, PollFlags, PollTimeout, poll},
    sys::signal::{Signal, killpg},
    unistd::{Pid, getpgid},
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, VecDeque},
    io::Read,
    os::{
        fd::AsFd,
        unix::{
            fs::{OpenOptionsExt, PermissionsExt},
            process::CommandExt,
        },
    },
    time::Instant,
};

/// Default worktree setup / push hook wall-clock timeout (`120s`, `P0-9`).
pub const DEFAULT_HOOK_TIMEOUT_SECS: u64 = 120;
/// Minimum configurable hook timeout in `hexagon.json` (`30s`).
pub const MIN_HOOK_TIMEOUT_SECS: u64 = 30;
/// Maximum configurable hook timeout in `hexagon.json` (`300s`).
pub const MAX_HOOK_TIMEOUT_SECS: u64 = 300;
/// Hard UTF-8 byte ceiling on combined redacted `stdout + stderr` tail returned per hook (`8 KiB`).
pub const MAX_HOOK_OUTPUT_TAIL_BYTES: usize = 8 * 1024;
const MAX_HEXAGON_CONFIG_BYTES: usize = 16 * 1024;

/// Minimal repository-root `hexagon.json` setup hook configuration (`P0-9`).
///
/// Security boundary: configuring a script path here NEVER bypasses SHA-256 human approval
/// or `(dev, ino, sha256)` pre-execution verification (`INV-ADE-11`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupHookConfig {
    pub setup_script_rel_path: Option<PathBuf>,
    pub timeout_secs: u64,
    pub keep_ignored_dirs: Vec<String>,
}

impl Default for SetupHookConfig {
    fn default() -> Self {
        Self {
            setup_script_rel_path: None,
            timeout_secs: DEFAULT_HOOK_TIMEOUT_SECS,
            keep_ignored_dirs: Vec::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSetupHookConfig {
    setup_script_rel_path: Option<String>,
    timeout_secs: Option<u64>,
    keep_ignored_dirs: Option<Vec<String>>,
}

/// Redacted, bounded output captured from an executed hook (`P0-9`, `INV-ADE-08`).
///
/// Returned for success, non-zero failure, and timeout outcomes with combined
/// `stdout_tail.len() + stderr_tail.len() <= MAX_HOOK_OUTPUT_TAIL_BYTES` (`8 KiB`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookExecOutput {
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub truncated: bool,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub group_reaped: bool,
}

impl HookExecOutput {
    #[must_use]
    pub fn succeeded(&self) -> bool {
        !self.timed_out && self.group_reaped && self.exit_code == Some(0)
    }

    /// Formats a bounded (`<= 8 KiB`), redacted diagnostic summary for host surfaces.
    #[must_use]
    pub fn diagnostic_detail(&self) -> String {
        let status = if self.timed_out {
            "timed_out".to_owned()
        } else if !self.group_reaped {
            "group_unconfirmed".to_owned()
        } else if let Some(code) = self.exit_code {
            format!("exit_code={code}")
        } else {
            "terminated".to_owned()
        };
        let header = format!("hook {status}");
        let mut body = String::new();
        if !self.stderr_tail.is_empty() {
            body.push_str("\nstderr:\n");
            body.push_str(&self.stderr_tail);
        }
        if !self.stdout_tail.is_empty() {
            body.push_str("\nstdout:\n");
            body.push_str(&self.stdout_tail);
        }
        let body_cap = MAX_HOOK_OUTPUT_TAIL_BYTES.saturating_sub(header.len());
        let (bounded_body, _) = tail_utf8_bytes(&body, body_cap);
        let detail = format!("{header}{bounded_body}");
        let redactor = SecretRedactor::new();
        if redactor.inspect(&detail).is_ok() {
            detail
        } else {
            format!("hook {status} [REDACTED]")
        }
    }
}

/// Loads and validates optional repository-root `hexagon.json` (`O_NOFOLLOW`, `<= 16 KiB`).
pub fn load_repo_setup_config(repo_root: &Path) -> Result<SetupHookConfig> {
    load_repo_setup_config_with_digest(repo_root).map(|(cfg, _)| cfg)
}

fn load_repo_setup_config_with_digest(
    repo_root: &Path,
) -> Result<(SetupHookConfig, Option<String>)> {
    let config_path = repo_root.join("hexagon.json");
    let meta = match config_path.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((SetupHookConfig::default(), None));
        }
        Err(e) => return Err(e.into()),
    };
    if !meta.is_file() || config_path.canonicalize()? != config_path {
        return Err(Error::Denied);
    }
    let file = fs::File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(&config_path)?;
    let opened = file.metadata()?;
    if (meta.dev(), meta.ino()) != (opened.dev(), opened.ino()) || !opened.is_file() {
        return Err(Error::Denied);
    }
    let mut bytes = Vec::new();
    file.take((MAX_HEXAGON_CONFIG_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_HEXAGON_CONFIG_BYTES {
        return Err(Error::Invalid);
    }
    let raw: RawSetupHookConfig = serde_json::from_slice(&bytes).map_err(|_| Error::Invalid)?;
    let timeout_secs = match raw.timeout_secs {
        Some(secs) if (MIN_HOOK_TIMEOUT_SECS..=MAX_HOOK_TIMEOUT_SECS).contains(&secs) => secs,
        Some(_) => return Err(Error::Invalid),
        None => DEFAULT_HOOK_TIMEOUT_SECS,
    };
    let shield = PrivacyShield::absent();
    let setup_script_rel_path = match raw.setup_script_rel_path {
        Some(rel) => {
            let trimmed = rel.trim();
            let pb = PathBuf::from(trimmed);
            if trimmed.is_empty()
                || pb.is_absolute()
                || pb
                    .components()
                    .any(|p| !matches!(p, std::path::Component::Normal(_)))
                || !shield.evaluate(trimmed, false).is_allowed()
            {
                return Err(Error::Denied);
            }
            Some(pb)
        }
        None => None,
    };
    let mut keep_ignored_dirs = Vec::new();
    if let Some(dirs) = raw.keep_ignored_dirs {
        if dirs.len() > 32 {
            return Err(Error::Invalid);
        }
        for entry in dirs {
            let trimmed = entry.trim().trim_end_matches('/');
            let pb = Path::new(trimmed);
            if trimmed.is_empty()
                || pb.is_absolute()
                || pb
                    .components()
                    .any(|p| !matches!(p, std::path::Component::Normal(_)))
                || !shield.evaluate(trimmed, true).is_allowed()
            {
                return Err(Error::Denied);
            }
            keep_ignored_dirs.push(trimmed.to_owned());
        }
    }
    Ok((
        SetupHookConfig {
            setup_script_rel_path,
            timeout_secs,
            keep_ignored_dirs,
        },
        Some(sha256(&bytes).to_hex()),
    ))
}

/// Builds a sanitized toolchain environment for hook execution via A2 [`ShellEnvPolicy`] (`INV-ADE-07`).
pub fn build_hook_env(
    host_env: &[(&str, &str)],
    extra_trusted_dirs: &[&str],
) -> Result<BTreeMap<String, String>> {
    let mut trusted_owned: Vec<String> = Vec::new();
    for &dir in extra_trusted_dirs {
        if !dir.is_empty() && !trusted_owned.iter().any(|d| d == dir) {
            trusted_owned.push(dir.to_owned());
        }
    }
    for std_dir in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
        if !trusted_owned.iter().any(|d| d == std_dir) {
            trusted_owned.push(std_dir.to_owned());
        }
    }
    if let Some((_, home)) = host_env.iter().find(|(k, _)| *k == "HOME")
        && home.starts_with('/')
    {
        for suffix in [".cargo/bin", "go/bin", ".volta/bin", ".local/bin"] {
            let candidate = format!("{}/{suffix}", home.trim_end_matches('/'));
            if !trusted_owned.iter().any(|d| d == &candidate) {
                trusted_owned.push(candidate);
            }
        }
        let nvm_root = Path::new(home).join(".nvm/versions/node");
        if let Ok(entries) = fs::read_dir(&nvm_root) {
            for entry in entries.flatten().take(16) {
                let bin = entry.path().join("bin");
                if let Some(s) = bin.to_str()
                    && bin.is_dir()
                    && !trusted_owned.iter().any(|d| d == s)
                {
                    trusted_owned.push(s.to_owned());
                }
            }
        }
    }
    let trusted_refs: Vec<&str> = trusted_owned.iter().map(String::as_str).collect();
    let approved_keys = [
        "CARGO_HOME",
        "RUSTUP_HOME",
        "GOPATH",
        "GOMODCACHE",
        "NVM_DIR",
        "VOLTA_HOME",
        "PYENV_ROOT",
        "VIRTUAL_ENV",
        "LANG",
        "LC_ALL",
    ];
    let approved_values: Vec<(&str, &str)> = host_env
        .iter()
        .copied()
        .filter(|(k, _)| approved_keys.contains(k))
        .collect();
    let redactor = SecretRedactor::new();
    let policy = ShellEnvPolicy {
        trusted_path_dirs: &trusted_refs,
        approved_values: &approved_values,
        approved_docker_host: None,
        redactor: &redactor,
    };
    policy.rebuild(host_env).map_err(|_| Error::Denied)
}

#[derive(Clone, Debug)]
pub enum Action {
    Push(String),
    Setup(PathBuf),
    /// Uses `setup_script_rel_path` from repo-root `hexagon.json`, still subject to SHA-256 approval.
    SetupFromConfig,
    /// A UI checkout label names a review, never an executable path.
    ReviewSetup,
}
pub struct HookPlan {
    action: Action,
    subject: Uuid,
    generation: u64,
    tree: WorktreeId,
    enabled: bool,
    inventory: HookInventory,
    context: String,
    proof: Option<(Instant, PushHookApproval)>,
}
impl HookPlan {
    pub fn pending(&self) -> Option<&HookInventory> {
        (self.proof.is_none()
            && matches!(
                PushHookGate::evaluate_inventory(&self.inventory, self.enabled),
                HookGateDecision::PendingHumanApproval { .. }
            ))
        .then_some(&self.inventory)
    }
    pub(crate) fn accept(
        &mut self,
        subject: Uuid,
        generation: u64,
        proof: PushHookApproval,
    ) -> Result<()> {
        if subject != self.subject || generation != self.generation {
            return Err(Error::Denied);
        }
        self.proof = Some((Instant::now(), proof));
        Ok(())
    }
}
/// Trusted adapter receives separate '-c' values, never a shell command.
/// Setup and push hook bytes are the verified bytes, never reopened by repository path.
pub struct Invocation {
    /// Hook-only switches. Human approval may release these and only these.
    context: String,
    pub config: Vec<String>,
    pub mandatory_config: &'static [&'static str],
    pub setup: Option<Vec<u8>>,
    pub remote: Option<String>,
    pub timeout: Duration,
    verified_git_hooks: Vec<(String, Vec<u8>, bool)>,
    verified_custom_hooks: Vec<(String, Vec<u8>, bool)>,
}
fn snapshot(
    path: &Path,
    kind: HookKind,
    label: String,
) -> Result<Option<(HookSnapshot, Vec<u8>, bool)>> {
    let m = match path.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !m.is_file() || path.canonicalize()? != path {
        return Err(Error::Denied);
    }
    let file = fs::File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if (m.dev(), m.ino()) != (meta.dev(), meta.ino()) || !meta.is_file() {
        return Err(Error::Denied);
    }
    let mut bytes = vec![];
    file.take(1048577).read_to_end(&mut bytes)?;
    if bytes.len() > 1048576 {
        return Err(Error::Invalid);
    }
    let identity = FileIdentity {
        device_id: m.dev(),
        inode: m.ino(),
        sha256: sha256(&bytes),
    };
    let preview_summary = SecretRedactor::new()
        .redact_for_diagnostic(&String::from_utf8_lossy(&bytes))
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect();
    let executable = (meta.mode() & 0o111) != 0;
    Ok(Some((
        HookSnapshot {
            kind,
            relative_label: format!("{label}:{}", crate::memory::path_digest(path)?.to_hex()),
            identity,
            preview_summary,
        },
        bytes,
        executable,
    )))
}
pub(crate) struct AuditedGitConfig {
    pub(crate) common_dir: PathBuf,
    pub(crate) raw: String,
    pub(crate) hook_dirs: Vec<PathBuf>,
    pub(crate) custom_hooks: Vec<(String, PathBuf)>,
    pub(crate) custom_hook_disables: Vec<String>,
}

fn has_bad_transport(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("ext::"))
        || trimmed
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("fd::"))
}

fn has_url_userinfo(text: &str) -> bool {
    let Some((_, rest)) = text.trim().split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    authority.contains('@')
}

pub(crate) fn resolve_local_git_dirs(
    target: &Path,
    is_bare_git_dir: bool,
) -> Result<(PathBuf, PathBuf)> {
    let git_dir = if is_bare_git_dir {
        let meta = target.symlink_metadata().map_err(|_| Error::Denied)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(Error::Denied);
        }
        target.to_path_buf()
    } else {
        let dot_git = target.join(".git");
        let meta = dot_git.symlink_metadata().map_err(|_| Error::Denied)?;
        if meta.file_type().is_symlink() {
            return Err(Error::Denied);
        }
        if meta.is_dir() {
            dot_git
        } else if meta.is_file() {
            let text = fs::read_to_string(&dot_git).map_err(|_| Error::Denied)?;
            let raw = text
                .lines()
                .next()
                .and_then(|l| l.strip_prefix("gitdir:"))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or(Error::Denied)?;
            let p = Path::new(raw);
            let joined = if p.is_absolute() {
                p.to_path_buf()
            } else {
                target.join(p)
            };
            let canonical = joined.canonicalize().map_err(|_| Error::Denied)?;
            if !canonical.is_dir() {
                return Err(Error::Denied);
            }
            canonical
        } else {
            return Err(Error::Denied);
        }
    };
    let commondir_file = git_dir.join("commondir");
    let common_dir = match commondir_file.symlink_metadata() {
        Ok(m) if !m.file_type().is_symlink() && m.is_file() => {
            let rel = fs::read_to_string(&commondir_file).map_err(|_| Error::Denied)?;
            let raw = rel.trim();
            if raw.is_empty() {
                return Err(Error::Denied);
            }
            let p = Path::new(raw);
            let joined = if p.is_absolute() {
                p.to_path_buf()
            } else {
                git_dir.join(p)
            };
            let canonical = joined.canonicalize().map_err(|_| Error::Denied)?;
            if !canonical.is_dir() {
                return Err(Error::Denied);
            }
            canonical
        }
        Ok(_) => return Err(Error::Denied),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => git_dir.clone(),
        Err(_) => return Err(Error::Denied),
    };
    Ok((git_dir, common_dir))
}

const MAX_GIT_CONFIG_BYTES: u64 = 1_048_576;

fn verify_config_file_meta(path: &Path, required: bool) -> Result<bool> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !required => return Ok(false),
        Err(_) => return Err(Error::Denied),
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_GIT_CONFIG_BYTES {
        return Err(Error::Denied);
    }
    let file = fs::File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Error::Denied)?;
    let opened = file.metadata().map_err(|_| Error::Denied)?;
    if !opened.is_file()
        || (meta.dev(), meta.ino()) != (opened.dev(), opened.ino())
        || opened.len() > MAX_GIT_CONFIG_BYTES
    {
        return Err(Error::Denied);
    }
    Ok(true)
}

fn read_git_config_list(
    target: &Path,
    is_bare_git_dir: bool,
    file: Option<&Path>,
    no_includes: bool,
) -> Result<String> {
    let mut env = BTreeMap::new();
    env.insert("PATH".to_owned(), "/usr/bin:/bin".to_owned());
    env.insert("LC_ALL".to_owned(), "C".to_owned());
    let mut owned_args: Vec<String> = Vec::new();
    if is_bare_git_dir && file.is_none() {
        owned_args.push("--git-dir".to_owned());
        owned_args.push(target.to_str().ok_or(Error::Denied)?.to_owned());
    }
    owned_args.push("config".to_owned());
    if let Some(cfg_file) = file {
        owned_args.push("--file".to_owned());
        owned_args.push(cfg_file.to_str().ok_or(Error::Denied)?.to_owned());
    }
    owned_args.push(if no_includes {
        "--no-includes".to_owned()
    } else {
        "--includes".to_owned()
    });
    owned_args.push("--list".to_owned());
    owned_args.push("--null".to_owned());
    let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
    let out = super::run_git_exec(&super::GitExecSpec {
        repo: target,
        cfg: &[],
        env: &env,
        home: None,
        args: &arg_refs,
        stdin_payload: None,
        timeout: Duration::from_secs(10),
        fallback_identity: false,
    })?;
    if !out.success || out.stdout_truncated || !out.stderr.is_empty() {
        return Err(Error::Denied);
    }
    String::from_utf8(out.stdout).map_err(|_| Error::Denied)
}

fn validate_config_rows(
    root: &Path,
    data: &str,
    allow_pinned_hooks: bool,
    forbid_includes: bool,
    hook_dirs: &mut Vec<PathBuf>,
    custom_hooks: &mut Vec<(String, PathBuf)>,
    custom_hook_disables: &mut Vec<String>,
) -> Result<()> {
    for row in data.split_terminator('\0') {
        let (key, value) = row.split_once('\n').unwrap_or((row, ""));
        // Git folds section and variable names. Subsections may contain
        // dots and retain case. In url.<base>.insteadOf the replacement
        // target is in the key, not the value.
        let lower = key.to_ascii_lowercase();
        let (section, rest) = lower.split_once('.').ok_or(Error::Denied)?;
        let (sub, field) = rest.rsplit_once('.').unwrap_or(("", rest));
        // A bare signing key is implicit true. Only an explicit empty value is false.
        if matches!(lower.as_str(), "commit.gpgsign" | "tag.gpgsign")
            && (!row.contains('\n')
                || !matches!(
                    value.to_ascii_lowercase().as_str(),
                    "false" | "0" | "no" | "off" | ""
                ))
        {
            return Err(Error::Denied);
        }
        let forbidden = matches!(
            lower.as_str(),
            "core.sshcommand"
                | "core.askpass"
                | "core.gitproxy"
                | "core.fsmonitor"
                | "core.pager"
                | "core.editor"
                | "core.attributesfile"
                | "diff.external"
        ) || matches!(
            section,
            "credential" | "filter" | "alias" | "uploadpack" | "gpg"
        ) || (forbid_includes && matches!(section, "include" | "includeif"))
            || (section == "diff" && matches!(field, "external" | "textconv" | "command"))
            || (section == "merge" && matches!(field, "driver" | "tool"))
            || (section == "protocol"
                && (sub.is_empty()
                    || matches!(sub, "ext" | "fd")
                    || sub.starts_with("ext.")
                    || sub.starts_with("fd.")))
            || (section == "remote"
                && (matches!(field, "receivepack" | "uploadpack" | "proxy")
                    || (matches!(field, "url" | "pushurl")
                        && (has_bad_transport(value) || has_url_userinfo(value)))))
            || (section == "submodule" && field == "update")
            || (section == "url"
                && matches!(field, "insteadof" | "pushinsteadof")
                && (has_bad_transport(sub)
                    || has_bad_transport(value)
                    || has_url_userinfo(sub)
                    || has_url_userinfo(value)));
        if forbidden {
            return Err(Error::Denied);
        }
        if lower == "core.hookspath" {
            if value.is_empty() || value.starts_with(['~', '%']) {
                return Err(Error::Denied);
            }
            if value != "/dev/null" {
                hook_dirs.push(root.join(value));
            }
        } else if section == "hook" {
            if !allow_pinned_hooks {
                return Err(Error::Denied);
            }
            let suffix = key.strip_prefix("hook.").ok_or(Error::Denied)?;
            let (name, hfield) = suffix.rsplit_once('.').ok_or(Error::Denied)?;
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            {
                return Err(Error::Denied);
            }
            match hfield {
                "command" => {
                    // Shell fragments cannot be pinned as a file. Never delegate their
                    // interpretation to an executor, even after an inventory approval.
                    if value.is_empty()
                        || !value
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"/_.-".contains(&b))
                        || !value.contains('/')
                    {
                        return Err(Error::Denied);
                    }
                    custom_hooks.push((key.to_owned(), root.join(value)));
                }
                "event" | "enabled" => (),
                _ => return Err(Error::Denied),
            }
            custom_hook_disables.push(format!("hook.{name}.enabled=false"));
        }
    }
    Ok(())
}

/// Single-source `.git/config` + `config.worktree` policy validator.
pub(crate) fn audit_git_config_at(
    target: &Path,
    is_bare_git_dir: bool,
    allow_pinned_hooks: bool,
) -> Result<AuditedGitConfig> {
    let (git_dir, common_dir) = resolve_local_git_dirs(target, is_bare_git_dir)?;
    let common_cfg = common_dir.join("config");
    verify_config_file_meta(&common_cfg, true)?;
    let wt_cfg = git_dir.join("config.worktree");
    let has_wt_cfg = verify_config_file_meta(&wt_cfg, false)?;

    let mut hook_dirs = Vec::new();
    let mut custom_hooks = Vec::new();
    let mut custom_hook_disables = Vec::new();
    let forbid_includes = !allow_pinned_hooks;
    let raw = if forbid_includes {
        read_git_config_list(target, is_bare_git_dir, Some(&common_cfg), true)?
    } else {
        read_git_config_list(target, is_bare_git_dir, None, false)?
    };
    validate_config_rows(
        target,
        &raw,
        allow_pinned_hooks,
        forbid_includes,
        &mut hook_dirs,
        &mut custom_hooks,
        &mut custom_hook_disables,
    )?;
    if has_wt_cfg {
        let wt_raw = read_git_config_list(target, is_bare_git_dir, Some(&wt_cfg), forbid_includes)?;
        validate_config_rows(
            target,
            &wt_raw,
            allow_pinned_hooks,
            forbid_includes,
            &mut hook_dirs,
            &mut custom_hooks,
            &mut custom_hook_disables,
        )?;
    }
    if !raw
        .split_terminator('\0')
        .any(|row| row == "core.hookspath\n/dev/null")
    {
        hook_dirs.push(common_dir.join("hooks"));
    }
    Ok(AuditedGitConfig {
        common_dir,
        raw,
        hook_dirs,
        custom_hooks,
        custom_hook_disables,
    })
}

pub(crate) fn audit_wt_git_config(repo: &Path) -> Result<AuditedGitConfig> {
    audit_git_config_at(repo, false, false)
}

pub(crate) fn audit_git_dir_config(common_dir: &Path) -> Result<()> {
    audit_git_config_at(common_dir, true, false).map(|_| ())
}

fn scan(c: &Checkout, action: &Action) -> Result<(HookInventory, Invocation)> {
    let mut hooks = vec![];
    let root = &c.path;
    let (repo_cfg, cfg_digest) = load_repo_setup_config_with_digest(root)?;
    let mut cmd = Invocation {
        context: String::new(),
        mandatory_config: &[
            "core.fsmonitor=false",
            "gc.auto=0",
            "maintenance.auto=false",
            "protocol.ext.allow=never",
            "credential.helper=",
        ],
        config: vec![],
        setup: None,
        remote: None,
        timeout: Duration::from_secs(repo_cfg.timeout_secs),
        verified_git_hooks: vec![],
        verified_custom_hooks: vec![],
    };
    let audited = audit_git_config_at(root, false, true)?;
    let data = audited.raw;
    let mut dirs = audited.hook_dirs;
    let custom = audited.custom_hooks;
    cmd.config.extend(audited.custom_hook_disables);
    // The same remote alias can point somewhere else by the time the
    // human responds. Bind the entire effective configuration (including
    // URL rewrites) without ever copying raw remote values into previews.
    let tag = sha256(
        &serde_json::to_vec(&(
            c.spec.worktree_id().to_string(),
            &c.generation,
            format!("{action:?}"),
            super::head_commit(root)?.unwrap_or_default(),
            git(root, &["symbolic-ref", "HEAD"])?,
            sha256(data.as_bytes()).to_hex(),
            cfg_digest,
        ))
        .map_err(|_| Error::Invalid)?,
    )
    .to_hex();
    cmd.context = tag.clone();
    dirs.sort();
    dirs.dedup();
    for (index, dir) in dirs.iter().enumerate() {
        match dir.symlink_metadata() {
            Ok(m) if m.is_dir() && dir.canonicalize()? == *dir => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            _ => return Err(Error::Denied),
        }
        for (file, kind) in [
            ("pre-push", HookKind::PrePush),
            ("post-checkout", HookKind::PostCheckout),
            ("reference-transaction", HookKind::ReferenceTransaction),
        ] {
            if let Some((entry, bytes, executable)) =
                snapshot(&dir.join(file), kind, format!("{index}/{file}/{tag}"))?
            {
                hooks.push(entry);
                if !cmd
                    .verified_git_hooks
                    .iter()
                    .any(|(name, _, _)| name == file)
                {
                    cmd.verified_git_hooks
                        .push((file.to_owned(), bytes, executable));
                }
            }
        }
    }
    if !cmd.config.is_empty() && custom.is_empty() {
        return Err(Error::Denied);
    }
    for (key, path) in custom {
        let (entry, bytes, executable) =
            snapshot(&path, HookKind::CustomConfigHook, format!("{key}/{tag}"))?
                .ok_or(Error::Denied)?;
        hooks.push(entry);
        cmd.verified_custom_hooks
            .push((key.to_owned(), bytes, executable));
    }
    match action {
        Action::Push(remote) => {
            if remote.is_empty()
                || remote.starts_with('-')
                || !remote
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
            {
                return Err(Error::Invalid);
            }
            cmd.remote = Some(remote.clone());
        }
        Action::ReviewSetup => {
            // No implicit script discovery or execution from a branch name.
            // An empty repository inventory is still a valid SHA-256 preview.
        }
        Action::SetupFromConfig => {
            let script = repo_cfg.setup_script_rel_path.ok_or(Error::Denied)?;
            let (entry, bytes, _) = snapshot(
                &root.join(&script),
                HookKind::WorktreeSetup,
                format!("setup/{tag}"),
            )?
            .ok_or(Error::Denied)?;
            hooks.push(entry);
            cmd.setup = Some(bytes);
        }
        Action::Setup(script) => {
            if script.is_absolute()
                || script
                    .components()
                    .any(|p| !matches!(p, std::path::Component::Normal(_)))
            {
                return Err(Error::Denied);
            }
            let (entry, bytes, _) = snapshot(
                &root.join(script),
                HookKind::WorktreeSetup,
                format!("setup/{tag}"),
            )?
            .ok_or(Error::Denied)?;
            hooks.push(entry);
            cmd.setup = Some(bytes);
        }
    }
    Ok((HookInventory::new(hooks).map_err(|_| Error::Denied)?, cmd))
}
impl Worktrees<'_> {
    pub fn hooks(&self, c: &Checkout, action: Action, enabled: bool) -> Result<HookPlan> {
        self.verify(c)?;
        let generation = self.gate.local_generation(self.session)?;
        let (inventory, invocation) = scan(c, &action)?;
        Ok(HookPlan {
            action,
            subject: c.subject,
            generation,
            tree: c.spec.worktree_id(),
            enabled,
            inventory,
            context: invocation.context,
            proof: None,
        })
    }
    pub fn execute<T>(
        &self,
        c: &Checkout,
        plan: HookPlan,
        executor: impl FnOnce(Invocation) -> Result<T>,
    ) -> Result<T> {
        self.mutate(c, GitMutationKind::CheckoutBranch, None, || {
            if !self.selected(c)? || matches!(plan.action, Action::ReviewSetup) {
                return Err(Error::Denied);
            }
            let (observed, mut cmd) = scan(c, &plan.action)?;
            if c.subject != plan.subject
                || c.spec.worktree_id() != plan.tree
                || self.gate.local_generation(self.session)? != plan.generation
                || cmd.context != plan.context
                || observed != plan.inventory
            {
                return Err(Error::Denied);
            }
            match PushHookGate::evaluate_inventory(&observed, plan.enabled) {
                HookGateDecision::RunWithHooksDisabled { git_config_arg } => {
                    cmd.setup = None;
                    cmd.verified_git_hooks.clear();
                    cmd.verified_custom_hooks.clear();
                    cmd.config.push(
                        git_config_arg
                            .strip_prefix("-c ")
                            .ok_or(Error::Invalid)?
                            .to_owned(),
                    );
                }
                HookGateDecision::PendingHumanApproval { .. } => {
                    let (issued, approval) = plan.proof.ok_or(Error::Denied)?;
                    PushHookGate::verify_before_exec(
                        &approval,
                        observed.hooks(),
                        LogicalTime::new(issued.elapsed().as_millis() as u64),
                    )
                    .map_err(|_| Error::Denied)?;
                    cmd.config.clear();
                }
            }
            executor(cmd)
        })
    }
}

impl HookPlan {
    pub(crate) fn inventory(&self) -> &HookInventory {
        &self.inventory
    }
}
impl Checkout {
    // The only wire execution boundary. Keep mandatory Git policy separate
    // from hook toggles and pass it to Git AND to verified setup/push hook bytes.
    pub(crate) fn invoke(&self, cmd: Invocation) -> Result<HookExecOutput> {
        self.invoke_captured(cmd)
    }

    /// Executes an approved hook invocation with sanitized toolchain env (`ShellEnvPolicy`),
    /// isolated `HOME`, immutable staged push hook bytes, configurable timeout (`120s` default),
    /// PGID cleanup, and redacted combined `stdout + stderr` tail (`<= 8 KiB`).
    pub fn invoke_captured(&self, cmd: Invocation) -> Result<HookExecOutput> {
        self.invoke_captured_with_env(cmd, None, &[])
    }

    /// Testable entry point allowing explicit host environment and trusted toolchain directory
    /// overrides while enforcing the exact same [`ShellEnvPolicy`] and PGID guarantees.
    pub fn invoke_captured_with_env(
        &self,
        mut cmd: Invocation,
        explicit_env: Option<&[(&str, &str)]>,
        extra_trusted_dirs: &[&str],
    ) -> Result<HookExecOutput> {
        use std::io::{Seek, Write};
        let mut staged_hooks_dir: Option<tempfile::TempDir> = None;
        let mut process = if let Some(remote) = cmd.remote {
            let hooks_disabled = cmd
                .config
                .iter()
                .any(|pair| pair.eq_ignore_ascii_case("core.hooksPath=/dev/null"));
            if !hooks_disabled {
                // Stage verified push hooks into an isolated 0700 dir with 0500 read+exec files
                // so Git NEVER re-reads `.git/hooks/*` or custom hook paths after verification.
                if cmd.verified_git_hooks.is_empty() && cmd.verified_custom_hooks.is_empty() {
                    cmd.config.push("core.hooksPath=/dev/null".to_owned());
                } else {
                    let dir = tempfile::Builder::new()
                        .prefix("hex-git-hooks-")
                        .tempdir_in("/tmp")?;
                    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
                    if cmd.verified_git_hooks.is_empty() {
                        cmd.config.push("core.hooksPath=/dev/null".to_owned());
                    } else {
                        for (name, bytes, executable) in &cmd.verified_git_hooks {
                            let target = dir.path().join(name);
                            let mut f = fs::File::options()
                                .create_new(true)
                                .write(true)
                                .custom_flags(nix::libc::O_NOFOLLOW)
                                .open(&target)?;
                            f.write_all(bytes)?;
                            drop(f);
                            let mode = if *executable { 0o500 } else { 0o400 };
                            fs::set_permissions(&target, fs::Permissions::from_mode(mode))?;
                        }
                        let dir_str = dir.path().to_str().ok_or(Error::Invalid)?;
                        cmd.config.push(format!("core.hooksPath={dir_str}"));
                    }
                    for (idx, (key, bytes, executable)) in
                        cmd.verified_custom_hooks.iter().enumerate()
                    {
                        let target = dir.path().join(format!("custom_{idx}"));
                        let mut f = fs::File::options()
                            .create_new(true)
                            .write(true)
                            .custom_flags(nix::libc::O_NOFOLLOW)
                            .open(&target)?;
                        f.write_all(bytes)?;
                        drop(f);
                        let mode = if *executable { 0o500 } else { 0o400 };
                        fs::set_permissions(&target, fs::Permissions::from_mode(mode))?;
                        let path_str = target.to_str().ok_or(Error::Invalid)?;
                        cmd.config.push(format!("{key}={path_str}"));
                    }
                    staged_hooks_dir = Some(dir);
                }
            }
            let mut git = command(&self.path);
            git.args(["push", "--", &remote]);
            git
        } else if let Some(bytes) = cmd.setup {
            let mut file = tempfile::tempfile()?;
            file.write_all(&bytes)?;
            file.rewind()?;
            let mut shell = Command::new("/bin/sh");
            shell
                .env_clear()
                .current_dir(&self.path)
                .arg("-s")
                .stdin(file);
            shell
        } else {
            // Setup with hooks disabled is deliberately skipped.
            return Ok(HookExecOutput {
                stdout_tail: String::new(),
                stderr_tail: String::new(),
                truncated: false,
                exit_code: Some(0),
                timed_out: false,
                group_reaped: true,
            });
        };

        let host_pairs: Vec<(String, String)> = match explicit_env {
            Some(pairs) => pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            None => std::env::vars().collect(),
        };
        let mut env_refs: Vec<(&str, &str)> = host_pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let fallback_path = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin";
        if !env_refs.iter().any(|(k, _)| *k == "PATH") {
            env_refs.push(("PATH", fallback_path));
        }
        let sanitized_env = build_hook_env(&env_refs, extra_trusted_dirs)?;

        // Isolate HOME so hook scripts cannot read ~/.ssh, ~/.aws, or ~/.netrc (`INV-ADE-07`).
        let isolated_home = tempfile::Builder::new()
            .prefix("hex-hook-home-")
            .tempdir_in("/tmp")?;
        fs::set_permissions(isolated_home.path(), fs::Permissions::from_mode(0o700))?;

        process.env_clear();
        for (k, v) in &sanitized_env {
            process.env(k, v);
        }
        const EXTRA_RUNTIME_CONFIG: [&str; 1] = ["protocol.fd.allow=never"];
        process
            .env("HOME", isolated_home.path())
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env(
                "GIT_CONFIG_COUNT",
                (cmd.mandatory_config.len() + cmd.config.len() + EXTRA_RUNTIME_CONFIG.len())
                    .to_string(),
            )
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (i, pair) in cmd
            .config
            .iter()
            .map(String::as_str)
            .chain(cmd.mandatory_config.iter().copied())
            .chain(EXTRA_RUNTIME_CONFIG.iter().copied())
            .enumerate()
        {
            let (k, v) = pair.split_once('=').ok_or(Error::Invalid)?;
            process
                .env(format!("GIT_CONFIG_KEY_{i}"), k)
                .env(format!("GIT_CONFIG_VALUE_{i}"), v);
        }
        let out = run_hook_process(&mut process, cmd.timeout);
        drop(staged_hooks_dir);
        out
    }
}

/// Incremental bounded ring buffer that keeps only the trailing `<= cap` sanitized bytes
/// during execution so noisy hooks never cause unbounded memory growth.
struct BoundedOutputRing {
    buf: VecDeque<u8>,
    cap: usize,
    truncated: bool,
}

impl BoundedOutputRing {
    fn new(cap: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(cap.min(4096)),
            cap,
            truncated: false,
        }
    }

    fn push_chunk(&mut self, bytes: &[u8]) {
        if bytes.len() >= self.cap {
            self.buf.clear();
            let tail = &bytes[bytes.len() - self.cap..];
            self.buf.extend(tail.iter().copied());
            self.truncated = true;
            return;
        }
        let next_len = self.buf.len().saturating_add(bytes.len());
        if next_len > self.cap {
            let excess = next_len - self.cap;
            let _ = self.buf.drain(..excess);
            self.truncated = true;
        }
        self.buf.extend(bytes.iter().copied());
    }

    fn into_redacted_string(self) -> (String, bool) {
        let raw: Vec<u8> = self.buf.into_iter().collect();
        let text = String::from_utf8_lossy(&raw);
        let redactor = SecretRedactor::new();
        let line_redacted = text
            .split('\n')
            .map(|line| redactor.redact_for_diagnostic(line))
            .collect::<Vec<_>>()
            .join("\n");
        let full_redacted = if redactor.inspect(&line_redacted).is_ok() {
            line_redacted
        } else {
            redactor.redact_for_diagnostic(&line_redacted)
        };
        let cleaned: String = full_redacted
            .chars()
            .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
            .collect();
        (cleaned, self.truncated)
    }
}

fn run_hook_process(process: &mut Command, timeout: Duration) -> Result<HookExecOutput> {
    let mut child = process
        .process_group(0)
        .spawn()
        .map_err(|_| Error::OutcomeUnknown)?;
    let group = Pid::from_raw(child.id() as i32);
    if group.as_raw() <= 1 || getpgid(Some(group)) != Ok(group) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Error::OutcomeUnknown);
    }

    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let mut stdout_ring = BoundedOutputRing::new(MAX_HOOK_OUTPUT_TAIL_BYTES);
    let mut stderr_ring = BoundedOutputRing::new(MAX_HOOK_OUTPUT_TAIL_BYTES);
    let mut timed_out = false;
    let deadline = Instant::now() + timeout;
    let mut buf = zeroize::Zeroizing::new([0u8; 4096]);

    while stdout.is_some() || stderr.is_some() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            timed_out = true;
            break;
        }
        let ms = left.as_nanos().div_ceil(1_000_000).min(1_000) as u16;
        let ready = match (&stdout, &stderr) {
            (Some(out), Some(err)) => {
                let mut fds = [
                    PollFd::new(out.as_fd(), PollFlags::POLLIN),
                    PollFd::new(err.as_fd(), PollFlags::POLLIN),
                ];
                match poll(&mut fds, PollTimeout::from(ms)) {
                    Err(Errno::EINTR) | Ok(0) => continue,
                    Err(_) => break,
                    Ok(_) => (fds[0].revents(), fds[1].revents()),
                }
            }
            (Some(out), None) => {
                let mut fds = [PollFd::new(out.as_fd(), PollFlags::POLLIN)];
                match poll(&mut fds, PollTimeout::from(ms)) {
                    Err(Errno::EINTR) | Ok(0) => continue,
                    Err(_) => break,
                    Ok(_) => (fds[0].revents(), None),
                }
            }
            (None, Some(err)) => {
                let mut fds = [PollFd::new(err.as_fd(), PollFlags::POLLIN)];
                match poll(&mut fds, PollTimeout::from(ms)) {
                    Err(Errno::EINTR) | Ok(0) => continue,
                    Err(_) => break,
                    Ok(_) => (None, fds[0].revents()),
                }
            }
            (None, None) => break,
        };

        if let (Some(rev), Some(pipe)) = (ready.0, stdout.as_mut())
            && !read_pipe_chunk(pipe, &mut buf, &mut stdout_ring, rev)
        {
            stdout = None;
        }
        if let (Some(rev), Some(pipe)) = (ready.1, stderr.as_mut())
            && !read_pipe_chunk(pipe, &mut buf, &mut stderr_ring, rev)
        {
            stderr = None;
        }
    }

    drop(stdout);
    drop(stderr);
    let (leader_exit, group_reaped) = finish_and_reap_group(&mut child, group, timed_out, deadline);
    let (out_clean, out_trunc) = stdout_ring.into_redacted_string();
    let (err_clean, err_trunc) = stderr_ring.into_redacted_string();
    let (stdout_tail, stderr_tail, truncated) = bound_combined_tails(
        out_clean,
        out_trunc,
        err_clean,
        err_trunc,
        MAX_HOOK_OUTPUT_TAIL_BYTES,
    );

    Ok(HookExecOutput {
        stdout_tail,
        stderr_tail,
        truncated,
        exit_code: leader_exit.and_then(|s| s.code()),
        timed_out,
        group_reaped,
    })
}

fn read_pipe_chunk(
    pipe: &mut impl Read,
    buf: &mut [u8; 4096],
    ring: &mut BoundedOutputRing,
    revents: PollFlags,
) -> bool {
    if revents.contains(PollFlags::POLLIN) {
        match pipe.read(buf) {
            Ok(0) => false,
            Ok(n) => {
                ring.push_chunk(&buf[..n]);
                true
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => true,
            Err(_) => false,
        }
    } else {
        !revents.intersects(PollFlags::POLLHUP | PollFlags::POLLERR | PollFlags::POLLNVAL)
    }
}

fn tail_utf8_bytes(s: &str, cap: usize) -> (String, bool) {
    if s.len() <= cap {
        return (s.to_owned(), false);
    }
    let mut start = s.len().saturating_sub(cap);
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    (s[start..].to_owned(), true)
}

fn bound_combined_tails(
    stdout: String,
    out_trunc: bool,
    stderr: String,
    err_trunc: bool,
    cap: usize,
) -> (String, String, bool) {
    if stdout.len() + stderr.len() <= cap {
        return (stdout, stderr, out_trunc || err_trunc);
    }
    let err_cap = stderr
        .len()
        .min(cap / 2)
        .max(cap.saturating_sub(stdout.len()));
    let out_cap = cap.saturating_sub(err_cap);
    let (out_trimmed, t1) = tail_utf8_bytes(&stdout, out_cap);
    let (err_trimmed, t2) = tail_utf8_bytes(&stderr, err_cap);
    let redactor = SecretRedactor::new();
    let mut out_safe = if redactor.inspect(&out_trimmed).is_ok() {
        out_trimmed
    } else {
        "[REDACTED]".to_owned()
    };
    let mut err_safe = if redactor.inspect(&err_trimmed).is_ok() {
        err_trimmed
    } else {
        "[REDACTED]".to_owned()
    };
    if out_safe.len() + err_safe.len() > cap {
        let allowed_out = cap.saturating_sub(err_safe.len());
        let (trimmed, _) = tail_utf8_bytes(&out_safe, allowed_out);
        out_safe = trimmed;
        if out_safe.len() + err_safe.len() > cap {
            let (trimmed_err, _) = tail_utf8_bytes(&err_safe, cap.saturating_sub(out_safe.len()));
            err_safe = trimmed_err;
        }
    }
    (out_safe, err_safe, out_trunc || err_trunc || t1 || t2)
}

fn finish_and_reap_group(
    child: &mut std::process::Child,
    group: Pid,
    timed_out: bool,
    deadline: Instant,
) -> (Option<std::process::ExitStatus>, bool) {
    let mut exit = None;
    if !timed_out {
        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(status)) => {
                    exit = Some(status);
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Err(_) => break,
            }
        }
    }
    // Always reap the entire process group so no background descendants survive (`INV-ADE-11`).
    let _ = killpg(group, Signal::SIGTERM);
    if exit.is_none() {
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = killpg(group, Signal::SIGKILL);
    if exit.is_none() {
        let _ = child.kill();
        exit = child.wait().ok();
    }
    let until = Instant::now() + Duration::from_millis(600);
    while killpg(group, None) != Err(Errno::ESRCH) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    let confirmed = exit.is_some() && killpg(group, None) == Err(Errno::ESRCH);
    (exit, confirmed)
}
