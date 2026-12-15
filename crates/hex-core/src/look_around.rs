//! Wave 3 Look-Around hard read-only safety guardrail (`LookAroundPolicy` & `LookAroundScheduleGuard`).
//!
//! Cost model (fail-closed):
//! - False negative (blocking a borderline read command during unattended Look-Around):
//!   costs one manual check or suggested next step for the user.
//! - False positive (allowing a write, git mutation, shell redirection, config injection,
//!   or external message send during unattended Look-Around): causes unreviewed side effects.
//!
//! Therefore this guardrail enforces structural allowlists and explicit mutation denylists at
//! the tool/command boundary with ZERO reliance on LLM prompt compliance.

use core::fmt;
use std::collections::BTreeMap;

use crate::hash::ContentDigest;
use crate::time::LogicalTime;

/// Exact canonical refusal message returned on every blocked Look-Around action.
pub const LOOK_AROUND_REFUSAL_MESSAGE: &str =
    "Looking around can only read. Suggest this as a next step instead.";

/// Minutes in a 24-hour day for validated [`QuietHours`] calculations.
pub const MINUTES_PER_DAY: u16 = 1_440;

/// Structural tool classification evaluated by [`LookAroundPolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LookAroundToolKind {
    // Allowed read-only tools
    ReadFile,
    ListDirectory,
    SearchCode,
    GitRead,
    ScmRead,
    CheckStatus,
    DiagnosticsRead,
    // Denied mutating / external / unknown tools
    WriteFile,
    MutateGit,
    RunShell,
    SendExternalMessage,
    DispatchMutation,
    CreatePullRequest,
    ApproveAction,
    Unknown,
}

impl LookAroundToolKind {
    #[must_use]
    pub const fn is_read_only(self) -> bool {
        matches!(
            self,
            Self::ReadFile
                | Self::ListDirectory
                | Self::SearchCode
                | Self::GitRead
                | Self::ScmRead
                | Self::CheckStatus
                | Self::DiagnosticsRead
        )
    }
}

/// Structured command invocation evaluated by [`LookAroundPolicy`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LookAroundCommandRequest {
    pub executable: String,
    pub args: Vec<String>,
}

/// Action inspected by [`LookAroundPolicy::check_action`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LookAroundAction {
    Tool(LookAroundToolKind),
    Command(LookAroundCommandRequest),
}

/// Specific reason a Look-Around action was rejected fail-closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LookAroundDenyReason {
    MutatingTool(LookAroundToolKind),
    EmptyExecutable,
    ExecutablePathTraversal,
    ExecutableNotAllowed(String),
    ShellMetacharacterDetected,
    DangerousArgument(String),
    SubcommandNotAllowed {
        executable: String,
        subcommand: String,
    },
    MissingSubcommand(String),
    GitConfigInjection,
    NonReadOnlyHttpMethod(String),
}

/// Outcome of evaluating a [`LookAroundAction`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LookAroundDecision {
    Allowed,
    Denied {
        reason: LookAroundDenyReason,
        refusal_message: &'static str,
    },
}

impl LookAroundDecision {
    #[must_use]
    pub const fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed)
    }

    #[must_use]
    pub const fn deny(reason: LookAroundDenyReason) -> Self {
        Self::Denied {
            reason,
            refusal_message: LOOK_AROUND_REFUSAL_MESSAGE,
        }
    }
}

/// Hard structural read-only gate for unattended Look-Around scans.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LookAroundPolicy;

impl LookAroundPolicy {
    /// Evaluates whether `action` is strictly read-only.
    #[must_use]
    pub fn check_action(&self, action: &LookAroundAction) -> LookAroundDecision {
        match action {
            LookAroundAction::Tool(kind) => self.check_tool(*kind),
            LookAroundAction::Command(cmd) => self.check_command(cmd),
        }
    }

    /// Evaluates a [`LookAroundToolKind`] against the strict read-only allowlist.
    #[must_use]
    pub const fn check_tool(&self, kind: LookAroundToolKind) -> LookAroundDecision {
        if kind.is_read_only() {
            LookAroundDecision::Allowed
        } else {
            LookAroundDecision::deny(LookAroundDenyReason::MutatingTool(kind))
        }
    }

