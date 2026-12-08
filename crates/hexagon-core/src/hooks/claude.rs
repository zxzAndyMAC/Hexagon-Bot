//! ADR 0092 / H1 compatibility subset. An external allow suppresses only
//! this Hook's veto. It never produces a grant or bypasses the owner gate.
use super::{ContractError, Event, FailureMode, Outcome};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

// Decode present fields at their declared type, including rejecting JSON null.
// Typed protocol objects also reject duplicate keys instead of choosing a veto.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Output {
    #[serde(default)]
    system_message: String,
    #[serde(default, deserialize_with = "present")]
    hook_specific_output: Option<super::WireObject<Specific>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Specific {
    hook_event_name: Event,
    #[serde(default, deserialize_with = "present")]
    permission_decision: Option<String>,
    #[serde(default, deserialize_with = "present")]
    permission_decision_reason: Option<String>,
    #[serde(default, deserialize_with = "present")]
    updated_input: Option<Map<String, Value>>,
    #[serde(default, deserialize_with = "present")]
    decision: Option<super::WireObject<Permission>>,
    #[serde(default, deserialize_with = "present")]
    additional_context: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Permission {
    behavior: String,
    #[serde(default)]
    message: String,
}

/// Parse one Claude JSON object; validate every field before returning results.
pub fn decode(
    event: Event,
    mode: FailureMode,
    tool: Option<&str>,
    json: &[u8],
) -> Result<Vec<Outcome>, ContractError> {
    event.mode(Some(mode))?;
    let super::WireObject(output): super::WireObject<Output> =
        serde_json::from_slice(json).map_err(|_| ContractError::Unsupported)?;
    let mut results = Vec::new();
    if !output.system_message.is_empty() {
        results.push(Outcome::SystemMessage {
            text: output.system_message,
        });
    }
    if let Some(super::WireObject(fields)) = output.hook_specific_output {
        if fields.hook_event_name != event {
            return Err(ContractError::Unsupported);
        }
        if fields.permission_decision.is_some()
            || fields.permission_decision_reason.is_some()
            || fields.updated_input.is_some()
        {
            if event != Event::PreToolUse {
                return Err(ContractError::Unsupported);
            }
            match fields.permission_decision.as_deref() {
                Some("allow") => {}
                None if fields.permission_decision_reason.is_none() => {}
                Some("ask") => results.push(Outcome::Ask {
                    reason: fields.permission_decision_reason.unwrap_or_default(),
                }),
                Some("deny") => results.push(Outcome::Deny {
                    reason: fields.permission_decision_reason.unwrap_or_default(),
                }),
                _ => return Err(ContractError::Unsupported),
            }
            if let Some(input) = fields.updated_input {
                results.push(Outcome::UpdatedInput { input });
            }
        }
        if let Some(super::WireObject(decision)) = fields.decision {
            if event != Event::PermissionRequest || decision.behavior != "deny" {
                return Err(ContractError::Unsupported);
            }
            results.push(Outcome::Deny {
                reason: decision.message,
            });
        }
        if let Some(text) = fields.additional_context {
            results.push(Outcome::AdditionalContext { text });
        }
    }
    for result in &results {
        event.validate(mode, result, tool)?;
    }
    Ok(results)
}
