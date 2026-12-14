//! Machine resources belong to the authenticated launcher, not a connection
//! from its pool. Directory names never come from a command's display label.
use super::*;
use std::{collections::HashMap, path::PathBuf, sync::Mutex};
use uuid::Uuid;
#[derive(Default)]
pub(in crate::transport) struct Resources {
    pub(in crate::transport) browser: browser::Browser,
    pub(super) principal: std::sync::OnceLock<Session>,
    pub(super) trees: worktrees::Trees,
    paths: Mutex<HashMap<WorkspaceScopeId, (PathBuf, String)>>,
    pub(super) terminals: terminal::Pool,
}
impl Resources {
    pub(super) fn remember(
        &self,
        id: &WorkspaceScopeId,
        path: PathBuf,
        generation: String,
    ) -> Result<()> {
        self.paths
            .lock()
            .map_err(|_| Error::Stopped)?
            .insert(id.clone(), (path, generation));
        Ok(())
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
            .map(|mut paths| paths.retain(|key, (_, g)| key != id || g != generation));
        let trees = self.trees.revoke(id, generation);
        let terminals = self.terminals.revoke(id, generation, check);
        let browser = self.browser.revoke(id, generation);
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
    pub(super) fn directory(&self, id: &WorkspaceScopeId) -> Result<PathBuf> {
        let (path, expected) = self
            .resources
            .paths
            .lock()
            .map_err(|_| Error::Stopped)?
            .get(id)
            .cloned()
            .ok_or(Error::Denied)?;
        let fingerprint = workspace::fingerprint(&path)?;
        let id = id.clone();
        self.store.db.call(move |db| {
            if !workspace::selected(db, &id, &expected, &fingerprint)? {
                return Err(Error::Denied);
            }
            Ok(path)
        })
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
#[derive(Default)]
pub struct HostServices {
    pub(super) github: Option<super::github::Fetch>,
    pub(super) servers: Vec<super::multiplexer::Registration>,
    pub(super) review: Option<Review>,
}
impl HostServices {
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
