//! Multi-language adaptive incremental diagnostic budget policy (`ADE-CORE-P1-2`).

use std::collections::BTreeSet;

pub const FAST_TIER_BUDGET_MS: u64 = 3_000;
pub const INCREMENTAL_COLD_BUDGET_MS: u64 = 18_000;
pub const INCREMENTAL_WARM_BUDGET_MS: u64 = 8_000;
pub const MIN_DIAG_BUDGET_MS: u64 = 500;
pub const MAX_DIAG_BUDGET_MS: u64 = 30_000;
pub const DIAG_DEBOUNCE_MS: u64 = 300;
pub const DIAG_CACHE_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const AI_DIAG_CLUSTER_THRESHOLD: usize = 8;

/// Supported diagnostic toolchains in canonical intra-tier execution order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagToolchainKind {
    JsTsFast,
    PythonFast,
    Rust,
    TypeScript,
    PythonType,
    Go,
    Swift,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagTier {
    Fast,
    Incremental,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiagCacheWarmth {
    Cold,
    Warm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiagBudgetPolicy {
    pub fast_tier_ms: u64,
    pub incremental_cold_ms: u64,
    pub incremental_warm_ms: u64,
    pub debounce_ms: u64,
    pub cache_max_bytes: u64,
    pub ai_cluster_threshold: usize,
}

impl Default for DiagBudgetPolicy {
    fn default() -> Self {
        Self {
            fast_tier_ms: FAST_TIER_BUDGET_MS,
            incremental_cold_ms: INCREMENTAL_COLD_BUDGET_MS,
            incremental_warm_ms: INCREMENTAL_WARM_BUDGET_MS,
            debounce_ms: DIAG_DEBOUNCE_MS,
            cache_max_bytes: DIAG_CACHE_MAX_BYTES,
            ai_cluster_threshold: AI_DIAG_CLUSTER_THRESHOLD,
        }
    }
}

impl DiagBudgetPolicy {
    #[must_use]
    pub const fn budget_ms_for(
        &self,
        kind: DiagToolchainKind,
        warmth: DiagCacheWarmth,
        override_ms: Option<u64>,
    ) -> u64 {
        let raw = match override_ms {
            Some(ms) => ms,
            None => match (tier_for(kind), warmth) {
                (DiagTier::Fast, _) => self.fast_tier_ms,
                (DiagTier::Incremental, DiagCacheWarmth::Cold) => self.incremental_cold_ms,
                (DiagTier::Incremental, DiagCacheWarmth::Warm) => self.incremental_warm_ms,
            },
        };
        clamp_budget_ms(raw)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiagRunBudget {
    pub kind: DiagToolchainKind,
    pub tier: DiagTier,
    pub timeout_ms: u64,
}

#[must_use]
pub const fn tier_for(kind: DiagToolchainKind) -> DiagTier {
    match kind {
        DiagToolchainKind::JsTsFast | DiagToolchainKind::PythonFast => DiagTier::Fast,
        DiagToolchainKind::Rust
        | DiagToolchainKind::TypeScript
        | DiagToolchainKind::PythonType
        | DiagToolchainKind::Go
        | DiagToolchainKind::Swift => DiagTier::Incremental,
    }
}

#[must_use]
pub const fn budget_ms(
    kind: DiagToolchainKind,
    warmth: DiagCacheWarmth,
    override_ms: Option<u64>,
) -> u64 {
    let raw = match override_ms {
        Some(ms) => ms,
        None => match (tier_for(kind), warmth) {
            (DiagTier::Fast, _) => FAST_TIER_BUDGET_MS,
            (DiagTier::Incremental, DiagCacheWarmth::Cold) => INCREMENTAL_COLD_BUDGET_MS,
            (DiagTier::Incremental, DiagCacheWarmth::Warm) => INCREMENTAL_WARM_BUDGET_MS,
        },
    };
    clamp_budget_ms(raw)
}

/// Deduplicated deterministic schedule: `Fast` before `Incremental`, fixed enum order within tier.
#[must_use]
pub fn plan_toolchain_schedule(
    detected: &[DiagToolchainKind],
    warmth: DiagCacheWarmth,
) -> Vec<DiagRunBudget> {
    let unique: BTreeSet<(DiagTier, DiagToolchainKind)> =
        detected.iter().map(|&k| (tier_for(k), k)).collect();
    unique
        .into_iter()
        .map(|(tier, kind)| DiagRunBudget {
            kind,
            tier,
            timeout_ms: budget_ms(kind, warmth, None),
        })
        .collect()
}

#[must_use]
pub const fn should_cluster_with_ai(new_error_count: usize) -> bool {
    new_error_count >= AI_DIAG_CLUSTER_THRESHOLD
}

/// Deterministic LRU eviction for `(cache_key, size_bytes, last_access_ms)` entries to `<= max_bytes`.
#[must_use]
pub fn evict_cache_entries_lru(entries: &[(String, u64, u64)], max_bytes: u64) -> Vec<String> {
    let mut total: u128 = entries.iter().map(|(_, size, _)| u128::from(*size)).sum();
    let limit = u128::from(max_bytes);
    if total <= limit {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by(|&a, &b| {
        entries[a]
            .2
            .cmp(&entries[b].2)
            .then_with(|| entries[a].0.cmp(&entries[b].0))
    });
    let mut evicted = Vec::new();
    for idx in order {
        if total <= limit {
            break;
        }
        total = total.saturating_sub(u128::from(entries[idx].1));
        evicted.push(entries[idx].0.clone());
    }
    evicted
}

const fn clamp_budget_ms(ms: u64) -> u64 {
    if ms < MIN_DIAG_BUDGET_MS {
        MIN_DIAG_BUDGET_MS
    } else if ms > MAX_DIAG_BUDGET_MS {
        MAX_DIAG_BUDGET_MS
    } else {
        ms
    }
}

use crate::{ContentDigest, ContentTrust, SecretRedactor, Sha256, TurnId};

pub const VERIFY_STEADY_WINDOW_MS: u64 = 500;
pub const MAX_VERIFY_PULSE_BYTES: usize = 2_048;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PulseLayer {
    Compile,
    Server,
    Browser,
}

/// Incremental errors only. The host supplies "500" or "panic" for server causes.
#[derive(Clone, Copy)]
pub struct PulseError<'a> {
    pub layer: PulseLayer,
    pub code_or_status: &'a str,
    pub path: &'a str,
    pub message: &'a str,
    pub at_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NormalizedDiagFingerprint(pub ContentDigest);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PulseDiagnostic {
    pub layer: PulseLayer,
    pub at_ms: u64,
    pub path: String,
    pub code_or_status: String,
    pub message: String,
    pub fingerprint: NormalizedDiagFingerprint,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootCauseCard {
    pub trust: ContentTrust,
    pub primary: PulseDiagnostic,
    pub correlated_browser_symptom: Vec<PulseDiagnostic>,
}

fn normalize_path(raw: &str) -> String {
    let path = raw.split(['?', '#']).next().unwrap_or_default();
    let path = path
        .split_once("://")
        .map_or(path, |(_, rest)| rest.find('/').map_or("/", |i| &rest[i..]));
    let mut out = String::new();
    for part in path.split(['/', '\\']).filter(|p| !matches!(*p, "" | ".")) {
        out.push('/');
        out.push_str(if part.bytes().all(|b| b.is_ascii_digit()) {
            ":id"
        } else {
            part
        });
    }
    if out.is_empty() && path.starts_with('/') {
        out.push('/');
    }
    out
}

fn skeleton(message: &str) -> String {
    let mut out = String::new();
    let mut location = false;
    for word in message.split_whitespace() {
        let mut s = word;
        let timestamp = word.trim_matches(['[', ']', '(', ')']).as_bytes();
        let iso_date = timestamp.get(4) == Some(&b'-') && timestamp.get(7) == Some(&b'-');
        let time = timestamp.get(2) == Some(&b':') && timestamp.get(5) == Some(&b':');
        if (iso_date || time) && timestamp[0].is_ascii_digit() {
            out.push_str("# ");
            location = false;
            continue;
        }
        while let Some(c) = s.chars().next() {
            if let Some(id) = s.get(..36)
                && id.bytes().enumerate().all(|(i, b)| {
                    if matches!(i, 8 | 13 | 18 | 23) {
                        b == b'-'
                    } else {
                        b.is_ascii_hexdigit()
                    }
                })
            {
                out.push('#');
                s = &s[36..];
            } else if s.starts_with("0x") || s.starts_with("0X") {
                s = s[2..].trim_start_matches(|x: char| x.is_ascii_hexdigit());
                out.push('#');
            } else if c.is_ascii_digit() {
                let rest = s.trim_start_matches(|x: char| x.is_ascii_digit());
                let digits = &s[..s.len() - rest.len()];
                let before = &word[..word.len() - s.len()];
                // Keep meaningful values ("expected 4 got 5") distinct.
                if location
                    || before.ends_with([':', '#'])
                    || rest.starts_with(':')
                    || matches!(digits.len(), 10 | 13 | 16 | 19)
                {
                    out.push('#');
                } else {
                    out.push_str(digits);
                }
                s = rest;
            } else {
                out.push(c);
                s = &s[c.len_utf8()..];
            }
        }
        location = matches!(
            word.trim_end_matches(':').to_ascii_lowercase().as_str(),
            "line" | "column" | "col" | "timestamp"
        );
        out.push(' ');
    }
    out
}

impl PulseDiagnostic {
    fn new(e: PulseError<'_>, redactor: &SecretRedactor) -> Self {
        let clean = |s: &str| {
            if redactor.inspect(s).is_err() {
                "[redacted]".to_owned()
            } else {
                s.chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect()
            }
        };
        let path = clean(&normalize_path(e.path));
        let code_or_status = match clean(e.code_or_status.trim()) {
            status if status.eq_ignore_ascii_case("HTTP 500") => "500".into(),
            status if status.eq_ignore_ascii_case("panic") => "panic".into(),
            other => other,
        };
        let message = clean(e.message);
        let mut hash = Sha256::new();
        for part in [
            &format!("{:?}", e.layer),
            &code_or_status,
            &path,
            &skeleton(&message),
        ] {
            hash.update_len_prefixed(part.as_bytes());
        }
        Self {
            layer: e.layer,
            at_ms: e.at_ms,
            path,
            code_or_status,
            message,
            fingerprint: NormalizedDiagFingerprint(hash.finalize()),
        }
    }
}

/// Correlate once to the nearest server cause, independent of arrival order.
pub fn collapse_verify_pulse_causes(
    errors: &[PulseError<'_>],
    redactor: &SecretRedactor,
) -> Vec<RootCauseCard> {
    let mut sorted: Vec<_> = errors
        .iter()
        .map(|&e| PulseDiagnostic::new(e, redactor))
        .collect();
    sorted.sort();
    let mut cards: Vec<RootCauseCard> = Vec::new();
    for error in sorted {
        if error.layer == PulseLayer::Browser
            && error.code_or_status == "500"
            && error.path.starts_with('/')
            && let Some(cause) = cards
                .iter_mut()
                .filter(|c| {
                    let s = &c.primary;
                    s.layer == PulseLayer::Server
                        && s.path == error.path
                        && (s.code_or_status == "500" || s.code_or_status == "panic")
                        && s.at_ms.abs_diff(error.at_ms) <= 1_000
                })
                .min_by_key(|c| c.primary.at_ms.abs_diff(error.at_ms))
        {
            cause.correlated_browser_symptom.push(error);
        } else {
            cards.push(RootCauseCard {
                trust: ContentTrust::UntrustedWebContent,
                primary: error,
                correlated_browser_symptom: Vec::new(),
            });
        }
    }
    cards
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyPulseEnvelope {
    pub workspace_edit_gen: u64,
    cards: Vec<RootCauseCard>,
}

impl VerifyPulseEnvelope {
    pub fn new(
        workspace_edit_gen: u64,
        errors: &[PulseError<'_>],
        redactor: &SecretRedactor,
    ) -> Self {
        Self {
            workspace_edit_gen,
            cards: collapse_verify_pulse_causes(errors, redactor),
        }
    }

    pub fn cards(&self) -> &[RootCauseCard] {
        &self.cards
    }

    pub fn trust(&self) -> ContentTrust {
        ContentTrust::UntrustedWebContent
    }

    pub fn fingerprints(&self) -> BTreeSet<NormalizedDiagFingerprint> {
        self.cards.iter().map(|c| c.primary.fingerprint).collect()
    }

    pub fn render(&self) -> String {
        if self.cards.is_empty() {
            return String::new();
        }
        const END: &str = "\n</untrusted_web_diagnostics>";
        let mut text = "<untrusted_web_diagnostics>".to_owned();
        'cards: for card in &self.cards {
            for d in std::iter::once(&card.primary).chain(&card.correlated_browser_symptom) {
                let line = format!(
                    "\n{:?} {} {} {}",
                    d.layer, d.code_or_status, d.path, d.message
                );
                for ch in line.chars() {
                    if text.len() + ch.len_utf8() + END.len() > MAX_VERIFY_PULSE_BYTES {
                        break 'cards;
                    }
                    text.push(match ch {
                        '<' => '‹',
                        '>' => '›',
                        _ => ch,
                    });
                }
            }
        }
        text.push_str(END);
        text
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CircuitBreakerTripped {
    pub repeated_rounds: u8,
    pub fingerprints: BTreeSet<NormalizedDiagFingerprint>,
}

#[derive(Default)]
pub struct VerifyPulseCircuitBreaker {
    turn: Option<TurnId>,
    round: u64,
    edit_gen: u64,
    previous: BTreeSet<NormalizedDiagFingerprint>,
    tripped: bool,
}

impl VerifyPulseCircuitBreaker {
    /// Observe completed repair rounds, never individual tool responses.
    /// A trip is latched for the rest of the turn.
    #[must_use]
    pub fn observe(
        &mut self,
        turn: TurnId,
        round: u64,
        envelope: &VerifyPulseEnvelope,
    ) -> Option<CircuitBreakerTripped> {
        let same_turn = self.turn == Some(turn);
        if !same_turn
            || (!self.tripped && round > self.round && envelope.workspace_edit_gen >= self.edit_gen)
        {
            let current = envelope.fingerprints();
            self.tripped = same_turn
                && self.round.checked_add(1) == Some(round)
                && !current.is_empty()
                && self.previous == current;
            self.turn = Some(turn);
            self.round = round;
            self.edit_gen = envelope.workspace_edit_gen;
            self.previous = current;
        }
        self.tripped.then(|| CircuitBreakerTripped {
            repeated_rounds: 2,
            fingerprints: self.previous.clone(),
        })
    }
}
