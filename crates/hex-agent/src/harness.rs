//! Display-only native observations. No ActionKey, receipt, permit or replay handle.
use super::*;
use AgentError::{Denied, InvalidFrame, TooLarge};
use acp::Scope;
use hex_core::{ContentDigest, sha256};
use std::collections::HashMap;
mod acp;
mod cli;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolPhase {
    Started,
    Updated,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRichEvent {
    /// Exact provider ID shared by all phases and files.
    pub original_call: String,
    /// Display correlation only. Additional files use a reserved separator.
    pub call: String,
    pub phase: ToolPhase,
    pub detail: ToolDetail,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolDetail {
    Explore {
        op: String,
        path: Option<String>,
        pattern: Option<String>,
        match_count: Option<u32>,
        excerpt: Option<String>,
    },
    FileEdit {
        path: String,
        diff: Option<DiffSummary>,
    },
    Bash {
        command: String,
        cwd: Option<String>,
        exit_code: Option<i32>,
        duration_ms: Option<u64>,
        stdout_tail: Option<String>,
        stderr_tail: Option<String>,
    },
    Mcp {
        server: String,
        tool: String,
        output_summary: Option<String>,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffSummary {
    pub added: u32,
    pub removed: u32,
    pub excerpt: String,
}

const LIMIT: usize = 64;

impl ToolPhase {
    fn terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed)
    }
}

// Keyed only by original call. Closed calls retain just their slot count.
enum Call {
    Unknown(Scope),
    Single(ToolDetail, Scope),
    Files(acp::Files),
    Closed(usize),
}

#[derive(Default)]
pub(crate) struct Harness {
    calls: HashMap<String, Call>,
    thoughts: HashMap<String, String>,
    thought_bytes: usize,
    message: String,
}

fn safe(s: &str, guard: &SecretRedactor) -> bool {
    guard.inspect(s).is_ok()
        && !s
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

fn display(s: &str, guard: &SecretRedactor, tail: bool) -> String {
    let lower = s.to_ascii_lowercase();
    if !safe(s, guard)
        || [
            "authorization",
            "bearer ",
            "password",
            "api_key",
            "api-key",
            "token=",
            "secret",
            "proxy=",
            "private key",
            "://",
        ]
        .iter()
        .any(|k| lower.contains(k))
    {
        return "[redacted]".into();
    }
    let text = if tail {
        &s[s.ceil_char_boundary(s.len().saturating_sub(1024))..]
    } else {
        &s[..s.floor_char_boundary(1024)]
    };
    if safe(text, guard) {
        text.into()
    } else {
        "[redacted]".into()
    }
}

fn pick<'a>(v: &'a Value, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|k| v[*k].as_str())
}

fn call_id<'a>(id: &'a Value, guard: &SecretRedactor) -> Result<&'a str> {
    let id = id.as_str().ok_or(InvalidFrame)?;
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-.:".contains(&c))
        || !safe(id, guard)
    {
        return Err(Denied);
    }
    Ok(id)
}

const PATH_FIELDS: &[&str] = &["file_path", "path", "dir_path", "filename", "directory"];

fn path(v: &Value) -> Result<Option<&str>> {
    let mut path = None;
    for field in PATH_FIELDS {
        if let Some(value) = v.get(*field) {
            let name = value
                .as_str()
                .filter(|s| !s.is_empty() && !s.contains('\0'))
                .ok_or(InvalidFrame)?;
            if path.is_some_and(|p| p != name) {
                return Err(InvalidFrame);
            }
            path = Some(name);
        }
    }
    Ok(path)
}

fn identity(path: &str) -> ContentDigest {
    sha256(path.as_bytes())
}

