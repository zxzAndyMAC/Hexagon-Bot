//! Machine resources belong to the authenticated launcher, not a connection
//! from its pool. Directory names never come from a command's display label.
use super::*;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};
use uuid::Uuid;

pub(in crate::transport) struct AdeMcpEntry {
    pub(in crate::transport) listener_id: u64,
    pub(in crate::transport) scope: WorkspaceScopeId,
    pub(in crate::transport) generation: String,
    pub(in crate::transport) listener: crate::mcp::ade_server::AdeMcpUdsListener,
}

pub(in crate::transport) struct Resources {
    pub(in crate::transport) browser: browser::Browser,
    pub(in crate::transport) ade_browser_gateway:
        Arc<turns::live::tools::browser_tools::AdeBrowserGateway>,
    pub(in crate::transport) ade_mcp: Mutex<HashMap<SessionId, AdeMcpEntry>>,
    next_ade_mcp_listener_id: AtomicU64,
    pub(super) principal: std::sync::OnceLock<Session>,
    pub(super) tasks: p2::Workers,
    pub(super) trees: worktrees::Trees,
    // One Git memory scope can have several explicitly picked directories.
    // Only the last selection supplies the PTY/SCM working directory.
    paths: Mutex<HashMap<WorkspaceScopeId, Picks>>,
    pub(super) terminals: terminal::Pool,
    proc_host_id: u64,
}
impl Default for Resources {
    fn default() -> Self {
        let proc_host_id = crate::pty::proc_host::ManagedProcHost::global().register_host();
        Self {
            browser: Default::default(),
            ade_browser_gateway: Arc::new(
                turns::live::tools::browser_tools::AdeBrowserGateway::new(None),
            ),
            ade_mcp: Mutex::new(HashMap::new()),
            next_ade_mcp_listener_id: AtomicU64::new(1),
            principal: Default::default(),
            tasks: Default::default(),
            trees: Default::default(),
            paths: Default::default(),
            terminals: Default::default(),
            proc_host_id,
        }
    }
}
impl Drop for Resources {
    fn drop(&mut self) {
        self.tasks.stop();
        self.browser.revoke_all_dev_sessions();
        if let Err(err) = self.shutdown_ade_mcp() {
            let _ = std::io::Write::write_fmt(
                &mut std::io::stderr(),
                format_args!("ade-mcp resources drop cleanup failed: {err}\n"),
            );
        }
        let sids =
            crate::pty::proc_host::ManagedProcHost::global().teardown_host(self.proc_host_id, true);
        for sid in sids {
            let _ = self.terminals.teardown_session(&sid);
        }
    }
}
struct Picks {
    generation: String,
    directories: Vec<PathBuf>,
}

// Git discovery also reports Invalid for unreadable or malformed metadata.
// Exclude a linked root only on positive evidence: its regular gitfile names
// an admin directory in the selected repository, and that repository's
// common directory is gone. An unknown error must not hide a skill conflict.
fn missing_linked_repository(path: &std::path::Path, scope: &WorkspaceScopeId) -> Result<bool> {
    use std::io::{ErrorKind, Read};
    use std::os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    };

    let Some(expected) = scope.as_str().strip_prefix("git-") else {
        return Ok(false);
    };
    let marker = path.join(".git");
    let meta = marker.symlink_metadata()?;
    if !meta.is_file() || meta.len() > 4096 {
        return Ok(false);
    }
    let file = std::fs::File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(marker)?;
    let actual = file.metadata()?;
    if !actual.is_file() || (meta.dev(), meta.ino()) != (actual.dev(), actual.ino()) {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes)?;
    let Some(raw) = bytes
        .strip_prefix(b"gitdir: ")
        .and_then(|s| s.strip_suffix(b"\n"))
    else {
        return Ok(false);
    };
    if bytes.len() != meta.len() as usize || raw.iter().any(u8::is_ascii_control) {
        return Ok(false);
    }
    let admin = std::path::Path::new(std::ffi::OsStr::from_bytes(raw));
    let Some(common) = admin.parent().and_then(std::path::Path::parent) else {
        return Ok(false);
    };
    if !admin.is_absolute()
        || admin.file_name().is_none()
        || admin.parent() != Some(common.join("worktrees").as_path())
        || crate::memory::path_digest(common)?.to_hex() != expected
    {
        return Ok(false);
    }
    Ok(matches!(common.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound))
}

