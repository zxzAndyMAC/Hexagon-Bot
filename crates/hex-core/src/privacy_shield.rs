//! Pure zero-I/O `.hexignore` privacy shield and unbypassable high-risk path blacklist.
//!
//! Built-in high-risk directories, filenames, prefixes, and suffixes are ALWAYS evaluated
//! before `.hexignore`; `!pattern` negation rules can NEVER override them. Matching uses
//! non-backtracking iterative algorithms (`O(P * R)` bounded, zero `regex`, zero recursion).

use core::fmt;

use crate::memory::SecretRedactor;

pub const MAX_HEXIGNORE_BYTES: usize = 32 * 1024;
pub const MAX_HEXIGNORE_RULES: usize = 256;
pub const MAX_HEXIGNORE_LINE_BYTES: usize = 256;
pub const MAX_GLOBSTAR_PER_RULE: usize = 4;
pub const MAX_REL_PATH_BYTES: usize = 1_024;
pub const MAX_PATH_SEGMENT_BYTES: usize = 255;

const HIGH_RISK_DIRS: &str =
    ".git|.hg|.svn|.hexagon|.ssh|.gnupg|.aws|.kube|.docker|.azure|.gcloud|.1password";
const HIGH_RISK_EXACT_NAMES: &str = ".env|.npmrc|.netrc|.pypirc|.yarnrc|.yarnrc.yml|\
.git-credentials|.pgpass|.my.cnf|credentials.json|service-account.json|secrets.yaml|\
secrets.yml|secrets.json|master.key|credentials.yml.enc|terraform.tfstate|\
terraform.tfstate.backup";
const HIGH_RISK_PREFIXES: &str = ".env.|.hex-write-|id_rsa|id_ed25519|id_ecdsa|id_dsa";
const HIGH_RISK_SUFFIXES: &str =
    ".pem|.key|.p12|.pfx|.jks|.keystore|.kdbx|.ovpn|.ppk|.age|.gpg|.asc";
const INDEX_NOISE_DIRS: &str =
    "node_modules|target|dist|build|.next|__pycache__|.ds_store|thumbs.db";

/// Operational status of a workspace `.hexignore` configuration.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum HexignoreState {
    Absent,
    Active { rule_count: u32 },
    Error { reason: String },
}

/// Structured parse error for invalid or out-of-bounds `.hexignore` input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HexignoreError {
    FileTooLarge {
        max_bytes: usize,
        actual_bytes: usize,
    },
    InvalidUtf8,
    TooManyRules {
        max_rules: usize,
    },
    LineTooLong {
        line_number: usize,
        max_bytes: usize,
        actual_bytes: usize,
    },
    DisallowedCharacter {
        line_number: usize,
    },
    EmptyPattern {
        line_number: usize,
    },
    TooManyGlobstars {
        line_number: usize,
        max_globstars: usize,
        actual_globstars: usize,
    },
}

impl fmt::Display for HexignoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, ".hexignore error: {self:?}")
    }
}

impl std::error::Error for HexignoreError {}

/// Specific reason [`PrivacyShield::evaluate`] rejected a relative path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrivacyBlockReason {
    InvalidPath,
    SecretInPath,
    BuiltinBlacklist,
    HexignoreRule,
    HexignoreBroken,
}

impl fmt::Display for PrivacyBlockReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidPath => "invalid workspace-relative path",
            Self::SecretInPath => "path triggered secret redaction",
            Self::BuiltinBlacklist => "path blocked by built-in high-risk shield",
            Self::HexignoreRule => "path ignored by .hexignore rule",
            Self::HexignoreBroken => "shield fail-closed due to broken .hexignore",
        })
    }
}

/// Evaluation verdict emitted by [`PrivacyShield::evaluate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrivacyDecision {
    Allowed,
    Blocked(PrivacyBlockReason),
}

