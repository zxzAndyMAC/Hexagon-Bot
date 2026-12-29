use super::*;
mod target;
use target::Target;
mod generation;
pub(super) mod images;
mod minimal;
mod warning;
use ModelServiceProtocol as Protocol;
use hex_agent::{Api, provider_loopback, provider_presets};
pub(super) use minimal::{events, minimal_binding};
pub(super) use warning::spend_warning;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS services(id TEXT PRIMARY KEY, body TEXT NOT NULL, key_ref TEXT);
        CREATE TABLE IF NOT EXISTS service_models(service TEXT NOT NULL, model TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(service,model));
        CREATE TABLE IF NOT EXISTS route_bindings(service TEXT NOT NULL, model TEXT NOT NULL, backend TEXT UNIQUE NOT NULL, PRIMARY KEY(service,model));
        CREATE TABLE IF NOT EXISTS background_utility_route(singleton INTEGER PRIMARY KEY CHECK(singleton=1), backend TEXT NOT NULL);")?;
    db.prepare("SELECT id,body,key_ref FROM services")?;
    db.prepare("SELECT m.body,r.backend FROM service_models m JOIN route_bindings r USING(service,model) LEFT JOIN background_utility_route b USING(backend)")?;
    Ok(())
}
pub(super) fn presets() -> Result<R> {
    let presets = provider_presets::presets()
        .map_err(|_| Error::Invalid)?
        .into_iter()
        .map(|p| {
            let category = if provider_loopback::is_loopback(&p.base_url) {
                ProviderPresetCategory::Local
            } else if p.protocols.is_empty() {
                ProviderPresetCategory::Specialized
            } else if matches!(p.id.as_str(), "openrouter" | "siliconflow") {
                ProviderPresetCategory::Aggregator
            } else {
                ProviderPresetCategory::Cloud
            };
            let protocol = match p.protocols.first() {
                Some(Api::AnthropicMessages) => Protocol::AnthropicMessages,
                Some(Api::OpenAiResponses) => Protocol::OpenAiResponses,
                Some(Api::OpenAiChat) | None => Protocol::OpenAiChat,
            };
            let mut models = p.sample_models;
            if !p.default_model.is_empty() && !models.contains(&p.default_model) {
                models.insert(0, p.default_model);
            }
            ProviderPresetView {
                id: p.id,
                name: if p.protocols.is_empty() {
                    format!("{} (Jev only, direct API unavailable)", p.name)
                } else {
                    p.name
                },
                protocol,
                default_base_url: p.base_url,
                brand_key: p.brand_key,
                category,
                docs_url: (!p.docs.is_empty()).then_some(p.docs),
                example_models: models,
            }
        })
        .collect();
    Ok(R::ProviderPresetList {
        revision: safe(1)?,
        presets,
    })
}
fn get(db: &Connection, id: &ServiceId) -> Result<ServiceView> {
    get_at(db, id, now()?)
}
fn get_at(db: &Connection, id: &ServiceId, at: SafeU64) -> Result<ServiceView> {
    use rusqlite::OptionalExtension;
    minimal::project_at(
        db,
        decode(
            db.query_row("SELECT body FROM services WHERE id=?", [id.as_str()], |r| {
                r.get(0)
            })
            .optional()?
            .ok_or(Error::Rpc(ErrorCode::NotFound))?,
        )?,
        at,
    )
}
pub(super) fn query(db: &Connection, q: Q) -> Result<R> {
    match q {
        Q::ListServices => {
            let mut stmt = db.prepare("SELECT body FROM services ORDER BY rowid")?;
            let services = stmt
                .query_map([], |row| row.get(0))?
                .map(|s| minimal::project(db, decode(s?)?))
                .collect::<Result<_>>()?;
            fit_frame_vec(services, |services| R::ServiceList { services })
        }
        Q::GetService { service_id } => Ok(R::ServiceDetail {
            service: get(db, &service_id)?,
        }),
        _ => Err(Error::Invalid),
    }
}
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
pub(in crate::transport) type Drafts = Mutex<HashMap<String, Draft>>;
pub(in crate::transport) struct Draft {
    app: uuid::Uuid,
    until: Instant,
    input: ServiceDraftInput,
    prepared: PreparedServiceDraft,
    rev: Option<SafeU64>,
    target: Option<ServiceId>,
    retained: Option<(Uuid, ServiceKeyState)>,
    challenge: Option<CredentialEnrollmentChallenge>,
    models: Vec<ModelDescriptor>,
    test: ServiceTestState,
}
use hex_agent::{
    live::{CatalogBinding, DiscoveryError, TurnCancel},
    provider_url,
};
use rusqlite::params;
use uuid::Uuid;