impl Harness {
    pub fn thought(
        &mut self,
        key: String,
        s: &str,
        snapshot: bool,
        guard: &SecretRedactor,
        out: &mut Vec<Payload>,
    ) -> Result<()> {
        if key.len() > 256 || (self.thoughts.len() >= LIMIT && !self.thoughts.contains_key(&key)) {
            return Err(TooLarge);
        }
        let prev = self.thoughts.entry(key).or_default();
        let delta = if snapshot {
            if prev.starts_with(s) {
                return Ok(());
            }
            s.strip_prefix(prev.as_str()).ok_or(AgentError::Conflict)?
        } else {
            s
        };
        if delta.is_empty() {
            return Ok(());
        }
        self.thought_bytes += delta.len();
        if self.thought_bytes > 32768 {
            return Err(TooLarge);
        }
        prev.push_str(delta);
        if !safe(prev, guard) || !safe(delta, guard) {
            return Err(Denied);
        }
        out.push(Payload::ThinkingDelta(delta.into()));
        Ok(())
    }

    fn active<'a>(&self, value: &'a Value, guard: &SecretRedactor) -> Result<Option<&'a str>> {
        let id = call_id(value, guard)?;
        if matches!(self.calls.get(id), Some(Call::Closed(_))) {
            return Ok(None);
        }
        if !self.calls.contains_key(id) && self.remaining() == 0 {
            return Err(TooLarge);
        }
        Ok(Some(id))
    }

    fn remaining(&self) -> usize {
        LIMIT
            - self
                .calls
                .values()
                .map(|call| match call {
                    Call::Closed(n) => *n,
                    Call::Files(files) => files.len(),
                    _ => 1,
                })
                .sum::<usize>()
    }

    fn record(
        &mut self,
        id: &str,
        detail: Option<ToolDetail>,
        result: &Value,
        phase: ToolPhase,
        guard: &SecretRedactor,
        scope: Scope,
    ) -> Result<Payload> {
        let prior = match self.calls.get(id) {
            Some(Call::Single(old, _)) => Some(old),
            Some(Call::Files(_) | Call::Closed(_)) => return Err(InvalidFrame),
            _ => None,
        };
        if let (Some(old), Some(new)) = (prior, &detail)
            && std::mem::discriminant(old) != std::mem::discriminant(new)
        {
            return Err(InvalidFrame);
        }
        let Some(detail) = detail.or_else(|| prior.cloned()) else {
            self.calls.insert(
                id.into(),
                if phase.terminal() {
                    Call::Closed(1)
                } else {
                    Call::Unknown(scope)
                },
            );
            return Ok(Payload::ToolObserved(id.into()));
        };
        let mut event = ToolRichEvent {
            original_call: id.into(),
            call: id.into(),
            phase,
            detail,
        };
        event.update(result, guard);
        self.calls.insert(
            id.into(),
            if event.phase.terminal() {
                Call::Closed(1)
            } else {
                Call::Single(event.detail.clone(), scope)
            },
        );
        Ok(Payload::ToolRichEvent(Box::new(event)))
    }
}

fn classify(
    name: &str,
    input: &Value,
    source: Option<&str>,
    guard: &SecretRedactor,
) -> Option<ToolDetail> {
    use ToolDetail::*;
    let field = |keys: &[&str]| {
        pick(input, keys)
            .filter(|s| !s.is_empty())
            .map(|s| display(s, guard, false))
    };
    let path = || source.map(|s| display(s, guard, false));
    let op = match name.to_ascii_lowercase().as_str() {
        "read" | "read_file" | "read_many_files" => "read",
        "glob" | "list_directory" | "list_files" => "glob",
        "grep" | "search_file_content" | "grep_search" | "web_search" => "grep",
        "edit" | "write" | "patch" | "multiedit" | "apply_patch" | "write_file" | "replace"
        | "file_change" => {
            return Some(FileEdit {
                path: path()?,
                diff: None,
            });
        }
        "bash" | "shell" | "run_command" | "run_shell_command" | "command_execution" => {
            return Some(Bash {
                command: field(&["command", "cmd", "CommandLine"])?,
                cwd: field(&["cwd", "Cwd", "dir_path", "directory"]),
                exit_code: None,
                duration_ms: None,
                stdout_tail: None,
                stderr_tail: None,
            });
        }
        "mcp" | "mcp_tool_call" => {
            return Some(Mcp {
                server: field(&["server", "server_name"])?,
                tool: field(&["tool", "tool_name"])?,
                output_summary: None,
            });
        }
        _ => {
            let (server, tool) = name.strip_prefix("mcp__")?.split_once("__")?;
            if server.is_empty() || tool.is_empty() {
                return None;
            }
            return Some(Mcp {
                server: display(server, guard, false),
                tool: display(tool, guard, false),
                output_summary: None,
            });
        }
    };
    Some(Explore {
        op: op.into(),
        path: path(),
        pattern: field(&["pattern", "query", "glob"]),
        match_count: None,
        excerpt: None,
    })
}

