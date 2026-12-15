//! Single-use, tool-free Composer lane. Only a validated result can leave it.
use super::*;
use hex_core::{MeasurementSource, TokenCounts, UsageLedger};
use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftKind {
    Bot,
    Group,
}

impl DraftKind {
    /// Include this constraint before sealing and authorizing the capsule.
    pub fn instruction(self) -> &'static str {
        match self {
            Self::Bot => {
                r#"No tools or file access. Return only JSON with one bot: {"members":[{"name":"name","soul":"instructions"}],"rationale":"reason"}"#
            }
            Self::Group => {
                r#"No tools or file access. Return only JSON with 2 to 16 members: {"title":"group","members":[{"name":"name","soul":"instructions"},{"name":"other","soul":"instructions"}],"rationale":"reason"}"#
            }
        }
    }
}

/// No arbitrary driver, tool catalog, process arguments or prior ACP session.
pub enum DraftBackend {
    Direct {
        api: Api,
        model: String,
        max_tokens: u32,
    },
    #[cfg(unix)]
    Codex,
    #[cfg(unix)]
    Agy,
}

pub struct DraftRequest {
    /// The non-sensitive prompt is spec.prompt.goal. Authorize the whole
    /// capsule, including kind.instruction(), before reserving this start.
    pub spec: OpenSpec,
    pub kind: DraftKind,
    pub backend: DraftBackend,
    pub attribution: Attribution,
}

