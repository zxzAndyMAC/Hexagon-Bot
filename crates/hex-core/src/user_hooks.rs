#![forbid(unsafe_code)]
//! User hooks can only restrict a host decision. The host still owns authorization,
//! workspace pinning, schema decoding, process isolation and approval consumption.

use crate::{
    ContentDigest, PrivacyShield, SecretRedactor, ToolPermissionVerdict,
    gitignore_matcher::GitignoreMatcher,
};
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookScope {
    UserGlobal,
    Workspace,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnFailure {
    FailClosed,
    FailOpen,
}

#[derive(Clone)]
pub struct UserToolHookSpec {
    pub hook_id: String,
    pub scope: HookScope,
    pub event: HookEvent,
    pub tool_matcher_glob: String,
    pub path_matcher_glob: Option<String>,
    pub command: String,
    pub args: Vec<String>,
    pub timeout_ms: u32,
    pub on_failure: OnFailure,
    pub run_async: bool,
    pub enabled: bool,
    pub expected_digest: Option<ContentDigest>,
}

impl UserToolHookSpec {
    pub fn new(hook_id: &str, event: HookEvent, command: &str) -> Self {
        Self {
            hook_id: hook_id.into(),
            scope: HookScope::UserGlobal,
            event,
            tool_matcher_glob: "*".into(),
            path_matcher_glob: None,
            command: command.into(),
            args: Vec::new(),
            timeout_ms: 5000,
            on_failure: match event {
                HookEvent::PreToolUse => OnFailure::FailClosed,
                HookEvent::PostToolUse => OnFailure::FailOpen,
            },
            run_async: false,
            enabled: true,
            expected_digest: None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum HookError {
    InvalidSpec,
    InvalidMatcher,
    Recursion,
    InvalidTarget,
}

struct CompiledHook {
    spec: UserToolHookSpec,
    tool: GitignoreMatcher,
    path: Option<GitignoreMatcher>,
}

fn compile_glob(pattern: &str) -> Result<GitignoreMatcher, HookError> {
    if pattern.trim() != pattern
        || pattern.is_empty()
        || pattern.starts_with(['!', '#', '/', '\u{feff}'])
        || pattern.ends_with('/')
        || pattern.chars().any(char::is_control)
    {
        return Err(HookError::InvalidMatcher);
    }
    GitignoreMatcher::parse(pattern).map_err(|_| HookError::InvalidMatcher)
}

/// Compile an immutable session snapshot. A matching positive ignore rule excludes
/// the target; reject shield failures separately so they never count as matches.
pub struct HookIndex {
    has_hooks: AtomicBool,
    hooks: Vec<CompiledHook>,
}

impl HookIndex {
    pub fn compile(specs: Vec<UserToolHookSpec>) -> Result<Self, HookError> {
        let mut hooks = Vec::new();
        let mut ids = BTreeSet::new();
        for spec in specs.into_iter().filter(|s| s.enabled) {
            if spec.hook_id.trim().is_empty()
                || !ids.insert(spec.hook_id.clone())
                || spec.command.trim().is_empty()
                || spec.command.chars().any(char::is_control)
                || spec.args.iter().any(|arg| arg.contains('\0'))
                || !(100..=30000).contains(&spec.timeout_ms)
                || (spec.run_async && spec.event != HookEvent::PostToolUse)
            {
                return Err(HookError::InvalidSpec);
            }
            hooks.push(CompiledHook {
                tool: compile_glob(&spec.tool_matcher_glob)?,
                path: spec
                    .path_matcher_glob
                    .as_deref()
                    .map(compile_glob)
                    .transpose()?,
                spec,
            });
        }
        Ok(Self {
            has_hooks: AtomicBool::new(!hooks.is_empty()),
            hooks,
        })
    }

    #[inline]
    pub fn has_hooks(&self) -> bool {
        self.has_hooks.load(Ordering::Relaxed)
    }

    /// Pass the parsed HEX_HOOK_DEPTH. Missing is zero; malformed values must fail closed.
    pub fn matching<'a>(
        &'a self,
        event: HookEvent,
        tool: &'a str,
        path: Option<&'a str>,
        depth: u32,
    ) -> Result<impl Iterator<Item = &'a UserToolHookSpec>, HookError> {
        if depth >= 1 {
            return Err(HookError::Recursion);
        }
        let shield = PrivacyShield::absent();
        if self.has_hooks()
            && (shield.evaluate(tool, false).is_blocked()
                || path.is_some_and(|p| shield.evaluate(p, false).is_blocked()))
        {
            return Err(HookError::InvalidTarget);
        }
        Ok(self.hooks.iter().filter_map(move |hook| {
            (hook.spec.event == event
                && !hook.tool.allows(&shield, tool, false)
                && hook
                    .path
                    .as_ref()
                    .is_none_or(|pattern| path.is_some_and(|p| !pattern.allows(&shield, p, false))))
            .then_some(&hook.spec)
        }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HookDecision {
    Allow,
    Ask,
    Deny,
}

impl From<ToolPermissionVerdict> for HookDecision {
    fn from(value: ToolPermissionVerdict) -> Self {
        match value {
            ToolPermissionVerdict::AutoAllow => Self::Allow,
            ToolPermissionVerdict::RequireScopedApproval
            | ToolPermissionVerdict::RequireHumanApproval => Self::Ask,
            ToolPermissionVerdict::DenyReadOnlyPlan => Self::Deny,
        }
    }
}

#[must_use]
pub fn merge_pre_tool_verdict(host: HookDecision, hook: HookDecision) -> HookDecision {
    host.max(hook)
}

#[derive(Clone, Copy)]
pub enum HookExit {
    Exited(i32),
    TimedOut,
    SpawnFailed,
}

/// Text is ordinary non-JSON output. Malformed JSON or invalid schema is InvalidJson.
#[derive(Clone, Copy)]
pub enum HookStdout {
    Empty,
    Text,
    InvalidJson,
    Json(HookDecision, bool),
}

pub struct InputReview {
    pub schema_valid: bool,
    pub privacy_allowed: bool,
    pub approval: HookDecision,
}

#[must_use]
pub struct HookOutcome {
    decision: HookDecision,
    updated_input: bool,
    pub warning: bool,
}

impl HookOutcome {
    pub fn updated_input(&self) -> bool {
        self.updated_input
    }

    /// Review must be for the replacement input, never the original approval.
    #[must_use]
    pub fn merge(&self, host: HookDecision, review: Option<InputReview>) -> HookDecision {
        let minimum = merge_pre_tool_verdict(host, self.decision);
        if !self.updated_input {
            return minimum;
        }
        match review {
            Some(r) if r.schema_valid && r.privacy_allowed => {
                merge_pre_tool_verdict(minimum, r.approval)
            }
            _ => HookDecision::Deny,
        }
    }
}

pub fn evaluate_user_hook_exit(
    exit: HookExit,
    stdout: HookStdout,
    policy: OnFailure,
) -> HookOutcome {
    use HookDecision::{Allow, Deny};
    use HookExit::Exited;
    let (decision, updated_input, warning) = match (exit, stdout) {
        (Exited(2), _) => (Deny, false, false),
        (Exited(0), HookStdout::Json(decision, changed)) => (decision, changed, false),
        (Exited(0), HookStdout::Empty | HookStdout::Text) => (Allow, false, true),
        _ => (
            if policy == OnFailure::FailOpen {
                Allow
            } else {
                Deny
            },
            false,
            true,
        ),
    };
    HookOutcome {
        decision,
        updated_input,
        warning,
    }
}

pub fn hook_feedback(stderr: &str, redactor: &SecretRedactor) -> String {
    redactor.bounded_terminal_text(stderr, 2048, false)
}

// Visit complete interpretations, reusing one buffer. A gap can join the text,
// separate it, or preserve the original layout. Never publish a partial search.
fn check_candidates(
    text: &str,
    gaps: &[(usize, char)],
    mut check: impl FnMut(&str) -> Option<()>,
) -> Option<()> {
    const MAX_CANDIDATES: usize = 64;
    let choices = |c| if c == ' ' { 2 } else { 3 };
    let mut count = 1;
    for &(_, c) in gaps {
        count *= choices(c);
        if count > MAX_CANDIDATES {
            return None;
        }
    }
    let mut candidate = String::with_capacity(text.len());
    for mut index in 1..count {
        candidate.clear();
        let mut start = 0;
        for &(offset, c) in gaps {
            candidate.push_str(&text[start..offset]);
            match index % choices(c) {
                0 => {}
                1 => candidate.push(' '),
                _ => candidate.push(c),
            }
            index /= choices(c);
            start = offset;
        }
        candidate.push_str(&text[start..]);
        check(&candidate)?;
    }
    Some(())
}

impl SecretRedactor {
    fn checked_terminal(&self, raw: &str, skip: usize, cap: usize) -> Option<(String, bool)> {
        let (visible, joined, gaps) = crate::cli_interop::terminal_text(raw, skip, cap);
        let patterns = Self::new();
        let mut canary = false;
        let mut check = |text: &str| {
            patterns.inspect(text).ok()?;
            canary |= self.inspect_canaries(text).is_err();
            Some(())
        };
        check(raw)?;
        check(&visible)?;
        check(&joined)?;
        // Even the shortest built-in prefix needs three contiguous graphic ASCII
        // bytes. Inserting whitespace cannot create them. Canaries are arbitrary.
        if self != &patterns
            || joined
                .as_bytes()
                .windows(3)
                .any(|s| s.iter().all(u8::is_ascii_graphic))
        {
            check_candidates(&joined, &gaps, check)?;
        }
        Some((visible, canary))
    }

    fn publish_terminal(&self, raw: &str, limit: usize, tail: bool) -> Option<String> {
        let (mut visible, mut marked) = self.checked_terminal(raw, 0, usize::MAX)?;
        let masked;
        let source = if marked {
            masked = self.redact_for_diagnostic(raw);
            (visible, marked) = self.checked_terminal(&masked, 0, usize::MAX)?;
            masked.as_str()
        } else {
            raw
        };
        if !marked && visible.len() > limit {
            let skip = if tail {
                visible.ceil_char_boundary(visible.len() - limit)
            } else {
                0
            };
            (visible, marked) = self.checked_terminal(source, skip, limit)?;
        }
        self.inspect(&visible).ok()?;
        (!marked).then_some(visible)
    }

    pub(crate) fn bounded_terminal_text(&self, raw: &str, limit: usize, tail: bool) -> String {
        self.publish_terminal(raw, limit, tail).unwrap_or_default()
    }
}