impl Resources {
    pub(super) fn remember(
        &self,
        id: &WorkspaceScopeId,
        path: PathBuf,
        generation: String,
    ) -> Result<()> {
        let mut paths = self.paths.lock().map_err(|_| Error::Stopped)?;
        let picks = paths.entry(id.clone()).or_insert_with(|| Picks {
            generation: generation.clone(),
            directories: vec![],
        });
        if picks.generation != generation {
            picks.directories.clear();
            picks.generation = generation;
        }
        picks.directories.retain(|p| p != &path);
        picks.directories.push(path);
        Ok(())
    }
    pub(in crate::transport) fn install_ade_mcp_listener(
        &self,
        session_id: SessionId,
        scope: WorkspaceScopeId,
        generation: String,
        listener: crate::mcp::ade_server::AdeMcpUdsListener,
    ) -> Result<()> {
        self.install_ade_mcp_listener_with_hook(session_id, scope, generation, listener, || {})
    }
    fn install_ade_mcp_listener_with_hook(
        &self,
        session_id: SessionId,
        scope: WorkspaceScopeId,
        generation: String,
        mut listener: crate::mcp::ade_server::AdeMcpUdsListener,
        before_rollback: impl FnOnce(),
    ) -> Result<()> {
        let installed_id = self
            .next_ade_mcp_listener_id
            .fetch_add(1, Ordering::Relaxed);
        let replaced = {
            let Ok(mut map) = self.ade_mcp.lock() else {
                let _ = listener.shutdown();
                return Err(Error::Stopped);
            };
            map.insert(
                session_id.clone(),
                AdeMcpEntry {
                    listener_id: installed_id,
                    scope,
                    generation,
                    listener,
                },
            )
        };
        if let Some(mut old_entry) = replaced
            && let Err(orig_err) = old_entry.listener.shutdown()
        {
            before_rollback();
            let own_entry = match self.ade_mcp.lock() {
                Ok(mut guard)
                    if guard
                        .get(&session_id)
                        .is_some_and(|cur| cur.listener_id == installed_id) =>
                {
                    guard.remove(&session_id)
                }
                Ok(_) => None,
                Err(_) => {
                    let _ = std::io::Write::write_fmt(
                        &mut std::io::stderr(),
                        format_args!("ade-mcp rollback lock poisoned\n"),
                    );
                    None
                }
            };
            if let Some(mut own) = own_entry
                && let Err(rb_err) = own.listener.shutdown()
            {
                let _ = std::io::Write::write_fmt(
                    &mut std::io::stderr(),
                    format_args!("ade-mcp rollback cleanup failed: {rb_err}\n"),
                );
            }
            return Err(orig_err);
        }
        Ok(())
    }
    pub(in crate::transport) fn revoke_ade_mcp_session(&self, sid: &SessionId) -> Result<()> {
        self.browser.revoke_dev_session(sid);
        self.ade_browser_gateway.revoke_session(sid);
        let removed = {
            let mut map = self.ade_mcp.lock().map_err(|_| Error::Stopped)?;
            map.remove(sid)
        };
        if let Some(mut entry) = removed {
            entry.listener.shutdown()?;
        }
        Ok(())
    }
    pub(in crate::transport) fn revoke_ade_mcp_workspace(
        &self,
        scope: &WorkspaceScopeId,
        generation: &str,
    ) -> Result<()> {
        let to_close = {
            let mut map = self.ade_mcp.lock().map_err(|_| Error::Stopped)?;
            let keys: Vec<SessionId> = map
                .iter()
                .filter(|(_, entry)| &entry.scope == scope && entry.generation == generation)
                .map(|(k, _)| k.clone())
                .collect();
            let mut listeners = Vec::with_capacity(keys.len());
            for k in keys {
                if let Some(entry) = map.remove(&k) {
                    listeners.push(entry.listener);
                }
            }
            listeners
        };
        let mut first_err = None;
        for mut listener in to_close {
            if let Err(err) = listener.shutdown()
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        first_err.map_or(Ok(()), Err)
    }
    pub(in crate::transport) fn shutdown_ade_mcp(&self) -> Result<()> {
        let listeners: Vec<crate::mcp::ade_server::AdeMcpUdsListener> = {
            let mut map = self.ade_mcp.lock().map_err(|_| Error::Stopped)?;
            map.drain().map(|(_, entry)| entry.listener).collect()
        };
        let mut first_err = None;
        for mut listener in listeners {
            if let Err(err) = listener.shutdown()
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        first_err.map_or(Ok(()), Err)
    }
    pub(in crate::transport) fn active_ade_mcp_count(&self) -> usize {
        self.ade_mcp.lock().map_or(0, |m| m.len())
    }
    pub(in crate::transport) fn track_managed_proc_session(&self, sid: SessionId) {
        self.terminals.ensure_session_guard(sid.clone());
        crate::pty::proc_host::ManagedProcHost::global()
            .bind_session_to_host(self.proc_host_id, sid);
    }
    pub(in crate::transport) fn teardown_managed_procs(&self) {
        let sids = crate::pty::proc_host::ManagedProcHost::global()
            .teardown_host(self.proc_host_id, false);
        for sid in sids {
            let _ = self.terminals.teardown_session(&sid);
        }
    }
    pub(super) fn revoke(
        &self,
        id: &WorkspaceScopeId,
        generation: &str,
        check: fn() -> bool,
    ) -> Result<()> {
        let paths = self
            .paths
            .lock()
            .map_err(|_| Error::Stopped)
            .map(|mut paths| {
                paths.retain(|key, picks| key != id || picks.generation != generation)
            });
        let trees = self.trees.revoke(id, generation);
        let terminals = self.terminals.revoke(id, generation, check);
        let browser = self.browser.revoke(id, generation);
        self.ade_browser_gateway.revoke_workspace(id, generation);
        crate::search::evict_workspace(id);
        let mcp = self.revoke_ade_mcp_workspace(id, generation);
        paths.and(trees).and(terminals).and(browser).and(mcp)
    }
}
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Owner {
    pub app: Uuid,
    pub session: Option<SessionId>,
    pub scope: Option<WorkspaceScopeId>,
    pub generation: Option<String>,
}
// persisted_roots joins the selected fingerprints and orders newest first.
// Only a deleted checkout can be skipped. A substituted directory is never a fallback.
pub(super) fn active_skill_root(
    scope: &WorkspaceScopeId,
    generation: &str,
    rows: Vec<workspace::PersistedRoot>,
) -> Result<workspace::PersistedRoot> {
    let authorized = |ok: bool| ok.then_some(()).ok_or(Error::Denied);
    for row in rows {
        let path = &row.canonical_path;
        authorized(
            row.generation == generation
                && path.is_absolute()
                && path.to_str().is_some()
                && !path.iter().any(|part| part.eq_ignore_ascii_case(".git")),
        )?;
        let meta = match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            result => result?,
        };
        authorized(
            meta.is_dir()
                && path.canonicalize()? == *path
                && workspace::allowed(path)?
                && workspace::directory_fingerprint(path, &meta)? == row.directory,
        )?;
        let resolved = match crate::memory::WorkspaceScope::resolve(Some(path)) {
            Err(Error::Invalid) if missing_linked_repository(path, scope)? => continue,
            result => result?,
        };
        authorized(resolved.id().as_deref() == Some(scope.as_str()))?;
        return Ok(row);
    }
    Err(Error::Denied)
}

// Recheck against database order inside the same transaction that consumes the scan.
pub(super) fn confirm_skill_path(
    db: &Connection,
    owner: &Owner,
    path: &std::path::Path,
) -> Result<()> {
    let scope = owner.scope.as_ref().ok_or(Error::Denied)?;
    let generation = owner.generation.as_deref().ok_or(Error::Denied)?;
    let active = active_skill_root(scope, generation, workspace::persisted_roots(db, scope)?)?;
    require(active.canonical_path == path)
}

pub(super) fn verify_rehydrated_root(
    scope: &WorkspaceScopeId,
    root: &workspace::PersistedRoot,
) -> Result<PathBuf> {
    let path = &root.canonical_path;
    if !path.is_absolute()
        || path.to_str().is_none()
        || path.iter().any(|part| part.eq_ignore_ascii_case(".git"))
    {
        return Err(Error::Denied);
    }
    let meta = std::fs::symlink_metadata(path).map_err(|_| Error::Denied)?;
    if !meta.is_dir() || std::fs::canonicalize(path).map_err(|_| Error::Denied)? != *path {
        return Err(Error::Denied);
    }
    if !workspace::allowed(path).map_err(|_| Error::Denied)? {
        return Err(Error::Denied);
    }
    if workspace::fingerprint(path).map_err(|_| Error::Denied)? != root.directory {
        return Err(Error::Denied);
    }
    if crate::memory::WorkspaceScope::resolve(Some(path))
        .map_err(|_| Error::Denied)?
        .id()
        .as_deref()
        != Some(scope.as_str())
    {
        return Err(Error::Denied);
    }
    Ok(path.clone())
}

impl Kernel {
    pub(super) fn github_token(
        &self,
        s: &Session,
        key: Uuid,
        deadline: std::time::Instant,
    ) -> Result<zeroize::Zeroizing<String>> {
        // Keychain may outlive its permit. A late read has no transport or write authority.
        if std::time::Instant::now() >= deadline {
            return Err(Error::Timeout);
        }
        let slot = std::sync::OnceLock::new();
        self.gate.host_session(s, &slot)?;
        let session = slot.into_inner().ok_or(Error::Denied)?;
        let vault = self.vault.clone();
        let gate = self.gate.clone();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let _reader = std::thread::Builder::new().spawn(move || {
            let _ = tx.send(vault.read_at(&crate::platform::Host::new(&gate, &session), key));
        })?;
        let raw = rx
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .map_err(|_| Error::Timeout)??;
        self.gate.application(s)?;
        let token = std::str::from_utf8(&raw).map_err(|_| Error::Invalid)?;
        Ok(zeroize::Zeroizing::new(token.to_owned()))
    }

