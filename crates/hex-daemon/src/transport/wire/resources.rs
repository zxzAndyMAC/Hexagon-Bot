//! Machine resources belong to the authenticated launcher, not a connection
//! from its pool. Directory names never come from a command's display label.
use super::*;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
};
use uuid::Uuid;

type AdeMcpEntry = (
    WorkspaceScopeId,
    String,
    crate::mcp::ade_server::AdeMcpUdsListener,
);

pub(in crate::transport) struct Resources {
    pub(in crate::transport) browser: browser::Browser,
    pub(in crate::transport) ade_browser_gateway:
        Arc<turns::live::tools::browser_tools::AdeBrowserGateway>,
    pub(in crate::transport) ade_mcp: Mutex<HashMap<SessionId, AdeMcpEntry>>,
    pub(super) principal: std::sync::OnceLock<Session>,
    pub(super) trees: worktrees::Trees,
    // One Git memory scope can have several explicitly picked directories.
    // Only the last selection supplies the PTY/SCM working directory.
    paths: Mutex<HashMap<WorkspaceScopeId, Picks>>,
    pub(super) terminals: terminal::Pool,
}
impl Default for Resources {
    fn default() -> Self {
        Self {
            browser: Default::default(),
            ade_browser_gateway: Arc::new(
                turns::live::tools::browser_tools::AdeBrowserGateway::new(None),
            ),
            ade_mcp: Mutex::new(HashMap::new()),
            principal: Default::default(),
            trees: Default::default(),
            paths: Default::default(),
            terminals: Default::default(),
        }
    }
}
impl Drop for Resources {
    fn drop(&mut self) {
        self.browser.revoke_all_dev_sessions();
        self.shutdown_ade_mcp();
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
    pub(in crate::transport) fn revoke_ade_mcp_session(&self, sid: &SessionId) {
        self.browser.revoke_dev_session(sid);
        self.ade_browser_gateway.revoke_session(sid);
        let removed = self.ade_mcp.lock().ok().and_then(|mut m| m.remove(sid));
        if let Some((_, _, mut listener)) = removed {
            listener.shutdown();
        }
    }
    pub(in crate::transport) fn revoke_ade_mcp_workspace(
        &self,
        scope: &WorkspaceScopeId,
        generation: &str,
    ) {
        let mut to_close = Vec::new();
        if let Ok(mut map) = self.ade_mcp.lock() {
            let keys: Vec<SessionId> = map
                .iter()
                .filter(|(_, (s, g, _))| s == scope && g == generation)
                .map(|(k, _)| k.clone())
                .collect();
            for k in keys {
                if let Some((_, _, listener)) = map.remove(&k) {
                    to_close.push(listener);
                }
            }
        }
        for mut listener in to_close {
            listener.shutdown();
        }
    }
    pub(in crate::transport) fn shutdown_ade_mcp(&self) {
        let listeners: Vec<crate::mcp::ade_server::AdeMcpUdsListener> = self
            .ade_mcp
            .lock()
            .ok()
            .map(|mut map| map.drain().map(|(_, (_, _, l))| l).collect())
            .unwrap_or_default();
        for mut listener in listeners {
            listener.shutdown();
        }
    }
    pub(in crate::transport) fn active_ade_mcp_count(&self) -> usize {
        self.ade_mcp.lock().map_or(0, |m| m.len())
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
        self.revoke_ade_mcp_workspace(id, generation);
        paths.and(trees).and(terminals).and(browser)
    }
}
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Owner {
    pub app: Uuid,
    pub session: Option<SessionId>,
    pub scope: Option<WorkspaceScopeId>,
    pub generation: Option<String>,
}
fn verify_rehydrated_root(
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
    pub(super) fn skill_paths(&self, owner: &Owner) -> Result<Vec<PathBuf>> {
        let scope = owner.scope.clone().ok_or(Error::Denied)?;
        let generation = owner.generation.clone().ok_or(Error::Denied)?;
        let cached = self
            .resources
            .paths
            .lock()
            .map_err(|_| Error::Stopped)?
            .get(&scope)
            .filter(|p| p.generation == generation)
            .map(|p| p.directories.clone());
        let paths = match cached {
            Some(paths) => paths,
            None if owner.session.is_some() => {
                let id = scope.clone();
                let mut rows = self
                    .store
                    .db
                    .call(move |db| workspace::persisted_roots(db, &id))?;
                rows.retain(|r| r.generation == generation);
                if rows.is_empty() {
                    return Err(Error::Denied);
                }
                rows.reverse();
                let mut verified = Vec::with_capacity(rows.len());
                for row in &rows {
                    if let Ok(path) = verify_rehydrated_root(&scope, row) {
                        verified.push(path);
                    }
                }
                if verified.is_empty() {
                    return Err(Error::Denied);
                }
                for path in &verified {
                    self.resources
                        .remember(&scope, path.clone(), generation.clone())?;
                }
                return Ok(verified);
            }
            None => return Err(Error::Denied),
        };
        let mut valid = vec![];
        for path in paths {
            // A checkout can have been reclaimed or replaced since selection.
            // Never follow an alias or transfer a grant to a new inode.
            let meta = match path.symlink_metadata() {
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    continue;
                }
                result => result?,
            };
            if !meta.is_dir() || path.canonicalize()? != path || !workspace::allowed(&path)? {
                continue;
            }
            let fingerprint = workspace::fingerprint(&path)?;
            let (id, g) = (scope.clone(), generation.clone());
            if !self
                .store
                .db
                .call(move |db| workspace::selected(db, &id, &g, &fingerprint))?
            {
                continue;
            }
            let resolved = match crate::memory::WorkspaceScope::resolve(Some(&path)) {
                Err(Error::Invalid) if missing_linked_repository(&path, &scope)? => continue,
                result => result?,
            };
            if resolved.id().as_deref() == Some(scope.as_str()) {
                valid.push(path);
            }
        }
        Ok(valid)
    }
    pub(super) fn directory(&self, id: &WorkspaceScopeId) -> Result<PathBuf> {
        let cached = self
            .resources
            .paths
            .lock()
            .map_err(|_| Error::Stopped)?
            .get(id)
            .and_then(|p| Some((p.directories.last()?.clone(), p.generation.clone())));
        if let Some((path, expected)) = cached {
            let scope = id.clone();
            let current_gen = self
                .store
                .db
                .call(move |db| workspace::generation(db, &scope))?;
            if current_gen == expected {
                let fingerprint = workspace::fingerprint(&path).map_err(|_| Error::Denied)?;
                let scope = id.clone();
                return self.store.db.call(move |db| {
                    if !workspace::selected(db, &scope, &expected, &fingerprint)? {
                        return Err(Error::Denied);
                    }
                    Ok(path)
                });
            }
        }
        let scope = id.clone();
        let roots = self
            .store
            .db
            .call(move |db| workspace::persisted_roots(db, &scope))?;
        let top = roots.first().ok_or(Error::Denied)?;
        let path = verify_rehydrated_root(id, top)?;
        self.resources
            .remember(id, path.clone(), top.generation.clone())?;
        Ok(path)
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