    /// Evaluates a command invocation against strict executable allowlist, subcommand rules,
    /// shell metacharacter ban, and write/mutation/exfiltration argument denylist.
    #[must_use]
    pub fn check_command(&self, cmd: &LookAroundCommandRequest) -> LookAroundDecision {
        let raw_exe = cmd.executable.as_str();
        if raw_exe.is_empty() {
            return LookAroundDecision::deny(LookAroundDenyReason::EmptyExecutable);
        }
        if raw_exe != raw_exe.trim()
            || raw_exe
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
            || contains_shell_metachar(raw_exe)
        {
            return LookAroundDecision::deny(LookAroundDenyReason::ShellMetacharacterDetected);
        }
        if raw_exe.contains('\\') {
            return LookAroundDecision::deny(LookAroundDenyReason::ExecutablePathTraversal);
        }

        const TRUSTED_BIN_PREFIXES: &[&str] = &[
            "/usr/bin/",
            "/bin/",
            "/usr/local/bin/",
            "/opt/homebrew/bin/",
        ];
        let basename = if raw_exe.contains('/') {
            let Some(rest) = TRUSTED_BIN_PREFIXES
                .iter()
                .find_map(|prefix| raw_exe.strip_prefix(prefix))
            else {
                return LookAroundDecision::deny(LookAroundDenyReason::ExecutablePathTraversal);
            };
            if rest.is_empty() || rest.contains('/') || rest == "." || rest == ".." {
                return LookAroundDecision::deny(LookAroundDenyReason::ExecutablePathTraversal);
            }
            rest
        } else {
            if raw_exe == "." || raw_exe == ".." {
                return LookAroundDecision::deny(LookAroundDenyReason::ExecutablePathTraversal);
            }
            raw_exe
        };
        let normalized_exe = basename.to_ascii_lowercase();

        // Check every argument for shell metacharacters and global write/mutation/exfil flags.
        for arg in &cmd.args {
            if contains_shell_metachar(arg) {
                return LookAroundDecision::deny(LookAroundDenyReason::ShellMetacharacterDetected);
            }
            if is_globally_denied_arg(arg) {
                return LookAroundDecision::deny(LookAroundDenyReason::DangerousArgument(
                    arg.clone(),
                ));
            }
        }

        match normalized_exe.as_str() {
            "git" => check_git_args(&cmd.args),
            "gh" => check_gh_args(&cmd.args),
            "orca" => check_orca_args(&cmd.args),
            "rg" => check_rg_args(&cmd.args),
            "fd" => check_fd_args(&cmd.args),
            "ls" | "cat" | "head" | "tail" | "stat" | "wc" => LookAroundDecision::Allowed,
            _ => LookAroundDecision::deny(LookAroundDenyReason::ExecutableNotAllowed(
                normalized_exe,
            )),
        }
    }
}

fn contains_shell_metachar(text: &str) -> bool {
    if text.contains("&&")
        || text.contains("||")
        || text.contains(">>")
        || text.contains("$(")
        || text.contains("${")
    {
        return true;
    }
    text.bytes()
        .any(|b| matches!(b, b'>' | b'<' | b'|' | b'&' | b';' | b'`' | b'\n' | b'\r' | b'\0'))
}

fn is_globally_denied_arg(arg: &str) -> bool {
    let lower = arg.to_ascii_lowercase();
    const LONG_DENYLIST: &[&str] = &[
        "--write",
        "--edit",
        "--delete",
        "--remove",
        "--push",
        "--commit",
        "--merge",
        "--rebase",
        "--reset",
        "--checkout",
        "--apply",
        "--fix",
        "--in-place",
        "--output",
        "--out",
        "--download",
        "--join",
        "--offer",
        "--post",
        "--send",
        "--comment",
        "--review",
        "--approve",
        "--close",
        "--reopen",
        "--force",
        "--set",
        "--create",
        "--update",
        "--cancel",
        "--reply",
        "--exec",
        "--exec-batch",
        "--upload-pack",
        "--receive-pack",
        "--web",
        "--watch",
    ];
    for &flag in LONG_DENYLIST {
        if lower == flag || lower.starts_with(&format!("{flag}=")) {
            return true;
        }
    }
    // Short flags (exact match or attached `=` / value for output flags).
    if matches!(arg, "-w" | "-d" | "-D" | "-i" | "-o") {
        return true;
    }
    if lower.starts_with("-o=") || (arg.starts_with("-o") && arg.len() > 2) {
        return true;
    }
    false
}

