#![forbid(unsafe_code)]
//! D61 exclusive handoff. The host serializes one durable lease per native
//! session and supplies verified facts, never client assertions.

use crate::{ContentDigest, PrivacyShield, SecretRedactor, validate_workspace_rel_path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseState {
    StructuredActive,
    QuiescingForCli,
    CliPtyOwner,
    ReconcilingOnExit,
    Blocked,
}

pub struct CliLease<'a> {
    native_session_id: &'a str,
    generation: u64,
    state: LeaseState,
}

pub struct LeaseTicket<'a> {
    native_session_id: &'a str,
    generation: u64,
}

pub struct HandoffProof {
    pub turn_idle: bool,
    pub bindings_flushed: bool,
    pub watermark_saved: bool,
    pub structured_writer_stopped: bool,
    pub shell_env_approved: bool,
    pub binding_root_verified: bool,
}

impl<'a> CliLease<'a> {
    pub fn new(native_session_id: &'a str) -> Option<Self> {
        (!native_session_id.trim().is_empty()).then_some(Self {
            native_session_id,
            generation: 0,
            state: LeaseState::StructuredActive,
        })
    }

    pub fn state(&self) -> LeaseState {
        self.state
    }

    pub fn request(&mut self) -> Option<LeaseTicket<'a>> {
        if self.state != LeaseState::StructuredActive {
            return None;
        }
        self.generation = self.generation.checked_add(1)?;
        self.state = LeaseState::QuiescingForCli;
        Some(LeaseTicket {
            native_session_id: self.native_session_id,
            generation: self.generation,
        })
    }

    fn owns(&self, ticket: &LeaseTicket<'_>, state: LeaseState) -> bool {
        self.state == state
            && ticket.native_session_id == self.native_session_id
            && ticket.generation == self.generation
    }

    pub fn handoff(&mut self, ticket: &LeaseTicket<'_>, proof: HandoffProof) -> bool {
        if !self.owns(ticket, LeaseState::QuiescingForCli)
            || !proof.turn_idle
            || !proof.bindings_flushed
            || !proof.watermark_saved
            || !proof.structured_writer_stopped
            || !proof.shell_env_approved
            || !proof.binding_root_verified
        {
            return false;
        }
        self.state = LeaseState::CliPtyOwner;
        true
    }

    /// Require waitpid and confirmation that the whole writer group is gone.
    pub fn exited(&mut self, ticket: &LeaseTicket<'_>, group_reaped: bool) -> bool {
        if !self.owns(ticket, LeaseState::CliPtyOwner) || !group_reaped {
            return false;
        }
        self.state = LeaseState::ReconcilingOnExit;
        true
    }

    /// Only release the fence after the receipt (and delta + watermark, if
    /// applicable) commits. A failed boundary check requires human recovery.
    pub fn settle(&mut self, ticket: &LeaseTicket<'_>, facts: ExitFacts, committed: bool) -> bool {
        if !self.owns(ticket, LeaseState::ReconcilingOnExit) {
            return false;
        }
        if reconcile_exit(facts).is_none() {
            self.state = LeaseState::Blocked;
            return false;
        }
        if !committed {
            return false;
        }
        self.state = LeaseState::StructuredActive;
        true
    }
}

#[derive(Clone, Copy)]
pub struct CliManifest<'a> {
    pub bin_path: &'a str,
    pub bin_sha256: ContentDigest,
    pub new_args: &'a [&'a str],
    pub resume_args: &'a [&'a str],
    pub env_allowlist: &'a [&'a str],
    pub session_id_regex: &'a str,
    pub transcript_glob: &'a str,
    pub supports_slash_escape: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CliManifestError {
    Binary,
    Arguments,
    Environment,
    SessionPattern,
    Transcript,
}

fn literal(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"._-".contains(&b)
}

fn binary_path_char(c: char) -> bool {
    if c.is_ascii() {
        return literal(c as u8) || c == '/';
    }
    !c.is_whitespace()
        && !c.is_control()
        && !crate::privacy_shield::is_zero_width_or_bidi(c)
        && !matches!(c as u32, 0xad | 0x34f | 0x600..=0x605 | 0x6dd | 0x70f | 0x890..=0x891 |
            0x8e2 | 0x115f..=0x1160 | 0x17b4..=0x17b5 | 0x180b..=0x180f | 0x2060..=0x206f |
            0x3164 | 0xfe00..=0xfe0f | 0xff0f | 0xff3c | 0xffa0 | 0xfff0..=0xfffb |
            0x110bd | 0x110cd | 0x13430..=0x1343f | 0x1bca0..=0x1bca3 |
            0x1d173..=0x1d17a | 0xe0000..=0xe0fff)
}

fn valid_arg(arg: &str) -> bool {
    // An assignment can itself carry another assignment. Validate every atom.
    arg.split('=').all(valid_arg_atom) && SecretRedactor::new().inspect(arg).is_ok()
}

fn valid_arg_atom(flag: &str) -> bool {
    // A short option may take its directory inline, including in a cluster.
    if flag.starts_with('-') && !flag.starts_with("--") && flag.contains('C') {
        return false;
    }
    !matches!(
        flag.trim_end_matches('.'),
        "" | "--cd"
            | "--cwd"
            | "--chdir"
            | "--directory"
            | "--workdir"
            | "--work-dir"
            | "--working-dir"
            | "--working-directory"
            | "--project-dir"
            | "--project-directory"
            | "--workspace"
            | "--root"
    ) && flag.bytes().all(literal)
}

