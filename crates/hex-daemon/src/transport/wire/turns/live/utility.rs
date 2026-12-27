//! Internal inference is HTTP-only, including stale explicit backend selections.
use super::*;
use agent::live::{DraftKind, GeneratedDraft};
use std::time::Duration;

pub(in crate::transport::wire) use super::http_utility::{
    Snapshot, infer, infer_bounded_with_budget, resolve_http_utility_backend,
};

/// Strips at most ONE outer Markdown ```` ```json ... ``` ```` or ```` ``` ... ``` ```` fence.
pub(crate) fn strip_single_json_fence(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(after_ticks) = trimmed.strip_prefix("```")
        && let Some((header, rest)) = after_ticks.split_once('\n')
    {
        let tag = header.trim_end_matches('\r').trim_matches([' ', '\t']);
        if (tag.is_empty() || tag.eq_ignore_ascii_case("json"))
            && let Some(inner) = rest.strip_suffix("```")
        {
            return inner.trim();
        }
    }
    trimmed
}

/// Strictly parses a JSON payload after stripping at most one outer Markdown fence.
pub(crate) fn parse_strict_json<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T> {
    let cleaned = strip_single_json_fence(raw);
    serde_json::from_str::<T>(cleaned).map_err(|_| Error::Invalid)
}

pub(in crate::transport::wire) fn infer_bounded(
    providers: Providers,
    backend: BackendId,
    prompt: String,
    deadline: Duration,
    cancel: Option<TurnCancel>,
) -> Result<Option<String>> {
    let Some(route) = providers.route(&backend) else {
        return Ok(None);
    };
    if route.native().is_some() {
        return Err(Error::Rpc(ErrorCode::BackendUnavailable));
    }
    super::http_utility::infer_bounded(providers, backend, prompt, deadline, cancel)
}

// Reject legacy draft requests at the background worker boundary too.
pub(in crate::transport::wire) fn generate_native_draft(
    _: &Providers,
    _: &std::sync::Arc<providers::Route>,
    _: &DraftId,
    _: DraftKind,
    _: &str,
    _: Duration,
    _: &TurnCancel,
) -> Result<Box<GeneratedDraft>> {
    Err(Error::Rpc(ErrorCode::BackendUnavailable))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent::live::DraftProposal;

    #[test]
    fn strip_single_json_fence_and_deny_unknown_fields() -> Result<()> {
        let fenced = "```json\n{\"members\":[{\"name\":\"Dev\",\"soul\":\"Build\"}],\"rationale\":\"ok\"}\n```";
        let proposal: DraftProposal = parse_strict_json(fenced)?;
        assert_eq!(proposal.members.len(), 1);
        assert_eq!(proposal.members[0].name, "Dev");

        // Optional horizontal whitespace & uppercase JSON tag are stripped cleanly.
        let fenced_ws = "```JSON \t \r\n{\"members\":[{\"name\":\"Dev\",\"soul\":\"Build\"}],\"rationale\":\"ok\"}\r\n```";
        let proposal_ws: DraftProposal = parse_strict_json(fenced_ws)?;
        assert_eq!(proposal_ws.members[0].name, "Dev");
        let fenced_plain_ws = "```  \n{\"members\":[{\"name\":\"Dev\",\"soul\":\"Build\"}],\"rationale\":\"ok\"}\n```";
        assert!(parse_strict_json::<DraftProposal>(fenced_plain_ws).is_ok());

        // Double fence MUST NOT be stripped -> fails strict parsing.
        let double_fenced = "```\n```json\n{\"members\":[{\"name\":\"Dev\",\"soul\":\"Build\"}],\"rationale\":\"ok\"}\n```\n```";
        assert!(parse_strict_json::<DraftProposal>(double_fenced).is_err());

        // Unknown fields MUST be rejected by #[serde(deny_unknown_fields)].
        let extra = "```json\n{\"members\":[{\"name\":\"Dev\",\"soul\":\"Build\"}],\"rationale\":\"ok\",\"evil\":true}\n```";
        assert!(parse_strict_json::<DraftProposal>(extra).is_err());
        Ok(())
    }
}