    pub(super) fn principal(&self, s: &Session) -> Result<&Session> {
        self.gate.host_session(s, &self.resources.principal)?;
        self.resources.principal.get().ok_or(Error::Denied)
    }
    pub(super) fn owner(
        &self,
        s: &Session,
        session: Option<SessionId>,
        scope: Option<WorkspaceScopeId>,
    ) -> Result<Owner> {
        let app = self.gate.application(s)?;
        self.store.db.call(move |db| {
            if let Some(id) = &session {
                let item = SessionSummary::get(db, id)?;
                workspace::check(db, &item)?;
                if item.workspace.scope_id() != scope.as_ref() {
                    return Err(Error::Denied);
                }
            }
            let generation = scope
                .as_ref()
                .map(|id| workspace::generation(db, id))
                .transpose()?;
            Ok(Owner {
                app,
                session,
                scope,
                generation,
            })
        })
    }
    pub(super) fn picked_scopes(&self) -> Result<Vec<WorkspaceScopeId>> {
        let mut ids = self
            .resources
            .paths
            .lock()
            .map_err(|_| Error::Stopped)?
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        Ok(ids)
    }
    pub(super) fn discoverable_skill_scopes(&self) -> Result<Vec<WorkspaceScopeId>> {
        let mut ids = self.picked_scopes()?;
        for scope in self.store.db.call(|db| workspace::list(db))? {
            let Some(id) = scope.scope_id() else { continue };
            if ids.contains(id) {
                continue;
            }
            let key = id.clone();
            let roots = self
                .store
                .db
                .call(move |db| workspace::persisted_roots(db, &key))?;
            if roots.iter().any(|r| verify_rehydrated_root(id, r).is_ok()) {
                ids.push(id.clone());
            }
        }
        ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        Ok(ids)
    }
    pub(super) fn active_skill_path(&self, owner: &Owner) -> Result<PathBuf> {
        let scope = owner.scope.clone().ok_or(Error::Denied)?;
        let generation = owner.generation.clone().ok_or(Error::Denied)?;
        let cached = self
            .resources
            .paths
            .lock()
            .map_err(|_| Error::Stopped)?
            .get(&scope)
            .filter(|p| p.generation == generation)
            .map(|p| p.directories.clone())
            .unwrap_or_default();
        let id = scope.clone();
        let rows = self
            .store
            .db
            .call(move |db| workspace::persisted_roots(db, &id))?;
        // Only persisted picks for this generation can participate, even on a cache hit.
        let mut rows = rows;
        rows.sort_by_key(|row| {
            cached
                .iter()
                .rev()
                .position(|p| p == &row.canonical_path)
                .unwrap_or(usize::MAX)
        });
        let active = active_skill_root(&scope, &generation, rows)?;
        let path = active.canonical_path;
        let fp = active.directory;
        require(
            self.store
                .db
                .call(move |db| workspace::selected(db, &scope, &generation, &fp))?,
        )?;
        Ok(path)
    }
    pub(crate) fn directory(&self, id: &WorkspaceScopeId) -> Result<PathBuf> {
        let cached = self
            .resources
            .paths
            .lock()
            .map_err(|_| Error::Stopped)?
            .get(id)
            .map(|p| (p.directories.clone(), p.generation.clone()));
        let scope = id.clone();
        let current_gen = self
            .store
            .db
            .call(move |db| workspace::generation(db, &scope))?;
        if let Some((dirs, expected)) = cached
            && current_gen == expected
        {
            for path in dirs.into_iter().rev() {
                let Ok(fingerprint) = workspace::fingerprint(&path) else {
                    continue;
                };
                let (sc, gen_chk) = (id.clone(), expected.clone());
                if self
                    .store
                    .db
                    .call(move |db| workspace::selected(db, &sc, &gen_chk, &fingerprint))?
                {
                    return Ok(path);
                }
            }
        }
        let scope = id.clone();
        let roots = self
            .store
            .db
            .call(move |db| workspace::persisted_roots(db, &scope))?;
        for row in &roots {
            if row.generation != current_gen {
                continue;
            }
            if let Ok(path) = verify_rehydrated_root(id, row) {
                self.resources
                    .remember(id, path.clone(), row.generation.clone())?;
                return Ok(path);
            }
        }
        Err(Error::Denied)
    }
}

/// Native-only prompt. An RPC can request review, but only the composition
/// root may install a human decision source. No Serialize or Deserialize.
pub enum HumanReview {
    Hook {
        application: Uuid,
        workspace_scope_id: WorkspaceScopeId,
        generation: String,
        plan: HookApprovalRequestSummary,
    },
    Recovery {
        application: Uuid,
        fence: crate::store::Fence,
        workspace_scope_id: Option<WorkspaceScopeId>,
        generation: Option<String>,
        entry: RecoveryCheckpointSummary,
        decision: RecoveryHumanDecision,
        new_command_id: Option<CommandId>,
    },
}
type Review = Box<dyn Fn(&HumanReview) -> bool + Send + Sync>;
pub(in crate::transport) type DevBrowserTransportFactory = Arc<
    dyn Fn(
            u16,
        )
            -> std::result::Result<Box<dyn hex_browser::DevCdpTransport>, hex_browser::BrowserError>
        + Send
        + Sync,
>;
#[derive(Default)]
pub struct HostServices {
    pub(in crate::transport) evidence: services::Evidence,
    pub(super) update_release: Option<super::w3_runtime::UpdateRelease>,
    pub(super) turn_edit: Option<super::w3_work::TurnEditHost>,
    pub(in crate::transport) github: Option<super::github::Fetch>,
    pub(super) servers: Vec<super::multiplexer::Registration>,
    pub(super) review: Option<Review>,
    pub(super) app_update: Option<crate::upgrade::fetch::AppUpdateHostConfig>,
    pub(in crate::transport) quota_source_factory:
        Option<crate::telemetry_store::collectors::QuotaSourceFactory>,
    pub(super) home_dir_override: Option<PathBuf>,
    pub(in crate::transport) ade_browser:
        Option<turns::live::tools::browser_tools::ControlledBrowserTransport>,
    pub(in crate::transport) dev_browser_transport: Option<DevBrowserTransportFactory>,
    pub(in crate::transport) dev_browser_control_ports: Vec<u16>,
    pub(in crate::transport) dev_browser_human_grants: Vec<(SessionId, u16, u64)>,
    pub(in crate::transport) github_wire_override: Option<crate::transport::GitHubWireOverride>,
}
impl HostServices {
    /// Installs a verified per-hop `DevEgress`-controlled ADE browser transport (`INV-ADE-16, 17`).
    pub fn with_ade_browser(
        mut self,
        transport: turns::live::tools::browser_tools::ControlledBrowserTransport,
    ) -> Self {
        self.ade_browser = Some(transport);
        self
    }
    /// Installs a controlled `DevCdpTransport` factory for the default production
    /// `ResourcesBrowserAdeAdapter` dev-egress pool (receives the live `DevProxy` port).
    pub fn with_dev_browser_transport<F>(mut self, factory: F) -> Self
    where
        F: Fn(
                u16,
            ) -> std::result::Result<
                Box<dyn hex_browser::DevCdpTransport>,
                hex_browser::BrowserError,
            > + Send
            + Sync
            + 'static,
    {
        self.dev_browser_transport = Some(Arc::new(factory));
        self
    }
    /// Registers authenticated control ports that `DevEgress` MUST always deny (`DevGrant::Control`).
    pub fn with_dev_browser_control_ports(mut self, ports: Vec<u16>) -> Self {
        self.dev_browser_control_ports = ports;
        self
    }
    /// Registers an explicit human-approved loopback dev port grant for a session (`INV-ADE-16`).
    pub fn with_dev_browser_human_grant(
        mut self,
        session_id: SessionId,
        port: u16,
        generation: u64,
    ) -> Self {
        self.dev_browser_human_grants
            .push((session_id, port, generation.max(1)));
        self
    }
    /// Substitutes only the lowest-level HTTP wire hop used by the production GitHub adapter
    /// while preserving store-based scope discovery, header translation, `GitHubQuotas`,
    /// ETag cache, and `QuotaReserveGate` intact (`P0-8`).
    pub fn with_github_wire_override(
        mut self,
        override_cfg: crate::transport::GitHubWireOverride,
    ) -> Self {
        self.github_wire_override = Some(override_cfg);
        self
    }
    /// Test/dev host injection for read-only home directory discovery (`ecosystem_import`, `slash_commands`).
    pub fn with_home_dir(mut self, home_dir: PathBuf) -> Self {
        self.home_dir_override = Some(home_dir);
        self
    }
    pub(super) fn home_dir(&self) -> Option<PathBuf> {
        self.home_dir_override
            .clone()
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
    }
    /// Test/dev host injection for Ed25519 app-update verification & loopback feed.
    pub fn with_app_update_config(
        mut self,
        config: crate::upgrade::fetch::AppUpdateHostConfig,
    ) -> Self {
        self.app_update = Some(config);
        self
    }
    /// Host injection for read-only on-demand `QuotaSource` collection.
    pub fn with_quota_source_factory(
        mut self,
        factory: crate::telemetry_store::collectors::QuotaSourceFactory,
    ) -> Self {
        self.quota_source_factory = Some(factory);
        self
    }
    /// Only the trusted collector can attest that exact models share a billing identity.
    pub fn with_service_pool(
        mut self,
        id: ServiceId,
        rev: SafeU64,
        model: String,
        pool: Uuid,
    ) -> Result<Self> {
        valid(
            !pool.is_nil()
                && !model.is_empty()
                && self.evidence.pools.insert((id, rev, model), pool).is_none(),
        )?;
        Ok(self)
    }
    pub fn with_service_effort(
        mut self,
        id: ServiceId,
        rev: SafeU64,
        proof: hex_agent::ConfirmedEffort,
    ) -> Self {
        self.evidence.efforts.push((id, rev, proof));
        self
    }
    pub fn with_review(mut self, f: impl Fn(&HumanReview) -> bool + Send + Sync + 'static) -> Self {
        self.review = Some(Box::new(f));
        self
    }
    pub(super) fn confirm(&self, r: &HumanReview) -> Result<()> {
        if self.review.as_ref().is_some_and(|ask| ask(r)) {
            Ok(())
        } else {
            Err(Error::Denied)
        }
    }
}

/// Production ADE browser backend delegating every `open`, `navigate`, `snapshot`,
/// `interact`, and `diagnostics` operation to the isolated `Resources::browser`
/// dev-egress pool (`DevProxy` + `DevEgress` + real read-only CDP DOM/AXTree + epoch-pinned
/// `ref_id` interaction) (`P0-5`, `INV-ADE-14, 15, 16, 17`). Fails closed honestly with
/// `BrowserUnavailable` when neither verified Chrome for Testing nor an injected dev
/// transport is configured — zero fake frame-seq summaries, zero `(0, 0)` placeholders.
struct ResourcesBrowserAdeAdapter {
    kernel: Weak<Kernel>,
}

impl ResourcesBrowserAdeAdapter {
    fn upgrade(&self) -> Result<Arc<Kernel>> {
        self.kernel
            .upgrade()
            .ok_or(Error::Rpc(ErrorCode::BrowserUnavailable))
    }