// Only anchored, nonempty identifier classes. No nested quantifiers, escapes,
// negation or backreferences.
fn session_class(pattern: &str) -> Option<&str> {
    let class = pattern.strip_prefix("^[")?.strip_suffix("]+$")?;
    let mut rest = class;
    while let Some(next) = rest
        .strip_prefix("A-Z")
        .or_else(|| rest.strip_prefix("a-z"))
        .or_else(|| rest.strip_prefix("0-9"))
    {
        rest = next;
    }
    (rest != class && matches!(rest, "" | "_" | "-" | "_-")).then_some(class)
}

impl CliManifest<'_> {
    /// Check the actual substitution separately. A leading dash could be
    /// interpreted as a flag even by a shell-free exec.
    pub fn valid_session_id(&self, id: &str) -> bool {
        let Some(class) = session_class(self.session_id_regex) else {
            return false;
        };
        !id.is_empty()
            && !id.starts_with('-')
            && id.bytes().all(|b| match b {
                b'A'..=b'Z' => class.contains("A-Z"),
                b'a'..=b'z' => class.contains("a-z"),
                b'0'..=b'9' => class.contains("0-9"),
                b'_' => class.contains('_'),
                b'-' => class.ends_with('-'),
                _ => false,
            })
    }
}

/// Compare against exact canonical paths and digests from trusted discovery.
/// Arguments are individual exec slots, never shell or environment expansions.
pub fn validate_cli_manifest(
    m: &CliManifest<'_>,
    allowed: &[(&str, ContentDigest)],
) -> Result<(), CliManifestError> {
    use CliManifestError::*;
    let path = m.bin_path.strip_prefix('/').ok_or(Binary)?;
    if !allowed.contains(&(m.bin_path, m.bin_sha256))
        || validate_workspace_rel_path(path, false).is_err()
        || !path.chars().all(binary_path_char)
    {
        return Err(Binary);
    }
    let slot = "{session_id}";
    if !m.new_args.iter().all(|arg| valid_arg(arg))
        || !m
            .resume_args
            .iter()
            .all(|arg| *arg == slot || valid_arg(arg))
        || m.resume_args.iter().filter(|arg| **arg == slot).count() != 1
    {
        return Err(Arguments);
    }
    if !m
        .env_allowlist
        .iter()
        .all(|k| matches!(*k, "LANG" | "LC_ALL"))
    {
        return Err(Environment);
    }
    if session_class(m.session_id_regex).is_none() {
        return Err(SessionPattern);
    }
    let glob = m.transcript_glob;
    if validate_workspace_rel_path(glob, false).is_err()
        || !glob.bytes().all(|b| literal(b) || b"/*?".contains(&b))
        || PrivacyShield::absent().evaluate(glob, false).is_blocked()
    {
        return Err(Transcript);
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub struct ExitFacts {
    pub cwd_in_binding: bool,
    pub head_verified: bool,
    pub new_turns: Option<usize>,
    pub tier_zero: bool,
    pub claude_rules_or_permissions_changed: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ExitRoute {
    InvalidateProbe,
    NativeCursor,
    DistillSummary,
}

pub struct ExitPlan {
    pub route: ExitRoute,
    pub suggest_context_epoch: bool,
}

pub fn reconcile_exit(facts: ExitFacts) -> Option<ExitPlan> {
    if !facts.cwd_in_binding || !facts.head_verified {
        return None;
    }
    let route = match facts.new_turns? {
        0 => ExitRoute::InvalidateProbe,
        _ if facts.tier_zero => ExitRoute::DistillSummary,
        _ => ExitRoute::NativeCursor,
    };
    Some(ExitPlan {
        route,
        suggest_context_epoch: facts.claude_rules_or_permissions_changed,
    })
}

/// Only for the background utility. Append its checked summary, never these inputs.
pub struct DistillationInput {
    pub pty_tail: String,
    pub diff_stat: String,
}

pub fn distillation_input(
    pty: &str,
    diff_stat: &str,
    redactor: &SecretRedactor,
) -> DistillationInput {
    const LIMIT: usize = 4096;
    DistillationInput {
        pty_tail: redactor.bounded_terminal_text(pty, LIMIT, true),
        diff_stat: redactor.bounded_terminal_text(diff_stat, LIMIT, false),
    }
}

type TerminalText = (String, String, Vec<(usize, char)>);
// Display bytes, uninterrupted text and offsets where controls may delimit words.
pub(crate) fn terminal_text(raw: &str, mut skip: usize, cap: usize) -> TerminalText {
    let (mut visible, mut joined, mut gaps) = (String::new(), String::new(), Vec::new());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        let sequence = match c {
            '\x1b' => chars.next(),
            '\u{9b}' => Some('['),
            '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => Some(']'),
            _ => {
                let space = c.is_control() && !matches!(c, '\n' | '\t');
                let shown = if space { ' ' } else { c };
                if skip > 0 {
                    skip = skip.saturating_sub(shown.len_utf8());
                    continue;
                }
                if visible.len() + shown.len_utf8() > cap {
                    break;
                }
                visible.push(shown);
                if c.is_control() {
                    gaps.push((joined.len(), c));
                } else {
                    joined.push(c);
                }
                continue;
            }
        };
        if skip == 0 {
            gaps.push((joined.len(), ' '));
        }
        match sequence {
            Some('[') => _ = chars.by_ref().find(|b| ('@'..='~').contains(b)),
            Some(']' | 'P' | 'X' | '^' | '_') => {
                while let Some(b) = chars.next() {
                    let st = b == '\x1b' && chars.next_if_eq(&'\\').is_some();
                    if st || matches!(b, '\x07' | '\u{9c}') {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    (visible, joined, gaps)
}