impl PrivacyDecision {
    #[must_use]
    pub const fn is_allowed(self) -> bool {
        matches!(self, Self::Allowed)
    }
    #[must_use]
    pub const fn is_blocked(self) -> bool {
        matches!(self, Self::Blocked(_))
    }
    #[must_use]
    pub const fn block_reason(self) -> Option<PrivacyBlockReason> {
        match self {
            Self::Allowed => None,
            Self::Blocked(r) => Some(r),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HexignoreRule {
    negated: bool,
    dir_only: bool,
    anchored: bool,
    /// `None` represents `**` (globstar); `Some(chars)` represents a single-segment glob.
    segments: Vec<Option<Vec<char>>>,
}

impl HexignoreRule {
    fn matches_entry(&self, path_segs: &[&str], is_dir: bool) -> bool {
        if self.dir_only && !is_dir {
            return false;
        }
        if !self.anchored && self.segments.len() == 1 {
            return path_segs
                .last()
                .is_some_and(|&s| match_segment(&self.segments[0], s));
        }
        let trailing = self.segments.len() > 1 && self.segments.last().is_some_and(Option::is_none);
        match_wildcard(
            &self.segments,
            path_segs,
            Option::is_none,
            |p, &s| match_segment(p, s),
            trailing,
        )
    }
}

fn match_segment(seg: &Option<Vec<char>>, text: &str) -> bool {
    match seg {
        None => true,
        Some(pat) => {
            let chars: Vec<char> = text.chars().collect();
            match_wildcard(
                pat,
                &chars,
                |&c| c == '*',
                |&p, &t| p == '?' || p == t,
                false,
            )
        }
    }
}

/// Fail-closed workspace privacy shield combining the unbypassable built-in blacklist
/// with bounded, zero-ReDoS `.hexignore` rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrivacyShield {
    state: HexignoreState,
    rules: Vec<HexignoreRule>,
    redactor: SecretRedactor,
}

/// Only this exact workspace-relative hierarchy can bypass the metadata directory ban.
#[must_use]
pub fn is_safe_workspace_skill_path(rel_path: &str, is_dir: bool) -> bool {
    if is_dir && matches!(rel_path, ".hexagon" | ".hexagon/skills") {
        return true;
    }
    let Some(rest) = rel_path.strip_prefix(".hexagon/skills/") else {
        return false;
    };
    let name = if is_dir {
        rest
    } else if let Some(name) = rest.strip_suffix("/SKILL.md") {
        name
    } else {
        return false;
    };
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        && !is_builtin_high_risk_segment(name)
}

impl PrivacyShield {
    /// Creates a shield with no `.hexignore` rules; the built-in blacklist remains active.
    #[must_use]
    pub const fn absent() -> Self {
        Self {
            state: HexignoreState::Absent,
            rules: Vec::new(),
            redactor: SecretRedactor::new(),
        }
    }

    /// Parses UTF-8 `.hexignore` content under strict complexity and hygiene limits.
    pub fn from_hexignore(content: &str) -> Result<Self, HexignoreError> {
        check_hexignore_len(content.len())?;
        let mut rules = Vec::new();
        for (idx, raw_line) in content.split('\n').enumerate() {
            let line_number = idx + 1;
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if line.len() > MAX_HEXIGNORE_LINE_BYTES {
                return Err(HexignoreError::LineTooLong {
                    line_number,
                    max_bytes: MAX_HEXIGNORE_LINE_BYTES,
                    actual_bytes: line.len(),
                });
            }
            if line
                .chars()
                .any(|c| is_zero_width_or_bidi(c) || (c.is_control() && c != '\t'))
            {
                return Err(HexignoreError::DisallowedCharacter { line_number });
            }
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let rule = parse_rule(line, line_number)?;
            if rules.len() >= MAX_HEXIGNORE_RULES {
                return Err(HexignoreError::TooManyRules {
                    max_rules: MAX_HEXIGNORE_RULES,
                });
            }
            rules.push(rule);
        }
        Ok(Self {
            state: HexignoreState::Active {
                rule_count: rules.len() as u32,
            },
            rules,
            redactor: SecretRedactor::new(),
        })
    }

    /// Parses raw `.hexignore` bytes, rejecting oversized or non-UTF-8 files fail-closed.
    pub fn from_hexignore_bytes(bytes: &[u8]) -> Result<Self, HexignoreError> {
        check_hexignore_len(bytes.len())?;
        let text = core::str::from_utf8(bytes).map_err(|_| HexignoreError::InvalidUtf8)?;
        Self::from_hexignore(text)
    }

    /// Constructs a fail-closed shield blocking every path with [`PrivacyBlockReason::HexignoreBroken`].
    #[must_use]
    pub fn fail_closed(reason: impl Into<String>) -> Self {
        Self {
            state: HexignoreState::Error {
                reason: reason.into(),
            },
            rules: Vec::new(),
            redactor: SecretRedactor::new(),
        }
    }

    #[must_use]
    pub fn with_redactor(mut self, redactor: SecretRedactor) -> Self {
        self.redactor = redactor;
        self
    }

    #[must_use]
    pub const fn state(&self) -> &HexignoreState {
        &self.state
    }
    #[must_use]
    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    /// Evaluates a workspace-relative POSIX path fail-closed.
    #[must_use]
    pub fn evaluate(&self, rel_path: &str, is_dir: bool) -> PrivacyDecision {
        self.evaluate_inner(rel_path, is_dir, false)
    }

    /// Opt in only for reads and human IDE or source control operations.
    #[must_use]
    pub fn evaluate_skill_readable(&self, rel_path: &str, is_dir: bool) -> PrivacyDecision {
        self.evaluate_inner(
            rel_path,
            is_dir,
            is_safe_workspace_skill_path(rel_path, is_dir),
        )
    }

    fn evaluate_inner(&self, rel_path: &str, is_dir: bool, skill: bool) -> PrivacyDecision {
        if matches!(self.state, HexignoreState::Error { .. }) {
            return PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreBroken);
        }
        let Some(segs) = split_valid_rel_path(rel_path) else {
            return PrivacyDecision::Blocked(PrivacyBlockReason::InvalidPath);
        };
        if segs
            .iter()
            .skip(usize::from(skill))
            .any(|s| is_builtin_high_risk_segment(s))
        {
            return PrivacyDecision::Blocked(PrivacyBlockReason::BuiltinBlacklist);
        }
        // The fixed skill prefix and suffix can make a short name look like a single long token.
        let secret = if skill {
            segs.iter().any(|part| self.redactor.inspect(part).is_err())
        } else {
            self.redactor.inspect(rel_path).is_err()
        };
        if secret {
            return PrivacyDecision::Blocked(PrivacyBlockReason::SecretInPath);
        }
        if self.is_ignored_by_rules(&segs, is_dir) {
            return PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreRule);
        }
        PrivacyDecision::Allowed
    }

