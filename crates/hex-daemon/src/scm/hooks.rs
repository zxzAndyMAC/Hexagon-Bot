use super::*;
use hex_core::{SecretRedactor, autonomy_hooks::*, sha256};
use std::{io::Read, os::unix::fs::OpenOptionsExt, time::Instant};
#[derive(Clone, Debug)]
pub enum Action {
    Push(String),
    Setup(PathBuf),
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
/// Setup bytes are the verified bytes, not a filename to reopen.
pub struct Invocation {
    /// Hook-only switches. Human approval may release these and only these.
    context: String,
    pub config: Vec<String>,
    pub mandatory_config: &'static [&'static str],
    pub setup: Option<Vec<u8>>,
    pub remote: Option<String>,
}
fn snapshot(path: &Path, kind: HookKind, label: String) -> Result<Option<(HookSnapshot, Vec<u8>)>> {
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
    Ok(Some((
        HookSnapshot {
            kind,
            relative_label: format!("{label}:{}", crate::memory::path_digest(path)?.to_hex()),
            identity,
            preview_summary,
        },
        bytes,
    )))
}
fn scan(c: &Checkout, action: &Action) -> Result<(HookInventory, Invocation)> {
    let mut hooks = vec![];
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
    };
    let root = &c.path;
    let common = PathBuf::from(git(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?);
    let config = command(root)
        .args(["config", "--includes", "--null", "--list"])
        .output()?;
    if !config.status.success() || !config.stderr.is_empty() {
        return Err(Error::Denied);
    }
    let data = String::from_utf8(config.stdout).map_err(|_| Error::Denied)?;
    let mut dirs = vec![common.join("hooks")];
    let mut custom = vec![];

    for row in data.split_terminator('\0') {
        let (key, value) = row.split_once('\n').unwrap_or((row, ""));
        // Git folds section and variable names. Subsections may contain
        // dots and retain case. In url.<base>.insteadOf the replacement
        // target is in the key, not the value.
        let lower = key.to_ascii_lowercase();
        let (section, rest) = lower.split_once('.').ok_or(Error::Denied)?;
        let (sub, field) = rest.rsplit_once('.').unwrap_or(("", rest));
        let external = |text: &str| {
            text.trim_start()
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("ext::"))
        };
        if matches!(
            lower.as_str(),
            "core.sshcommand" | "core.askpass" | "core.fsmonitor" | "core.pager" | "diff.external"
        ) || matches!(section, "credential" | "filter" | "alias")
            || (section == "protocol" && (sub == "ext" || sub.starts_with("ext.")))
            || (section == "remote"
                && (matches!(field, "receivepack" | "uploadpack")
                    || matches!(field, "url" | "pushurl") && external(value)))
            || (section == "submodule" && field == "update")
            || (section == "url"
                && matches!(field, "insteadof" | "pushinsteadof")
                && (external(sub) || external(value)))
        {
            return Err(Error::Denied);
        }
        if key == "core.hookspath" {
            if value.is_empty() || value.starts_with(['~', '%']) {
                return Err(Error::Denied);
            }
            if value != "/dev/null" {
                dirs.push(root.join(value))
            }
        } else if let Some(suffix) = key.strip_prefix("hook.") {
            let (name, field) = suffix.rsplit_once('.').ok_or(Error::Denied)?;
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            {
                return Err(Error::Denied);
            }

            match field {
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
                    custom.push((key, root.join(value)));
                }
                "event" | "enabled" => (),
                _ => return Err(Error::Denied),
            }
            cmd.config.push(format!("hook.{name}.enabled=false"));
        }
    }
    // The same remote alias can point somewhere else by the time the
    // human responds. Bind the entire effective configuration (including
    // URL rewrites) without ever copying raw remote values into previews.
    let tag = sha256(
        &serde_json::to_vec(&(
            c.spec.worktree_id().to_string(),
            &c.generation,
            format!("{action:?}"),
            git(root, &["rev-parse", "HEAD"])?,
            git(root, &["symbolic-ref", "HEAD"])?,
            sha256(data.as_bytes()).to_hex(),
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
            if let Some((entry, _)) =
                snapshot(&dir.join(file), kind, format!("{index}/{file}/{tag}"))?
            {
                hooks.push(entry)
            }
        }
    }
    if !cmd.config.is_empty() && custom.is_empty() {
        return Err(Error::Denied);
    }
    for (key, path) in custom {
        hooks.push(
            snapshot(&path, HookKind::CustomConfigHook, format!("{key}/{tag}"))?
                .ok_or(Error::Denied)?
                .0,
        );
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
        Action::Setup(script) => {
            if script.is_absolute()
                || script
                    .components()
                    .any(|p| !matches!(p, std::path::Component::Normal(_)))
            {
                return Err(Error::Denied);
            }
            let (entry, bytes) = snapshot(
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
    // from hook toggles and pass it to Git AND to verified setup bytes.
    pub(crate) fn invoke(&self, cmd: Invocation) -> Result<()> {
        use std::io::{Seek, Write};
        let mut process = if let Some(remote) = cmd.remote {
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
            return Ok(());
        };
        process
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env(
                "GIT_CONFIG_COUNT",
                (cmd.mandatory_config.len() + cmd.config.len()).to_string(),
            )
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (i, pair) in cmd
            .config
            .iter()
            .map(String::as_str)
            .chain(cmd.mandatory_config.iter().copied())
            .enumerate()
        {
            let (k, v) = pair.split_once('=').ok_or(Error::Invalid)?;
            process
                .env(format!("GIT_CONFIG_KEY_{i}"), k)
                .env(format!("GIT_CONFIG_VALUE_{i}"), v);
        }
        crate::platform::RunRef::launch(&mut process, true)
            .map_err(|_| Error::OutcomeUnknown)?
            .finish_hook(Duration::from_secs(30))
    }
}
