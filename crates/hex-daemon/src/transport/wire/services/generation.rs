use super::minimal::{Verification, stamp};
use super::*;
use hex_agent::live::{GenerationEvidence, ProbeFailure, probe_minimal_generation_blocking};
use receipts::digest;
use turns::spend::{self, Cost};

fn reserve(k: &Kernel, t: &Target, id: &str, model: &str) -> Result<String> {
    let service = t.saved.then(|| ServiceId::new(id));
    let providers = k.providers.clone();
    let model = model.to_owned();
    let (rev, key) = (t.rev, t.key);
    if key.is_none() {
        hex_agent::live::HttpBinding::local_no_key(api(t.protocol)?, &t.endpoint)
            .map_err(|_| Error::Denied)?;
    }
    let (request, warning) = k.store.db.write(move |db| {
        let cost = if key.is_none() {
            Cost::Local
        } else if let Some(id) = service {
            let view = get(db, &id)?;
            if view.rev != rev || !view.enabled || super::key(db, &id)? != key {
                return Err(Error::Denied);
            }
            let at = now()?.get();
            let price = providers
                .evidence()
                .and_then(|e| e.price(&view, &model, key, at));
            // The probe requests one token. Only a real catalog window bounds input.
            let window = models(db, &id)?
                .into_iter()
                .find(|m| m.id == model)
                .and_then(|m| m.context_window);
            window.map_or(Cost::Metered(None), |n| Cost::tokens(price, n, 1))
        } else {
            Cost::Metered(None)
        };
        let request = fresh();
        let warning = spend::reserve(db, &request, cost)?;
        Ok((request, warning))
    })?;
    if warning {
        k.changes.notify();
    }
    Ok(request)
}

pub(super) fn run(k: &Kernel, s: &Session, id: String, model: Option<String>) -> Result<A> {
    let model = model.ok_or(Error::Rpc(ErrorCode::Unsupported))?;
    valid(!model.trim().is_empty() && model.len() <= 128)?;
    let proof = k.take_minimal(s, &id)?;
    let decision = digest(&("TestServiceMinimalGeneration", &id, &model))?;
    let target = Target::load(k, s, &id).map_err(|_| Error::Denied)?;
    let check = |(rev, resource, inner)| proof.check(rev, resource, inner, decision);
    check(target.identity(&id)?)?;
    // Match the agent's model grammar before touching the vault. Long IDs are valid.
    valid(
        model.as_bytes()[0].is_ascii_alphanumeric()
            && model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-/:@".contains(&b))
            && !model.contains("..")
            && !model.contains("//"),
    )?;
    hex_core::SecretRedactor::new()
        .inspect(&model)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
    let request = reserve(k, &target, &id, &model)?;
    let send = || -> Result<_> {
        check(minimal_binding(k, s, &id).map_err(|_| Error::Denied)?)?;
        let (binding, guard) = target.http(k, s)?;
        check(minimal_binding(k, s, &id).map_err(|_| Error::Denied)?)?;
        let checked_at_ms = now()?;
        let start = Instant::now();
        let outcome = probe_minimal_generation_blocking(
            binding,
            &model,
            checked_at_ms.get(),
            &TurnCancel::default(),
            &guard,
        );
        Ok((outcome, checked_at_ms, start.elapsed()))
    };
    let sent = send();
    // The agent has no usage receipt, even on success. Refund only preflight failures.
    let actual = sent.is_err().then_some(0);
    k.store
        .db
        .write(move |db| spend::settle(db, &request, actual))?;
    k.changes.notify();
    let (outcome, checked_at_ms, elapsed) = sent?;
    let elapsed_ms = safe(elapsed.as_millis() as u64)?;
    check(minimal_binding(k, s, &id).map_err(|_| Error::Denied)?)?;
    let (result, state) = observation(&target, &id, model, checked_at_ms, elapsed_ms, outcome)?;
    if target.saved {
        write(k, move |db| {
            let service_id = ServiceId::new(id.as_str());
            let current = Target::committed(db, &service_id).map_err(|_| Error::Denied)?;
            let (rev, resource, inner) = current.identity(&id)?;
            proof.check(rev, resource, inner, decision)?;
            let mut v = revision(db, &service_id, rev)?;
            v.test_state = state;
            if let ServiceTestState::Verified { model_id, .. } = &v.test_state {
                let mut catalog = models(db, &service_id)?;
                if !catalog.iter().any(|m| m.id == *model_id) {
                    // Generation proves the exact model, not a window, tools, vision or effort.
                    catalog.push(turns::selection::descriptor(model_id.clone()));
                    save_models(db, &v, &catalog)?;
                }
                v.model_count = u32::try_from(catalog.len()).map_err(|_| Error::Exhausted)?;
                Verification {
                    service: v.id.clone(),
                    binding: stamp(db, &v)?,
                }
                .save(db)?;
            }
            publish(db, &v, ServiceChangeKind::Tested)
        })?;
    }
    Ok(A::ServiceTested { result })
}

fn observation(
    target: &Target,
    id: &str,
    model: String,
    checked_at_ms: SafeU64,
    elapsed_ms: SafeU64,
    outcome: std::result::Result<GenerationEvidence, ProbeFailure>,
) -> Result<(ServiceProbeResult, ServiceTestState)> {
    let mut result = ServiceProbeResult {
        service_or_draft_id: id.to_owned(),
        reachable: false,
        auth_ok: false,
        model_listed: None,
        http_status: None,
        elapsed_ms,
        reason: None,
        verified_until_ms: None,
    };
    let state = match outcome {
        Ok(e) => {
            if e.api != api(target.protocol)?
                || e.endpoint_digest != hex_core::sha256(target.endpoint.as_bytes())
                || e.model_digest != hex_core::sha256(model.as_bytes())
            {
                return Err(Error::Denied);
            }
            let until = safe(e.verified_until_ms.min(checked_at_ms.get() + 300_000))?;
            require(until > now()?)?;
            result.reachable = true;
            result.auth_ok = true;
            result.http_status = Some(e.status);
            result.verified_until_ms = Some(until);
            ServiceTestState::Verified {
                checked_at_ms,
                latency_ms: elapsed_ms,
                model_id: model,
                verified_until_ms: until,
            }
        }
        Err(e) => {
            let code = if matches!(e.status, Some(401 | 403)) {
                ErrorCode::Unauthorized
            } else {
                ErrorCode::BackendUnavailable
            };
            let summary = format!("{:?}", e.reason);
            result.http_status = e.status;
            result.reachable = e.status.is_some();
            result.reason = Some(summary.clone());
            ServiceTestState::Failed {
                checked_at_ms,
                code,
                summary,
            }
        }
    };
    Ok((result, state))
}
