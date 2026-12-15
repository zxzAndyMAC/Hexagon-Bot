use super::*;
pub(super) struct Target {
    pub(super) endpoint: String,
    pub(super) protocol: Protocol,
    pub(super) key: Option<Uuid>,
    pub(super) rev: SafeU64,
    pub(super) draft: Option<CredentialEnrollmentChallenge>,
    pub(super) saved: bool,
    pub(super) state: ServiceKeyState,
    pub(super) enabled: bool,
}
impl Target {
    pub(super) fn committed(db: &Connection, id: &ServiceId) -> Result<Self> {
        let v = get(db, id)?;
        let key = key(db, id)?;
        if (v.key_state == ServiceKeyState::LocalNoKey) != key.is_none() {
            return Err(Error::Denied);
        }
        Ok(Self {
            endpoint: v.endpoint_display,
            protocol: v.protocol,
            key,
            rev: v.rev,
            draft: None,
            saved: true,
            state: v.key_state,
            enabled: v.enabled,
        })
    }

    pub(super) fn load(k: &Kernel, s: &Session, id: &str) -> Result<Self> {
        let app = k.gate.application(s)?;
        let draft = {
            let drafts = k.drafts.lock().map_err(|_| Error::Stopped)?;
            drafts
                .get(id)
                .map(|d| -> Result<_> {
                    d.check(app)?;
                    let (key, state) = if d.input.local_no_key {
                        (None, ServiceKeyState::LocalNoKey)
                    } else if let Some((key, state)) = &d.retained {
                        (Some(*key), state.clone())
                    } else {
                        let (key, fingerprint_redacted) =
                            k.service_key(s, d.challenge.as_ref().ok_or(Error::Denied)?, false)?;
                        (
                            Some(key),
                            ServiceKeyState::Stored {
                                fingerprint_redacted,
                            },
                        )
                    };
                    Ok((
                        Self {
                            endpoint: d.prepared.endpoint_preview.clone(),
                            protocol: d.input.protocol,
                            key,
                            rev: d.rev.unwrap_or(SafeU64::from_u32(1)),
                            draft: d.challenge.clone(),
                            saved: false,
                            state,
                            enabled: true,
                        },
                        d.target.clone(),
                    ))
                })
                .transpose()?
        };
        if let Some((mut draft, target)) = draft {
            if let Some(target) = target {
                let rev = draft.rev;
                draft.enabled = k.store.db.call(move |db| {
                    let v = get(db, &target)?;
                    require(v.rev == rev)?;
                    Ok(v.enabled)
                })?;
            }
            return Ok(draft);
        }
        let id = ServiceId::new(id);
        k.store.db.call(move |db| Self::committed(db, &id))
    }
    pub(super) fn binding(
        &self,
        k: &Kernel,
        s: &Session,
    ) -> Result<(CatalogBinding, hex_core::SecretRedactor)> {
        self.catalog(&k.providers, |key| {
            k.vault
                .read_at(&crate::platform::Host::new(&k.gate, s), key)
        })
    }
    pub(super) fn catalog(
        &self,
        providers: &Providers,
        read: impl FnOnce(Uuid) -> Result<zeroize::Zeroizing<Vec<u8>>>,
    ) -> Result<(CatalogBinding, hex_core::SecretRedactor)> {
        if !providers.dynamic() {
            return Err(Error::Denied);
        }
        let api = api(self.protocol)?;
        let urls = provider_url::preview(api, &self.endpoint).map_err(|_| Error::Invalid)?;
        let mut guard = hex_core::SecretRedactor::new();
        let binding = if let Some(key) = self.key {
            let raw = read(key)?;
            let secret = std::str::from_utf8(&raw).map_err(|_| Error::Denied)?;
            guard.register_canary(secret);
            CatalogBinding::https(api, &self.endpoint, &urls.models, secret.to_owned())
        } else {
            CatalogBinding::loopback(api, &self.endpoint, &urls.models)
        }
        .map_err(|_| Error::Denied)?;
        Ok((binding, guard))
    }
    pub(super) fn checkpoint(
        &self,
        k: &Kernel,
        s: &Session,
        id: &str,
        list: Option<&[ModelDescriptor]>,
        test: Option<ServiceTestState>,
    ) -> Result<SafeU64> {
        let app = k.gate.application(s)?;
        if !self.saved {
            let mut drafts = k.drafts.lock().map_err(|_| Error::Stopped)?;
            let d = drafts.get_mut(id).ok_or(Error::Denied)?;
            d.check(app)?;
            require(d.challenge == self.draft)?;
            if let Some(list) = list {
                d.models = list.to_vec();
            }
            if let Some(test) = test {
                d.test = test;
            }
            return Ok(self.rev);
        }
        let list = list.map(<[_]>::to_vec);
        let id = ServiceId::new(id);
        let rev = self.rev;
        write(k, move |db| {
            let mut v = revision(db, &id, rev)?;
            if let Some(list) = list {
                save_models(db, &v, &list)?;
                v.model_count = list.len() as u32;
                v.test_state = ServiceTestState::Untested;
            }
            let kind = if let Some(test) = test {
                v.test_state = test;
                ServiceChangeKind::Tested
            } else {
                ServiceChangeKind::Updated
            };
            publish(db, &v, kind)?;
            Ok(v.rev)
        })
    }
}
