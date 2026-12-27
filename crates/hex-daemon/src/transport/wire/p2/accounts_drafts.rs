use super::*;
use crate::{
    auth::{AppKey, AuthGate, EntropySource},
    p2::{
        account_router::{self as router, AccountRouter},
        secret_providers::*,
        shadow_precompact::ShadowSession,
    },
};
use hex_core as h;
use zeroize::Zeroizing;

pub(super) struct Source(AuthGate, Session);
impl Provider for Source {
    fn read(&self, r: h::SecretRefUri<'_>) -> Result<Zeroizing<Vec<u8>>> {
        HostProviders(&self.0, &self.1).read(r)
    }
}
pub(in crate::transport::wire) struct Secrets {
    pub(super) registry: SecretProviderRegistry<Source>,
    issuer: h::SecretRefIssuer,
    last: Mutex<Option<(SecretLeaseZeroizeReason, SafeU64)>>,
}
impl Secrets {
    pub(super) fn new(gate: AuthGate, key: [u8; 32]) -> Result<Self> {
        let challenge = gate.challenge()?;
        let proof = AppKey::new(key).prove(challenge.bytes());
        let session = gate.accept(challenge, &proof)?;
        let mut entropy = EntropySource(true);
        let (issuer, resolver) = h::SecretRefPair::bootstrap(&mut entropy);
        require(entropy.0)?;
        Ok(Self {
            registry: SecretProviderRegistry::new(resolver, Source(gate, session)),
            issuer,
            last: Default::default(),
        })
    }
    pub(super) fn clear(&self, reason: SecretLeaseZeroizeReason) -> Result<()> {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        self.registry.zero_all_leases(match reason {
            SecretLeaseZeroizeReason::Sleep => h::LeaseInvalidation::Sleep,
            SecretLeaseZeroizeReason::ScreenLocked => h::LeaseInvalidation::ScreenLocked,
        });
        *last = Some((reason, now()?));
        Ok(())
    }
    pub(in crate::transport::wire) fn resolve(&self, uri: &str) -> Result<Zeroizing<Vec<u8>>> {
        let reference = h::SecretRefUri::parse(uri)
            .ok_or(Error::Denied)?
            .mint(&self.issuer)
            .map_err(|_| Error::Denied)?;
        self.registry
            .resolve(&reference, |b| Zeroizing::new(b.to_vec()))
    }
}
impl State {
    pub(in crate::transport::wire) fn redactor(&self) -> Result<h::SecretRedactor> {
        self.secrets
            .get()
            .map_or_else(|| Ok(h::SecretRedactor::new()), |s| s.registry.redactor())
    }
}

fn provider(uri: &str) -> Result<SecretProviderKind> {
    Ok(
        match h::SecretRefUri::parse(uri).ok_or(Error::Denied)?.scheme() {
            h::SecretRefScheme::Keychain => SecretProviderKind::Keychain,
            h::SecretRefScheme::EnvVar => SecretProviderKind::EnvAllowlist,
            h::SecretRefScheme::OnePassword => SecretProviderKind::OnePasswordCli,
        },
    )
}