    fn principal(k: &Kernel) -> Result<&Session> {
        k.resources
            .principal
            .get()
            .ok_or(Error::Rpc(ErrorCode::BrowserUnavailable))
    }
}

impl turns::live::tools::browser_tools::BrowserBackendAdapter for ResourcesBrowserAdeAdapter {
    fn open(&self, session_id: &SessionId, url: &str) -> Result<()> {
        let k = self.upgrade()?;
        k.dev_browser_open(session_id, url)
    }

    fn navigate(&self, session_id: &SessionId, action: &str, url: Option<&str>) -> Result<()> {
        if !matches!(action, "goto" | "reload" | "back" | "forward") {
            return Err(Error::Invalid);
        }
        let k = self.upgrade()?;
        k.dev_browser_navigate(session_id, action, url)
    }

    fn snapshot(
        &self,
        session_id: &SessionId,
    ) -> Result<turns::live::tools::browser_tools::BrowserSnapshotSummary> {
        let k = self.upgrade()?;
        k.dev_browser_snapshot(session_id)
    }

    fn diagnostics(&self, session_id: &SessionId) -> Result<serde_json::Value> {
        let k = self.upgrade()?;
        if let Some(diag) = k.dev_browser_diagnostics(session_id)? {
            return Ok(diag);
        }
        let s = Self::principal(&k)?;
        let R::BrowserDiagnostics { diagnostics } =
            k.diagnostics(s, session_id.clone(), Some(128))?
        else {
            return Err(Error::Rpc(ErrorCode::BrowserUnavailable));
        };
        serde_json::to_value(diagnostics).map_err(|_| Error::Invalid)
    }

