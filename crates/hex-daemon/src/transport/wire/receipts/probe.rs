use super::*;

pub(super) const MINIMAL: &str = "TestServiceMinimalGeneration";

pub(in crate::transport::wire) struct Probe(Approval);

impl Kernel {
    pub(in crate::transport::wire) fn take_minimal(
        &self,
        s: &Session,
        target: &str,
    ) -> Result<Probe> {
        let scope = self.receipt_scope(s, None)?;
        let mut approvals = self.receipts.approvals.lock().map_err(|_| Error::Denied)?;
        // No public receipt field exists for this command. Burn all matches even on ambiguity.
        let mut matches = approvals
            .extract_if(|_, a| a.kind == MINIMAL && a.scope.app == scope.app && a.target == target);
        let (_, approval) = matches.next().ok_or(Error::Denied)?;
        if matches.count() != 0 || approval.scope != scope || approval.until <= Instant::now() {
            return Err(Error::Denied);
        }
        Ok(Probe(approval))
    }
}

impl Probe {
    pub(in crate::transport::wire) fn check(
        &self,
        rev: SafeU64,
        resource: Digest,
        inner: Digest,
        decision: Digest,
    ) -> Result<()> {
        let a = &self.0;
        if a.until <= Instant::now()
            || a.expected != rev.get().to_string()
            || a.resource != resource
            || a.inner != inner
            || a.decision != decision
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
}
