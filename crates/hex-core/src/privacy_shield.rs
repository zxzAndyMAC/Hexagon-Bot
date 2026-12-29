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
    is_safe_workspace_skill_dir_name(name)
}

// Alphabetic includes combining marks. Exclude the intersection of Unicode Mark and Alphabetic.
#[must_use]
pub fn is_safe_workspace_skill_dir_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.starts_with(['.', '-'])
        && !is_builtin_high_risk_segment(name)
        && !matches!(name.to_ascii_lowercase().as_str(), "target" | "node_modules" | "__pycache__")
        && name.chars().all(|c| {
            (c.is_alphanumeric() || matches!(c, '_' | '-'))
                && !matches!(c as u32, 0x115f | 0x1160 | 0x17b4 | 0x17b5 | 0x3164 | 0xffa0)
                && !matches!(c as u32,
                0x345 | 0x363..=0x36f | 0x5b0..=0x5bd | 0x5bf | 0x5c1..=0x5c2 |
                0x5c4..=0x5c5 | 0x5c7 | 0x610..=0x61a | 0x64b..=0x657 | 0x659..=0x65f |
                0x670 | 0x6d6..=0x6dc | 0x6e1..=0x6e4 | 0x6e7..=0x6e8 | 0x6ed |
                0x711 | 0x730..=0x73f | 0x7a6..=0x7b0 | 0x816..=0x817 | 0x81b..=0x823 |
                0x825..=0x827 | 0x829..=0x82c | 0x897 | 0x8d4..=0x8df | 0x8e3..=0x8e9 |
                0x8f0..=0x903 | 0x93a..=0x93b | 0x93e..=0x94c | 0x94e..=0x94f | 0x955..=0x957 |
                0x962..=0x963 | 0x981..=0x983 | 0x9be..=0x9c4 | 0x9c7..=0x9c8 | 0x9cb..=0x9cc |
                0x9d7 | 0x9e2..=0x9e3 | 0xa01..=0xa03 | 0xa3e..=0xa42 | 0xa47..=0xa48 |
                0xa4b..=0xa4c | 0xa51 | 0xa70..=0xa71 | 0xa75 | 0xa81..=0xa83 |
                0xabe..=0xac5 | 0xac7..=0xac9 | 0xacb..=0xacc | 0xae2..=0xae3 | 0xafa..=0xafc |
                0xb01..=0xb03 | 0xb3e..=0xb44 | 0xb47..=0xb48 | 0xb4b..=0xb4c | 0xb56..=0xb57 |
                0xb62..=0xb63 | 0xb82 | 0xbbe..=0xbc2 | 0xbc6..=0xbc8 | 0xbca..=0xbcc |
                0xbd7 | 0xc00..=0xc04 | 0xc3e..=0xc44 | 0xc46..=0xc48 | 0xc4a..=0xc4c |
                0xc55..=0xc56 | 0xc62..=0xc63 | 0xc81..=0xc83 | 0xcbe..=0xcc4 | 0xcc6..=0xcc8 |
                0xcca..=0xccc | 0xcd5..=0xcd6 | 0xce2..=0xce3 | 0xcf3 | 0xd00..=0xd03 |
                0xd3e..=0xd44 | 0xd46..=0xd48 | 0xd4a..=0xd4c | 0xd57 | 0xd62..=0xd63 |
                0xd81..=0xd83 | 0xdcf..=0xdd4 | 0xdd6 | 0xdd8..=0xddf | 0xdf2..=0xdf3 |
                0xe31 | 0xe34..=0xe3a | 0xe4d | 0xeb1 | 0xeb4..=0xeb9 |
                0xebb..=0xebc | 0xecd | 0xf71..=0xf83 | 0xf8d..=0xf97 | 0xf99..=0xfbc |
                0x102b..=0x1036 | 0x1038 | 0x103b..=0x103e | 0x1056..=0x1059 | 0x105e..=0x1060 |
                0x1062..=0x1064 | 0x1067..=0x106d | 0x1071..=0x1074 | 0x1082..=0x108d | 0x108f |
                0x109a..=0x109d | 0x1712..=0x1713 | 0x1732..=0x1733 | 0x1752..=0x1753 | 0x1772..=0x1773 |
                0x17b6..=0x17c8 | 0x1885..=0x1886 | 0x18a9 | 0x1920..=0x192b | 0x1930..=0x1938 |
                0x1a17..=0x1a1b | 0x1a55..=0x1a5e | 0x1a61..=0x1a74 | 0x1abf..=0x1ac0 | 0x1acc..=0x1ace |
                0x1b00..=0x1b04 | 0x1b35..=0x1b43 | 0x1b80..=0x1b82 | 0x1ba1..=0x1ba9 | 0x1bac..=0x1bad |
                0x1be7..=0x1bf1 | 0x1c24..=0x1c36 | 0x1dd3..=0x1df4 | 0x2de0..=0x2dff | 0xa674..=0xa67b |
                0xa69e..=0xa69f | 0xa802 | 0xa80b | 0xa823..=0xa827 | 0xa880..=0xa881 |
                0xa8b4..=0xa8c3 | 0xa8c5 | 0xa8ff | 0xa926..=0xa92a | 0xa947..=0xa952 |
                0xa980..=0xa983 | 0xa9b4..=0xa9bf | 0xa9e5 | 0xaa29..=0xaa36 | 0xaa43 |
                0xaa4c..=0xaa4d | 0xaa7b..=0xaa7d | 0xaab0 | 0xaab2..=0xaab4 | 0xaab7..=0xaab8 |
                0xaabe | 0xaaeb..=0xaaef | 0xaaf5 | 0xabe3..=0xabea | 0xfb1e |
                0x10376..=0x1037a | 0x10a01..=0x10a03 | 0x10a05..=0x10a06 | 0x10a0c..=0x10a0f | 0x10d24..=0x10d27 |
                0x10d69 | 0x10eab..=0x10eac | 0x10efa..=0x10efc | 0x11000..=0x11002 | 0x11038..=0x11045 |
                0x11073..=0x11074 | 0x11080..=0x11082 | 0x110b0..=0x110b8 | 0x110c2 | 0x11100..=0x11102 |
                0x11127..=0x11132 | 0x11145..=0x11146 | 0x11180..=0x11182 | 0x111b3..=0x111bf | 0x111ce..=0x111cf |
                0x1122c..=0x11234 | 0x11237 | 0x1123e | 0x11241 | 0x112df..=0x112e8 |
                0x11300..=0x11303 | 0x1133e..=0x11344 | 0x11347..=0x11348 | 0x1134b..=0x1134c | 0x11357 |
                0x11362..=0x11363 | 0x113b8..=0x113c0 | 0x113c2 | 0x113c5 | 0x113c7..=0x113ca |
                0x113cc..=0x113cd | 0x11435..=0x11441 | 0x11443..=0x11445 | 0x114b0..=0x114c1 | 0x115af..=0x115b5 |
                0x115b8..=0x115be | 0x115dc..=0x115dd | 0x11630..=0x1163e | 0x11640 | 0x116ab..=0x116b5 |
                0x1171d..=0x1172a | 0x1182c..=0x11838 | 0x11930..=0x11935 | 0x11937..=0x11938 | 0x1193b..=0x1193c |
                0x11940 | 0x11942 | 0x119d1..=0x119d7 | 0x119da..=0x119df | 0x119e4 |
                0x11a01..=0x11a0a | 0x11a35..=0x11a39 | 0x11a3b..=0x11a3e | 0x11a51..=0x11a5b | 0x11a8a..=0x11a97 |
                0x11b60..=0x11b67 | 0x11c2f..=0x11c36 | 0x11c38..=0x11c3e | 0x11c92..=0x11ca7 | 0x11ca9..=0x11cb6 |
                0x11d31..=0x11d36 | 0x11d3a | 0x11d3c..=0x11d3d | 0x11d3f..=0x11d41 | 0x11d43 |
                0x11d47 | 0x11d8a..=0x11d8e | 0x11d90..=0x11d91 | 0x11d93..=0x11d96 | 0x11ef3..=0x11ef6 |
                0x11f00..=0x11f01 | 0x11f03 | 0x11f34..=0x11f3a | 0x11f3e..=0x11f40 | 0x1611e..=0x1612e |
                0x16f4f | 0x16f51..=0x16f87 | 0x16f8f..=0x16f92 | 0x16ff0..=0x16ff1 | 0x1bc9e |
                0x1e000..=0x1e006 | 0x1e008..=0x1e018 | 0x1e01b..=0x1e021 | 0x1e023..=0x1e024 | 0x1e026..=0x1e02a |
                0x1e08f | 0x1e6e3 | 0x1e6e6 | 0x1e6ee..=0x1e6ef | 0x1e6f5 |
                0x1e947)
        })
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