fn short_flag_cluster(arg: &str) -> Option<&str> {
    if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
        Some(&arg[1..])
    } else {
        None
    }
}

fn check_git_args(args: &[String]) -> LookAroundDecision {
    // Reject git config injection (`-c`, `--config`, `--config-env`, `--exec-path`) anywhere.
    for arg in args {
        let lower = arg.to_ascii_lowercase();
        if arg == "-c"
            || arg.starts_with("-c=")
            || lower == "--config"
            || lower.starts_with("--config=")
            || lower == "--config-env"
            || lower.starts_with("--config-env=")
            || lower == "--exec-path"
            || lower.starts_with("--exec-path=")
            || lower == "--ext-diff"
            || lower == "--textconv"
        {
            return LookAroundDecision::deny(LookAroundDenyReason::GitConfigInjection);
        }
    }

    // Parse optional safe leading flags (`--no-pager`, `-C <safe-dir>`).
    let mut idx = 0usize;
    while idx < args.len() {
        let cur = args[idx].as_str();
        if cur == "--no-pager" {
            idx += 1;
        } else if cur == "-C" {
            let Some(dir) = args.get(idx + 1) else {
                return LookAroundDecision::deny(LookAroundDenyReason::MissingSubcommand(
                    "git".to_owned(),
                ));
            };
            if dir.is_empty() || dir.split('/').any(|s| s == "..") {
                return LookAroundDecision::deny(LookAroundDenyReason::DangerousArgument(
                    dir.clone(),
                ));
            }
            idx += 2;
        } else {
            break;
        }
    }

    let Some(subcommand) = args.get(idx) else {
        return LookAroundDecision::deny(LookAroundDenyReason::MissingSubcommand("git".to_owned()));
    };
    let sub_lower = subcommand.to_ascii_lowercase();
    let rest = &args[idx + 1..];

    match sub_lower.as_str() {
        "status" | "log" | "diff" | "show" | "rev-parse" | "ls-files" => {
            LookAroundDecision::Allowed
        }
        "branch" => check_git_branch_read_only(rest),
        _ => LookAroundDecision::deny(LookAroundDenyReason::SubcommandNotAllowed {
            executable: "git".to_owned(),
            subcommand: subcommand.clone(),
        }),
    }
}

fn check_git_branch_read_only(rest: &[String]) -> LookAroundDecision {
    // Only allow strictly read-only listing flags on `git branch`; reject branch creation,
    // rename, copy, delete, or upstream mutation.
    let mut idx = 0usize;
    while idx < rest.len() {
        let arg = rest[idx].as_str();
        let lower = arg.to_ascii_lowercase();
        let allowed_flag = matches!(
            arg,
            "--list"
                | "-l"
                | "-a"
                | "--all"
                | "-r"
                | "--remotes"
                | "-v"
                | "-vv"
                | "--verbose"
                | "--show-current"
                | "--no-color"
                | "--merged"
                | "--no-merged"
                | "--contains"
                | "--no-contains"
        ) || lower.starts_with("--format=")
            || lower.starts_with("--sort=")
            || lower.starts_with("--color=");
        if !allowed_flag {
            return LookAroundDecision::deny(LookAroundDenyReason::DangerousArgument(
                arg.to_owned(),
            ));
        }
        idx += 1;
    }
    LookAroundDecision::Allowed
}

