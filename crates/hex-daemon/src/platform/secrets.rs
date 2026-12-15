//! Only the trusted host may provide a store and consume secret bytes.
//! Driver-facing references have no printable or wire representation.
use super::{Host, Op, Permit, Uuid};
use crate::{Error, Result};
use security_framework::passwords::{
    PasswordOptions, delete_generic_password_options, generic_password,
    set_generic_password_options,
};
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

/// ```compile_fail,E0277
/// fn display(x: hex_daemon::platform::SecretHandle){let _=format!("{x}");}
/// ```
pub struct SecretHandle {
    reference: Uuid,
    key: Uuid,
    purpose: Uuid,
    vault: Uuid,
    owner: Uuid,
    active: Arc<Mutex<bool>>,
}
/// ```compile_fail,E0277
/// fn inspect(x: hex_daemon::platform::CredentialRef){let _=format!("{x:?}");}
/// ```
pub struct CredentialRef {
    key: Uuid,
    vault: Uuid,
    active: Arc<Mutex<bool>>,
    permit: Permit,
}
pub trait SecretStore {
    fn put(&self, id: Uuid, bytes: &[u8]) -> Result<()>;
    fn read(&self, id: Uuid) -> Result<Zeroizing<Vec<u8>>>;
    fn remove(&self, id: Uuid) -> Result<()>;
}
pub(crate) struct Protected;
fn options(id: Uuid) -> PasswordOptions {
    let mut options = PasswordOptions::new_generic_password("dev.hexagon.daemon", &id.to_string());
    options.use_protected_keychain();
    options.set_access_synchronized(Some(false));
    options
}
impl SecretStore for Protected {
    fn put(&self, id: Uuid, bytes: &[u8]) -> Result<()> {
        set_generic_password_options(bytes, options(id)).map_err(|_| Error::Denied)
    }
    fn read(&self, id: Uuid) -> Result<Zeroizing<Vec<u8>>> {
        generic_password(options(id))
            .map(Zeroizing::new)
            .map_err(|_| Error::Denied)
    }
    fn remove(&self, id: Uuid) -> Result<()> {
        delete_generic_password_options(options(id)).map_err(|_| Error::Denied)
    }
}
pub fn keychain() -> Vault<impl SecretStore> {
    Vault::new(Protected)
}

pub struct Vault<B> {
    store: B,
    id: Uuid,
}
impl<B: SecretStore> Vault<B> {
    pub fn new(store: B) -> Self {
        Self {
            store,
            id: Uuid::now_v7(),
        }
    }
    pub fn save(
        &self,
        host: &Host<'_>,
        purpose: Uuid,
        permit: Permit,
        secret: Zeroizing<Vec<u8>>,
    ) -> Result<SecretHandle> {
        self.save_at(host, purpose, Uuid::now_v7(), permit, &secret)
    }
    pub(crate) fn save_at(
        &self,
        host: &Host<'_>,
        purpose: Uuid,
        key: Uuid,
        permit: Permit,
        secret: &[u8],
    ) -> Result<SecretHandle> {
        host.gate
            .consume(host.session, purpose, Op::Keychain, permit)?;
        if secret.is_empty() || secret.len() > 4096 {
            return Err(Error::Invalid);
        }
        self.store.put(key, secret)?;
        Ok(self.handle(host, purpose, key))
    }
    fn handle(&self, host: &Host<'_>, purpose: Uuid, key: Uuid) -> SecretHandle {
        SecretHandle {
            reference: Uuid::now_v7(),
            key,
            purpose,
            vault: self.id,
            owner: host.session.subject(),
            active: Arc::new(Mutex::new(true)),
        }
    }
    pub(crate) fn read_at(&self, host: &Host<'_>, key: Uuid) -> Result<Zeroizing<Vec<u8>>> {
        let permit = host.gate.issue(
            host.session,
            key,
            Op::Keychain,
            std::time::Duration::from_secs(15),
        )?;
        let handle = self.handle(host, key, key);
        let credential = self.grant(host, &handle, permit)?;
        self.use_once(host, key, credential, |bytes| {
            Zeroizing::new(bytes.to_vec())
        })
    }
    pub fn grant(
        &self,
        host: &Host<'_>,
        handle: &SecretHandle,
        permit: Permit,
    ) -> Result<CredentialRef> {
        if handle.owner != host.session.subject() || handle.vault != self.id {
            return Err(Error::Denied);
        }
        if !*handle.active.lock().map_err(|_| Error::Denied)? {
            return Err(Error::Denied);
        }
        host.gate
            .check(host.session, handle.purpose, Op::Keychain, &permit)?;
        Ok(CredentialRef {
            key: handle.key,
            vault: self.id,
            active: handle.active.clone(),
            permit,
        })
    }
    pub fn use_once<T>(
        &self,
        host: &Host<'_>,
        purpose: Uuid,
        credential: CredentialRef,
        f: impl FnOnce(&[u8]) -> T,
    ) -> Result<T> {
        let active = credential.active.lock().map_err(|_| Error::Denied)?;
        if !*active || self.id != credential.vault {
            return Err(Error::Denied);
        }
        host.gate
            .check(host.session, purpose, Op::Keychain, &credential.permit)?;
        let secret = self.store.read(credential.key)?;
        // Keychain interaction can outlast both TTL and the user session.
        host.gate
            .consume(host.session, purpose, Op::Keychain, credential.permit)?;
        Ok(f(&secret))
    }
    pub fn remove(&self, host: &Host<'_>, handle: SecretHandle, permit: Permit) -> Result<()> {
        self.revoke(host, &handle, permit)?;
        self.store.remove(handle.key)
    }
    pub(crate) fn revoke(
        &self,
        host: &Host<'_>,
        handle: &SecretHandle,
        permit: Permit,
    ) -> Result<()> {
        if handle.owner != host.session.subject() || handle.vault != self.id {
            return Err(Error::Denied);
        }
        host.gate
            .consume(host.session, handle.purpose, Op::Keychain, permit)?;
        *handle.active.lock().map_err(|_| Error::Denied)? = false;
        Ok(())
    }
    pub(crate) fn erase_revoked(
        &self,
        host: &Host<'_>,
        purpose: Uuid,
        key: crate::ids::BackendId,
        permit: Permit,
    ) -> Result<()> {
        host.gate
            .consume(host.session, purpose, Op::Keychain, permit)?;
        self.store.remove(key.into())
    }
}

impl SecretHandle {
    // A public label is never the vault key. Issue a new reference on
    // every enrollment, even if the same backend is enrolled again.
    pub(crate) fn reference(&self, subject: Uuid, purpose: Uuid) -> Result<Uuid> {
        if self.owner != subject
            || self.purpose != purpose
            || !*self.active.lock().map_err(|_| Error::Denied)?
        {
            return Err(Error::Denied);
        }
        Ok(self.reference)
    }
    pub(crate) fn owned_by(&self, subject: Uuid) -> bool {
        self.owner == subject
    }
}
pub(crate) type LocalStore = Box<dyn SecretStore + Send + Sync>;
impl SecretStore for LocalStore {
    fn put(&self, id: Uuid, bytes: &[u8]) -> Result<()> {
        (**self).put(id, bytes)
    }
    fn read(&self, id: Uuid) -> Result<Zeroizing<Vec<u8>>> {
        (**self).read(id)
    }
    fn remove(&self, id: Uuid) -> Result<()> {
        (**self).remove(id)
    }
}
