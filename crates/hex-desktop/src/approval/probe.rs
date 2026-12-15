//! A paid probe consumes the daemon's single pending proof for this app and target.
use super::*;
use crate::{
    bridge::PROBE_LIMIT,
    enrollment::{self, Binding},
    v3,
};

pub(super) fn parameters(frame: &ClientFrame) -> Result<(&str, &str)> {
    match frame {
        ClientFrame::Command {
            command:
                C::TestService {
                    service_or_draft_id,
                    mode: ServiceTestMode::MinimalGeneration,
                    model_id: Some(model),
                },
            ..
        } if !model.trim().is_empty() && model.len() <= 128 => Ok((service_or_draft_id, model)),
        _ => Err(denied()),
    }
}

async fn service(
    peer: &Peer,
    id: &str,
    draft: Option<&Binding>,
    deadline: Instant,
    valid: &(dyn Fn() -> bool + Sync),
) -> Result<Option<ServiceView>> {
    let service_id = match draft {
        None => ServiceId::new(id),
        Some(Binding::Draft {
            prepared, target, ..
        }) => {
            if prepared.requires_credential_enrollment
                || v3::endpoint(&prepared.endpoint_preview, true)
            {
                return Ok(None);
            }
            target.clone().ok_or_else(denied)?
        }
        Some(Binding::Connector(_)) => return Err(denied()),
    };
    let frame = ClientFrame::Query {
        request_id: uuid::Uuid::now_v7().to_string().into(),
        query: QueryRequest::GetService { service_id },
    };
    let ServerFrame::QueryResult {
        result: QueryResponse::ServiceDetail { service },
        ..
    } = Lane::Query
        .authorized(peer, &frame, Some(deadline), valid)
        .await?
    else {
        return Err(denied());
    };
    // The bridge already checked the request ID, service ID and public fields.
    if !service.enabled {
        return Err(denied());
    }
    Ok(Some(service))
}

fn review<'a>(
    id: &'a str,
    model: &str,
    draft: Option<&Binding>,
    service: Option<&ServiceView>,
) -> Result<(Request<'a>, String)> {
    let lang = native::text::current();
    let (label, rev, endpoint, protocol, key) = match (draft, service) {
        (None, Some(s)) => (
            lang.probe_service((&format_args!("{:?}", s.name), &s.id))?,
            s.rev,
            &s.endpoint_display,
            s.protocol,
            s.key_state.clone(),
        ),
        (
            Some(Binding::Draft {
                prepared: p,
                target,
                revision,
                stored,
            }),
            old,
        ) if target.is_some() == revision.is_some() => {
            let rev = revision.unwrap_or(1.into());
            let key = match (p.requires_credential_enrollment, stored, old) {
                (true, Some((challenge, fingerprint)), None)
                    if enrollment::fingerprint(fingerprint) =>
                {
                    enrollment::verify(p, Some(rev), challenge)?;
                    ServiceKeyState::Stored {
                        fingerprint_redacted: fingerprint.clone(),
                    }
                }
                (false, None, Some(s))
                    if s.rev == rev
                        && s.endpoint_display == p.endpoint_preview
                        && s.protocol == p.protocol
                        && matches!(s.key_state, ServiceKeyState::Stored { .. }) =>
                {
                    s.key_state.clone()
                }
                (false, None, None) => ServiceKeyState::LocalNoKey,
                _ => return Err(denied()),
            };
            let owner = target.as_ref().map_or(lang.new_service(), |s| s.as_str());
            (
                lang.probe_draft((&p.draft_id, &owner))?,
                rev,
                &p.endpoint_preview,
                p.protocol,
                key,
            )
        }
        _ => return Err(denied()),
    };
    let local = v3::endpoint(endpoint, true);
    let bound = match &key {
        ServiceKeyState::Stored {
            fingerprint_redacted,
        } => !local && v3::endpoint(endpoint, false) && v3::id(fingerprint_redacted),
        ServiceKeyState::LocalNoKey => local && endpoint.starts_with("http://"),
        ServiceKeyState::Missing => false,
    };
    if !bound || rev == SafeU64::ZERO {
        return Err(denied());
    }
    let body = lang.probe((
        &label,
        &rev,
        &format_args!("{endpoint:?}"),
        &serde_json::to_string(&protocol).map_err(|_| invalid())?,
        &format_args!("{model:?}"),
    ))?;
    if body.len() >= 4096 {
        return Err(denied());
    }
    let kind = Kind::TestServiceMinimalGeneration;
    Ok((
        Request::AttestHumanApproval {
            kind,
            target_id: id,
            expected_rev_or_pin: rev.get().to_string(),
            resource_digest: digest(&(id, rev, endpoint, protocol, &key))?,
            decision_digest: digest(&(kind, id, model))?,
        },
        body,
    ))
}

pub(crate) async fn run<F: Future<Output = Result<()>>>(
    state: &Desktop,
    peer: &Peer,
    started: Instant,
    frame: &ClientFrame,
    live: impl Fn() -> bool + Sync,
    confirm: impl FnOnce(String) -> F,
) -> Result<ServerFrame> {
    let (id, model) = parameters(frame)?;
    Lane::Command.validate(frame)?;
    let _prompt = state.selection.try_acquire().map_err(|_| busy())?;
    let page = state.page();
    let grant = peer.grants.inspect(page, id, |g| g.cloned())?;
    let draft = grant.as_ref().map(|g| &g.binding);
    let valid = || {
        live()
            && state.page() == page
            && state
                .host
                .current()
                .is_ok_and(|p| std::ptr::eq(p.as_ref(), peer))
            && peer.grants.inspect(page, id, |g| g == grant.as_ref()) == Ok(true)
    };
    let deadline = started + PROBE_LIMIT;
    if !valid() {
        return Err(denied());
    }
    if Instant::now() >= deadline {
        return Err(unavailable());
    }
    let first = service(peer, id, draft, deadline, &valid).await?;
    let (proof, body) = review(id, model, draft, first.as_ref())?;
    if !valid() {
        return Err(denied());
    }
    // Pause only for human review. Setup, both reads, attestation and RPC share 20 seconds.
    let reading = Instant::now();
    if reading >= deadline {
        return Err(unavailable());
    }
    confirm(body).await?;
    let deadline = deadline + reading.elapsed();
    if !valid() {
        return Err(denied());
    }
    if service(peer, id, draft, deadline, &valid).await? != first || !valid() {
        return Err(denied());
    }
    let _permit = state.permit(frame)?;
    let current = || valid() && Instant::now() < deadline;
    tokio::time::timeout_at(deadline.into(), attest(peer, &proof, &current))
        .await
        .map_err(|_| unavailable())??;
    Lane::Command
        .authorized(peer, frame, Some(deadline), &valid)
        .await
}