fn profiles(db: &Connection, filter: Option<&str>) -> Result<Vec<AccountProfileView>> {
    let mut q=db.prepare("SELECT account_id,provider,display_label,secret_ref,cli_home_rel,priority,enabled,health_state,cooldown_until_ms,updated_at_ms FROM account_profiles WHERE ?1 IS NULL OR provider=?1 ORDER BY priority,account_id LIMIT 64")?;
    let mut rows = q.query([filter])?;
    let mut profiles = vec![];
    while let Some(r) = rows.next()? {
        let uri: String = r.get(3)?;
        let cooldown_until_ms = r
            .get::<_, Option<i64>>(8)?
            .map(|t| safe(t as u64))
            .transpose()?;
        let health = match r.get::<_, String>(7)?.as_str() {
            "healthy" => AccountHealth::Healthy,
            "soft_warn" => AccountHealth::SoftWarn { remaining_bps: 0 },
            "cooldown" => AccountHealth::CooldownUntil {
                until_ms: cooldown_until_ms.ok_or(Error::Invalid)?,
            },
            _ => AccountHealth::Exhausted,
        };
        profiles.push(AccountProfileView {
            account_id: r.get(0)?,
            provider: r.get(1)?,
            display_label: r.get(2)?,
            secret_ref: SecretRefView {
                provider: provider(&uri)?,
                redacted_label: uri.split_once("://").ok_or(Error::Denied)?.0.into(),
                uri,
            },
            cli_home_rel: r.get(4)?,
            priority: r.get(5)?,
            enabled: r.get(6)?,
            health,
            cooldown_until_ms,
            updated_at_ms: safe(r.get::<_, i64>(9)? as u64)?,
        });
    }
    Ok(profiles)
}
pub(super) fn query(k: &Kernel, q: Q) -> Result<R> {
    match q {
        Q::ListAccountProfiles { provider } => k.store.db.call(move |db| {
            Ok(R::AccountProfileList {
                profiles: profiles(db, provider.as_deref())?,
            })
        }),
        Q::GetSecretProviderStatus => {
            let secrets = k.store.p2.secrets.get().ok_or(Error::Stopped)?;
            let last = *secrets.last.lock().map_err(|_| Error::Stopped)?;
            let (epoch, counts) = secrets.registry.status()?;
            use SecretProviderKind::*;
            let op = ["/opt/homebrew/bin/op", "/usr/local/bin/op"]
                .iter()
                .any(|p| OnePasswordCliProvider::trusted(Path::new(p)).is_ok());
            let providers = [
                (Keychain, cfg!(target_os = "macos")),
                (OnePasswordCli, op),
                (EnvAllowlist, true),
            ]
            .into_iter()
            .zip(counts)
            .map(|((provider, available), active_lease_count)| {
                Ok(SecretProviderStatusEntry {
                    provider,
                    available,
                    active_lease_count,
                    lease_epoch: safe(epoch)?,
                    last_zeroize_reason: last.map(|v| v.0),
                    last_zeroized_at_ms: last.map(|v| v.1),
                })
            })
            .collect::<Result<_>>()?;
            Ok(R::SecretProviderStatus { providers })
        }
        Q::PreviewAccountSwitch {
            session_id,
            bot_id,
            target_account_id,
        } => {
            let (_, preview, _, _) = preview(k, session_id, bot_id, target_account_id)?;
            Ok(R::AccountSwitchPreview { preview })
        }
        _ => Err(Error::Invalid),
    }
}

fn preview(
    k: &Kernel,
    session_id: SessionId,
    bot_id: BotId,
    target: String,
) -> Result<(AccountRouter, AccountSwitchPreview, u64, String)> {
    let providers = k.providers.clone();
    k.store.db.call(move|db|{
        let session=ShadowSession{session_id:session_id.to_string(),bot_id:bot_id.to_string()};
        let anchor=session.anchor(db)?;
        require(!context::epochs::has_in_flight_blocker(db,&session_id,&bot_id)?)?;
        let epoch_no=context::epochs::active_for_bot(db,&session_id,&bot_id)?.epoch_no.into();
        let (provider,uri):(String,String)=db.query_row("SELECT provider,secret_ref FROM account_profiles WHERE account_id=? AND enabled=1",[&target],|r|Ok((r.get(0)?,r.get(1)?)))?;
        let current:String=db.query_row("SELECT account_id FROM account_profiles WHERE provider=? AND enabled=1 ORDER BY priority,account_id LIMIT 1",[&provider],|r|r.get(0))?;
        let (tokens,backend)=db.query_row("SELECT max(prefix_tokens,coalesce(cache_read,0)+coalesce(cache_creation,0)),backend_id FROM temp.context_cache WHERE session=?",[session_id.as_str()],|r|Ok((r.get::<_,i64>(0)? as u64,r.get::<_,String>(1)?))).optional()?.unwrap_or_default();
        let rate=if tokens==0{0}else{
            let route=providers.route(&BackendId::new(backend)).ok_or(Error::Denied)?;
            if route.native().is_some(){0}else{route.charge(&providers,false,0,0)?.1.ok_or(Error::Denied)?.input_micro_usd_per_1m}
        };
        let router=AccountRouter::bind(db,h::EpochAccount{session_id:session_id.as_str().parse().map_err(|_|Error::Invalid)?,bot_id:bot_id.as_str().parse().map_err(|_|Error::Invalid)?,epoch_no,account_id:&current,provider:&provider,anchor})?;
        let (decision,digest)=router.preview(db,&target,tokens,rate)?;
        let h::AccountSwitchDecision::RequireUserConfirm{est_cache_rebuild_tokens,est_cost_microusd}=decision else{return Err(Error::Invalid)};
        let has_shadow_draft=db.query_row("SELECT EXISTS(SELECT 1 FROM shadow_compaction_drafts WHERE session_id=? AND bot_id=? AND source_through_seq=? AND workspace_generation=? AND plan_fingerprint=?)",params![session.session_id,session.bot_id,anchor.source_through_seq as i64,anchor.workspace_generation as i64,anchor.approved_plan_fp.to_hex()],|r|r.get(0))?;
        let preview=AccountSwitchPreview{session_id,bot_id,from_account_id:router.account().into(),to_account_id:target,requires_user_confirm:true,est_cache_rebuild_tokens:safe(est_cache_rebuild_tokens)?,est_cost_microusd:safe(est_cost_microusd)?,has_shadow_draft,action_digest:Some(Sha256Hex::new(digest.to_hex()))};
        Ok((router,preview,rate,uri))
    })
}

pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    match c {
        C::UpsertAccountProfile { profile: p } => {
            clean_display_label(&p.display_label, MAX_ACCOUNT_LABEL_BYTES)?;
            let red = k.store.p2.redactor()?;
            require(
                red.inspect(&p.display_label).is_ok()
                    && red.inspect(&p.account_id).is_ok()
                    && red.inspect(&p.provider).is_ok(),
            )?;
            require(
                provider(&p.secret_ref.uri)? == p.secret_ref.provider
                    && p.secret_ref.uri.len() <= MAX_SECRET_REF_URI_BYTES,
            )?;
            k.store.db.write(move |db| {
                let id = &p.account_id;
                let existing = db
                    .query_row(
                        "SELECT provider,secret_ref FROM account_profiles WHERE account_id=?",
                        [id],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                    )
                    .optional()?;
                if let Some((name, uri)) = existing {
                    require(name == p.provider && uri == p.secret_ref.uri)?;
                    db.execute("UPDATE account_profiles SET display_label=?,priority=?,updated_at_ms=? WHERE account_id=?",
                               params![p.display_label,p.priority,now()?.get() as i64,id])?;
                } else {
                    valid(profiles(db, None)?.len() < MAX_ACCOUNT_PROFILES)?;
                    router::register(
                        db, id, &p.provider, &p.display_label,
                        &p.secret_ref.uri, p.priority.into(), now()?.get(),
                    )?;
                }
                db.execute(
                    "UPDATE account_profiles SET enabled=? WHERE account_id=?",
                    params![p.enabled, id],
                )?;
                let profile = profiles(db, None)?
                    .into_iter()
                    .find(|p| &p.account_id == id)
                    .ok_or(Error::Stale)?;
                Ok(A::AccountProfileSaved { profile })
            })
        }
        C::DeleteAccountProfile { account_id } => {
            let result=k.store.db.write(move|db|{
                require(db.execute("DELETE FROM account_profiles WHERE account_id=?1 AND NOT EXISTS(SELECT 1 FROM wire_records w JOIN bot_context_epochs e ON w.id=e.session_id||'/'||e.bot_id||'/'||e.epoch_no WHERE w.kind='EpochAccount' AND json_extract(w.body,'$')=?1 AND e.status='active')",[&account_id])?==1)?;
                Ok(A::AccountProfileDeleted{account_id})
            })?;
            k.store
                .p2
                .secrets
                .get()
                .ok_or(Error::Stopped)?
                .registry
                .zero_all_leases(h::LeaseInvalidation::Sleep);
            Ok(result)
        }
        C::SwitchSessionAccount {
            session_id,
            bot_id,
            target_account_id,
            use_shadow_draft,
            host_approval_receipt_id: Some(receipt),
        } => {
            let (mut router, p, rate, uri) = preview(
                k,
                session_id.clone(),
                bot_id.clone(),
                target_account_id.clone(),
            )?;
            k.consume_account_switch(s, &receipt, &p, use_shadow_draft)?;
            let action_digest = p
                .action_digest
                .as_ref()
                .ok_or(Error::Denied)?
                .as_str()
                .parse()
                .map_err(|_| Error::Invalid)?;
            let subject = bot_id.as_str().parse().map_err(|_| Error::Invalid)?;
            let mut seed = EntropySource(true);
            let (issuer, verifier) = h::HumanApprovalPair::bootstrap(&mut seed);
            require(seed.0)?;
            let permit = issuer
                .issue_approval(h::HumanApprovalRequest {
                    subject,
                    action_digest,
                    fencing: None,
                    issued_at: h::LogicalTime::ZERO,
                    expires_at: h::LogicalTime::new(1),
                })
                .map_err(|_| Error::Denied)?;
            let approved = verifier
                .verify_and_consume(
                    permit,
                    &h::HumanApprovalVerifyCtx {
                        now: h::LogicalTime::ZERO,
                        expected_subject: subject,
                        expected_action_digest: action_digest,
                        expected_fencing: None,
                        min_revocation_epoch: 1,
                    },
                )
                .map_err(|_| Error::Denied)?;
            drop(
                k.store
                    .p2
                    .secrets
                    .get()
                    .ok_or(Error::Stopped)?
                    .resolve(&uri)?,
            );
            let result = k.store.db.call(move |db| {
                require(!context::epochs::has_in_flight_blocker(
                    db,
                    &session_id,
                    &bot_id,
                )?)?;
                let used_shadow_draft = use_shadow_draft && p.has_shadow_draft;
                router.confirm_with_draft(
                    db,
                    &target_account_id,
                    p.est_cache_rebuild_tokens.get(),
                    rate,
                    approved,
                    now()?.get(),
                    used_shadow_draft,
                )?;
                let new_epoch_no =
                    context::epochs::active_for_bot(db, &session_id, &bot_id)?.epoch_no;
                Ok(A::SessionAccountSwitched {
                    session_id,
                    bot_id,
                    account_id: target_account_id,
                    new_epoch_no,
                    used_shadow_draft,
                })
            })?;
            k.changes.notify();
            Ok(result)
        }
        _ => Err(Error::Denied),
    }
}

