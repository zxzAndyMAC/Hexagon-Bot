//! A paid probe consumes the host decision before touching a credential. The persisted
//! proof is separate from both the public catalog and a draft's transient success.
use super::*;
use hex_agent::live::HttpBinding;
use receipts::digest;

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Verification {
    pub(super) service: ServiceId,
    pub(super) binding: [u8; 32],
}
record!(Verification, ServiceId, service);

pub(super) fn stamp(db: &Connection, v: &ServiceView) -> Result<[u8; 32]> {
    digest(&(
        &v.id,
        v.rev,
        &v.endpoint_display,
        v.protocol,
        &v.key_state,
        key(db, &v.id)?,
        &v.test_state,
    ))
}

pub(super) fn project(db: &Connection, v: ServiceView) -> Result<ServiceView> {
    project_at(db, v, now()?)
}

pub(super) fn project_at(db: &Connection, mut v: ServiceView, ts: SafeU64) -> Result<ServiceView> {
    if let ServiceTestState::Verified {
        checked_at_ms,
        verified_until_ms,
        ..
    } = &v.test_state
        && (!v.enabled
            || ts < *checked_at_ms
            || ts >= *verified_until_ms
            || verified_until_ms.get() > checked_at_ms.get() + 300_000
            || Verification::find(db, &v.id)?.map(|p| p.binding) != Some(stamp(db, &v)?))
    {
        v.test_state = ServiceTestState::Untested;
    }
    Ok(v)
}

pub(super) fn invalidate(db: &Connection, id: &ServiceId) -> Result<()> {
    db.execute(
        "DELETE FROM wire_records WHERE kind=? AND id=?",
        params![Verification::NAME, id.as_str()],
    )?;
    Ok(())
}

type Identity = (SafeU64, [u8; 32], [u8; 32]);
impl Target {
    pub(super) fn identity(&self, id: &str) -> Result<Identity> {
        let local = provider_loopback::is_loopback(&self.endpoint);
        if !self.enabled
            || local != self.key.is_none()
            || local != (self.state == ServiceKeyState::LocalNoKey)
            || (!local && !matches!(self.state, ServiceKeyState::Stored { .. }))
            || provider_url::preview(api(self.protocol)?, &self.endpoint)
                .map_err(|_| Error::Denied)?
                .inference
                != self.endpoint
        {
            return Err(Error::Denied);
        }
        Ok((
            self.rev,
            digest(&(id, self.rev, &self.endpoint, self.protocol, &self.state))?,
            digest(&(
                self.saved,
                self.key,
                &self.draft,
                &self.endpoint,
                self.protocol,
                self.rev,
                self.enabled,
            ))?,
        ))
    }

    pub(super) fn http(
        &self,
        k: &Kernel,
        s: &Session,
    ) -> Result<(HttpBinding, hex_core::SecretRedactor)> {
        let family = api(self.protocol)?;
        let mut guard = hex_core::SecretRedactor::new();
        let binding = if let Some(key) = self.key {
            let bytes = k
                .vault
                .read_at(&crate::platform::Host::new(&k.gate, s), key)?;
            let secret = std::str::from_utf8(&bytes).map_err(|_| Error::Denied)?;
            guard.register_canary(secret);
            HttpBinding::https(family, &self.endpoint, secret.into())
        } else {
            HttpBinding::local_no_key(family, &self.endpoint)
        }
        .map_err(|_| Error::Denied)?;
        Ok((binding, guard))
    }
}

pub(in crate::transport::wire) fn minimal_binding(
    k: &Kernel,
    s: &Session,
    id: &str,
) -> Result<Identity> {
    Target::load(k, s, id)?.identity(id)
}

pub(in crate::transport::wire) fn events(db: &mut Connection) -> Result<Vec<ServiceChangedEvent>> {
    let mut events = ServiceChangedEvent::all(db)?;
    for event in &mut events {
        if let Some(v) = event.service.take() {
            event.service = Some(project(db, v)?);
        }
    }
    Ok(events)
}
