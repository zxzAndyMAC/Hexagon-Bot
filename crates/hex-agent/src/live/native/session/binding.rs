//! Process-bound root identity, write policy and provider home checks.
use super::*;
use serde_json::json;

impl NativeProtocol {
    pub fn directory_flag(self) -> &'static str {
        if self == Self::GeminiAcp {
            "--include-directories"
        } else {
            "--add-dir"
        }
    }
}

impl NativeBinding {
    pub fn account_env(&self, cmd: &mut Command) -> Result<()> {
        if let Some(path) = &self.account_home_override {
            let m = path.symlink_metadata().map_err(|_| Denied)?;
            if !m.is_dir()
                || m.mode() & 0o7777 != 0o700
                || m.uid()
                    != self
                        .private_home
                        .symlink_metadata()
                        .map_err(|_| Denied)?
                        .uid()
                || path.canonicalize().map_err(|_| Denied)? != *path
                || path.starts_with(&self.root)
                || self.root.starts_with(path)
                || self
                    .linked_roots
                    .iter()
                    .any(|r| path.starts_with(&r.root) || r.root.starts_with(path))
            {
                return Err(Denied);
            }
            match self.protocol {
                NativeProtocol::CodexAppServer | NativeProtocol::LegacyCodex => {
                    cmd.env("CODEX_HOME", path);
                }
                NativeProtocol::ClaudeStream => {
                    cmd.env("CLAUDE_CONFIG_DIR", path);
                }
                NativeProtocol::GeminiAcp => {
                    cmd.env("GEMINI_CLI_HOME", path);
                }
                _ => return Err(Denied),
            }
        }
        Ok(())
    }

    pub(in crate::live::native) fn add_dirs(&self, cmd: &mut Command) {
        for r in &self.linked_roots {
            cmd.arg(self.protocol.directory_flag()).arg(&r.root);
        }
    }

    // Shell commands and ambiguous mutations cannot prove a read-only root is untouched.
    pub(in crate::live::native) fn may_mutate(&self, risk: Risk, path: Option<&str>) -> bool {
        if risk == Risk::ReadOnlyProbe || !self.linked_roots.iter().any(|r| r.read_only) {
            return true;
        }
        if risk != Risk::WorkspaceWrite {
            return false;
        }
        let Some(path) = path.map(|p| self.root.join(p)) else {
            return false;
        };
        if path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
            || path
                .symlink_metadata()
                .is_ok_and(|m| m.is_symlink() || m.nlink() > 1)
        {
            return false;
        }
        let Some(parent) = path.parent().and_then(|p| p.canonicalize().ok()) else {
            return false;
        };
        parent.starts_with(&self.root)
            || self
                .linked_roots
                .iter()
                .any(|r| !r.read_only && parent.starts_with(&r.root))
    }

    pub fn mode(&self) -> Mode {
        let mode = self
            .requested
            .resolve_effective(
                self.organization.to_autonomy_level(),
                Some(self.ancestor.to_autonomy_level()),
            )
            .min(self.capability);
        if self.protocol == NativeProtocol::LegacyCodex {
            Mode::ReadOnlyPlan
        } else {
            mode
        }
    }

    pub(super) fn current(&self, host: &impl NativeHost, cancel: &TurnCancel) -> Result<()> {
        if cancel.is_cancelled()
            || Instant::now() >= self.expires
            || self.generation == 0
            || host.binding()? != *self
            || self.root.canonicalize().map_err(|_| Stale)? != self.root
        {
            return Err(Stale);
        }
        if self.linked_roots.len() > 8 || (!self.workspace_bound && !self.linked_roots.is_empty()) {
            return Err(Denied);
        }
        for (index, r) in self.linked_roots.iter().enumerate() {
            let m = File::options()
                .read(true)
                .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW)
                .open(&r.root)
                .and_then(|f| f.metadata())
                .map_err(|_| Stale)?;
            if r.root.canonicalize().map_err(|_| Stale)? != r.root
                || (m.dev(), m.ino()) != r.identity
                || [&self.root, &self.private_home]
                    .into_iter()
                    .chain(self.linked_roots[..index].iter().map(|p| &p.root))
                    .any(|p| r.root.starts_with(p) || p.starts_with(&r.root))
            {
                return Err(Stale);
            }
        }
        let meta = self.root.symlink_metadata().map_err(|_| Stale)?;
        if !meta.is_dir() || (meta.dev(), meta.ino()) != self.identity {
            return Err(Stale);
        }
        Ok(())
    }
    pub(in crate::live::native) fn codex_sandbox(&self) -> Value {
        if self.mode() == Mode::ReadOnlyPlan {
            json!({"type":"readOnly","networkAccess":false})
        } else {
            let roots: Vec<_> = std::iter::once(&self.root)
                .chain(
                    self.linked_roots
                        .iter()
                        .filter(|r| !r.read_only)
                        .map(|r| &r.root),
                )
                .collect();
            json!({
                "type":"workspaceWrite","writableRoots":roots,
                "networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true
            })
        }
    }
}