fn check_gh_args(args: &[String]) -> LookAroundDecision {
    // Reject `--web`, `--watch`, and any short-flag cluster containing `w`/`W` across all `gh` commands.
    for arg in args {
        let lower = arg.to_ascii_lowercase();
        if lower == "--web"
            || lower.starts_with("--web=")
            || lower == "--watch"
            || lower.starts_with("--watch=")
        {
            return LookAroundDecision::deny(LookAroundDenyReason::DangerousArgument(arg.clone()));
        }
        if let Some(cluster) = short_flag_cluster(arg)
            && cluster.bytes().any(|b| b == b'w' || b == b'W')
        {
            return LookAroundDecision::deny(LookAroundDenyReason::DangerousArgument(arg.clone()));
        }
    }

    let Some(group) = args.first() else {
        return LookAroundDecision::deny(LookAroundDenyReason::MissingSubcommand("gh".to_owned()));
    };
    let group_lower = group.to_ascii_lowercase();
    match group_lower.as_str() {
        "pr" => {
            let Some(action) = args.get(1) else {
                return LookAroundDecision::deny(LookAroundDenyReason::MissingSubcommand(
                    "gh pr".to_owned(),
                ));
            };
            if matches!(
                action.to_ascii_lowercase().as_str(),
                "view" | "checks" | "diff" | "list"
            ) {
                LookAroundDecision::Allowed
            } else {
                LookAroundDecision::deny(LookAroundDenyReason::SubcommandNotAllowed {
                    executable: "gh".to_owned(),
                    subcommand: format!("pr {action}"),
                })
            }
        }
        "issue" | "run" => {
            let Some(action) = args.get(1) else {
                return LookAroundDecision::deny(LookAroundDenyReason::MissingSubcommand(format!(
                    "gh {group_lower}"
                )));
            };
            if matches!(action.to_ascii_lowercase().as_str(), "view" | "list") {
                LookAroundDecision::Allowed
            } else {
                LookAroundDecision::deny(LookAroundDenyReason::SubcommandNotAllowed {
                    executable: "gh".to_owned(),
                    subcommand: format!("{group_lower} {action}"),
                })
            }
        }
        "api" => check_gh_api_args(&args[1..]),
        _ => LookAroundDecision::deny(LookAroundDenyReason::SubcommandNotAllowed {
            executable: "gh".to_owned(),
            subcommand: group.clone(),
        }),
    }
}

fn is_safe_gh_api_header(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Some((name, _)) = trimmed.split_once(':') else {
        return false;
    };
    let name_lower = name.trim().to_ascii_lowercase();
    if name_lower.is_empty() {
        return false;
    }
    !matches!(
        name_lower.as_str(),
        "authorization" | "proxy-authorization" | "cookie" | "x-api-key" | "x-auth-token"
    ) && !name_lower.starts_with("x-auth")
}

fn check_gh_api_args(rest: &[String]) -> LookAroundDecision {
    // Strict read-only flag allowlist for `gh api`: reject any bundled short-flag cluster
    // (such as `-sXPOST`, `-sf`, `-sF`) and any unrecognized flag fail-closed.
    let mut idx = 0usize;
    while idx < rest.len() {
        let arg = rest[idx].as_str();
        if !arg.starts_with('-') {
            idx += 1;
            continue;
        }
        let lower = arg.to_ascii_lowercase();

        // Reject standalone or bundled mutation/body short flags explicitly first.
        if let Some(cluster) = short_flag_cluster(arg)
            && cluster.len() > 1
        {
            return LookAroundDecision::deny(LookAroundDenyReason::DangerousArgument(
                arg.to_owned(),
            ));
        }

        // Explicit HTTP method flags (`-X GET`, `--method GET`, `--method=GET` ONLY).
        if arg == "-X" || lower == "--method" {
            let Some(method) = rest.get(idx + 1) else {
                return LookAroundDecision::deny(LookAroundDenyReason::NonReadOnlyHttpMethod(
                    String::new(),
                ));
            };
            if !method.eq_ignore_ascii_case("GET") {
                return LookAroundDecision::deny(LookAroundDenyReason::NonReadOnlyHttpMethod(
                    method.clone(),
                ));
            }
            idx += 2;
            continue;
        }
        if let Some(method) = lower.strip_prefix("--method=") {
            if !method.eq_ignore_ascii_case("get") {
                return LookAroundDecision::deny(LookAroundDenyReason::NonReadOnlyHttpMethod(
                    method.to_owned(),
                ));
            }
            idx += 1;
            continue;
        }

        // Allowed standalone boolean flags.
        if matches!(lower.as_str(), "--paginate" | "--slurp" | "--silent") || arg == "-s" {
            idx += 1;
            continue;
        }

        // Allowed value-taking read-only flags.
        if matches!(lower.as_str(), "--jq" | "--cache" | "--hostname") || arg == "-q" {
            if rest.get(idx + 1).is_none_or(|val| val.is_empty()) {
                return LookAroundDecision::deny(LookAroundDenyReason::DangerousArgument(
                    arg.to_owned(),
                ));
            }
            idx += 2;
            continue;
        }
        if lower.starts_with("--jq=")
            || lower.starts_with("--cache=")
            || lower.starts_with("--hostname=")
        {
            idx += 1;
            continue;
        }

        // Allowed `--header` / `-H` ONLY without auth/cookie mutation.
        if lower == "--header" || arg == "-H" {
            let Some(val) = rest.get(idx + 1) else {
                return LookAroundDecision::deny(LookAroundDenyReason::DangerousArgument(
                    arg.to_owned(),
                ));
            };
            if !is_safe_gh_api_header(val) {
                return LookAroundDecision::deny(LookAroundDenyReason::DangerousArgument(
                    val.clone(),
                ));
            }
            idx += 2;
            continue;
        }
        if let Some(val) = arg
            .strip_prefix("--header=")
            .or_else(|| arg.strip_prefix("--HEADER="))
        {
            if !is_safe_gh_api_header(val) {
                return LookAroundDecision::deny(LookAroundDenyReason::DangerousArgument(
                    arg.to_owned(),
                ));
            }
            idx += 1;
            continue;
        }

        // Default deny every other flag (including `-f`, `-F`, `--field`, `--raw-field`, `--input`, etc.).
        return LookAroundDecision::deny(LookAroundDenyReason::DangerousArgument(arg.to_owned()));
    }
    LookAroundDecision::Allowed
}

