use crate::{
    Error, Result,
    platform::{self, Host},
};
use hex_core::{
    LeaseInvalidation, SecretLease, SecretLeaseEpoch, SecretRedactor, SecretRef,
    SecretRefResolverGate, SecretRefScheme, SecretRefUri,
};
use std::{
    collections::HashMap,
    os::unix::{ffi::OsStringExt, fs::MetadataExt},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Condvar, Mutex},
    time::Instant,
};
use zeroize::Zeroizing;

pub trait Provider: Sync {
    fn read(&self, reference: SecretRefUri<'_>) -> Result<Zeroizing<Vec<u8>>>;
}

pub struct OnePasswordCliProvider;
impl OnePasswordCliProvider {
    pub fn trusted(path: &Path) -> Result<PathBuf> {
        if !["/opt/homebrew/bin/op", "/usr/local/bin/op"]
            .iter()
            .any(|p| path.as_os_str() == Path::new(p).as_os_str())
        {
            return Err(Error::Denied);
        }
        let canon = path.canonicalize()?;
        let m = canon.metadata()?;
        if canon != path
            || !m.is_file()
            || m.mode() & 0o111 == 0
            || m.mode() & 0o022 != 0
            || !(m.uid() == 0 || m.uid() == nix::unistd::geteuid().as_raw())
        {
            return Err(Error::Denied);
        }
        Ok(canon)
    }
}
impl Provider for OnePasswordCliProvider {
    fn read(&self, reference: SecretRefUri<'_>) -> Result<Zeroizing<Vec<u8>>> {
        if reference.scheme() != SecretRefScheme::OnePassword {
            return Err(Error::Denied);
        }
        let exe = ["/opt/homebrew/bin/op", "/usr/local/bin/op"]
            .iter()
            .find_map(|s| Self::trusted(Path::new(s)).ok())
            .ok_or(Error::Denied)?;
        let mut cmd = Command::new(exe);
        cmd.env_clear()
            .current_dir("/")
            .env("PATH", "/usr/bin:/bin")
            .arg("read")
            .arg("--no-newline")
            .arg(reference.as_str());
        for key in ["HOME", "OP_SERVICE_ACCOUNT_TOKEN"] {
            if let Some(v) = std::env::var_os(key) {
                cmd.env(key, v);
            }
        }
        let mut value = Zeroizing::new(Vec::with_capacity(65536));
        super::run_child(cmd, false, 60, |chunk| {
            if chunk.len() + value.len() > 65536 {
                return Err(Error::Denied);
            }
            value.extend_from_slice(chunk);
            Ok(())
        })?;
        Ok(value)
    }
}
pub struct HostProviders<'a>(pub &'a crate::auth::AuthGate, pub &'a crate::auth::Session);
impl Provider for HostProviders<'_> {
    fn read(&self, reference: SecretRefUri<'_>) -> Result<Zeroizing<Vec<u8>>> {
        let (_, key) = reference.as_str().split_once("://").ok_or(Error::Invalid)?;
        match reference.scheme() {
            SecretRefScheme::OnePassword => OnePasswordCliProvider.read(reference),
            SecretRefScheme::EnvVar => Ok(Zeroizing::new(
                std::env::var_os(key).ok_or(Error::Denied)?.into_vec(),
            )),
            SecretRefScheme::Keychain => platform::keychain().read_at(
                &Host::new(self.0, self.1),
                key.parse().map_err(|_| Error::Denied)?,
            ),
        }
    }
}

struct Lease {
    token: SecretLease,
    expires: u64,
    value: Zeroizing<Vec<u8>>,
}
#[derive(Default)]
struct State {
    epoch: SecretLeaseEpoch,
    timer: bool,
    // None means exactly one worker owns the read.
    entries: HashMap<String, Option<Lease>>,
    redactor: SecretRedactor,
}
impl State {
    fn expire(&mut self, now: u64) {
        let count = self.entries.len();
        self.entries
            .retain(|_, v| v.as_ref().is_none_or(|l| self.epoch.accepts(&l.token, now)));
        if count != self.entries.len() {
            self.redactor = SecretRedactor::new();
            for lease in self.entries.values().flatten() {
                if let Ok(s) = std::str::from_utf8(&lease.value) {
                    self.redactor.register_canary(s)
                }
            }
        }
    }
}