/// Evidence of the actual transport. No assertion about a CLI's hidden
/// model, a provider's routing, or an offline fixture's connectivity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftSource {
    Https(Api),
    Codex,
    Agy,
    Fixture,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftMember {
    pub name: String,
    pub soul: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftProposal {
    pub title: Option<String>,
    pub members: Vec<DraftMember>,
    pub rationale: String,
}

pub struct GeneratedDraft {
    pub kind: DraftKind,
    pub proposal: DraftProposal,
    pub backend_id: BackendId,
    pub request_id: RequestId,
    pub source: DraftSource,
    pub requested_model: Option<String>,
    /// Final exact provider counts only. Unknown buckets stay None.
    pub usage: Option<TokenCounts>,
}

pub enum DraftOutcome {
    Ready(Box<GeneratedDraft>),
    Stopped(Stop),
}

#[derive(Default)]
pub(crate) struct DraftBuffer {
    text: Zeroizing<String>,
    pub(crate) usage: UsageLedger,
    source: Option<DraftSource>,
    pub(super) echo_guard: Option<Zeroizing<String>>,
}

impl DraftBuffer {
    pub(super) fn bind(&mut self, transport: &Transport) -> Result<()> {
        self.source = Some(match transport {
            Transport::Http(b) => {
                let local = b.url.host_str().is_none_or(|name| {
                    name.trim_end_matches('.') == "localhost"
                        || name
                            .trim_matches(['[', ']'])
                            .parse::<std::net::IpAddr>()
                            .is_ok_and(|ip| ip.is_loopback())
                });
                if b.url.scheme() == "https" && !local {
                    DraftSource::Https(b.api)
                } else {
                    DraftSource::Fixture
                }
            }
            #[cfg(unix)]
            Transport::Native(profile) => profile.draft_source()?,
        });
        Ok(())
    }

    pub(crate) fn append(&mut self, delta: &str) -> Result<()> {
        if self.text.len() + delta.len() > 64 * 1024 {
            return Err(AgentError::TooLarge);
        }
        self.text.push_str(delta);
        Ok(())
    }

    fn parse(&self, kind: DraftKind, redactor: &SecretRedactor) -> Result<DraftProposal> {
        let safe = |s: &str| {
            redactor.inspect(s).is_ok()
                && !self
                    .echo_guard
                    .as_ref()
                    .is_some_and(|key| s.contains(key.as_str()))
        };
        if !safe(&self.text) {
            return Err(Denied);
        }
        let proposal: DraftProposal =
            serde_json::from_str(&self.text).map_err(|_| AgentError::InvalidFrame)?;
        let field = |s: &str| safe(s) && crate::draft::clean_conversation_text(s, redactor);
        let name =
            |s: &str| s.len() <= 128 && safe(s) && crate::draft::clean_metadata_field(s, redactor);
        let valid = match kind {
            DraftKind::Bot => proposal.members.len() == 1 && proposal.title.is_none(),
            DraftKind::Group => {
                (2..=16).contains(&proposal.members.len())
                    && proposal.title.as_deref().is_some_and(name)
            }
        };
        if !valid
            || !field(&proposal.rationale)
            || proposal
                .members
                .iter()
                .any(|m| !name(&m.name) || !field(&m.soul))
        {
            return Err(Denied);
        }
        Ok(proposal)
    }
}

/// Consume a dedicated, already started lane. The host commits costs and turn
/// lifecycle, then independently checks its draft tombstone before publication.
pub fn compose_blocking<H: LiveHost>(
    mut lane: TurnRuntime,
    host: &mut H,
    request: DraftRequest,
    cancel: TurnCancel,
    observed: &mut Observation,
) -> Result<DraftOutcome> {
    *observed = Observation::default();
    let DraftRequest {
        spec,
        kind,
        backend,
        attribution,
    } = request;
    if cancel.is_cancelled() {
        return Ok(DraftOutcome::Stopped(Stop::Cancelled));
    }
    if lane.state().action_ledger().has_blocking_unknown_write()
        || !spec.prompt.pending_effects.is_empty()
    {
        return Err(AgentError::UnknownWrite);
    }
    if spec.prompt.goal.len() > 2048
        || !spec
            .prompt
            .constraints
            .iter()
            .any(|s| s == kind.instruction())
    {
        return Err(Denied);
    }
    let driver: Box<dyn AgentDriver> = match backend {
        DraftBackend::Direct {
            api,
            model,
            max_tokens,
        } => {
            host.redactor().inspect(&model).map_err(|_| Denied)?;
            Box::new(DirectLlmBackend {
                api,
                model,
                max_tokens,
                tools: vec![],
            })
        }
        #[cfg(unix)]
        DraftBackend::Codex => Box::new(CliBackend(CliVersion::CodexExecV1)),
        #[cfg(unix)]
        DraftBackend::Agy => Box::new(AcpBackend {
            initialize_id: 1,
            load_session: None,
        }),
    };
    let fence = spec.fence.clone();
    let native = spec.backend.transport != BackendTransport::DirectLlm;
    let domain = attribution.domain.clone();
    lane.draft = Some(Box::default());
    let turn = match lane.open_live(host, &*driver, spec, attribution, cancel.clone()) {
        Err(Stale) if cancel.is_cancelled() => return Ok(DraftOutcome::Stopped(Stop::Cancelled)),
        other => other?,
    };
    let stop = turn.run_blocking(observed)?;
    if cancel.is_cancelled() {
        return Ok(DraftOutcome::Stopped(Stop::Cancelled));
    }
    if stop != Stop::Completed {
        return Ok(DraftOutcome::Stopped(stop));
    }
    let draft = lane.draft.take().ok_or(Unavailable)?;
    let source = draft.source.ok_or(Unavailable)?;
    if native
        && !matches!(
            cancel.group_exit(),
            Some(GroupExit {
                leader_reaped: true,
                group: Cleanup::Confirmed,
                code: Some(0),
                ..
            })
        )
    {
        return Err(Unavailable);
    }
    let proposal = draft.parse(kind, host.redactor())?;
    let usage = draft
        .usage
        .record_for(fence.attempt, fence.request, &domain)
        .filter(|r| !r.incomplete && r.measurement_source == MeasurementSource::Exact)
        .map(|r| r.counts)
        .filter(|c| c.input.is_some() || c.output.is_some());
    if cancel.is_cancelled() {
        return Ok(DraftOutcome::Stopped(Stop::Cancelled));
    }
    Ok(DraftOutcome::Ready(Box::new(GeneratedDraft {
        kind,
        proposal,
        source,
        usage,
        backend_id: fence.backend_id,
        request_id: fence.request,
        requested_model: driver.model().map(String::from),
    })))
}
