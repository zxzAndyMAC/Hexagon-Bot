//! Workspace directory tree CRUD, trash preparation, and two-stage dropped import stubs
//! (Stage 1; implemented in Stage 2 `V38-DAEMON-TREE-OPS`).

use super::*;
use std::path::PathBuf;

pub(super) fn query(_k: &Kernel, _s: &Session, _q: Q) -> Result<R> {
    Err(Error::Rpc(ErrorCode::Unsupported))
}

pub(super) fn command(_k: &Kernel, _s: &Session, _c: C) -> Result<A> {
    Err(Error::Rpc(ErrorCode::Unsupported))
}

pub(in crate::transport) fn prepare_workspace_trash(
    _k: &Kernel,
    _s: &Session,
    _session_id: SessionId,
    _scope_id: WorkspaceScopeId,
    _rel_path: &str,
) -> Result<crate::transport::Reply> {
    Ok(crate::transport::Reply::Unsupported)
}

pub(in crate::transport) fn stage_dropped_import(
    _k: &Kernel,
    _s: &Session,
    _session_id: SessionId,
    _scope_id: WorkspaceScopeId,
    _target_rel_dir: &str,
    _source_paths: Vec<PathBuf>,
) -> Result<crate::transport::Reply> {
    Ok(crate::transport::Reply::Unsupported)
}

pub(in crate::transport) fn commit_dropped_import(
    _k: &Kernel,
    _s: &Session,
    _batch_id: ImportBatchId,
    _session_id: SessionId,
    _scope_id: WorkspaceScopeId,
    _default_action: Option<DropConflictResolution>,
    _overrides: Vec<CommitDroppedImportDecision>,
) -> Result<crate::transport::Reply> {
    Ok(crate::transport::Reply::Unsupported)
}