fn check_orca_args(args: &[String]) -> LookAroundDecision {
    let normalized: Vec<String> = args
        .iter()
        .take(3)
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let slices: Vec<&str> = normalized.iter().map(String::as_str).collect();
    let allowed = matches!(
        slices.as_slice(),
        ["bot", "item", "list" | "show"]
            | ["bot", "work", "list", ..]
            | ["worktree", "ps", ..]
            | ["repo", "list", ..]
    );
    if allowed {
        LookAroundDecision::Allowed
    } else if args.is_empty() {
        LookAroundDecision::deny(LookAroundDenyReason::MissingSubcommand("orca".to_owned()))
    } else {
        LookAroundDecision::deny(LookAroundDenyReason::SubcommandNotAllowed {
            executable: "orca".to_owned(),
            subcommand: args.iter().take(3).cloned().collect::<Vec<_>>().join(" "),
        })
    }
}

fn check_rg_args(args: &[String]) -> LookAroundDecision {
    for arg in args {
        let lower = arg.to_ascii_lowercase();
        if lower == "--pre"
            || lower.starts_with("--pre=")
            || lower == "--pre-glob"
            || lower.starts_with("--pre-glob=")
        {
            return LookAroundDecision::deny(LookAroundDenyReason::DangerousArgument(arg.clone()));
        }
    }
    LookAroundDecision::Allowed
}

fn check_fd_args(args: &[String]) -> LookAroundDecision {
    for arg in args {
        let lower = arg.to_ascii_lowercase();
        if lower == "--exec"
            || lower.starts_with("--exec=")
            || lower == "--exec-batch"
            || lower.starts_with("--exec-batch=")
        {
            return LookAroundDecision::deny(LookAroundDenyReason::DangerousArgument(arg.clone()));
        }
        if let Some(cluster) = short_flag_cluster(arg)
            && cluster.bytes().any(|b| b == b'x' || b == b'X')
        {
            return LookAroundDecision::deny(LookAroundDenyReason::DangerousArgument(arg.clone()));
        }
    }
    LookAroundDecision::Allowed
}

/// Configuration errors for [`QuietHours`] and [`LookAroundBudget`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LookAroundConfigError {
    InvalidQuietHourMinute(u16),
    ZeroMaxRunsPerWindow,
    ZeroWindowDuration,
    ZeroMaxTokensPerRun,
}

impl fmt::Display for LookAroundConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidQuietHourMinute(m) => {
                write!(f, "quiet hour minute {m} must be strictly less than 1440")
            }
            Self::ZeroMaxRunsPerWindow => {
                f.write_str("max_runs_per_window must be greater than zero")
            }
            Self::ZeroWindowDuration => f.write_str("window_ms must be greater than zero"),
            Self::ZeroMaxTokensPerRun => {
                f.write_str("max_tokens_per_run must be greater than zero")
            }
        }
    }
}

impl std::error::Error for LookAroundConfigError {}

/// Half-open daily quiet window `[start_minute_of_day, end_minute_of_day)` with overnight wrap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct QuietHours {
    start_minute_of_day: u16,
    end_minute_of_day: u16,
}