    fn interact(
        &self,
        session_id: &SessionId,
        action: &str,
        element_ref: Option<&str>,
        text: Option<&str>,
    ) -> Result<turns::live::tools::browser_tools::BrowserInteractResult> {
        if !matches!(action, "click" | "type" | "scroll" | "annotate_draft") {
            return Err(Error::Invalid);
        }
        let k = self.upgrade()?;
        k.dev_browser_interact(session_id, action, element_ref, text)
    }
}

/// Automatically installs the production `Resources::browser`-backed controlled ADE browser
/// transport onto the live daemon's `AdeBrowserGateway` (or an explicit host override) (`P0-5`).
pub(in crate::transport) fn install_default_ade_browser(kernel: &Arc<Kernel>) {
    let transport = kernel.host.ade_browser.clone().unwrap_or_else(|| {
        turns::live::tools::browser_tools::ControlledBrowserTransport {
            connector: turns::live::tools::browser_tools::SessionLoopbackConnector::new(
                Arc::clone(crate::pty::proc_host::ManagedProcHost::global()),
            ),
            backend: Arc::new(ResourcesBrowserAdeAdapter {
                kernel: Arc::downgrade(kernel),
            }),
        }
    });
    kernel
        .resources
        .ade_browser_gateway
        .install_transport(Some(transport.clone()));
    turns::live::tools::browser_tools::AdeBrowserGateway::global()
        .install_transport(Some(transport));
}

#[cfg(test)]
mod ade_mcp_registry_tests {
    use super::*;
    use crate::auth::{AppKey, AuthGate};
    use crate::mcp::ade_server::{AdeMcpServer, AdeMcpSessionBinding, AdeMcpUdsListener};
    use crate::pty::proc_host::ManagedProcHost;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::time::Duration;

