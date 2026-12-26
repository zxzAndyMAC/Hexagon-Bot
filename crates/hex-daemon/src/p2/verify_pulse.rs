use crate::{Error, Result, pty::proc_host::ManagedProcHost};
use hex_browser::{BrowserSession, Diagnostics};
use hex_core::{SecretRedactor, TurnId, diag_budget::*};
use hex_protocol::{SafeU64, SessionId, WorkspaceDiagSeverity, WorkspaceDiagnosticEntry};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
};

pub struct Pulse {
    pub envelope: VerifyPulseEnvelope,
    pub stop: Option<CircuitBreakerTripped>,
}

#[derive(Default)]
pub struct Runtime<'a> {
    pub server: Option<(&'a ManagedProcHost, &'a SessionId)>,
    pub browser: Option<&'a Diagnostics>,
}
struct WebError<'a> {
    key: hex_core::ContentDigest,
    code: String,
    path: &'a str,
    message: &'a str,
    at_ms: u64,
}
impl Runtime<'_> {
    fn errors(&self, now: u64) -> Vec<WebError<'_>> {
        let Some(snapshot) = self.browser else {
            return vec![];
        };
        let mut errors = vec![];
        for c in &snapshot.console {
            if matches!(c.level.as_str(), "error" | "exception") {
                let key = format!("c:{}:{}:{}", c.timestamp_ms, c.level, c.text);
                errors.push(WebError {
                    key: hex_core::sha256(key.as_bytes()),
                    code: c.level.clone(),
                    path: "",
                    message: &c.text,
                    at_ms: c.timestamp_ms,
                });
            }
        }
        for n in &snapshot.network {
            if n.status.is_some_and(|v| v >= 400) || n.failed_error.is_some() {
                let key = format!(
                    "n:{}:{:?}:{:?}:{}",
                    n.request_id, n.status, n.failed_error, n.url
                );
                errors.push(WebError {
                    key: hex_core::sha256(key.as_bytes()),
                    code: n.status.map_or_else(|| "failed".into(), |s| s.to_string()),
                    path: &n.url,
                    message: n.failed_error.as_deref().unwrap_or("HTTP error"),
                    at_ms: now,
                });
            }
        }
        errors
    }

    pub fn capture(browser: &BrowserSession) -> Result<Diagnostics> {
        browser.diagnostics().map_err(|_| Error::Stopped)
    }
}

struct Pending {
    generation: u64,
    due: u64,
    compile: Option<Vec<WorkspaceDiagnosticEntry>>,
}
/// One instance per workspace. Run on the event loop, without sleeping on the writer.
#[derive(Default)]
pub struct VerifyPulse {
    workspace_edit_gen: AtomicU64,
    pending: Option<Pending>,
    cursors: HashMap<String, SafeU64>,
    browser: HashMap<hex_core::ContentDigest, usize>,
    breaker: VerifyPulseCircuitBreaker,
}
impl VerifyPulse {
    /// Snapshot both cursors at the edit, including when an older window is still pending.
    pub fn edit(&mut self, now: u64, baseline: Runtime<'_>) -> Result<u64> {
        let generation = self
            .workspace_edit_gen
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .map_err(|_| Error::Exhausted)?
            + 1;
        self.pending = None;
        self.cursors.clear();
        if let Some((host, sid)) = baseline.server {
            for p in host.list_processes(sid)? {
                // Reading past the ring returns its current absolute end without copying log data.
                let tail = host.read_log(sid, &p.proc_id, SafeU64::MAX, None)?;
                self.cursors.insert(p.run_ref_id, tail.next_cursor);
            }
        }
        self.browser.clear();
        for e in baseline.errors(now) {
            *self.browser.entry(e.key).or_default() += 1;
        }
        self.pending = Some(Pending {
            generation,
            due: now.saturating_add(DIAG_DEBOUNCE_MS),
            compile: None,
        });
        Ok(generation)
    }
    pub fn compile_due(&self, now: u64) -> Option<u64> {
        let p = self.pending.as_ref()?;
        (p.compile.is_none() && now >= p.due).then_some(p.generation)
    }
    /// Feed the toolchain's line-offset-independent CompileDelta once per generation.
    pub fn compiled(
        &mut self,
        generation: u64,
        now: u64,
        delta: Vec<WorkspaceDiagnosticEntry>,
        runtime_active: bool,
    ) -> Result<u64> {
        if self.compile_due(now) != Some(generation) {
            return Err(Error::Stale);
        }
        let pending = self.pending.as_mut().ok_or(Error::Stale)?;
        pending.compile = Some(delta);
        pending.due = now.saturating_add(if runtime_active {
            VERIFY_STEADY_WINDOW_MS
        } else {
            0
        });
        Ok(pending.due)
    }
    pub fn finish(
        &mut self,
        generation: u64,
        now: u64,
        turn: TurnId,
        round: u64,
        runtime: Runtime<'_>,
        redactor: &SecretRedactor,
    ) -> Result<Pulse> {
        let pending = self
            .pending
            .as_ref()
            .filter(|p| p.generation == generation && now >= p.due)
            .ok_or(Error::Stale)?;
        let delta = pending.compile.as_ref().ok_or(Error::Stale)?;
        let mut errors: Vec<_> = delta
            .iter()
            .filter(|d| d.severity == WorkspaceDiagSeverity::Error)
            .map(|d| PulseError {
                layer: PulseLayer::Compile,
                code_or_status: d.code.as_deref().unwrap_or("error"),
                path: &d.rel_path,
                message: &d.message,
                at_ms: now,
            })
            .collect();
        let mut chunks = vec![];
        if let Some((host, sid)) = runtime.server {
            for p in host.list_processes(sid)? {
                let cursor = self
                    .cursors
                    .get(&p.run_ref_id)
                    .copied()
                    .unwrap_or(SafeU64::ZERO);
                let log = host.read_log(sid, &p.proc_id, cursor, None)?;
                if !log.redacted {
                    return Err(Error::Denied);
                }
                chunks.push(log.log_chunk);
            }
        }
        for line in chunks.iter().flat_map(|s| s.lines()) {
            let lower = line.to_ascii_lowercase();
            let code = if lower.contains("panic") {
                "panic"
            } else if line.split_whitespace().any(|w| w == "500") {
                "500"
            } else if lower.contains("stacktrace")
                || lower.contains("error:")
                || lower.contains("traceback")
            {
                "error"
            } else {
                continue;
            };
            let path = line
                .split_whitespace()
                .find(|s| s.starts_with('/'))
                .unwrap_or_default();
            errors.push(PulseError {
                layer: PulseLayer::Server,
                code_or_status: code,
                path,
                message: line.split('?').next().unwrap_or_default(),
                at_ms: now,
            });
        }

        // BrowserSession exports bounded snapshots. Count equal events, including same-ms duplicates.
        let web = runtime.errors(now);
        for e in &web {
            if let Some(count) = self.browser.get_mut(&e.key)
                && *count > 0
            {
                *count -= 1;
                continue;
            }
            errors.push(PulseError {
                layer: PulseLayer::Browser,
                code_or_status: &e.code,
                path: e.path,
                message: e.message,
                at_ms: e.at_ms,
            });
        }
        let envelope = VerifyPulseEnvelope::new(generation, &errors, redactor);
        let stop = self.breaker.observe(turn, round, &envelope);
        self.pending = None;
        Ok(Pulse { envelope, stop })
    }
}