    fn is_ignored_by_rules(&self, segs: &[&str], is_dir: bool) -> bool {
        let eval = |slice: &[&str], dir: bool| {
            self.rules.iter().fold(false, |acc, r| {
                if r.matches_entry(slice, dir) {
                    !r.negated
                } else {
                    acc
                }
            })
        };
        !self.rules.is_empty()
            && ((1..segs.len()).any(|d| eval(&segs[..d], true)) || eval(segs, is_dir))
    }
}

const fn check_hexignore_len(actual_bytes: usize) -> Result<(), HexignoreError> {
    if actual_bytes > MAX_HEXIGNORE_BYTES {
        return Err(HexignoreError::FileTooLarge {
            max_bytes: MAX_HEXIGNORE_BYTES,
            actual_bytes,
        });
    }
    Ok(())
}

/// Returns `true` for build-artifact or OS noise directory names skipped during folder indexing.
#[must_use]
pub fn is_index_noise_dir(name: &str) -> bool {
    let lower = name.to_lowercase();
    INDEX_NOISE_DIRS.split('|').any(|item| item == lower)
}

/// Returns `true` when a path segment hits the unbypassable built-in high-risk blacklist.
#[must_use]
pub fn is_builtin_high_risk_segment(segment: &str) -> bool {
    let lower = segment.to_lowercase();
    let s = lower.as_str();
    HIGH_RISK_DIRS.split('|').any(|d| d == s)
        || HIGH_RISK_EXACT_NAMES.split('|').any(|n| n == s)
        || HIGH_RISK_PREFIXES.split('|').any(|p| s.starts_with(p))
        || HIGH_RISK_SUFFIXES.split('|').any(|ext| s.ends_with(ext))
}

pub(crate) const fn is_zero_width_or_bidi(c: char) -> bool {
    matches!(
        c,
        '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'
            | '\u{2066}'..='\u{2069}' | '\u{feff}'
    )
}

fn split_valid_rel_path(rel_path: &str) -> Option<Vec<&str>> {
    if rel_path.is_empty()
        || rel_path.len() > MAX_REL_PATH_BYTES
        || rel_path.starts_with('/')
        || rel_path.ends_with('/')
        || rel_path.contains(['\\', ':'])
        || rel_path
            .chars()
            .any(|c| c.is_control() || is_zero_width_or_bidi(c))
    {
        return None;
    }
    let segs: Vec<&str> = rel_path.split('/').collect();
    segs.iter()
        .all(|&s| !s.is_empty() && s.len() <= MAX_PATH_SEGMENT_BYTES && !matches!(s, "." | ".."))
        .then_some(segs)
}