impl ToolRichEvent {
    fn update(&mut self, r: &Value, guard: &SecretRedactor) {
        use ToolDetail::*;
        let output = || {
            pick(r, &["aggregated_output", "stdout", "output", "content"])
                .or_else(|| r.as_str())
                .or_else(|| r["content"][0]["text"].as_str())
                .map(|s| display(s, guard, true))
        };
        match &mut self.detail {
            Explore {
                match_count,
                excerpt,
                ..
            } => {
                if let Some(n) = r["match_count"].as_u64() {
                    *match_count = n.try_into().ok()
                }
                if let Some(text) = output() {
                    *excerpt = Some(text)
                }
            }
            Bash {
                exit_code,
                duration_ms,
                stdout_tail,
                stderr_tail,
                ..
            } => {
                if let Some(n) = r["exit_code"].as_i64().or(r["exitCode"].as_i64()) {
                    *exit_code = n.try_into().ok();
                    if n != 0 {
                        self.phase = ToolPhase::Failed
                    }
                }
                if let Some(n) = r["duration_ms"]
                    .as_u64()
                    .filter(|n| *n <= 9_007_199_254_740_991)
                {
                    *duration_ms = Some(n)
                }
                if let Some(text) = output() {
                    *stdout_tail = Some(text)
                }
                if let Some(s) = r["stderr"].as_str() {
                    *stderr_tail = Some(display(s, guard, true))
                }
            }
            FileEdit { .. } => {}
            Mcp { output_summary, .. } => {
                if let Some(text) = output() {
                    *output_summary = Some(text)
                }
            }
        }
    }
}

// A field name alone is not patch evidence. Try all available representations.
fn diff(v: &Value, guard: &SecretRedactor) -> Option<DiffSummary> {
    for key in ["diff", "patch", "unified_diff"] {
        if let Some(patch) = v[key].as_str()
            && let Some(summary) = summarize(patch, guard)
        {
            return Some(summary);
        }
    }
    let mut patch = String::new();
    for hunk in v["structuredPatch"].as_array()? {
        let lines = hunk["lines"].as_array()?;
        if lines.is_empty() {
            continue;
        }
        if !patch.is_empty() {
            patch.push('\n')
        }
        patch.push_str("@@");
        for line in lines {
            let line = line.as_str()?;
            if line.contains(['\n', '\r'])
                || !(line.starts_with([' ', '+', '-']) || line == "\\ No newline at end of file")
            {
                return None;
            }
            patch.push('\n');
            patch.push_str(line);
        }
    }
    summarize(&patch, guard)
}

fn summarize(patch: &str, guard: &SecretRedactor) -> Option<DiffSummary> {
    let (mut added, mut removed) = (0, 0);
    let mut hunk = false;
    for line in patch.lines() {
        if line.starts_with("@@") {
            hunk = true
        } else if line.starts_with("diff --git ") {
            hunk = false
        } else if line.starts_with('+') && (hunk || !line.starts_with("+++ ")) {
            added += 1
        } else if line.starts_with('-') && (hunk || !line.starts_with("--- ")) {
            removed += 1
        }
    }
    if added + removed == 0 {
        return None;
    }
    Some(DiffSummary {
        added,
        removed,
        excerpt: display(patch, guard, false),
    })
}