    struct PlantedMarkerGuard {
        marker: PathBuf,
        dir: PathBuf,
    }

    impl Drop for PlantedMarkerGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.marker);
            let _ = std::fs::remove_dir(&self.dir);
        }
    }

    struct Fixture {
        _store_tmp: tempfile::TempDir,
        _ws_tmp: tempfile::TempDir,
        store: Store,
        ws_dir: PathBuf,
        scope_id: WorkspaceScopeId,
        generation: String,
        sid: SessionId,
    }

    impl Fixture {
        fn create() -> Result<Self> {
            let store_tmp = tempfile::tempdir_in("/tmp")?;
            let ws_tmp = tempfile::tempdir_in("/tmp")?;
            let ws_dir = ws_tmp.path().join("repo");
            std::fs::create_dir(&ws_dir)?;
            let store = Store::open(store_tmp.path())?;
            crate::transport::wire::prepare(&store)?;
            let key = [9u8; 32];
            let gate = AuthGate::new(key);
            let challenge = gate.challenge()?;
            let proof = AppKey::new(key).prove(challenge.bytes());
            let auth_sess = gate.accept(challenge, &proof)?;
            let scope = store.bind_directory(&gate, &auth_sess, &ws_dir)?;
            let scope_id = scope.scope_id().ok_or(Error::Invalid)?.clone();
            let sid = SessionId::new(format!("sess-cas-{}", Uuid::now_v7()));
            let sc = scope_id.clone();
            let sid_str = sid.as_str().to_owned();
            let generation = store.db.write(move |db| {
                let g = workspace::generation(db, &sc)?;
                db.execute(
                    "INSERT INTO workspace_sessions (id, generation) VALUES (?, ?)",
                    [&sid_str, &g],
                )?;
                Ok(g)
            })?;
            Ok(Self {
                _store_tmp: store_tmp,
                _ws_tmp: ws_tmp,
                store,
                ws_dir,
                scope_id,
                generation,
                sid,
            })
        }

        fn bind_listener(&self, resources: &Resources) -> Result<AdeMcpUdsListener> {
            let binding = AdeMcpSessionBinding {
                session_id: self.sid.clone(),
                workspace_scope_id: self.scope_id.clone(),
                generation: self.generation.clone(),
                workspace_path: self.ws_dir.clone(),
            };
            let server = Arc::new(AdeMcpServer::new(
                self.store.clone(),
                binding,
                Arc::clone(ManagedProcHost::global()),
                Arc::clone(&resources.ade_browser_gateway),
            )?);
            server.bind_uds(&self.store.root)
        }
    }

    fn uds_initialize_ok(socket_path: &Path, auth_token: &str) -> Result<()> {
        let mut stream = UnixStream::connect(socket_path)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        let req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "_meta": { "auth_token": auth_token } }
        });
        writeln!(stream, "{req}")?;
        stream.flush()?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line)?;
        let resp: serde_json::Value =
            serde_json::from_str(line.trim()).map_err(|_| Error::Invalid)?;
        if resp["result"]["serverInfo"]["name"] == "hexagon-ade-mcp" {
            Ok(())
        } else {
            Err(Error::Invalid)
        }
    }

    #[test]
    fn ade_mcp_failed_replace_with_concurrent_successor_preserves_l2() -> Result<()> {
        let fx = Fixture::create()?;
        let resources = Resources::default();

        let l0 = fx.bind_listener(&resources)?;
        let sock_0 = l0.socket_path().to_path_buf();
        let dir_0 = sock_0.parent().ok_or(Error::Invalid)?.to_path_buf();
        resources.install_ade_mcp_listener(
            fx.sid.clone(),
            fx.scope_id.clone(),
            fx.generation.clone(),
            l0,
        )?;

        // Sabotage L0 dir so L0.shutdown() fails REMOVEDIR with ENOTEMPTY.
        let marker_0 = dir_0.join("block-l0-rmdir.txt");
        std::fs::write(&marker_0, b"keep-l0-marker")?;
        let marker_guard = PlantedMarkerGuard {
            marker: marker_0.clone(),
            dir: dir_0.clone(),
        };

        let l1 = fx.bind_listener(&resources)?;
        let sock_1 = l1.socket_path().to_path_buf();
        let dir_1 = sock_1.parent().ok_or(Error::Invalid)?.to_path_buf();

        let l2 = fx.bind_listener(&resources)?;
        let sock_2 = l2.socket_path().to_path_buf();
        let dir_2 = sock_2.parent().ok_or(Error::Invalid)?.to_path_buf();
        let tok_2 = l2.auth_token().to_owned();

        // Deterministically simulate Caller 2 replacing L1 with L2 right after L0.shutdown()
        // fails and before Caller 1's rollback re-acquires the registry mutex.
        let mut l2_install_res: Option<Result<()>> = None;
        let caller1_res = resources.install_ade_mcp_listener_with_hook(
            fx.sid.clone(),
            fx.scope_id.clone(),
            fx.generation.clone(),
            l1,
            || {
                l2_install_res = Some(resources.install_ade_mcp_listener(
                    fx.sid.clone(),
                    fx.scope_id.clone(),
                    fx.generation.clone(),
                    l2,
                ));
            },
        );

        assert!(
            caller1_res.is_err(),
            "Caller 1 MUST return original L0 cleanup error"
        );
        assert!(
            matches!(l2_install_res, Some(Ok(()))),
            "Caller 2 MUST install successor L2 and cleanly shut down L1"
        );
        assert!(
            !sock_1.exists() && !dir_1.exists(),
            "L1 socket and dir MUST be torn down by Caller 2"
        );
        assert_eq!(resources.active_ade_mcp_count(), 1);
        {
            let map = resources.ade_mcp.lock().map_err(|_| Error::Stopped)?;
            let registered = map.get(&fx.sid).ok_or(Error::Invalid)?;
            assert_eq!(
                registered.listener.socket_path(),
                sock_2.as_path(),
                "rollback MUST leave concurrent successor L2 registered"
            );
        }
        assert!(
            sock_2.exists() && dir_2.exists(),
            "successor L2 socket and dir MUST remain live"
        );
        uds_initialize_ok(&sock_2, &tok_2)?;
        assert!(
            !sock_0.exists() && marker_0.exists(),
            "L0 owned socket unlinked while planted marker stays untouched"
        );

        // Clean up L2 and sabotaged L0 marker (0 leftover /private/tmp/hx-m-*).
        resources.shutdown_ade_mcp()?;
        assert!(!sock_2.exists() && !dir_2.exists());
        drop(marker_guard);
        assert!(!dir_0.exists());
        Ok(())
    }

    #[test]
    fn ade_mcp_failed_replace_without_successor_rolls_back_l1() -> Result<()> {
        let fx = Fixture::create()?;
        let resources = Resources::default();

        let l0 = fx.bind_listener(&resources)?;
        let sock_0 = l0.socket_path().to_path_buf();
        let dir_0 = sock_0.parent().ok_or(Error::Invalid)?.to_path_buf();
        resources.install_ade_mcp_listener(
            fx.sid.clone(),
            fx.scope_id.clone(),
            fx.generation.clone(),
            l0,
        )?;

        let marker_0 = dir_0.join("block-l0-no-succ.txt");
        std::fs::write(&marker_0, b"keep-l0-no-succ")?;
        let marker_guard = PlantedMarkerGuard {
            marker: marker_0.clone(),
            dir: dir_0.clone(),
        };

        let l1 = fx.bind_listener(&resources)?;
        let sock_1 = l1.socket_path().to_path_buf();
        let dir_1 = sock_1.parent().ok_or(Error::Invalid)?.to_path_buf();

        let caller1_res = resources.install_ade_mcp_listener(
            fx.sid.clone(),
            fx.scope_id.clone(),
            fx.generation.clone(),
            l1,
        );

        assert!(
            caller1_res.is_err(),
            "Caller 1 MUST return original L0 cleanup error"
        );
        assert_eq!(
            resources.active_ade_mcp_count(),
            0,
            "registry MUST have no active entry after rolling back L1"
        );
        assert!(
            !sock_1.exists() && !dir_1.exists(),
            "rolled-back L1 socket and dir MUST be removed"
        );
        assert!(
            !sock_0.exists() && marker_0.exists(),
            "L0 owned socket unlinked while planted marker stays untouched"
        );

        drop(marker_guard);
        assert!(!dir_0.exists());
        Ok(())
    }

    #[test]
    fn ade_mcp_poisoned_registry_mutex_returns_err_on_all_cleanup_entrypoints() {
        let resources = Arc::new(Resources::default());
        let poisoned_ref = Arc::clone(&resources);
        let _ = std::thread::spawn(move || {
            if let Ok(_guard) = poisoned_ref.ade_mcp.lock() {
                std::panic::resume_unwind(Box::new("intentional-ade-mcp-mutex-poison"));
            }
        })
        .join();
        assert!(resources.ade_mcp.is_poisoned());

        let sid = SessionId::new("sess-poisoned");
        let scope_id = WorkspaceScopeId::new(format!("dir-{}", "a".repeat(64)));

        assert!(
            resources.revoke_ade_mcp_session(&sid).is_err(),
            "revoke_ade_mcp_session MUST return Err on poisoned mutex"
        );
        assert!(
            resources
                .revoke_ade_mcp_workspace(&scope_id, "gen-1")
                .is_err(),
            "revoke_ade_mcp_workspace MUST return Err on poisoned mutex"
        );
        assert!(
            resources.shutdown_ade_mcp().is_err(),
            "shutdown_ade_mcp MUST return Err on poisoned mutex"
        );
    }
}