impl QuietHours {
    /// Validates both minute bounds `< 1_440`.
    pub const fn new(
        start_minute_of_day: u16,
        end_minute_of_day: u16,
    ) -> Result<Self, LookAroundConfigError> {
        if start_minute_of_day >= MINUTES_PER_DAY {
            return Err(LookAroundConfigError::InvalidQuietHourMinute(
                start_minute_of_day,
            ));
        }
        if end_minute_of_day >= MINUTES_PER_DAY {
            return Err(LookAroundConfigError::InvalidQuietHourMinute(
                end_minute_of_day,
            ));
        }
        Ok(Self {
            start_minute_of_day,
            end_minute_of_day,
        })
    }

    #[must_use]
    pub const fn start_minute_of_day(self) -> u16 {
        self.start_minute_of_day
    }

    #[must_use]
    pub const fn end_minute_of_day(self) -> u16 {
        self.end_minute_of_day
    }

    /// Returns `true` when `minute_of_day` falls inside the quiet window (supports overnight wrap
    /// such as `23:00..07:00` -> `1380..420`). Fails closed (`true`) for out-of-range minutes.
    #[must_use]
    pub const fn contains(self, minute_of_day: u16) -> bool {
        if minute_of_day >= MINUTES_PER_DAY {
            return true;
        }
        if self.start_minute_of_day == self.end_minute_of_day {
            false
        } else if self.start_minute_of_day < self.end_minute_of_day {
            minute_of_day >= self.start_minute_of_day && minute_of_day < self.end_minute_of_day
        } else {
            minute_of_day >= self.start_minute_of_day || minute_of_day < self.end_minute_of_day
        }
    }
}

/// Validated rate, token, and deduplication bounds for periodic Look-Around execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LookAroundBudget {
    max_runs_per_window: u32,
    window_ms: u64,
    min_interval_ms: u64,
    max_tokens_per_run: u64,
    dedupe_ttl_ms: u64,
}

impl LookAroundBudget {
    pub const fn new(
        max_runs_per_window: u32,
        window_ms: u64,
        min_interval_ms: u64,
        max_tokens_per_run: u64,
        dedupe_ttl_ms: u64,
    ) -> Result<Self, LookAroundConfigError> {
        if max_runs_per_window == 0 {
            return Err(LookAroundConfigError::ZeroMaxRunsPerWindow);
        }
        if window_ms == 0 {
            return Err(LookAroundConfigError::ZeroWindowDuration);
        }
        if max_tokens_per_run == 0 {
            return Err(LookAroundConfigError::ZeroMaxTokensPerRun);
        }
        Ok(Self {
            max_runs_per_window,
            window_ms,
            min_interval_ms,
            max_tokens_per_run,
            dedupe_ttl_ms,
        })
    }

    #[must_use]
    pub const fn max_runs_per_window(self) -> u32 {
        self.max_runs_per_window
    }

    #[must_use]
    pub const fn window_ms(self) -> u64 {
        self.window_ms
    }

    #[must_use]
    pub const fn min_interval_ms(self) -> u64 {
        self.min_interval_ms
    }

    #[must_use]
    pub const fn max_tokens_per_run(self) -> u64 {
        self.max_tokens_per_run
    }

    #[must_use]
    pub const fn dedupe_ttl_ms(self) -> u64 {
        self.dedupe_ttl_ms
    }
}

/// Caller-supplied parameters for one candidate Look-Around run (zero ambient clock).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LookAroundRunRequest {
    pub minute_of_day: u16,
    pub estimated_tokens: u64,
    pub dedupe_key: ContentDigest,
}

/// Reason a scheduled Look-Around run was skipped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LookAroundSkipReason {
    Disabled,
    InvalidMinuteOfDay(u16),
    InQuietHours,
    IntervalNotElapsed { remaining_ms: u64 },
    WindowBudgetExhausted {
        runs_in_window: u32,
        max_runs_per_window: u32,
    },
    TokenBudgetExceeded {
        requested_tokens: u64,
        max_tokens_per_run: u64,
    },
    DuplicateDedupeKey,
}

/// Outcome of [`LookAroundScheduleGuard::evaluate_run`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LookAroundRunDecision {
    Allowed,
    Rejected(LookAroundSkipReason),
}

/// Stateful frequency, quiet-hours, token-budget, and deduplication guard for Look-Around.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LookAroundScheduleGuard {
    enabled: bool,
    quiet_hours: Option<QuietHours>,
    budget: LookAroundBudget,
    last_run_at: Option<LogicalTime>,
    recent_runs: Vec<LogicalTime>,
    seen_dedupe_keys: BTreeMap<ContentDigest, LogicalTime>,
}

