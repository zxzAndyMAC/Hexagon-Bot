//! Working-Tree Git wire route stubs (Stage 1; implemented in Stage 2 `V38-DAEMON-GIT`).

use super::*;

pub(super) fn query(_k: &Kernel, _s: &Session, _q: Q) -> Result<R> {
    Err(Error::Rpc(ErrorCode::Unsupported))
}

pub(super) fn command(_k: &Kernel, _s: &Session, _c: C) -> Result<A> {
    Err(Error::Rpc(ErrorCode::Unsupported))
}
