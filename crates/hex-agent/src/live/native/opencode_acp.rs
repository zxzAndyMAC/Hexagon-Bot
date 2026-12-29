//! OpenCode local ACP execution kernel (`opencode acp --cwd <root> --print-logs`).
//! Zero localhost TCP ports: strictly NDJSON ACP over stdio inside an isolated PGID.

use super::*;
use hex_core::SessionPermissionMode;
use serde_json::json;
use std::collections::HashMap;

/// Guided terminal login hint surfaced when OpenCode reports `auth_required`.
pub const OPENCODE_LOGIN_HINT: &str = "opencode acp --login";

/// Structured diagnostic extracted when OpenCode returns an ACP `auth_required` error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenCodeAuthChallenge {
    pub login_hint: String,
    pub method_ids: Vec<String>,
    pub detail: String,
}

/// Maps Hexagon's 4-tier `SessionPermissionMode` to OpenCode ACP mode identifiers.
#[must_use]
pub const fn mode_id_for_permission(mode: SessionPermissionMode, bound: bool) -> &'static str {
    session::engine_policy::opencode_mode(mode, bound)
}

/// Injects `clientCapabilities.auth.terminal = true` into ACP `initialize` without `fs`/`terminal`.
pub fn augment_initialize_for_opencode(init: &mut Value) -> Result<()> {
    let caps = init["params"]
        .as_object_mut()
        .ok_or(AgentError::InvalidFrame)?
        .entry("clientCapabilities")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or(AgentError::InvalidFrame)?;
    caps.remove("fs");
    caps.remove("terminal");
    caps.insert("auth".into(), json!({"terminal": true}));
    Ok(())
}

/// Inspects an OpenCode ACP JSON-RPC response for `auth_required` and maps it to `opencode acp --login`.
#[must_use]
pub fn inspect_auth_required(frame: &Value, red: &SecretRedactor) -> Option<OpenCodeAuthChallenge> {
    let ids = |v: &Value| {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["id"].as_str().filter(|s| !s.is_empty() && s.len() <= 64))
            .take(8)
            .map(str::to_owned)
            .collect()
    };
    if frame["result"]["authRequired"].as_bool() == Some(true) {
        return Some(OpenCodeAuthChallenge {
            login_hint: OPENCODE_LOGIN_HINT.into(),
            method_ids: ids(&frame["result"]["authMethods"]),
            detail: "OpenCode authentication required".into(),
        });
    }
    let err = frame.get("error")?;
    let msg = err["message"].as_str().unwrap_or_default();
    let low = msg.to_ascii_lowercase();
    let rpc = matches!(err["code"].as_i64(), Some(-32000 | -32001));
    let hit = err["data"]["code"]
        .as_str()
        .is_some_and(|c| c.eq_ignore_ascii_case("auth_required"))
        || (rpc && (low.contains("auth") || low.contains("login")))
        || low.contains("auth_required")
        || low.contains("authentication required")
        || low.contains("not authenticated");
    hit.then(|| OpenCodeAuthChallenge {
        login_hint: OPENCODE_LOGIN_HINT.into(),
        method_ids: ids(&err["data"]["authMethods"]),
        detail: red.redact_for_diagnostic(msg),
    })
}
pub(super) fn configure(command: &mut Command, binding: &NativeBinding) -> Result<()> {
    let ok = binding.protocol == NativeProtocol::OpenCodeAcp
        && binding.root.is_absolute()
        && binding.root.canonicalize().is_ok_and(|c| c == binding.root);
    if !ok {
        return Err(Denied);
    }
    command
        .args(["acp", "--cwd"])
        .arg(&binding.root)
        .arg("--print-logs")
        .stderr(std::process::Stdio::null());
    Ok(())
}

pub(super) fn settle_call(
    used: &mut HashMap<String, bool>,
    cid: &str,
    status: &str,
    post: impl FnOnce(&str, bool) -> Result<()>,
) -> Result<bool> {
    if !matches!(status, "completed" | "failed" | "cancelled") {
        return Ok(false);
    }
    if used.len() >= gemini::MAX_ACP_CALLS && !used.contains_key(cid) {
        return Err(Denied);
    }
    let pending = used.insert(cid.to_owned(), false) == Some(true);
    if pending && status != "cancelled" {
        post(cid, status == "failed")?;
    }
    Ok(pending)
}

#[test]
fn align_opencode_post_only_once_for_approved_terminal_results() -> Result<()> {
    let mut used = HashMap::from([
        ("read".to_owned(), true),
        ("write".to_owned(), true),
        ("cancel".to_owned(), true),
        ("denied".to_owned(), false),
        ("approved_only".to_owned(), true),
    ]);
    let mut results = Vec::new();
    for (id, status, pending) in [
        ("unknown", "completed", false),
        ("denied", "failed", false),
        ("read", "in_progress", false),
        ("read", "completed", true),
        ("read", "failed", false),
        ("write", "failed", true),
        ("write", "completed", false),
        ("cancel", "cancelled", true),
        ("cancel", "completed", false),
    ] {
        assert_eq!(
            settle_call(&mut used, id, status, |key, failed| {
                results.push((key.to_owned(), failed));
                Ok(())
            })?,
            pending
        );
    }
    assert_eq!(
        results,
        [("read".to_owned(), false), ("write".to_owned(), true)]
    );
    assert_eq!(used.get("approved_only"), Some(&true));
    Ok(())
}

#[test]
fn inv_v46_sec3_three_completed_writes_leave_no_pending_calls() -> Result<()> {
    let mut calls = HashMap::from([("a".into(), true), ("b".into(), true), ("c".into(), true)]);
    let mut completed = Vec::new();
    for id in ["a", "b", "c"] {
        assert!(calls.values().any(|pending| *pending));
        assert!(settle_call(&mut calls, id, "completed", |key, failed| {
            assert!(!failed);
            completed.push(key.to_owned());
            Ok(())
        })?);
        assert!(!settle_call(&mut calls, id, "completed", |_, _| Err(
            Denied
        ))?);
    }
    assert_eq!(completed, ["a", "b", "c"]);
    assert!(calls.values().all(|pending| !*pending));
    Ok(())
}
