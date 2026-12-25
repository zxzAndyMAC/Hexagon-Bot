//! Workspace Quick Open, code search, and diagnostics wire route stubs
//! (Stage 1; implemented in Stage 2 `V38-DAEMON-SEARCH-DIAG`).

use super::*;

pub(super) fn query(_k: &Kernel, _s: &Session, _q: Q) -> Result<R> {
    Err(Error::Rpc(ErrorCode::Unsupported))
}
