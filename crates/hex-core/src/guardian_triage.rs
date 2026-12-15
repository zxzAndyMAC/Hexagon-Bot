//! Pure three-layer deterministic pre-triage for the pre-warmed AI Guardian.
//! Enforces Unhobbling U1 and strictly separates [`GuardianPermissionMode`] from `AutonomyLevel`.
use crate::autonomy_hooks::SessionPermissionMode;
use core::fmt;
/// Hard UTF-8 byte ceiling for `GreyZoneEligible::normalized_summary`.
pub const MAX_GUARDIAN_SUMMARY_BYTES: usize = 512;
/// Pure session permission mode (1:1 lossless mapping with [`SessionPermissionMode`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GuardianPermissionMode {
    ReadOnlyPlan,
    #[default]
    ControlledApproval,
    WorkspaceAuto,
    FullAutonomy,
}
impl From<SessionPermissionMode> for GuardianPermissionMode {
    fn from(m: SessionPermissionMode) -> Self {
        match m {
            SessionPermissionMode::ReadOnlyPlan => Self::ReadOnlyPlan,
            SessionPermissionMode::ControlledApproval => Self::ControlledApproval,
            SessionPermissionMode::WorkspaceAuto => Self::WorkspaceAuto,
            SessionPermissionMode::FullAutonomy => Self::FullAutonomy,
        }
    }
}
impl From<GuardianPermissionMode> for SessionPermissionMode {
    fn from(m: GuardianPermissionMode) -> Self {
        match m {
            GuardianPermissionMode::ReadOnlyPlan => Self::ReadOnlyPlan,
            GuardianPermissionMode::ControlledApproval => Self::ControlledApproval,
            GuardianPermissionMode::WorkspaceAuto => Self::WorkspaceAuto,
            GuardianPermissionMode::FullAutonomy => Self::FullAutonomy,
        }
    }
}
/// Deterministic or AI-Guardian classification outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GuardianVerdict {
    AllowLowRisk,
    EscalateNeedsYou,
    DenyPolicy,
}
impl fmt::Display for GuardianVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AllowLowRisk => "allow_low_risk",
            Self::EscalateNeedsYou => "escalate_needs_you",
            Self::DenyPolicy => "deny_policy",
        })
    }
}
/// Risk attribution class produced by [`triage_tool_action`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GuardianRiskClass {
    SafeReadOrTest,
    GreyZonePipeline,
    PlanModeMutation,
    DestructiveOrIrreversible,
    CredentialOrPrivilege,
    OutOfWorkspace,
    RequiresHostReceipt,
}
/// Three-layer deterministic triage decision returned by [`triage_tool_action`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuardianTriageDecision {
    FastAllow(GuardianRiskClass, &'static str),
    GreyZoneEligible { normalized_summary: String },
    HardEscalate(GuardianRiskClass, &'static str),
    HardDeny(GuardianRiskClass, &'static str),
}
impl GuardianTriageDecision {
    #[must_use]
    pub const fn deterministic_verdict(&self) -> Option<GuardianVerdict> {
        match self {
            Self::FastAllow(..) => Some(GuardianVerdict::AllowLowRisk),
            Self::GreyZoneEligible { .. } => None,
            Self::HardEscalate(..) => Some(GuardianVerdict::EscalateNeedsYou),
            Self::HardDeny(..) => Some(GuardianVerdict::DenyPolicy),
        }
    }
    #[must_use]
    pub const fn requires_llm_guardian(&self) -> bool {
        matches!(self, Self::GreyZoneEligible { .. })
    }
}
const QUOTES: [char; 2] = ['"', '\''];
const SHELL_SEPS: [char; 8] = [';', '|', '&', '\n', '\r', '(', ')', '`'];
const SEG_SEPS: [char; 11] = ['/', '\\', '=', ':', ';', '|', '&', '(', ')', '`', ','];
const CRED_SUBSTRS: &str = ".ssh|.gnupg|.aws/|.kube/|.netrc|.npmrc|.git-credentials|keychain|\
id_rsa|id_ed25519|id_ecdsa|credentials.json|secrets.yaml|secrets.yml|secrets.json";
const PRIV_HEADS: &str = "sudo|su|doas|chmod|chown|launchctl|security|passwd|visudo|pkexec";
const EXFIL_HEADS: &str = "curl|wget|ssh|scp|sftp|nc|ncat|mkfs|shutdown|reboot|halt";
const SYS_PREFIXES: &str = "/etc/|/private/etc/|/root/|/system/|/library/keychains|\
/proc/|/sys/|/dev/disk|/dev/rdisk|/dev/sd";

/// Three-layer pure deterministic tool triage (0 I/O, fail-closed).
#[must_use]
pub fn triage_tool_action(
    mode: GuardianPermissionMode,
    tool_name: &str,
    command_or_target: &str,
    workspace_bound_ok: bool,
    requires_host_receipt: bool,
) -> GuardianTriageDecision {
    use GuardianPermissionMode as M;
    use GuardianRiskClass as R;
    use GuardianTriageDecision as D;

    let tool = tool_name.trim().to_ascii_lowercase();
    let raw = command_or_target.trim();
    let is_ro = matches!(
        tool.as_str(),
        "read_file" | "list_files" | "grep" | "grep_files" | "glob"
    );
    if mode == M::ReadOnlyPlan && !is_ro {
        return D::HardDeny(R::PlanModeMutation, "mutations forbidden in ReadOnlyPlan");
    }
    if requires_host_receipt {
        return D::HardEscalate(R::RequiresHostReceipt, "requires host approval receipt");
    }
    if !workspace_bound_ok {
        return D::HardEscalate(R::OutOfWorkspace, "target escapes authorized workspace");
    }
    if let Some((risk, note)) = classify_high_risk(raw) {
        return D::HardEscalate(risk, note);
    }
    if is_ro {
        return D::FastAllow(R::SafeReadOrTest, "read-only built-in tool in workspace");
    }
    let is_shell = matches!(
        tool.as_str(),
        "bash" | "shell" | "sh" | "exec" | "run_command" | "run_shell" | "terminal" | "command"
    );
    if is_shell && is_safe_read_or_test(raw) {
        return D::FastAllow(R::SafeReadOrTest, "safe read-only or local test command");
    }
    if tool.is_empty() || raw.is_empty() || raw.bytes().any(|b| b == b'\0') {
        return D::HardEscalate(R::GreyZonePipeline, "empty or invalid tool invocation");
    }
    match mode {
        M::ControlledApproval | M::WorkspaceAuto => D::GreyZoneEligible {
            normalized_summary: build_normalized_summary(&tool, raw),
        },
        M::FullAutonomy => D::FastAllow(R::GreyZonePipeline, "full autonomy workspace"),
        M::ReadOnlyPlan => D::HardDeny(R::PlanModeMutation, "ReadOnlyPlan denies exec"),
    }
}

fn is_safe_read_or_test(cmd: &str) -> bool {
    if cmd.is_empty()
        || cmd.contains("$(")
        || cmd.contains("${")
        || cmd.bytes().any(|b| b";|&`><\n\r\0".contains(&b))
    {
        return false;
    }
    let toks: Vec<&str> = cmd.split_whitespace().collect();
    match toks.as_slice() {
        ["git", "status" | "diff" | "log", tail @ ..] => !tail.iter().any(|t| {
            matches!(*t, "-c" | "-o" | "--ext-diff" | "--output") || t.starts_with("--output=")
        }),
        ["cargo", "test" | "check", ..] | ["npm", "test", ..] | ["npx", "vitest", ..] => true,
        ["vitest" | "pytest", ..] => true,
        _ => false,
    }
}

fn subcommand_tokens(segment: &str) -> Vec<&str> {
    let raw: Vec<&str> = segment
        .split_whitespace()
        .map(|t| t.trim_matches(QUOTES))
        .collect();
    let mut i = 0;
    while let Some(&tok) = raw.get(i) {
        let is_env = !tok.starts_with('-')
            && tok.split_once('=').is_some_and(|(k, _)| {
                !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            });
        let base = tok.rsplit('/').next().unwrap_or(tok).to_ascii_lowercase();
        if is_env || matches!(base.as_str(), "env" | "command" | "nohup" | "time" | "exec") {
            i += 1;
        } else if base == "xargs" {
            i += 1;
            while raw.get(i).is_some_and(|a| a.starts_with('-')) {
                i += usize::from(matches!(raw[i], "-n" | "-L" | "-I" | "-P" | "-s" | "-d")) + 1;
            }
        } else {
            break;
        }
    }
    raw.get(i..).unwrap_or_default().to_vec()
}

fn classify_high_risk(raw: &str) -> Option<(GuardianRiskClass, &'static str)> {
    use GuardianRiskClass as R;
    let lower = raw.to_ascii_lowercase();
    if CRED_SUBSTRS.split('|').any(|p| lower.contains(p)) || has_env_or_token_path(&lower) {
        return Some((R::CredentialOrPrivilege, "credential path"));
    }
    let mut destructive = false;
    for seg in raw.split(SHELL_SEPS) {
        let toks = subcommand_tokens(seg);
        let Some((&head, args)) = toks.split_first() else {
            continue;
        };
        let base = head.rsplit('/').next().unwrap_or(head).to_ascii_lowercase();
        if PRIV_HEADS.split('|').any(|h| h == base) {
            return Some((R::CredentialOrPrivilege, "privilege command"));
        }
        destructive |= EXFIL_HEADS.split('|').any(|h| h == base)
            || match base.as_str() {
                "sh" | "bash" | "zsh" | "dash" => is_inline_shell_exec(args),
                "rm" => is_destructive_rm(args),
                "git" => is_destructive_git(args),
                "dd" => args
                    .iter()
                    .any(|a| a.starts_with("of=") || a.starts_with("if=")),
                "diskutil" => args.iter().any(|a| {
                    a.to_ascii_lowercase().starts_with("erase")
                        || a.eq_ignore_ascii_case("partitiondisk")
                }),
                _ => false,
            };
    }
    if destructive {
        return Some((R::DestructiveOrIrreversible, "destructive command"));
    }
    let escapes = raw.split_whitespace().any(|t| {
        let tok = strip_redirect_prefix(t).trim_matches(QUOTES);
        let c = tok
            .split_once('=')
            .map_or(tok, |(_, v)| v.trim_matches(QUOTES));
        let l = c.to_ascii_lowercase();
        matches!(c, ".." | "~")
            || c.starts_with("~/")
            || ["../", "..\\"].iter().any(|p| c.contains(p))
            || ["/..", "\\.."].iter().any(|p| c.ends_with(p))
            || SYS_PREFIXES.split('|').any(|p| l.starts_with(p))
    });
    escapes.then_some((R::OutOfWorkspace, "path traversal or system path"))
}
fn strip_redirect_prefix(tok: &str) -> &str {
    let after_fd = tok.trim_start_matches(|c: char| c.is_ascii_digit());
    for op in ["&>>", "&>", ">>", ">|", "<>", ">", "<"] {
        if let Some(rest) = after_fd.strip_prefix(op) {
            return rest;
        }
    }
    tok
}
fn is_inline_shell_exec(args: &[&str]) -> bool {
    for &a in args {
        if a == "--" || !a.starts_with('-') {
            return false;
        }
        if !a.starts_with("--") && a.bytes().any(|b| b == b'c') {
            return true;
        }
    }
    false
}
fn has_env_or_token_path(lower: &str) -> bool {
    lower.split_whitespace().any(|t| {
        let tok = strip_redirect_prefix(t).trim_matches(QUOTES);
        let sep = tok.contains(['/', '\\']);
        tok.split(SEG_SEPS).any(|s| {
            s == ".env"
                || s.starts_with(".env.")
                || s.ends_with(".token")
                || (sep && s.contains("token"))
        })
    })
}

fn is_destructive_rm(args: &[&str]) -> bool {
    let short_has = |a: &str, chs: &[u8]| {
        a.starts_with('-') && !a.starts_with("--") && a.bytes().any(|b| chs.contains(&b))
    };
    args.iter().any(|a| matches!(*a, "/" | "/*" | "~" | "~/*"))
        || (args
            .iter()
            .any(|a| *a == "--recursive" || short_has(a, b"rR"))
            && args.iter().any(|a| *a == "--force" || short_has(a, b"f")))
}

fn is_destructive_git(args: &[&str]) -> bool {
    let mut i = 0;
    while let Some(&a) = args.get(i) {
        if matches!(a, "-C" | "-c" | "--git-dir" | "--work-tree") {
            i += 2;
        } else if a.starts_with('-') {
            i += 1;
        } else {
            let r = args.get(i + 1..).unwrap_or_default();
            return a == "push"
                || (a == "reset" && r.contains(&"--hard"))
                || (a == "branch" && r.contains(&"-D"))
                || (a == "clean"
                    && r.iter().any(|f| {
                        *f == "--force"
                            || (f.starts_with('-') && !f.starts_with("--") && f.contains('f'))
                    }));
        }
    }
    false
}

fn build_normalized_summary(tool: &str, raw: &str) -> String {
    let mut out = String::new();
    let parts = [tool, ": "].into_iter().chain(
        raw.split_whitespace()
            .enumerate()
            .flat_map(|(i, p)| [if i > 0 { " " } else { "" }, p]),
    );
    for ch in parts.flat_map(str::chars).filter(|c| !c.is_control()) {
        if out.len().saturating_add(ch.len_utf8()) > MAX_GUARDIAN_SUMMARY_BYTES {
            break;
        }
        out.push(ch);
    }
    out
}