pub(super) fn api(p: Protocol) -> Result<Api> {
    match p {
        Protocol::OpenAiChat => Ok(Api::OpenAiChat),
        Protocol::OpenAiResponses => Ok(Api::OpenAiResponses),
        Protocol::AnthropicMessages => Ok(Api::AnthropicMessages),
        Protocol::GeminiNative => Err(Error::Rpc(ErrorCode::Unsupported)),
    }
}
fn prepare(
    k: &Kernel,
    s: &Session,
    mut input: ServiceDraftInput,
    rev: Option<SafeU64>,
    target: Option<ServiceId>,
) -> Result<A> {
    let app = k.gate.application(s)?;
    clean_service_name(&input.name, 128)?;
    hex_core::SecretRedactor::new()
        .inspect(&input.base_url)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
    valid(
        input.name.len() <= 128
            && !input.name.trim().is_empty()
            && !input.name.chars().any(char::is_control),
    )?;
    let api = api(input.protocol)?;
    let urls = provider_url::preview(api, &input.base_url).map_err(|_| Error::Invalid)?;
    let local = provider_loopback::is_loopback(&urls.inference);
    if local != input.local_no_key || (local && !urls.inference.starts_with("http://")) {
        return Err(Error::Denied);
    }
    input.brand_key = if let Some(id) = &input.preset_id {
        let p = provider_presets::presets()
            .map_err(|_| Error::Invalid)?
            .into_iter()
            .find(|p| p.id == *id)
            .ok_or(Error::Invalid)?;
        if !p.protocols.contains(&api) {
            return Err(Error::Rpc(ErrorCode::BackendUnavailable));
        }
        Some(p.brand_key)
    } else {
        Some("neutral".into())
    };
    valid(rev.is_some() == target.is_some())?;
    let mut retained = None;
    let mut existing = vec![];
    let mut test = ServiceTestState::Untested;
    if let Some(id) = target.clone() {
        let (v, key, models) = k.store.db.call(move |db| {
            let old = get(db, &id)?;
            require(Some(old.rev) == rev)?;
            Ok((old, key(db, &id)?, models(db, &id)?))
        })?;
        if v.endpoint_display == urls.inference && v.protocol == input.protocol {
            existing = models;
            if !matches!(v.test_state, ServiceTestState::Verified { .. }) {
                test = v.test_state;
            }
            if !local && matches!(v.key_state, ServiceKeyState::Stored { .. }) {
                retained = Some((key.ok_or(Error::Denied)?, v.key_state));
            }
        }
    }
    let prepared = PreparedServiceDraft {
        draft_id: fresh().into(),
        endpoint_preview: urls.inference,
        protocol: input.protocol,
        requires_credential_enrollment: !local && retained.is_none(),
        expires_at_ms: now()?.checked_add(300000).ok_or(Error::Invalid)?,
    };
    let mut drafts = k.drafts.lock().map_err(|_| Error::Stopped)?;
    drafts.retain(|_, d| d.until > Instant::now());
    valid(drafts.len() < 64)?;
    drafts.insert(
        prepared.draft_id.to_string(),
        Draft {
            app,
            until: Instant::now() + Duration::from_secs(300),
            input,
            prepared: prepared.clone(),
            rev,
            target,
            retained,
            challenge: None,
            models: existing,
            test,
        },
    );
    Ok(A::ServicePrepared { prepared })
}
impl Draft {
    fn check(&self, app: Uuid) -> Result<()> {
        if self.app != app || self.until <= Instant::now() || now()? >= self.prepared.expires_at_ms
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
}
fn begin(k: &Kernel, s: &Session, id: ServiceDraftId) -> Result<A> {
    let mut drafts = k.drafts.lock().map_err(|_| Error::Stopped)?;
    let d = drafts.get_mut(id.as_str()).ok_or(Error::Denied)?;
    d.check(k.gate.application(s)?)?;
    if d.input.local_no_key {
        return Err(Error::Denied);
    }
    if let Some(old) = d.challenge.take() {
        k.drop_enrollment(s, old.credential_receipt_id.as_str())?;
    }
    let challenge = CredentialEnrollmentChallenge {
        credential_receipt_id: fresh().into(),
        draft_id: id,
        keychain_service: "dev.hexagon.daemon".into(),
        endpoint_preview: d.prepared.endpoint_preview.clone(),
        protocol: d.input.protocol,
        rev_binding: d.rev.unwrap_or(SafeU64::from_u32(1)),
        expires_at_ms: d.prepared.expires_at_ms,
    };
    k.enroll(
        s,
        challenge.credential_receipt_id.as_str(),
        receipts::digest(&challenge)?,
        challenge.expires_at_ms,
    )?;
    d.retained = None;
    d.challenge = Some(challenge.clone());
    d.models.clear();
    d.test = ServiceTestState::Untested;
    Ok(A::CredentialEnrollmentStarted { challenge })
}
fn key(db: &Connection, id: &ServiceId) -> Result<Option<Uuid>> {
    db.query_row(
        "SELECT key_ref FROM services WHERE id=?",
        [id.as_str()],
        |r| r.get::<_, Option<String>>(0),
    )?
    .map(|s| s.parse().map_err(|_| Error::Denied))
    .transpose()
}
pub(super) fn verify_service(
    db: &Connection,
    view: &ServiceView,
    id: &BackendId,
    model: &str,
    background: bool,
    expected_key: Option<Uuid>,
    at: SafeU64,
) -> Result<()> {
    let mut current = get_at(db, &view.id, at)?;
    let local = view.key_state == ServiceKeyState::LocalNoKey;
    if local {
        // Local, keyless inference never relies on a paid-generation proof.
        current.test_state = view.test_state.clone();
    } else if background {
        if !matches!(&current.test_state, ServiceTestState::Verified { .. }) {
            return Err(Error::Denied);
        }
    } else {
        if !matches!(current.key_state, ServiceKeyState::Stored { .. }) {
            return Err(Error::Denied);
        }
        if matches!(
            current.test_state,
            ServiceTestState::Failed {
                code: ErrorCode::Unauthorized,
                ..
            }
        ) {
            return Err(Error::Rpc(ErrorCode::Unauthorized));
        }
        hex_agent::live::HttpBinding::https(
            api(current.protocol)?,
            &current.endpoint_display,
            "check".into(),
        )
        .map_err(|_| Error::Denied)?;
    }
    require(
        view.enabled
            && current == *view
            && local == expected_key.is_none()
            && expected_key == key(db, &view.id)?,
    )?;
    require(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM route_bindings r JOIN service_models m USING(service,model)
        WHERE r.service=? AND r.model=? AND r.backend=? AND json_extract(m.body,'$.id')=r.model
        AND (NOT ? OR EXISTS(SELECT 1 FROM background_utility_route b WHERE b.backend=r.backend)))",
        params![view.id.as_str(), model, id.as_str(), background],
        |row| row.get(0),
    )?)
}

