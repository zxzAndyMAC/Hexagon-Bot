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
pub(crate) const ERR_SEC_MISSING_ENTITLEMENT: i32 = -34018;
pub(crate) const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

trait KeychainBackend {
    fn put(&self, id: Uuid, bytes: &[u8], login: bool) -> std::result::Result<(), i32>;
    fn read(&self, id: Uuid, login: bool) -> std::result::Result<Vec<u8>, i32>;
    fn remove(&self, id: Uuid, login: bool) -> std::result::Result<(), i32>;
}

pub(crate) struct Protected;

fn protected_options(id: Uuid) -> PasswordOptions {
    let mut options = PasswordOptions::new_generic_password("dev.hexagon.daemon", &id.to_string());
    options.use_protected_keychain();
    options.set_access_synchronized(Some(false));
    options
}

fn login_options(id: Uuid) -> PasswordOptions {
    PasswordOptions::new_generic_password("dev.hexagon.daemon", &id.to_string())
}

struct MacOsKeychain;

impl KeychainBackend for MacOsKeychain {
    fn put(&self, id: Uuid, bytes: &[u8], login: bool) -> std::result::Result<(), i32> {
        let opts = if login {
            login_options(id)
        } else {
            protected_options(id)
        };
        set_generic_password_options(bytes, opts).map_err(|e| e.code())
    }
    fn read(&self, id: Uuid, login: bool) -> std::result::Result<Vec<u8>, i32> {
        let opts = if login {
            login_options(id)
        } else {
            protected_options(id)
        };
        generic_password(opts).map_err(|e| e.code())
    }
    fn remove(&self, id: Uuid, login: bool) -> std::result::Result<(), i32> {
        let opts = if login {
            login_options(id)
        } else {
            protected_options(id)
        };
        delete_generic_password_options(opts).map_err(|e| e.code())
    }
}

struct FallbackKeychain<K>(K);

impl<K: KeychainBackend> SecretStore for FallbackKeychain<K> {
    fn put(&self, id: Uuid, bytes: &[u8]) -> Result<()> {
        match self.0.put(id, bytes, false) {
            Ok(()) => Ok(()),
            Err(ERR_SEC_MISSING_ENTITLEMENT) => self
                .0
                .put(id, bytes, true)
                .map_err(|_| Error::KeychainUnavailable),
            Err(_) => Err(Error::KeychainUnavailable),
        }
    }
    fn read(&self, id: Uuid) -> Result<Zeroizing<Vec<u8>>> {
        let raw = match self.0.read(id, false) {
            Ok(v) => Ok(v),
            Err(ERR_SEC_MISSING_ENTITLEMENT | ERR_SEC_ITEM_NOT_FOUND) => self
                .0
                .read(id, true)
                .map_err(|_| Error::KeychainUnavailable),
            Err(_) => Err(Error::KeychainUnavailable),
        }?;
        Ok(Zeroizing::new(raw))
    }
    fn remove(&self, id: Uuid) -> Result<()> {
        match self.0.remove(id, false) {
            Ok(()) => Ok(()),
            Err(ERR_SEC_MISSING_ENTITLEMENT | ERR_SEC_ITEM_NOT_FOUND) => self
                .0
                .remove(id, true)
                .map_err(|_| Error::KeychainUnavailable),
            Err(_) => Err(Error::KeychainUnavailable),
        }
    }
}