pub(in crate::transport::wire) fn cli_home(
    db: &Connection,
    sid: &SessionId,
    bid: &BotId,
    epoch: u32,
    protocol: hex_agent::live::NativeProtocol,
) -> Result<Option<String>> {
    use hex_agent::live::NativeProtocol::*;
    if !matches!(protocol, CodexAppServer | LegacyCodex | ClaudeStream) {
        return Ok(None);
    }
    let key = format!("{sid}/{bid}/{epoch}");
    let pair=db.query_row("SELECT account_id,cli_home_rel FROM wire_records JOIN account_profiles ON account_id=json_extract(body,'$') WHERE kind='EpochAccount' AND id=? AND enabled=1",[key],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?;
    pair.map(|(id, rel)| {
        require(rel == h::sha256(id.as_bytes()).to_hex())?;
        Ok(rel)
    })
    .transpose()
}

pub(in crate::transport::wire) fn bind(
    store: &Store,
    sid: &SessionId,
    bid: &BotId,
    provider: &'static str,
) -> Result<Option<(AccountRouter, String, h::ShadowAnchor)>> {
    let (sid, bid) = (sid.clone(), bid.clone());
    store.db.call(move|db|{
        let now=now()?.get() as i64;
        let Some(id)=db.query_row("SELECT account_id FROM account_profiles WHERE enabled=1 AND provider=? AND (health_state IN ('healthy','soft_warn') OR cooldown_until_ms<=?) ORDER BY priority,account_id LIMIT 1",params![provider,now],|r|r.get::<_,String>(0)).optional()? else{
            require(!db.query_row("SELECT EXISTS(SELECT 1 FROM account_profiles WHERE provider=? AND enabled=1)",[provider],|r|r.get::<_,bool>(0))?)?;
            return Ok(None)
        };
        let session=ShadowSession{session_id:sid.to_string(),bot_id:bid.to_string()};
        let anchor=session.checked_anchor(db,true)?;
        let epoch_no=context::epochs::active_for_bot(db,&sid,&bid)?.epoch_no.into();
        let router=AccountRouter::bind(db,h::EpochAccount{session_id:sid.as_str().parse().map_err(|_|Error::Invalid)?,bot_id:bid.as_str().parse().map_err(|_|Error::Invalid)?,epoch_no,account_id:&id,provider,anchor})?;
        let uri=db.query_row("SELECT secret_ref FROM account_profiles WHERE provider=? AND account_id=? AND enabled=1 AND secret_ref!='env://OP_SERVICE_ACCOUNT_TOKEN' AND (health_state IN ('healthy','soft_warn') OR cooldown_until_ms<=?)",params![provider,router.account(),now],|r|r.get(0))?;
        Ok(Some((router,uri,anchor)))
    })
}
pub(in crate::transport::wire) fn response(
    store: &Store,
    router: &mut AccountRouter,
    anchor: h::ShadowAnchor,
    status: u16,
    headers: &[(String, String)],
    local: bool,
) -> Result<Option<Zeroizing<String>>> {
    let mut db = connect(store)?;
    let current = router.account().to_owned();
    let headers: Vec<_> = headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let router::Route::Retry { account, .. } =
        router.response(&mut db, &current, status, &headers, now()?.get(), anchor)?
    else {
        return Ok(None);
    };
    if local {
        return Ok(Some(Zeroizing::new("fixture-only-canary".into())));
    }
    let uri:String=db.query_row("SELECT secret_ref FROM account_profiles WHERE account_id=? AND enabled=1 AND secret_ref!='env://OP_SERVICE_ACCOUNT_TOKEN'",[account],|r|r.get(0))?;
    let bytes = store
        .p2
        .secrets
        .get()
        .ok_or(Error::Stopped)?
        .resolve(&uri)?;
    Ok(Some(Zeroizing::new(
        std::str::from_utf8(&bytes)
            .map_err(|_| Error::Denied)?
            .into(),
    )))
}