fn parse_rule(line: &str, line_number: usize) -> Result<HexignoreRule, HexignoreError> {
    let trimmed = line.trim_end_matches(' ');
    let (negated, rest) = match trimmed.strip_prefix('!') {
        Some(r) => (true, r),
        None => (false, trimmed),
    };
    let after_neg = match rest
        .strip_prefix("\\!")
        .or_else(|| rest.strip_prefix("\\#"))
    {
        Some(_) => &rest[1..],
        None => rest,
    };
    let (dir_only, no_trail) = after_neg
        .strip_suffix('/')
        .map_or((false, after_neg), |r| (true, r));
    let (anchored, pat) = no_trail
        .strip_prefix('/')
        .map_or((no_trail.contains('/'), no_trail), |r| (true, r));
    if pat.is_empty() || pat.starts_with('/') || pat.ends_with('/') || pat.contains("//") {
        return Err(HexignoreError::EmptyPattern { line_number });
    }
    let actual_globstars: usize = pat
        .as_bytes()
        .split(|&b| b != b'*')
        .map(|r| r.len() / 2)
        .sum();
    if actual_globstars > MAX_GLOBSTAR_PER_RULE {
        return Err(HexignoreError::TooManyGlobstars {
            line_number,
            max_globstars: MAX_GLOBSTAR_PER_RULE,
            actual_globstars,
        });
    }
    let mut segments: Vec<Option<Vec<char>>> = Vec::new();
    for raw_seg in pat.split('/') {
        if raw_seg == "**" {
            if !segments.last().is_some_and(Option::is_none) {
                segments.push(None);
            }
        } else {
            let mut chars = Vec::with_capacity(raw_seg.len());
            for ch in raw_seg.chars() {
                if !(ch == '*' && chars.last() == Some(&'*')) {
                    chars.push(ch);
                }
            }
            segments.push(Some(chars));
        }
    }
    Ok(HexignoreRule {
        negated,
        dir_only,
        anchored,
        segments,
    })
}

fn match_wildcard<P, T>(
    pat: &[P],
    items: &[T],
    is_star: impl Fn(&P) -> bool,
    matches: impl Fn(&P, &T) -> bool,
    trailing_star_nonempty: bool,
) -> bool {
    let (mut pi, mut ti, mut star_pi, mut star_ti) = (0, 0, None, 0);
    while ti < items.len() {
        if pi < pat.len() && is_star(&pat[pi]) {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
            if trailing_star_nonempty && pi == pat.len() {
                return true;
            }
        } else if pi < pat.len() && matches(&pat[pi], &items[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    if trailing_star_nonempty {
        return false;
    }
    while pi < pat.len() && is_star(&pat[pi]) {
        pi += 1;
    }
    pi == pat.len()
}

#[test]
fn workspace_skill_reads_are_anchored_and_still_obey_ignores() -> Result<(), HexignoreError> {
    let path = ".hexagon/skills/A_b-3/SKILL.md";
    let shield = PrivacyShield::absent();
    for p in [".hexagon", ".hexagon/skills", ".hexagon/skills/A_b-3", path] {
        assert_eq!(
            shield.evaluate_skill_readable(p, p != path),
            PrivacyDecision::Allowed,
            "{p}"
        );
        assert!(shield.evaluate_skill_readable(p, p == path).is_blocked());
        assert!(shield.evaluate(p, p != path).is_blocked());
    }
    for p in [
        ".hexagon/hooks.json",
        ".hexagon/v2/a",
        ".hexagon/skills/../SKILL.md",
        ".hexagon/skills/.env/SKILL.md",
        ".hexagon/skills/id_rsa/SKILL.md",
        ".hexagon/skills/ZX54k1PliRwxz9qyDBUa62CpN8e7rALv/SKILL.md",
        ".hexagon/skills/a/private.pem",
        "~/.hexagon/skills/a/SKILL.md",
        "sub/.hexagon/skills/a/SKILL.md",
        ".git/config",
        ".env",
    ] {
        assert!(shield.evaluate_skill_readable(p, false).is_blocked());
    }
    assert!(
        PrivacyShield::from_hexignore("skills/")?
            .evaluate_skill_readable(path, false)
            .is_blocked()
    );
    assert!(
        PrivacyShield::fail_closed("invalid")
            .evaluate_skill_readable(path, false)
            .is_blocked()
    );
    Ok(())
}