/// One registry per authenticated principal. Only verified, issuer-bound references enter the cache.
pub struct SecretProviderRegistry<P: Provider> {
    gate: SecretRefResolverGate,
    provider: P,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    state: Arc<Mutex<State>>,
    wake: Arc<Condvar>,
}
impl<P: Provider> SecretProviderRegistry<P> {
    pub fn new(gate: SecretRefResolverGate, provider: P) -> Self {
        let start = Instant::now();
        Self::with_clock(gate, provider, move || start.elapsed().as_millis() as u64)
    }
    pub fn with_clock(
        gate: SecretRefResolverGate,
        provider: P,
        clock: impl Fn() -> u64 + Send + Sync + 'static,
    ) -> Self {
        Self {
            gate,
            provider,
            clock: Arc::new(clock),
            state: Arc::default(),
            wake: Arc::default(),
        }
    }
    // Expire idle secrets even when the provider receives no further calls.
    fn arm(&self, st: &mut State) -> Result<()> {
        if st.timer {
            return Ok(());
        }
        let state = self.state.clone();
        let wake = self.wake.clone();
        let clock = self.clock.clone();
        std::thread::Builder::new()
            .name("secret-expiry".into())
            .spawn(move || {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    let now = clock();
                    guard.expire(now);
                    let Some(next) = guard.entries.values().flatten().map(|l| l.expires).min()
                    else {
                        guard.timer = false;
                        break;
                    };
                    let wait = std::time::Duration::from_millis(next.saturating_sub(now).max(1));
                    guard = wake
                        .wait_timeout(guard, wait)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
            })?;
        st.timer = true;
        Ok(())
    }
    pub fn zero_all_leases(&self, reason: LeaseInvalidation) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.epoch.invalidate(reason);
        st.entries.clear();
        st.redactor = SecretRedactor::new();
        self.wake.notify_all();
    }
    pub(crate) fn status(&self) -> Result<(u64, [u32; 3])> {
        let mut st = self.state.lock().map_err(|_| Error::Stopped)?;
        st.expire((self.clock)());
        let mut count = [0; 3];
        for (uri, entry) in &st.entries {
            if entry.is_some() {
                count[if uri.starts_with("op://") {
                    1
                } else if uri.starts_with("env://") {
                    2
                } else {
                    0
                }] += 1;
            }
        }
        Ok((st.epoch.current(), count))
    }
    pub fn lease_count(&self) -> Result<usize> {
        let mut st = self.state.lock().map_err(|_| Error::Stopped)?;
        st.expire((self.clock)());
        Ok(st.entries.values().flatten().count())
    }
    pub fn redactor(&self) -> Result<SecretRedactor> {
        let mut st = self.state.lock().map_err(|_| Error::Stopped)?;
        st.expire((self.clock)());
        Ok(st.redactor.clone())
    }
    pub fn resolve<T>(
        &self,
        reference: &SecretRef,
        use_once: impl FnOnce(&[u8]) -> T,
    ) -> Result<T> {
        let slot = self
            .gate
            .verify_for_last_hop(reference)
            .map_err(|_| Error::Denied)?;
        let key = slot.redacted_label();
        let parsed = SecretRefUri::parse(key)
            .filter(|v| v.scheme() == slot.scheme())
            .ok_or(Error::Denied)?;
        let mut st = self.state.lock().map_err(|_| Error::Stopped)?;
        let now = (self.clock)();
        st.expire(now);
        let token = st.epoch.begin(now);
        if st.entries.contains_key(key) {
            while matches!(st.entries.get(key), Some(None)) {
                st = self.wake.wait(st).map_err(|_| Error::Stopped)?;
                if !st.epoch.accepts(&token, (self.clock)()) {
                    return Err(Error::Stale);
                }
            }
            let lease = st
                .entries
                .get(key)
                .and_then(Option::as_ref)
                .ok_or(Error::Denied)?;
            if !st.epoch.accepts(&lease.token, (self.clock)()) {
                return Err(Error::Stale);
            }
            let bytes = lease.value.clone();
            drop(st);
            return Ok(use_once(&bytes));
        }
        st.entries.insert(key.into(), None);
        drop(st);
        let read = std::thread::scope(|scope| -> Result<_> {
            std::thread::Builder::new()
                .name("secret-provider".into())
                .spawn_scoped(scope, || self.provider.read(parsed))?
                .join()
                .map_err(|_| Error::Stopped)?
        });
        let mut st = self.state.lock().map_err(|_| Error::Stopped)?;
        if !st.epoch.accepts(&token, (self.clock)()) {
            if st.epoch.accepts(&token, now) {
                st.entries.remove(key);
                self.wake.notify_all();
            }
            return Err(Error::Stale);
        }
        st.entries.remove(key);
        self.wake.notify_all();
        let bytes = read?;
        let text = std::str::from_utf8(&bytes).map_err(|_| Error::Denied)?;
        if text.is_empty() || text.len() > 65536 || text.contains('\0') {
            return Err(Error::Denied);
        }
        let expires = now
            .checked_add(hex_core::SECRET_LEASE_MS)
            .ok_or(Error::Invalid)?;
        self.arm(&mut st)?;
        st.redactor.register_canary(text);
        st.entries.insert(
            key.into(),
            Some(Lease {
                token,
                expires,
                value: bytes.clone(),
            }),
        );
        drop(st);
        Ok(use_once(&bytes))
    }
}

impl<P: Provider> Drop for SecretProviderRegistry<P> {
    fn drop(&mut self) {
        self.zero_all_leases(LeaseInvalidation::Sleep);
    }
}
