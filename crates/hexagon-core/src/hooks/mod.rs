//! Lifecycle Hook contracts (ADR 0092). Host facts enter the registry through
//! its match API. Configuration and handler output have separate wire types.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// serde's derived structs also accept positional sequences. A public Hook
/// configuration or result is a named JSON object at every protocol boundary.
#[derive(Deserialize)]
#[serde(transparent, bound(deserialize = "T: Deserialize<'de>"))]
struct WireObject<T>(#[serde(deserialize_with = "wire_object")] T);

fn wire_object<'de, D, T>(de: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct ObjectVisitor<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for ObjectVisitor<T> {
        type Value = T;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a JSON object")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }
    de.deserialize_map(ObjectVisitor(std::marker::PhantomData))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Event {
    SessionStart,
    SessionResume,
    UserPromptSubmit,
    PreToolUse,
    PermissionRequest,
    PostToolUse,
    ContextCompacted,
    SubagentStart,
    SubagentStop,
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureMode {
    Blocking,
    Notification,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillMode {
    Suggest,
    Activate,
}

/// H1: absence of an output is a successful empty result. There is no
/// affirmative authorization, permission mutation or continuation variant.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Suggest { skill: String, reason: String },
    Activate { skill: String },
    AdditionalContext { text: String },
    SystemMessage { text: String },
    Deny { reason: String },
    Ask { reason: String },
    UpdatedInput { input: Map<String, Value> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ContractError {
    #[error("invalid_hook_mode")]
    Mode,
    #[error("invalid_hook_result")]
    Outcome,
    #[error("unsupported_input_update")]
    InputUpdate,
    #[error("invalid_hook_configuration")]
    Configuration,
    #[error("hook_source_conflict")]
    Conflict,
    #[error("hook_disable_denied")]
    Disable,
    #[error("hook_budget_exceeded")]
    Budget,
    #[error("hook_scope_mismatch")]
    Scope,
    #[error("unsupported_hook_field")]
    Unsupported,
}

/// Recovery consequence for an illegal result or failed handler (H1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureDisposition {
    StopActivation,
    PreserveMessageAndStop,
    BlockAction,
    ReleaseReservation,
    RecordAndContinue,
}
impl Event {
    pub fn failure(self, mode: FailureMode) -> Result<FailureDisposition, ContractError> {
        self.mode(Some(mode))?;
        use FailureDisposition::*;
        Ok(match (mode, self) {
            (FailureMode::Notification, _) => RecordAndContinue,
            (_, Self::UserPromptSubmit) => PreserveMessageAndStop,
            (_, Self::PreToolUse | Self::PermissionRequest) => BlockAction,
            (_, Self::SubagentStart) => ReleaseReservation,
            _ => StopActivation,
        })
    }
    /// H1: permission gates fail closed. A false rejection costs a review;
    /// accepting an illegal result can execute an unreviewed effect.
    pub fn mode(self, requested: Option<FailureMode>) -> Result<FailureMode, ContractError> {
        use Event::*;
        use FailureMode::*;
        let default = match self {
            PostToolUse | ContextCompacted | SubagentStop | Stop => Notification,
            _ => Blocking,
        };
        match requested {
            Some(mode)
                if mode == default
                    || matches!(
                        self,
                        SessionStart | SessionResume | UserPromptSubmit | SubagentStart
                    ) =>
            {
                Ok(mode)
            }
            None => Ok(default),
            _ => Err(ContractError::Mode),
        }
    }

    pub fn validate(
        self,
        mode: FailureMode,
        result: &Outcome,
        tool: Option<&str>,
    ) -> Result<(), ContractError> {
        use Event::*;
        use Outcome::*;
        self.mode(Some(mode))?;
        let allowed = match result {
            Suggest { .. } | SystemMessage { .. } => true,
            Activate { .. } => matches!(
                self,
                SessionStart | SessionResume | UserPromptSubmit | SubagentStart | ContextCompacted
            ),
            AdditionalContext { .. } => !matches!(self, SubagentStop | Stop),
            Deny { .. } => mode == FailureMode::Blocking,
            Ask { .. } | UpdatedInput { .. } => self == PreToolUse,
        };
        if !allowed {
            return Err(ContractError::Outcome);
        }
        if matches!(result, UpdatedInput { .. })
            && !matches!(tool, Some("fs_read" | "fs_write" | "fs_patch" | "bash"))
        {
            return Err(ContractError::InputUpdate);
        }
        Ok(())
    }
}

/// Fact-specific fields keep an action phase, resume generation, compaction
/// and child terminal distinct even when their underlying DB row numbers match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", deny_unknown_fields)]
pub enum Instance {
    SessionStart {},
    SessionResume {
        resume_event_id: i64,
    },
    UserPromptSubmit {
        message_id: i64,
        target_activation: i64,
    },
    PreToolUse {
        action_id: String,
    },
    PermissionRequest {
        action_id: String,
    },
    PostToolUse {
        action_id: String,
    },
    ContextCompacted {
        compaction_event_id: i64,
    },
    SubagentStart {
        dispatch_id: i64,
    },
    SubagentStop {
        dispatch_id: i64,
        terminal_event_id: i64,
    },
    Stop {
        turn_id: i64,
        terminal_event_id: i64,
    },
}

impl Instance {
    pub fn event(&self) -> Event {
        match self {
            Self::SessionStart {} => Event::SessionStart,
            Self::SessionResume { .. } => Event::SessionResume,
            Self::UserPromptSubmit { .. } => Event::UserPromptSubmit,
            Self::PreToolUse { .. } => Event::PreToolUse,
            Self::PermissionRequest { .. } => Event::PermissionRequest,
            Self::PostToolUse { .. } => Event::PostToolUse,
            Self::ContextCompacted { .. } => Event::ContextCompacted,
            Self::SubagentStart { .. } => Event::SubagentStart,
            Self::SubagentStop { .. } => Event::SubagentStop,
            Self::Stop { .. } => Event::Stop,
        }
    }
}

pub mod claude;

#[cfg(test)]
mod tests;

mod registry;
pub use registry::*;
pub mod budget;

pub(crate) mod activation;
pub use activation::{ReviewedSkillHook, SkillHooks};
#[cfg(test)]
mod activation_tests;