impl LookAroundScheduleGuard {
    #[must_use]
    pub const fn new(
        enabled: bool,
        quiet_hours: Option<QuietHours>,
        budget: LookAroundBudget,
    ) -> Self {
        Self {
            enabled,
            quiet_hours,
            budget,
            last_run_at: None,
            recent_runs: Vec::new(),
            seen_dedupe_keys: BTreeMap::new(),
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_quiet_hours(&mut self, quiet_hours: Option<QuietHours>) {
        self.quiet_hours = quiet_hours;
    }

    #[must_use]
    pub const fn quiet_hours(&self) -> Option<QuietHours> {
        self.quiet_hours
    }

    #[must_use]
    pub const fn budget(&self) -> LookAroundBudget {
        self.budget
    }

    #[must_use]
    pub const fn last_run_at(&self) -> Option<LogicalTime> {
        self.last_run_at
    }

    #[must_use]
    pub fn tracked_dedupe_key_count(&self) -> usize {
        self.seen_dedupe_keys.len()
    }

    /// Evaluates whether a candidate Look-Around run may execute at monotonic time `now`.
    ///
    /// Transactional: validates every gate (including monotonic `now >= last_run_at`) BEFORE
    /// pruning or mutating rate-limit / dedupe state, and NEVER prunes entries with timestamp `> now`.
    #[must_use]
    pub fn evaluate_run(
        &mut self,
        req: LookAroundRunRequest,
        now: LogicalTime,
    ) -> LookAroundRunDecision {
        if !self.enabled {
            return LookAroundRunDecision::Rejected(LookAroundSkipReason::Disabled);
        }
        if req.minute_of_day >= MINUTES_PER_DAY {
            return LookAroundRunDecision::Rejected(LookAroundSkipReason::InvalidMinuteOfDay(
                req.minute_of_day,
            ));
        }
        if self
            .quiet_hours
            .is_some_and(|qh| qh.contains(req.minute_of_day))
        {
            return LookAroundRunDecision::Rejected(LookAroundSkipReason::InQuietHours);
        }
        if let Some(last) = self.last_run_at {
            if now < last {
                return LookAroundRunDecision::Rejected(LookAroundSkipReason::IntervalNotElapsed {
                    remaining_ms: self.budget.min_interval_ms,
                });
            }
            let elapsed = now.saturating_sub(last);
            if elapsed < self.budget.min_interval_ms {
                return LookAroundRunDecision::Rejected(LookAroundSkipReason::IntervalNotElapsed {
                    remaining_ms: self.budget.min_interval_ms - elapsed,
                });
            }
        }

        let window_ms = self.budget.window_ms;
        let active_runs_count = self
            .recent_runs
            .iter()
            .filter(|&&t| t > now || now.saturating_sub(t) < window_ms)
            .count();
        let runs_in_window = u32::try_from(active_runs_count).unwrap_or(u32::MAX);
        if runs_in_window >= self.budget.max_runs_per_window {
            return LookAroundRunDecision::Rejected(LookAroundSkipReason::WindowBudgetExhausted {
                runs_in_window,
                max_runs_per_window: self.budget.max_runs_per_window,
            });
        }
        if req.estimated_tokens > self.budget.max_tokens_per_run {
            return LookAroundRunDecision::Rejected(LookAroundSkipReason::TokenBudgetExceeded {
                requested_tokens: req.estimated_tokens,
                max_tokens_per_run: self.budget.max_tokens_per_run,
            });
        }

        let dedupe_ttl_ms = self.budget.dedupe_ttl_ms;
        if dedupe_ttl_ms > 0
            && self
                .seen_dedupe_keys
                .get(&req.dedupe_key)
                .is_some_and(|&seen_at| seen_at > now || now.saturating_sub(seen_at) < dedupe_ttl_ms)
        {
            return LookAroundRunDecision::Rejected(LookAroundSkipReason::DuplicateDedupeKey);
        }

        // Allowed: prune strictly expired entries (`<= now`) and record this run.
        self.recent_runs
            .retain(|&t| t > now || now.saturating_sub(t) < window_ms);
        if dedupe_ttl_ms == 0 {
            self.seen_dedupe_keys.clear();
        } else {
            self.seen_dedupe_keys
                .retain(|_, seen_at| *seen_at > now || now.saturating_sub(*seen_at) < dedupe_ttl_ms);
        }
        self.last_run_at = Some(now);
        self.recent_runs.push(now);
        if dedupe_ttl_ms > 0 {
            self.seen_dedupe_keys.insert(req.dedupe_key, now);
        }
        LookAroundRunDecision::Allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::sha256;

    fn cmd(executable: &str, args: &[&str]) -> LookAroundAction {
        LookAroundAction::Command(LookAroundCommandRequest {
            executable: executable.to_owned(),
            args: args.iter().map(|s| (*s).to_owned()).collect(),
        })
    }

    #[test]
    fn allows_strict_read_only_commands_and_denies_mutations() {
        let policy = LookAroundPolicy;
        assert_eq!(
            policy.check_action(&cmd("git", &["status", "--short"])),
            LookAroundDecision::Allowed
        );
        assert_eq!(
            policy.check_action(&cmd("gh", &["api", "repos/a/b/pulls", "-X", "GET"])),
            LookAroundDecision::Allowed
        );
        assert_eq!(
            policy.check_action(&cmd("orca", &["bot", "item", "list"])),
            LookAroundDecision::Allowed
        );

        for blocked in [
            cmd("git", &["push", "origin", "main"]),
            cmd("git", &["-c", "core.sshCommand=sh", "status"]),
            cmd("gh", &["api", "repos/a/b/issues", "-X", "POST"]),
            cmd("gh", &["api", "repos/a/b/issues", "-f", "title=hi"]),
            cmd("orca", &["bot", "connectors", "--offer", "slack"]),
            cmd("rg", &["foo", ">", "/tmp/out"]),
        ] {
            let decision = policy.check_action(&blocked);
            assert!(
                matches!(
                    decision,
                    LookAroundDecision::Denied {
                        refusal_message,
                        ..
                    } if refusal_message == LOOK_AROUND_REFUSAL_MESSAGE
                ),
                "expected refusal for {blocked:?}, got {decision:?}"
            );
        }
    }

    #[test]
    fn quiet_hours_handles_overnight_wrap_and_dedupe_expires() {
        let qh = QuietHours::new(23 * 60, 7 * 60);
        assert!(qh.is_ok());
        if let Ok(quiet) = qh {
            assert!(quiet.contains(23 * 60));
            assert!(quiet.contains(0));
            assert!(quiet.contains(6 * 60 + 59));
            assert!(!quiet.contains(7 * 60));
            assert!(!quiet.contains(12 * 60));

            let budget = LookAroundBudget::new(2, 60_000, 5_000, 1_000, 30_000);
            assert!(budget.is_ok());
            if let Ok(b) = budget {
                let mut guard = LookAroundScheduleGuard::new(true, Some(quiet), b);
                let key = sha256(b"scan-1");
                assert_eq!(
                    guard.evaluate_run(
                        LookAroundRunRequest {
                            minute_of_day: 23 * 60 + 15,
                            estimated_tokens: 500,
                            dedupe_key: key,
                        },
                        LogicalTime::new(10_000),
                    ),
                    LookAroundRunDecision::Rejected(LookAroundSkipReason::InQuietHours)
                );
                assert_eq!(
                    guard.evaluate_run(
                        LookAroundRunRequest {
                            minute_of_day: 12 * 60,
                            estimated_tokens: 500,
                            dedupe_key: key,
                        },
                        LogicalTime::new(10_000),
                    ),
                    LookAroundRunDecision::Allowed
                );
                // Same dedupe key rejected within 30s TTL
                assert_eq!(
                    guard.evaluate_run(
                        LookAroundRunRequest {
                            minute_of_day: 12 * 60,
                            estimated_tokens: 500,
                            dedupe_key: key,
                        },
                        LogicalTime::new(20_000),
                    ),
                    LookAroundRunDecision::Rejected(LookAroundSkipReason::DuplicateDedupeKey)
                );
                // After 30s TTL it is allowed again
                assert_eq!(
                    guard.evaluate_run(
                        LookAroundRunRequest {
                            minute_of_day: 12 * 60,
                            estimated_tokens: 500,
                            dedupe_key: key,
                        },
                        LogicalTime::new(40_000),
                    ),
                    LookAroundRunDecision::Allowed
                );
            }
        }
    }
}