impl SecretStore for Protected {
    fn put(&self, id: Uuid, bytes: &[u8]) -> Result<()> {
        FallbackKeychain(MacOsKeychain).put(id, bytes)
    }
    fn read(&self, id: Uuid) -> Result<Zeroizing<Vec<u8>>> {
        FallbackKeychain(MacOsKeychain).read(id)
    }
    fn remove(&self, id: Uuid) -> Result<()> {
        FallbackKeychain(MacOsKeychain).remove(id)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MockKeychain {
        protected_err: Option<i32>,
        login_err: Option<i32>,
        protected_calls: AtomicUsize,
        login_calls: AtomicUsize,
        login_data: Mutex<HashMap<Uuid, Vec<u8>>>,
    }

    impl MockKeychain {
        fn new(protected_err: Option<i32>, login_err: Option<i32>) -> Self {
            Self {
                protected_err,
                login_err,
                protected_calls: AtomicUsize::new(0),
                login_calls: AtomicUsize::new(0),
                login_data: Mutex::new(HashMap::new()),
            }
        }
    }

    impl KeychainBackend for &MockKeychain {
        fn put(&self, id: Uuid, bytes: &[u8], login: bool) -> std::result::Result<(), i32> {
            if !login {
                self.protected_calls.fetch_add(1, Ordering::AcqRel);
                if let Some(code) = self.protected_err {
                    return Err(code);
                }
                return Ok(());
            }
            self.login_calls.fetch_add(1, Ordering::AcqRel);
            if let Some(code) = self.login_err {
                return Err(code);
            }
            self.login_data
                .lock()
                .map_err(|_| -1)?
                .insert(id, bytes.to_vec());
            Ok(())
        }
        fn read(&self, id: Uuid, login: bool) -> std::result::Result<Vec<u8>, i32> {
            if !login {
                self.protected_calls.fetch_add(1, Ordering::AcqRel);
                if let Some(code) = self.protected_err {
                    return Err(code);
                }
                return Ok(b"protected-secret".to_vec());
            }
            self.login_calls.fetch_add(1, Ordering::AcqRel);
            if let Some(code) = self.login_err {
                return Err(code);
            }
            self.login_data
                .lock()
                .map_err(|_| -1)?
                .get(&id)
                .cloned()
                .ok_or(-25300)
        }
        fn remove(&self, id: Uuid, login: bool) -> std::result::Result<(), i32> {
            if !login {
                self.protected_calls.fetch_add(1, Ordering::AcqRel);
                if let Some(code) = self.protected_err {
                    return Err(code);
                }
                return Ok(());
            }
            self.login_calls.fetch_add(1, Ordering::AcqRel);
            if let Some(code) = self.login_err {
                return Err(code);
            }
            self.login_data
                .lock()
                .map_err(|_| -1)?
                .remove(&id)
                .map(|_| ())
                .ok_or(-25300)
        }
    }

    #[test]
    fn missing_entitlement_34018_falls_back_to_login_keychain_for_put_read_remove() -> Result<()> {
        let mock = MockKeychain::new(Some(ERR_SEC_MISSING_ENTITLEMENT), None);
        let store = FallbackKeychain(&mock);
        let id = Uuid::now_v7();
        let secret = b"sk-test-d78-fallback-secret-0123456789";

        store.put(id, secret)?;
        assert_eq!(mock.protected_calls.load(Ordering::Acquire), 1);
        assert_eq!(mock.login_calls.load(Ordering::Acquire), 1);

        let loaded = store.read(id)?;
        assert_eq!(&*loaded, secret);
        assert_eq!(mock.protected_calls.load(Ordering::Acquire), 2);
        assert_eq!(mock.login_calls.load(Ordering::Acquire), 2);

        store.remove(id)?;
        assert_eq!(mock.protected_calls.load(Ordering::Acquire), 3);
        assert_eq!(mock.login_calls.load(Ordering::Acquire), 3);
        Ok(())
    }

    #[test]
    fn missing_entitlement_with_login_failure_returns_keychain_unavailable_without_leaks()
    -> Result<()> {
        let mock = MockKeychain::new(Some(ERR_SEC_MISSING_ENTITLEMENT), Some(-25308));
        let store = FallbackKeychain(&mock);
        let id = Uuid::now_v7();
        let secret = "sk-super-secret-token-never-log-987654";

        let Err(err) = store.put(id, secret.as_bytes()) else {
            return Err(Error::Invalid);
        };
        assert!(matches!(err, Error::KeychainUnavailable));
        assert_eq!(mock.protected_calls.load(Ordering::Acquire), 1);
        assert_eq!(mock.login_calls.load(Ordering::Acquire), 1);

        let display = format!("{err}");
        let debug = format!("{err:?}");
        assert!(!display.contains(secret) && !debug.contains(secret));
        assert!(!display.contains(&id.to_string()) && !debug.contains(&id.to_string()));
        Ok(())
    }

    #[test]
    fn item_not_found_25300_falls_back_on_read_and_remove_but_never_on_put() -> Result<()> {
        let mock = MockKeychain::new(Some(ERR_SEC_ITEM_NOT_FOUND), None);
        let store = FallbackKeychain(&mock);
        let id = Uuid::now_v7();
        let secret = b"sk-test-d80-legacy-login-secret-0123456789";

        // `put` MUST NEVER fall back on -25300 (new writes on Developer ID builds stay in Data Protection).
        assert!(matches!(
            store.put(id, secret),
            Err(Error::KeychainUnavailable)
        ));
        assert_eq!(mock.protected_calls.load(Ordering::Acquire), 1);
        assert_eq!(mock.login_calls.load(Ordering::Acquire), 0);

        // Seed legacy login keychain entry and verify `read` + `remove` fall back cleanly.
        mock.login_data
            .lock()
            .map_err(|_| Error::Invalid)?
            .insert(id, secret.to_vec());

        let loaded = store.read(id)?;
        assert_eq!(&*loaded, secret);
        assert_eq!(mock.protected_calls.load(Ordering::Acquire), 2);
        assert_eq!(mock.login_calls.load(Ordering::Acquire), 1);

        store.remove(id)?;
        assert_eq!(mock.protected_calls.load(Ordering::Acquire), 3);
        assert_eq!(mock.login_calls.load(Ordering::Acquire), 2);

        // When also absent in login keychain, read/remove return KeychainUnavailable.
        assert!(matches!(store.read(id), Err(Error::KeychainUnavailable)));
        assert!(matches!(store.remove(id), Err(Error::KeychainUnavailable)));
        assert_eq!(mock.protected_calls.load(Ordering::Acquire), 5);
        assert_eq!(mock.login_calls.load(Ordering::Acquire), 4);
        Ok(())
    }

    #[test]
    fn lock_acl_and_cancel_errors_never_touch_login_keychain_and_fail_closed() {
        for status in [-25293, -25308, -25243, -128] {
            let mock = MockKeychain::new(Some(status), None);
            let store = FallbackKeychain(&mock);
            let id = Uuid::now_v7();

            assert!(matches!(
                store.put(id, b"secret"),
                Err(Error::KeychainUnavailable)
            ));
            assert!(matches!(store.read(id), Err(Error::KeychainUnavailable)));
            assert!(matches!(store.remove(id), Err(Error::KeychainUnavailable)));
            assert_eq!(
                mock.protected_calls.load(Ordering::Acquire),
                3,
                "status {status} should try protected keychain once per op"
            );
            assert_eq!(
                mock.login_calls.load(Ordering::Acquire),
                0,
                "INV-D80-03: status {status} MUST NEVER fall back to login keychain"
            );
        }
    }
}