pub(super) fn mark_auth_failed(
    db: &Connection,
    service_id: &ServiceId,
    at: SafeU64,
) -> Result<bool> {
    use rusqlite::OptionalExtension;
    let Some(raw) = db
        .query_row(
            "SELECT body FROM services WHERE id=?",
            [service_id.as_str()],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    else {
        return Ok(false);
    };
    let mut v: ServiceView = decode(raw)?;
    if !matches!(v.key_state, ServiceKeyState::Stored { .. }) {
        return Ok(false);
    }
    v.test_state = ServiceTestState::Failed {
        checked_at_ms: at,
        code: ErrorCode::Unauthorized,
        summary: "Authentication rejected (401/403)".into(),
    };
    v.rev = next(v.rev)?;
    publish(db, &v, ServiceChangeKind::Tested)?;
    Ok(true)
}
fn models(db: &Connection, id: &ServiceId) -> Result<Vec<ModelDescriptor>> {
    let mut q = db.prepare("SELECT body FROM service_models WHERE service=? ORDER BY rowid")?;
    q.query_map([id.as_str()], |r| r.get(0))?
        .map(|r| decode(r?))
        .collect()
}
fn save_models(db: &Connection, v: &ServiceView, list: &[ModelDescriptor]) -> Result<()> {
    if v.is_image_generation {
        let route = settings::load(db)?
            .image_generation_route
            .ok_or(Error::Denied)?;
        if !(route.service_id == v.id && list.iter().any(|m| m.id == route.model_id)) {
            return Err(Error::Public(
                ErrorCode::Conflict,
                "Cannot delete or remove models from this service because it is assigned as the image generation route. Clear or reassign the image generation route first.",
            ));
        }
    }
    db.execute(
        "DELETE FROM service_models WHERE service=?",
        [v.id.as_str()],
    )?;
    let mut identity = ServicePool::find(db, &v.id)?.unwrap_or_else(|| ServicePool {
        service: v.id.clone(),
        models: Default::default(),
    });
    identity
        .models
        .retain(|name, _| list.iter().any(|m| m.id == *name));
    for m in list {
        // A legacy service-level sample has an unambiguous owner only at single-model creation.
        identity.models.entry(m.id.clone()).or_insert_with(|| {
            if v.rev.get() == 1 && list.len() == 1 {
                v.id.to_string()
            } else {
                fresh()
            }
        });
        db.execute(
            "INSERT INTO service_models VALUES(?,?,?)",
            params![v.id.as_str(), m.id, json(m)?],
        )?;
        db.execute(
            "INSERT OR IGNORE INTO route_bindings VALUES(?,?,?)",
            params![v.id.as_str(), m.id, fresh()],
        )?;
    }
    identity.save(db)?;
    let mut q=db.prepare("SELECT backend FROM route_bindings r WHERE service=? AND NOT EXISTS (SELECT 1 FROM service_models m WHERE r.service=m.service AND r.model=m.model)")?;
    let removed = q
        .query_map([v.id.as_str()], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let chains = FallbackChain::all(db)?;
    for backend in removed {
        if chains
            .iter()
            .any(|c| c.slots.iter().any(|s| s.backend_id.as_str() == backend))
        {
            return Err(Error::Public(
                ErrorCode::Conflict,
                "Cannot delete or remove models from this service because it is still referenced by an agent fallback chain. Remove it from the agent fallback chain first.",
            ));
        }
        if db.query_row(
            "SELECT EXISTS(SELECT 1 FROM background_utility_route WHERE backend=?)",
            [&backend],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::Public(
                ErrorCode::Conflict,
                "Cannot delete or remove models from this service because it is assigned as the background utility route. Clear or reassign the background utility route first.",
            ));
        }
        db.execute("DELETE FROM wire_drivers WHERE id=?", [&backend])?;
        db.execute("DELETE FROM route_bindings WHERE backend=?", [backend])?;
    }
    db.execute("INSERT OR IGNORE INTO wire_drivers SELECT 'live/'||backend,backend FROM route_bindings WHERE service=?",[v.id.as_str()])?;
    Ok(())
}
#[derive(serde::Serialize, serde::Deserialize)]
struct ServicePool {
    service: ServiceId,
    #[serde(default)]
    models: std::collections::BTreeMap<String, String>,
}
record!(ServicePool, ServiceId, service);
record!(ServiceChangedEvent, ServiceId, service_id);
fn publish(db: &Connection, v: &ServiceView, kind: ServiceChangeKind) -> Result<()> {
    let deleted = kind == ServiceChangeKind::Deleted;
    if deleted || !matches!(v.test_state, ServiceTestState::Verified { .. }) {
        minimal::invalidate(db, &v.id)?;
    }
    if !deleted {
        db.execute(
            "UPDATE services SET body=? WHERE id=?",
            params![json(v)?, v.id.as_str()],
        )?;
    }
    ServiceChangedEvent {
        kind,
        service_id: v.id.clone(),
        rev: v.rev,
        service: (!deleted).then(|| v.clone()),
        timestamp_ms: now()?,
    }
    .save(db)
}
fn next(v: SafeU64) -> Result<SafeU64> {
    v.checked_add(1).ok_or(Error::Invalid)
}
fn revision(db: &Connection, id: &ServiceId, rev: SafeU64) -> Result<ServiceView> {
    let mut v = get(db, id)?;
    require(v.rev == rev)?;
    turns::idle_service(db, id)?;
    if matches!(v.test_state, ServiceTestState::Verified { .. }) {
        v.test_state = ServiceTestState::Untested;
    }
    v.rev = next(rev)?;
    Ok(v)
}
fn page(
    revision: SafeU64,
    list: Vec<ModelDescriptor>,
    cursor: Option<String>,
) -> Result<ServiceModelPage> {
    let offset = if let Some(c) = cursor {
        let (r, i) = c.split_once('/').ok_or(Error::Invalid)?;
        require(r == revision.get().to_string())?;
        let i = i.parse::<usize>().map_err(|_| Error::Invalid)?;
        valid(i > 0 && i < list.len())?;
        i
    } else {
        0
    };
    let end = list.len().min(offset + 32);
    Ok(ServiceModelPage {
        revision,
        models: list[offset..end].to_vec(),
        next_cursor: (end < list.len()).then(|| format!("{}/{end}", revision.get())),
    })
}
fn descriptor(m: hex_agent::live::CatalogModel) -> ModelDescriptor {
    ModelDescriptor {
        id: m.id,
        display_name: None,
        context_window: m.context_window,
        max_output_tokens: m.max_output,
        supports_tools: m
            .supported_parameters
            .as_ref()
            .is_some_and(|p| p.iter().any(|s| s == "tools")),
        supports_vision: false,
        effort_spec: EffortSpec::Unknown,
    }
}
pub(super) fn fetch(k: &Kernel, s: &Session, id: String, cursor: Option<String>) -> Result<R> {
    let t = Target::load(k, s, &id)?;
    let (list, rev) = if cursor.is_some() {
        let list = if t.saved {
            k.store.db.call(move |db| {
                let id = ServiceId::new(id);
                require(get(db, &id)?.rev == t.rev)?;
                models(db, &id)
            })?
        } else {
            k.drafts
                .lock()
                .map_err(|_| Error::Stopped)?
                .get(&id)
                .ok_or(Error::Denied)?
                .models
                .clone()
        };
        (list, t.rev)
    } else {
        let (binding, guard) = t.binding(k, s)?;
        let list = std::thread::Builder::new()
            .name("model-catalog".into())
            .spawn(move || binding.fetch_models_blocking(&TurnCancel::default(), &guard))?
            .join()
            .map_err(|_| Error::Stopped)?
            .map_err(discovery_error)?
            .into_iter()
            .map(descriptor)
            .collect::<Vec<_>>();
        let rev = t.checkpoint(k, s, &id, Some(&list), None)?;
        (list, rev)
    };
    let mut page = page(rev, list, cursor)?;
    // Hints are display-only. Routing sees only the stored catalog and actual probe.
    for m in &mut page.models {
        let prior = hex_agent::model_prior(api(t.protocol)?, &t.endpoint, &m.id);
        m.context_window = m.context_window.or(prior.context_window);
    }
    Ok(R::ServiceModelPage { page })
}
fn discovery_error(e: DiscoveryError) -> Error {
    match e {
        DiscoveryError::Unauthorized | DiscoveryError::Forbidden | DiscoveryError::Denied => {
            Error::Denied
        }
        DiscoveryError::UnsafeMetadata => Error::Rpc(ErrorCode::SecretRedactionBlocked),
        _ => Error::Rpc(ErrorCode::BackendUnavailable),
    }
}
fn probe(k: &Kernel, s: &Session, id: String, model: Option<String>) -> Result<A> {
    if let Some(m) = &model {
        clean_model_id(m)?;
    }
    let t = Target::load(k, s, &id)?;
    let (binding, guard) = t.binding(k, s)?;
    let start = Instant::now();
    let outcome = std::thread::Builder::new()
        .name("service-test".into())
        .spawn(move || {
            binding.test_service_blocking(model.as_deref(), &TurnCancel::default(), &guard)
        })?
        .join()
        .map_err(|_| Error::Stopped)?;
    let elapsed_ms = safe(start.elapsed().as_millis() as u64)?;
    let checked_at_ms = now()?;
    let mut result = ServiceProbeResult {
        service_or_draft_id: id.clone(),
        reachable: false,
        auth_ok: false,
        model_listed: None,
        http_status: None,
        elapsed_ms,
        reason: None,
        verified_until_ms: None,
    };
    let state = match outcome {
        Ok(ok) => {
            result.reachable = true;
            result.auth_ok = t.key.is_none();
            result.model_listed = ok.model_listed;
            ServiceTestState::Reachable {
                checked_at_ms,
                latency_ms: elapsed_ms,
                model_count: ok.model_count as u32,
            }
        }
        Err(e) => {
            result.http_status = match e {
                DiscoveryError::Http(n) => Some(n),
                DiscoveryError::Unauthorized => Some(401),
                DiscoveryError::Forbidden => Some(403),
                DiscoveryError::NotFound => Some(404),
                _ => None,
            };
            result.reachable = result.http_status.is_some();
            let summary = format!("{e:?}");
            result.reason = Some(summary.clone());
            ServiceTestState::Failed {
                checked_at_ms,
                code: code(discovery_error(e)),
                summary,
            }
        }
    };
    t.checkpoint(k, s, &id, None, Some(state))?;
    Ok(A::ServiceTested { result })
}
fn publish_routes<T>(
    cache: &Mutex<DiscoveryCache>,
    commit: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let mut cache = cache.lock().map_err(|_| Error::Stopped)?;
    let value = commit()?;
    cache.invalidate();
    Ok(value)
}
fn write<T: Send + 'static>(
    k: &Kernel,
    f: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
) -> Result<T> {
    let providers = k.providers.clone();
    let value = publish_routes(&k.backends, || {
        k.store.db.call(move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let result = f(&tx)?;
            providers.commit(tx)?;
            Ok(result)
        })
    })?;
    k.changes.notify();
    Ok(value)
}
fn save(
    k: &Kernel,
    s: &Session,
    id: ServiceDraftId,
    receipt: Option<CredentialReceiptId>,
    update: Option<(ServiceId, SafeU64)>,
    enabled: bool,
) -> Result<A> {
    let app = k.gate.application(s)?;
    let mut drafts = k.drafts.lock().map_err(|_| Error::Stopped)?;
    let draft = drafts.get(id.as_str());
    if let Some(receipt) = &receipt
        && draft
            .and_then(|d| d.challenge.as_ref())
            .is_none_or(|c| c.credential_receipt_id != *receipt)
    {
        k.retire_enrollment(s, receipt.as_str());
        // Connector receipts have no service draft. They cannot spend the target service challenge.
        if !drafts.values().any(|d| {
            d.app == app
                && d.challenge
                    .as_ref()
                    .is_some_and(|c| c.credential_receipt_id == *receipt)
        }) {
            return Err(Error::Denied);
        }
    }
    draft.ok_or(Error::Denied)?.check(app)?;
    let d = drafts.remove(id.as_str()).ok_or(Error::Denied)?;
    drop(drafts);
    if d.rev != update.as_ref().map(|(_, rev)| *rev)
        || d.target.as_ref() != update.as_ref().map(|(id, _)| id)
    {
        if let Some(c) = d.challenge {
            k.drop_enrollment(s, c.credential_receipt_id.as_str())?;
        }
        return Err(Error::Stale);
    }
    let keep = d.retained.is_some();
    let (key_ref, key_state) = match (d.input.local_no_key, d.challenge, receipt) {
        (true, None, None) => (None, ServiceKeyState::LocalNoKey),
        (false, None, None) => {
            let (key, state) = d.retained.ok_or(Error::Denied)?;
            (Some(key), state)
        }
        (false, Some(challenge), Some(id)) if challenge.credential_receipt_id == id => {
            let (key, fingerprint_redacted) = k.service_key(s, &challenge, true)?;
            (
                Some(key),
                ServiceKeyState::Stored {
                    fingerprint_redacted,
                },
            )
        }
        (_, challenge, _) => {
            if let Some(c) = challenge {
                k.drop_enrollment(s, c.credential_receipt_id.as_str())?;
            }
            return Err(Error::Denied);
        }
    };
    let result = write(k, move |db| {
        let (id, rev, kind, enabled, old_key, background) = if let Some((id, expected)) = update {
            let old = revision(db, &id, expected)?;
            let original = key(db, &id)?;
            if original != key_ref
                || old.endpoint_display != d.prepared.endpoint_preview
                || old.protocol != d.input.protocol
            {
                ServicePool {
                    service: id.clone(),
                    models: Default::default(),
                }
                .save(db)?;
            }
            if keep {
                require(
                    original == key_ref
                        && old.endpoint_display == d.prepared.endpoint_preview
                        && old.protocol == d.input.protocol,
                )?;
            }
            (
                old.id,
                old.rev,
                ServiceChangeKind::Updated,
                old.enabled,
                original,
                old.is_background_utility,
            )
        } else {
            (
                ServiceId::new(fresh()),
                safe(1)?,
                ServiceChangeKind::Created,
                enabled,
                None,
                false,
            )
        };
        let v = ServiceView {
            id: id.clone(),
            rev,
            preset_id: d.input.preset_id,
            brand_key: d.input.brand_key,
            name: d.input.name,
            protocol: d.input.protocol,
            endpoint_display: d.prepared.endpoint_preview,
            enabled,
            key_state,
            test_state: d.test,
            model_count: d.models.len() as u32,
            is_background_utility: background,
            is_image_generation: settings::load(db)?
                .image_generation_route
                .is_some_and(|r| r.service_id == id),
        };
        db.execute("INSERT INTO services VALUES(?,?,?) ON CONFLICT(id) DO UPDATE SET key_ref=excluded.key_ref",params![v.id.as_str(),json(&v)?,key_ref.map(|k|k.to_string())])?;
        save_models(db, &v, &d.models)?;
        publish(db, &v, kind)?;
        Ok((A::ServiceSaved { service: v }, old_key))
    });
    match result {
        Ok((ack, old)) => {
            if !keep && let Some(key) = old {
                k.retire_key(s, key);
            }
            Ok(ack)
        }
        Err(e) => {
            if !keep && let Some(key) = key_ref {
                k.discard_uncommitted(s, key);
            }
            Err(e)
        }
    }
}
pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.application(s)?;
    if !k.providers.dynamic() {
        return Err(Error::Denied);
    }
    match c {
        C::PrepareService {
            draft,
            expected_rev,
            target_service_id,
        } => prepare(k, s, draft, expected_rev, target_service_id),
        C::BeginCredentialEnrollment { draft_id } => begin(k, s, draft_id),
        C::CreateService {
            draft_id,
            credential_receipt_id,
            enabled,
            ..
        } => save(k, s, draft_id, credential_receipt_id, None, enabled),
        C::UpdateService {
            service_id,
            expected_rev,
            draft_id,
            credential_receipt_id,
            ..
        } => save(
            k,
            s,
            draft_id,
            credential_receipt_id,
            Some((service_id, expected_rev)),
            false,
        ),
        C::SetServiceEnabled {
            service_id,
            expected_rev,
            enabled,
            ..
        } => write(k, move |db| {
            let mut service = revision(db, &service_id, expected_rev)?;
            require(enabled || !(service.is_background_utility || service.is_image_generation))?;
            service.enabled = enabled;
            publish(db, &service, ServiceChangeKind::EnabledChanged)?;
            Ok(A::ServiceSaved { service })
        }),
        C::DeleteService {
            service_id,
            expected_rev,
            ..
        } => {
            let (ack, old) = write(k, move |db| {
                let service = revision(db, &service_id, expected_rev)?;
                let old = key(db, &service_id)?;
                save_models(db, &service, &[])?;
                db.execute(
                    "DELETE FROM wire_records WHERE kind='ServicePool' AND id=?",
                    [service_id.as_str()],
                )?;
                db.execute("DELETE FROM services WHERE id=?", [service_id.as_str()])?;
                publish(db, &service, ServiceChangeKind::Deleted)?;
                Ok((A::ServiceDeleted { service_id }, old))
            })?;
            if let Some(key) = old {
                k.retire_key(s, key);
            }
            Ok(ack)
        }
        C::TestService {
            mode: ServiceTestMode::MinimalGeneration,
            service_or_draft_id,
            model_id,
        } => generation::run(k, s, service_or_draft_id, model_id),
        C::TestService {
            service_or_draft_id,
            mode: ServiceTestMode::Catalog,
            model_id,
        } => probe(k, s, service_or_draft_id, model_id),
        C::SetBackgroundUtilityRoute {
            service_id,
            model_id,
            command_id,
        } => write(k, move |db| {
            valid(service_id.is_some() == model_id.is_some())?;
            let id = Uuid::parse_str(command_id.as_str()).map_err(|_| Error::Invalid)?;
            valid(id.get_version_num() == 7)?;
            require(db.execute("INSERT INTO wire_records(kind,id,body) VALUES('BackgroundRouteCommand',?,'{}') ON CONFLICT(kind,id) DO NOTHING",[id.to_string()])?==1)?;
            db.execute("DELETE FROM background_utility_route", [])?;
            if let (Some(id), Some(model)) = (&service_id, &model_id) {
                require(get(db, id)?.enabled)?;
                require(db.execute("INSERT INTO background_utility_route SELECT 1,backend FROM route_bindings WHERE service=? AND model=? ",params![id.as_str(),model])?==1)?;
            }
            let R::ServiceList { services } = query(db, Q::ListServices)? else {
                return Err(Error::Invalid);
            };
            for mut v in services {
                let active = service_id.as_ref() == Some(&v.id);
                if active || v.is_background_utility {
                    turns::idle_service(db, &v.id)?;
                    v.is_background_utility = active;
                    if matches!(v.test_state, ServiceTestState::Verified { .. }) {
                        v.test_state = ServiceTestState::Untested;
                    }
                    v.rev = next(v.rev)?;
                    publish(db, &v, ServiceChangeKind::BackgroundUtilityChanged)?;
                }
            }
            Ok(A::BackgroundUtilityRouteUpdated {
                service_id,
                model_id,
            })
        }),
        _ => Err(Error::Denied),
    }
}
mod evidence;
pub(in crate::transport) use evidence::Evidence;
pub(super) fn routes(
    db: &Connection,
    evidence: &Evidence,
) -> Result<Vec<std::sync::Arc<turns::providers::Route>>> {
    let mut q=db.prepare("SELECT r.backend,s.body,m.body,s.key_ref,b.backend IS NOT NULL FROM route_bindings r JOIN services s ON s.id=r.service JOIN service_models m USING(service,model) LEFT JOIN background_utility_route b ON b.backend=r.backend ORDER BY r.rowid")?;
    let mut rows = q.query([])?;
    let mut routes = vec![];
    let mut pools = ServicePool::all(db)?
        .into_iter()
        .map(|p| (p.service, p.models))
        .collect::<std::collections::HashMap<_, _>>();
    while let Some(row) = rows.next()? {
        let v = minimal::project(db, decode(row.get(1)?)?)?;
        if !v.enabled {
            continue;
        }
        let id = BackendId::new(row.get::<_, String>(0)?);
        let mut m: ModelDescriptor = decode(row.get(2)?)?;
        let family = api(v.protocol)?;
        m.effort_spec = evidence
            .efforts
            .iter()
            .find(|(id, rev, e)| *id == v.id && *rev == v.rev && e.api == family && e.model == m.id)
            .map_or(EffortSpec::Unknown, |(_, _, e)| turns::selection::spec(e));
        let key = row
            .get::<_, Option<String>>(3)?
            .map(|s| s.parse().map_err(|_| Error::Denied))
            .transpose()?;
        m.supports_vision = evidence.service_vision(&v, &m.id, key, now()?.get());
        let pool = evidence
            .pools
            .get(&(v.id.clone(), v.rev, m.id.clone()))
            .map(Uuid::to_string)
            .or_else(|| pools.get_mut(&v.id).and_then(|models| models.remove(&m.id)));
        let mut route = turns::providers::Route::service(id, v, m, key, row.get(4)?)?;
        if let Some(pool) = pool {
            route.pool = pool;
        }
        routes.push(std::sync::Arc::new(route));
    }
    Ok(routes)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn poisoned_cache_blocks_publication_before_sql_commit() {
        let cache = Mutex::new(DiscoveryCache::default());
        let _ = std::panic::catch_unwind(|| {
            let _guard = cache.lock();
            std::panic::resume_unwind(Box::new(()));
        });
        let mut committed = false;
        assert!(
            publish_routes(&cache, || {
                committed = true;
                Ok(())
            })
            .is_err()
        );
        assert!(!committed);
    }
    #[test]
    fn loopback_catalog_refuses_persisted_https_before_vault_access() -> Result<()> {
        let providers = Providers::load([42; 32], Some(b"[]"))?;
        let t = Target {
            endpoint: "https://example.invalid/v1/chat/completions".into(),
            protocol: Protocol::OpenAiChat,
            key: Some(Uuid::now_v7()),
            rev: safe(1)?,
            draft: None,
            saved: true,
            enabled: true,
            state: ServiceKeyState::Stored {
                fingerprint_redacted: "fixture".into(),
            },
        };
        let mut reads = 0;
        assert!(
            t.catalog(&providers, |_| {
                reads += 1;
                Err(Error::Denied)
            })
            .is_err()
        );
        assert_eq!(reads, 0);
        Ok(())
    }

    #[test]
    fn d81_verified_persists_past_300s_shares_sibling_models_and_mark_auth_failed_downgrades()
    -> Result<()> {
        use crate::platform::{LocalStore, SecretStore, Vault};
        use std::sync::Arc;
        struct NoopStore;
        impl SecretStore for NoopStore {
            fn read(&self, _: Uuid) -> Result<zeroize::Zeroizing<Vec<u8>>> {
                Err(Error::Denied)
            }
            fn put(&self, _: Uuid, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn remove(&self, _: Uuid) -> Result<()> {
                Ok(())
            }
        }
        let home = tempfile::tempdir()?;
        let store = Store::open(home.path())?;
        let key_id = Uuid::now_v7();
        let checked = safe(now()?.get().saturating_sub(600_000))?;
        let until = safe(checked.get() + 300_000)?;
        let service_id = ServiceId::new(fresh());
        let b_flash = BackendId::new(fresh());
        let b_pro = BackendId::new(fresh());
        let v = ServiceView {
            id: service_id.clone(),
            rev: safe(1)?,
            preset_id: None,
            brand_key: None,
            name: "DeepSeek".into(),
            protocol: Protocol::OpenAiChat,
            endpoint_display: "https://api.deepseek.com/v1/chat/completions".into(),
            enabled: true,
            key_state: ServiceKeyState::Stored {
                fingerprint_redacted: "ref-0123456789ab".into(),
            },
            test_state: ServiceTestState::Verified {
                checked_at_ms: checked,
                latency_ms: safe(12)?,
                model_id: "deepseek-flash".into(),
                verified_until_ms: until,
            },
            model_count: 2,
            is_background_utility: false,
            is_image_generation: false,
        };
        store.db.write({
            let v = v.clone();
            let b_flash = b_flash.clone();
            let b_pro = b_pro.clone();
            move |db| {
                db.execute(
                    "INSERT INTO services(id,body,key_ref) VALUES(?,?,?)",
                    params![v.id.as_str(), json(&v)?, key_id.to_string()],
                )?;
                for (model, backend) in [("deepseek-flash", &b_flash), ("deepseek-pro", &b_pro)] {
                    let m = turns::selection::descriptor(model.into());
                    db.execute(
                        "INSERT INTO service_models(service,model,body) VALUES(?,?,?)",
                        params![v.id.as_str(), model, json(&m)?],
                    )?;
                    db.execute(
                        "INSERT INTO route_bindings(service,model,backend) VALUES(?,?,?)",
                        params![v.id.as_str(), model, backend.as_str()],
                    )?;
                }
                let proof = minimal::Verification {
                    service: v.id.clone(),
                    binding: minimal::stamp(db, &v)?,
                };
                proof.save(db)?;
                Ok(())
            }
        })?;
        let vault: LocalStore = Box::new(NoopStore);
        let providers = Providers::stored(
            [81; 32],
            &store,
            Arc::new(Vault::new(vault)),
            Evidence::default(),
        )?;

        // Past 300s, BOTH sibling models remain Verified and accessible.
        let r_pro = providers.route(&b_pro).ok_or(Error::Invalid)?;
        assert!(providers.valid_now(&b_flash).is_ok());
        assert!(providers.valid_now(&b_pro).is_ok());
        assert_eq!(r_pro.readiness()?.0, hex_agent::Auth::Authenticated);

        // Real 401/403 triggers mark_auth_failed -> Failed(Unauthorized), deletes Verification stamp,
        // and blocks both foreground and background dispatch!
        let sid_clone = service_id.clone();
        let providers_clone = providers.clone();
        let changed = store.db.call(move |db| {
            let tx = db.transaction()?;
            let ok = mark_auth_failed(&tx, &sid_clone, now()?)?;
            providers_clone.commit(tx)?;
            Ok(ok)
        })?;
        assert!(changed);
        let updated = store.db.call({
            let service_id = service_id.clone();
            move |db| {
                let detail = get(db, &service_id)?;
                let stamp_exists = minimal::Verification::find(db, &service_id)?.is_some();
                Ok((detail, stamp_exists))
            }
        })?;
        assert!(!updated.1, "Verification stamp must be deleted on 401/403");
        assert!(matches!(
            updated.0.test_state,
            ServiceTestState::Failed {
                code: ErrorCode::Unauthorized,
                ..
            }
        ));
        let r_flash_after = providers.route(&b_flash).ok_or(Error::Invalid)?;
        assert!(matches!(
            providers.valid_now_for_turn(&b_flash, false),
            Err(Error::Rpc(ErrorCode::Unauthorized))
        ));
        assert!(providers.valid_now(&b_flash).is_err());
        assert_eq!(r_flash_after.readiness()?.0, hex_agent::Auth::SignedOut);
        Ok(())
    }
}
