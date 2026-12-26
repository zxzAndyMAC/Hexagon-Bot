//! Dual-mode operation parser for Codex, Claude, and ACP native approval callbacks.
use super::*;
use hex_core::{
    PrivacyBlockReason as Block, PrivacyDecision as Dec, PrivacyShield as Shield,
    SecretRedactor as Red, ToolRiskClass as Risk,
};
use serde_json::Value;
use std::path::PathBuf;
use tools::{shell_lex, shell_lex::ShellTokenKind as Kind, shell_risk};
use w3_work::files::Root;

const MAX_PAYLOAD: usize = 512 * 1024;
const MAX_CMD: usize = 4096;
const ACP_PATHS: &str = "file_path path file Path FilePath directory Directory";
const ACP_WRITE_TEXT: &str = "content Content new_string old_string diff Target Replacement";
const ACP_READ_KEYS: &str =
    "filePath DirectoryPath AbsolutePath TargetFile SearchPath SearchDirectory";

pub(super) fn is_exact_session_control_mcp_tool(name: &str) -> bool {
    matches!(
        name,
        "mcp__ade__hex_session_rotate" | "mcp__ade__hex_session_policy_set"
    )
}

/// Fail-closed parser for the exact 2 pure-BYOS `SessionControlOnly` MCP tools when
/// `work_root` is `None`. Verifies exact full tool name (no prefix wildcards), zero privilege
/// expansion (`additionalPermissions`, `networkApprovalContext`, `grantRoot`), and redaction.
pub(super) fn parse_unbound_session_control_mcp(r: &Value, red: &Red) -> Result<Option<Operation>> {
    let Some(name) = r["tool_name"].as_str() else {
        return Ok(None);
    };
    if !is_exact_session_control_mcp_tool(name) {
        return Ok(None);
    }
    let params = &r["request"]["params"];
    let no_expansion = !has_additional_permissions(&r["additionalPermissions"])
        && r["networkApprovalContext"].is_null()
        && r["grantRoot"].is_null()
        && !has_additional_permissions(&params["additionalPermissions"])
        && params["networkApprovalContext"].is_null()
        && params["grantRoot"].is_null();
    require(no_expansion)?;
    let raw = serde_json::to_string(&r["input"]).map_err(|_| Error::Denied)?;
    require(raw.len() <= MAX_PAYLOAD)?;
    red.inspect_workspace_source(&raw)
        .map_err(|_| Error::Denied)?;
    Ok(Some(Operation::Read))
}

pub(super) enum Operation {
    Read,
    Write(String, String, Option<String>),
    DirectWrite(Vec<String>, String, bool),
    DirectCommand(String, String, Option<String>, Risk, bool),
}
impl Operation {
    pub(super) fn risk(&self) -> Risk {
        match self {
            Self::Read => Risk::ReadOnlyProbe,
            Self::Write(_, _, Some(_)) | Self::DirectWrite(_, _, true) => Risk::DestructiveMutation,
            Self::Write(..) | Self::DirectWrite(..) => Risk::WorkspaceWrite,
            Self::DirectCommand(_, _, _, r, _) => *r,
        }
    }
    pub(super) fn is_push_or_hook(&self) -> bool {
        matches!(self, Self::DirectCommand(_, _, _, _, true))
    }
    pub(super) fn parse(r: &Value, root: &Root, red: &Red, dir: bool, shell: bool) -> Result<Self> {
        let ctx = ParseCtx { root, red, shell };
        if let Some(tc) = r.get("toolCall") {
            require(obj_all(r, |k, _| {
                matches!(k, "sessionId" | "options" | "toolCall")
            }))?;
            return ctx.parse_acp(tc, dir);
        }
        if !dir {
            return ctx.parse_restricted(r);
        }
        if let Some(n) = r["tool_name"].as_str() {
            if matches!(n, "mcp__ade__tool_search" | "mcp__ade__mcp_invoke") {
                require(
                    !has_additional_permissions(&r["additionalPermissions"])
                        && r["networkApprovalContext"].is_null()
                        && r["grantRoot"].is_null()
                        && r["request"].is_null(),
                )?;
                let args = &r["input"];
                require(crate::mcp::exposure::lazy_meta_tools().iter().any(|t| {
                    n.strip_prefix("mcp__ade__") == Some(t.name.as_str())
                        && agent::live::mcp_http::valid_arguments(&t.schema, args)
                }))?;
                let raw = args.to_string();
                ctx.body(&mut 0, &raw)?;
                // The CLI requests permission to enter the bridge. Actual invocation
                // still needs the turn's separate review of post-hook arguments.
                return Ok(Operation::DirectCommand(
                    n.into(),
                    format!("{n} [{}]", core::sha256(raw.as_bytes()).to_hex()),
                    None,
                    Risk::ExternalSideEffect,
                    false,
                ));
            }
            ctx.parse_tool(n, &r["input"])
        } else if let Some(k) = r["item"]["type"].as_str() {
            ctx.parse_codex(k, &r["item"], &r["request"]["params"])
        } else {
            Err(Error::Denied)
        }
    }
}
pub(super) fn recheck_direct_paths(ps: &[String], root: &Root) -> Result<()> {
    ps.iter()
        .try_for_each(|p| validate_path(p, root, false).map(|_| ()))
}
fn obj_all(v: &Value, f: impl Fn(&str, &Value) -> bool) -> bool {
    v.is_null()
        || v.as_object()
            .is_some_and(|m| m.iter().all(|(k, x)| f(k, x)))
}
pub(super) fn has_additional_permissions(v: &Value) -> bool {
    let ea = |x: &Value| x.is_null() || x.as_array().is_some_and(Vec::is_empty);
    !obj_all(v, |k, x| match k {
        "fileSystem" => obj_all(x, |fk, fv| match fk {
            "read" | "write" | "entries" => ea(fv),
            "globScanMaxDepth" => fv.is_null(),
            _ => false,
        }),
        "network" => obj_all(x, |nk, nv| nk == "enabled" && (nv.is_null() || nv == false)),
        _ => false,
    })
}
fn codex_hdr_ok(p: &Value) -> bool {
    (p["kind"].is_null() || p["kind"] == "command")
        && p["grantRoot"].is_null()
        && !has_additional_permissions(&p["additionalPermissions"])
        && p["networkApprovalContext"].is_null()
}
fn format_batch_approval_paths(paths: &[String]) -> String {
    const MAX_VISIBLE_APPROVAL_PATHS: usize = 8;
    const MAX_SUMMARY_BYTES: usize = 420;
    let mut shown = paths.len().min(MAX_VISIBLE_APPROVAL_PATHS);
    loop {
        let mut summary = paths[..shown].join(", ");
        if shown < paths.len() {
            summary.push_str(&format!(" (+{} more)", paths.len() - shown));
        }
        if summary.len() <= MAX_SUMMARY_BYTES || shown == 0 {
            return summary;
        }
        shown -= 1;
    }
}

fn check_rel(rel: &str, canon: &Path, sh: &Shield) -> Result<bool> {
    let hr = core::is_builtin_high_risk_segment;
    require(!rel.split(['/', '\\']).any(hr))?;
    match sh.evaluate(rel, false) {
        Dec::Allowed => {
            let j = canon.join(rel);
            if j.exists() || j.symlink_metadata().is_ok() {
                check_contained(&j, canon, sh)?;
            }
            Ok(true)
        }
        Dec::Blocked(Block::InvalidPath) => Ok(false),
        Dec::Blocked(_) => Err(Error::Denied),
    }
}
fn unwrap_heredoc(cmd: &str) -> Result<(String, Vec<(String, String)>)> {
    require(cmd.len() <= MAX_CMD + MAX_PAYLOAD && !cmd.contains('\0'))?;
    let u = shell_lex::unwrap_single_login_shell(cmd);
    let inner = u.as_str().ok_or(Error::Denied)?;
    let (hdr, docs) = shell_lex::strip_quoted_heredocs(inner).ok_or(Error::Denied)?;
    let body_bytes: usize = docs.iter().map(|(_, b)| b.len()).sum();
    require(hdr.len() <= MAX_CMD && body_bytes <= MAX_PAYLOAD)?;
    Ok((hdr, docs))
}
pub(super) fn recheck_direct_command(cmd: &str, cwd: Option<&str>, root: &Root) -> Result<()> {
    recheck_direct_command_inner(cmd, cwd, root).map(|_| ())
}
fn recheck_direct_command_inner(cmd: &str, cwd: Option<&str>, root: &Root) -> Result<bool> {
    cwd.map_or(Ok(()), |c| check_cwd_path(c, root))?;
    let (hdr, docs) = unwrap_heredoc(cmd)?;
    let (mut py, mut scan_buf) = (false, String::new());
    if !docs.is_empty() {
        let ds: Vec<&str> = docs.iter().map(|(d, _)| d.as_str()).collect();
        let p: shell_lex::HeredocPlan =
            shell_lex::validate_heredoc_write_sinks(&hdr, &ds).ok_or(Error::Denied)?;
        recheck_direct_paths(&p.write_targets, root)?;
        for rp in &p.read_paths {
            validate_path(rp, root, true)?;
        }
        (scan_buf, py) = (p.scan_header, p.has_inline_verifier);
    }
    let scan = if docs.is_empty() { &hdr } else { &scan_buf };
    let sens = shell_risk::has_sensitive_shell;
    let cands = shell_risk::expand_command_candidates(scan).ok_or(Error::Denied)?;
    let (canon, sh) = root_healthy(root)?;
    require(!sens(&hdr) && (!docs.is_empty() || !sens(cmd)))?;
    let hr = |s: &str| s.split(['/', '\\']).any(core::is_builtin_high_risk_segment);
    let col = |s: &str| {
        s.split('/')
            .filter(|x| !x.is_empty() && *x != ".")
            .collect::<Vec<_>>()
            .join("/")
    };
    for (k, cand) in cands {
        let c = cand.as_str();
        require(!c.contains("..") && !c.starts_with('~'))?;
        if c == "/dev/null" {
            continue;
        } else if k == Kind::RedirectTarget {
            validate_path(c, root, false)?;
        } else if c.starts_with('/') {
            if k != Kind::Command || !(c.starts_with("/bin/") || c.starts_with("/usr/bin/")) {
                validate_path(c, root, true)?;
            }
        } else {
            require(!c.strip_prefix('$').is_some_and(hr))?;
            let cl = c.strip_prefix("./").unwrap_or(c).trim_end_matches('/');
            let skip = c.starts_with('-') || matches!(c, "." | "./") || cl.is_empty();
            if skip || check_rel(cl, &canon, &sh)? {
                continue;
            }
            let c1 = col(cl);
            if !c1.is_empty() && c1 != cl {
                check_rel(&c1, &canon, &sh)?;
            }
            if cl.contains('\\') {
                let c2 = col(&cl.replace('\\', ""));
                if !c2.is_empty() {
                    check_rel(&c2, &canon, &sh)?;
                }
            }
        }
    }
    Ok(py)
}
fn req_str<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().ok_or(Error::Denied)
}
fn str_any<'a>(v: &'a Value, keys: &str) -> Option<&'a str> {
    keys.split(' ').find_map(|k| v[k].as_str())
}
struct ParseCtx<'a> {
    root: &'a Root,
    red: &'a Red,
    shell: bool,
}
impl ParseCtx<'_> {
    fn body(&self, tot: &mut usize, s: &str) -> Result<()> {
        *tot = tot.checked_add(s.len()).ok_or(Error::Denied)?;
        require(*tot <= MAX_PAYLOAD)?;
        self.red
            .inspect_workspace_source(s)
            .map_err(|_| Error::Denied)
    }
    fn wpath(&self, raw: Option<&str>) -> Result<String> {
        let r = validate_path(raw.ok_or(Error::Denied)?, self.root, false)?.ok_or(Error::Denied)?;
        self.red.inspect(&r).map_err(|_| Error::Denied)?;
        Ok(r)
    }
    fn parse_tool(&self, name: &str, inp: &Value) -> Result<Operation> {
        match name {
            "Read" | "Grep" | "Glob" => {
                let dot = name != "Read";
                match str_any(inp, "file_path path file directory") {
                    Some(p) => validate_read_path(p, self.root, dot).map(|_| Operation::Read),
                    None if dot => root_healthy(self.root).map(|_| Operation::Read),
                    None => Err(Error::Denied),
                }
            }
            "Write" | "Edit" => {
                let (rel, mut tot) = (self.wpath(str_any(inp, "file_path path file"))?, 0);
                let keys = if name == "Write" {
                    "content"
                } else {
                    require(!req_str(inp, "old_string")?.is_empty())?;
                    "old_string new_string"
                };
                for k in keys.split(' ') {
                    self.body(&mut tot, req_str(inp, k)?)?;
                }
                let sum = format!("{name} {rel}");
                Ok(Operation::DirectWrite(vec![rel], sum, false))
            }
            "Bash" => self.parse_cmd(
                str_any(inp, "command cmd").ok_or(Error::Denied)?,
                inp["cwd"].as_str(),
            ),
            "mcp__ade__hex_session_rotate" | "mcp__ade__hex_session_policy_set" => {
                let raw = serde_json::to_string(inp).map_err(|_| Error::Denied)?;
                let mut tot = 0;
                self.body(&mut tot, &raw)?;
                Ok(Operation::Read)
            }
            _ => Err(Error::Denied),
        }
    }
    fn scan_keys(&self, tot: &mut usize, v: &Value, keys: &str) -> Result<()> {
        keys.split(' ')
            .filter_map(|k| v[k].as_str())
            .try_for_each(|s| self.body(tot, s))
    }
    // Every spelling and location must name the same validated endpoint.
    // Never silently choose the first path for the approval or for the recheck.
    fn acp_write_targets(
        &self,
        tc: &Value,
        locations: &[Value],
        restricted: bool,
    ) -> Result<(String, Option<String>)> {
        let inp = &tc["rawInput"];
        let moving = tc["kind"] == "move";
        require(locations.len() <= if moving { 2 } else { 1 })?;
        const FROM: &str = "path file_path file source from Path FilePath Source From";
        const TO: &str = "destination new_path to Destination NewPath To";
        let from = if moving { FROM } else { ACP_PATHS };
        // No unparsed write arguments: unknown aliases or nested target lists
        // could authorize a different file from the displayed one.
        let allowed = |key: &str| {
            from.split_whitespace().any(|k| k == key)
                || (moving && TO.split_whitespace().any(|k| k == key))
        };
        require(obj_all(inp, |key, value| {
            allowed(key)
                || (tc["kind"] == "edit"
                    && match key {
                        "Edits" => value.is_array(),
                        "Overwrite" | "overwrite" | "replace_all" => value.is_boolean(),
                        _ => {
                            value.is_string() && ACP_WRITE_TEXT.split_whitespace().any(|k| k == key)
                        }
                    })
        }))?;
        let endpoint = |keys: &str, index: usize| -> Result<String> {
            let mut target = None;
            for path in keys
                .split_whitespace()
                .filter_map(|k| inp.get(k))
                .chain(locations.get(index).map(|loc| &loc["path"]))
            {
                let raw = path.as_str().ok_or(Error::Denied)?;
                require(!restricted || !raw.starts_with("./"))?;
                let rel = self.wpath(Some(raw))?;
                require(target.as_ref().is_none_or(|prior| prior == &rel))?;
                target = Some(rel);
            }
            target.ok_or(Error::Denied)
        };
        if restricted {
            require(str_any(inp, "file_path path Path FilePath").is_some())?;
        }
        let src = endpoint(from, 0)?;
        let dest = moving.then(|| endpoint(TO, 1)).transpose()?;
        require(dest.as_ref() != Some(&src))?;
        for list in [inp.get("Edits"), tc.get("content")].into_iter().flatten() {
            for part in list.as_array().ok_or(Error::Denied)? {
                for (key, value) in part.as_object().ok_or(Error::Denied)? {
                    if ACP_PATHS.split_whitespace().any(|k| k == key) {
                        let rel = self.wpath(value.as_str())?;
                        require(rel == src || dest.as_ref() == Some(&rel))?;
                    } else {
                        require(value.is_null() || value.is_string())?;
                        require(matches!(
                            key.as_str(),
                            "type"
                                | "newText"
                                | "oldText"
                                | "Target"
                                | "Replacement"
                                | "old_string"
                                | "new_string"
                        ))?;
                    }
                }
            }
        }
        Ok((src, dest))
    }

    // Parse the whole target envelope before choosing direct or restricted
    // authorization. A tool cannot smuggle an additional endpoint via a diff.
    fn parse_acp(&self, tc: &Value, direct: bool) -> Result<Operation> {
        let kind = req_str(tc, "kind")?;
        let inp = &tc["rawInput"];
        require(obj_all(tc, |k, v| match k {
            "kind" | "toolCallId" | "title" | "status" => v.is_string(),
            "rawInput" | "locations" | "content" => true,
            _ => false,
        }))?;
        let locations = acp_locations(tc)?;
        let writing = matches!(kind, "edit" | "move" | "delete");
        if !writing {
            require(
                tc.get("content")
                    .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty)),
            )?;
        }
        if matches!(kind, "read" | "search") {
            return parse_acp_read(inp, locations, self.root, direct);
        }
        require(inp.is_object())?;
        match kind {
            "edit" | "delete" if direct || kind == "edit" => {
                let (rel, _) = self.acp_write_targets(tc, locations, !direct)?;
                if !direct {
                    return self.restricted_file("Write", inp, rel);
                }
                const E: &str = "Target Replacement old_string new_string";
                let mut tot = 0;
                self.scan_keys(&mut tot, inp, ACP_WRITE_TEXT)?;
                for e in inp["Edits"].as_array().into_iter().flatten() {
                    self.scan_keys(&mut tot, e, E)?;
                }
                for i in tc["content"].as_array().into_iter().flatten() {
                    if i["type"] == "diff" {
                        self.scan_keys(&mut tot, i, "newText oldText")?;
                    }
                }
                let sum = format!("{kind} {rel}");
                Ok(Operation::DirectWrite(vec![rel], sum, kind == "delete"))
            }
            "move" if direct => {
                let (s, d) = self.acp_write_targets(tc, locations, false)?;
                let d = d.ok_or(Error::Denied)?;
                let sum = format!("move {s} -> {d}");
                Ok(Operation::DirectWrite(vec![s, d], sum, false))
            }
            "execute" if direct => {
                require(locations.is_empty())?;
                let cmd = str_any(inp, "command cmd CommandLine").ok_or(Error::Denied)?;
                let cwd = str_any(inp, "cwd Cwd");
                require(obj_all(inp, |k, v| match k {
                    "command" | "cmd" | "CommandLine" => v == cmd,
                    "cwd" | "Cwd" => v.is_string() && v.as_str() == cwd,
                    _ => false,
                }))?;
                self.parse_cmd(cmd, cwd)
            }
            _ => Err(Error::Denied),
        }
    }
    fn parse_codex(&self, kind: &str, item: &Value, p: &Value) -> Result<Operation> {
        if kind == "commandExecution" {
            require(codex_hdr_ok(p))?;
            let (pcwd, icwd) = (p["cwd"].as_str(), item["cwd"].as_str());
            for c in [pcwd, icwd].into_iter().flatten() {
                check_cwd_path(c, self.root)?;
            }
            let pc = p["command"].as_str().filter(|s| !s.is_empty());
            let ic = item["command"].as_str().filter(|s| !s.is_empty());
            require(!(p["approvalId"].is_null() && pc.is_some() && ic.is_some() && pc != ic))?;
            let cmd = pc.or(ic).ok_or(Error::Denied)?;
            let cwd = pcwd.or(icwd);
            let inner = shell_lex::unwrap_single_login_shell(cmd);
            if inner
                .as_str()
                .is_some_and(shell_risk::workspace_skill_reader)
            {
                require(
                    [pcwd, icwd]
                        .into_iter()
                        .flatten()
                        .all(|p| matches!(p, "." | "./") || Path::new(p) == self.root.path()),
                )?;
                require(pc.is_none() || ic.is_none() || pc == ic)?;
                require(self.codex_ro(cmd, pc, ic, p, item))?;
                return Ok(Operation::Read);
            }
            recheck_direct_command(cmd, cwd, self.root)?;
            if self.codex_ro(cmd, pc, ic, p, item) {
                return Ok(Operation::Read);
            }
            return self.parse_cmd(cmd, cwd);
        }
        require(kind == "fileChange")?;
        let chs = item["changes"].as_array().ok_or(Error::Denied)?;
        require(!chs.is_empty() && chs.len() <= 64)?;
        let (mut paths, mut tot, mut del) = (Vec::new(), 0, false);
        for ch in chs {
            paths.push(self.wpath(ch["path"].as_str())?);
            match req_str(&ch["kind"], "type")? {
                "add" => {}
                "delete" => del = true,
                "update" if ch["kind"]["move_path"].is_null() => {}
                "update" => paths.push(self.wpath(ch["kind"]["move_path"].as_str())?),
                _ => return Err(Error::Denied),
            }
            if !ch["diff"].is_null() {
                self.body(&mut tot, req_str(ch, "diff")?)?;
            }
        }
        let mut seen = std::collections::HashSet::new();
        paths.retain(|p| seen.insert(p.clone()));
        let sum = format_batch_approval_paths(&paths);
        Ok(Operation::DirectWrite(paths, sum, del))
    }
    fn codex_ro(&self, c: &str, pc: Option<&str>, ic: Option<&str>, p: &Value, i: &Value) -> bool {
        let ok_h = codex_hdr_ok(p)
            && c.len() <= MAX_CMD
            && !c.contains('\0')
            && self.red.inspect_workspace_source(c).is_ok();
        let (pa, ia) = (&p["commandActions"], &i["commandActions"]);
        let sub = !p["approvalId"].is_null() && p["approvalId"].as_str() != Some("");
        if !ok_h
            || (sub && pa.is_null() && pc.is_some() && pc != ic)
            || !(pa.is_null() || pa.is_array())
            || !(ia.is_null() || ia.is_array())
            || pa.as_array().is_some_and(Vec::is_empty)
        {
            return false;
        }
        let (mut cnt, mut ok_l) = (0usize, true);
        for l in [pa, ia]
            .into_iter()
            .filter_map(|v| v.as_array().filter(|a| !a.is_empty()))
        {
            cnt += 1;
            ok_l &= l.iter().all(|a| {
                let p = a["path"].as_str();
                let p_ok = a["path"].is_null()
                    || p.is_some_and(|s| {
                        s.is_empty() || validate_read_path(s, self.root, true).is_ok()
                    });
                p_ok && matches!(a["type"].as_str(), Some("read" | "listFiles" | "search"))
            });
        }
        let u = shell_lex::unwrap_single_login_shell(c);
        let ok = |ps: Vec<String>| {
            ps.iter().all(|x| {
                validate_read_path(x, self.root, true).is_ok() && self.red.inspect(x).is_ok()
            })
        };
        ok_l && cnt > 0
            && u.as_str()
                .and_then(shell_risk::extract_readonly_inspection_paths)
                .is_some_and(ok)
    }
    fn parse_cmd(&self, cmd: &str, cwd: Option<&str>) -> Result<Operation> {
        require(self.shell && !cmd.trim().is_empty())?;
        let (hdr, docs) = unwrap_heredoc(cmd)?;
        let display = hdr.trim().to_owned();
        require(!display.is_empty() && self.red.inspect_workspace_source(&hdr).is_ok())?;
        let mut tot = 0usize;
        docs.iter().try_for_each(|(_, b)| self.body(&mut tot, b))?;
        let mut r = shell_risk::classify_shell_risk(&display).max(Risk::CommandExec);
        if recheck_direct_command_inner(cmd, cwd, self.root)? {
            r = Risk::DestructiveMutation;
        }
        let h = shell_risk::is_push_or_setup_hook(&display);
        let c = cwd.map(str::to_owned);
        Ok(Operation::DirectCommand(cmd.into(), display, c, r, h))
    }
}
fn acp_locations(tc: &Value) -> Result<&[Value]> {
    let Some(v) = tc.get("locations") else {
        return Ok(&[]);
    };
    let locations = v.as_array().ok_or(Error::Denied)?;
    for loc in locations {
        require(
            loc["path"].is_string()
                && obj_all(loc, |k, v| k == "path" || (k == "line" && v.is_u64())),
        )?;
    }
    Ok(locations)
}

fn parse_acp_read(
    input: &Value,
    locations: &[Value],
    root: &Root,
    direct: bool,
) -> Result<Operation> {
    require(input.is_object() || (input.is_null() && !locations.is_empty()))?;
    let keys = || {
        ACP_PATHS
            .split_whitespace()
            .chain(ACP_READ_KEYS.split_whitespace())
    };
    require(obj_all(input, |k, v| {
        keys().any(|key| key == k)
            || match k {
                "query" | "pattern" | "Query" | "Pattern" => v.is_string(),
                "limit" | "offset" | "startLine" | "endLine" => v.is_u64(),
                "case_sensitive" | "recursive" => v.is_boolean(),
                _ => false,
            }
    }))?;
    let mut target = None;
    for path in keys()
        .filter_map(|k| input.get(k))
        .chain(locations.iter().map(|loc| &loc["path"]))
    {
        let raw = path.as_str().ok_or(Error::Denied)?;
        require(direct || !raw.starts_with("./"))?;
        let validated = validate_acp_read_path(raw, root, direct)?;
        require(target.as_ref().is_none_or(|prior| prior == &validated))?;
        target = Some(validated);
    }
    if target.is_none() {
        require(direct)?;
        root_healthy(root)?;
    }
    Ok(Operation::Read)
}

fn validate_acp_read_path(raw: &str, root: &Root, dot: bool) -> Result<Option<String>> {
    let path = Path::new(raw);
    if !path.is_absolute() || path.starts_with(root.path()) {
        return validate_read_path(raw, root, dot);
    }
    require(
        raw.len() <= 4096
            && !raw.chars().any(char::is_control)
            && !raw.split('/').any(|s| s == ".."),
    )?;
    // Resolve only the prefix up to the workspace (e.g. /tmp vs /private/tmp).
    // Keep the original suffix for both lexical PrivacyShield and symlink checks.
    let mut prefix = PathBuf::new();
    for component in path.components() {
        prefix.push(component);
        if prefix.canonicalize().map_err(|_| Error::Denied)? == root.path() {
            let suffix = path.strip_prefix(&prefix).map_err(|_| Error::Denied)?;
            let mapped = root.path().join(suffix);
            return validate_read_path(mapped.to_str().ok_or(Error::Denied)?, root, dot);
        }
    }
    Err(Error::Denied)
}

impl ParseCtx<'_> {
    fn parse_restricted(&self, req: &Value) -> Result<Operation> {
        let root = self.root;
        let (inp, tool) = if let Some(n) = req["tool_name"].as_str() {
            (&req["input"], n)
        } else if req["item"]["type"] == "fileChange" {
            let ch = req["item"]["changes"].as_array().ok_or(Error::Denied)?;
            require(ch.len() == 1 && ch[0]["kind"]["type"] == "add")?;
            (&ch[0], "Add")
        } else {
            return Err(Error::Denied);
        };
        let raw = str_any(inp, "file_path path Path FilePath").ok_or(Error::Denied)?;
        require(!raw.starts_with("./"))?;
        if matches!(tool, "Read" | "Grep" | "Glob") {
            validate_read_path(raw, root, false)?;
            return Ok(Operation::Read);
        }
        let path = validate_path(raw, root, false)?.ok_or(Error::Denied)?;
        self.restricted_file(tool, inp, path)
    }
    fn restricted_file(&self, tool: &str, inp: &Value, path: String) -> Result<Operation> {
        let root = self.root;
        let old = match root.text(&path) {
            Ok(s) => Some(s),
            Err(Error::Rpc(ErrorCode::NotFound)) => None,
            Err(e) => return Err(e),
        };
        let text = match tool {
            "Add" if old.is_none() => req_str(inp, "diff")?.to_owned(),
            "Write" => str_any(inp, "content Content").ok_or(Error::Denied)?.into(),
            "Edit" => {
                let cur = old.as_deref().ok_or(Error::Denied)?;
                let (f, t) = (req_str(inp, "old_string")?, req_str(inp, "new_string")?);
                require(!f.is_empty() && cur.matches(f).count() == 1)?;
                cur.replacen(f, t, 1)
            }
            _ => return Err(Error::Denied),
        };
        require(text.len() <= 48 * 1024)?;
        let sha = old.as_deref().map(w3_work::files::sha);
        Ok(Operation::Write(path, text, sha))
    }
}
fn check_cwd_path(c: &str, root: &Root) -> Result<()> {
    let p = validate_path(c, root, true)?.map(|x| root.path().join(x));
    require(p.as_deref().unwrap_or(root.path()).is_dir())
}
fn root_healthy(root: &Root) -> Result<(PathBuf, Shield)> {
    let sh = root.shield()?;
    let c = root.path().canonicalize().map_err(|_| Error::Denied)?;
    require(!matches!(sh.state(), core::HexignoreState::Error { .. }) && c == root.path())?;
    Ok((c, sh))
}
fn check_contained(joined: &Path, canon: &Path, sh: &Shield) -> Result<()> {
    let mut cur = joined;
    while !cur.exists() && cur.symlink_metadata().is_err() {
        cur = cur.parent().ok_or(Error::Denied)?;
    }
    let res = cur.canonicalize().map_err(|_| Error::Denied)?;
    require(res.starts_with(canon))?;
    if res != canon {
        let rel = res.strip_prefix(canon).ok().and_then(Path::to_str);
        let rel = rel.ok_or(Error::Denied)?;
        require(!rel.split('/').any(|s| s.is_empty() || s.starts_with('.')))?;
        tools::check_ancestors_and_file(sh, rel, res.is_dir()).map_err(|_| Error::Denied)?;
    }
    Ok(())
}
fn validate_read_path(raw: &str, root: &Root, dot: bool) -> Result<Option<String>> {
    let rel = Path::new(raw)
        .strip_prefix(root.path())
        .ok()
        .and_then(Path::to_str)
        .unwrap_or(raw);
    if core::privacy_shield::is_safe_workspace_skill_path(rel, false) {
        let (_, shield) = root_healthy(root)?;
        root.read_skill(rel, &shield).map_err(|_| Error::Denied)?;
        return Ok(Some(rel.to_owned()));
    }
    validate_path(raw, root, dot)
}
fn validate_path(raw: &str, root: &Root, dot: bool) -> Result<Option<String>> {
    require(!raw.is_empty() && !raw.chars().any(char::is_control))?;
    let (c, sh) = root_healthy(root)?;
    if matches!(raw, "." | "./") || Path::new(raw) == c {
        require(dot)?;
        return Ok(None);
    }
    let t = dot.then(|| raw.strip_suffix('/')).flatten().unwrap_or(raw);
    let rel = if Path::new(t).is_absolute() {
        let s = Path::new(t).strip_prefix(&c).ok().and_then(Path::to_str);
        s.ok_or(Error::Denied)?
    } else {
        require(!t.starts_with("../"))?;
        t.strip_prefix("./").unwrap_or(t)
    };
    let bad = rel.split('/').any(|s| s.is_empty() || s.starts_with('.'));
    require(!rel.is_empty() && rel.len() <= 240 && !rel.chars().any(char::is_control) && !bad)?;
    let j = c.join(rel);
    check_contained(&j, &c, &sh)?;
    tools::check_ancestors_and_file(&sh, rel, dot && j.is_dir()).map_err(|_| Error::Denied)?;
    Ok(Some(rel.to_owned()))
}

#[cfg(test)]
mod d84_tests {
    use super::*;
    use proptest::{
        prelude::*,
        test_runner::{RngSeed, TestRunner},
    };
    use serde_json::json;

    fn fixture() -> Result<(tempfile::TempDir, Root)> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let dir = tmp.path().canonicalize()?;
        let scope = crate::memory::WorkspaceScope::resolve(Some(&dir))?
            .id()
            .ok_or(Error::Invalid)?;
        let root = Root::from_verified(
            SessionId::new(fresh()),
            scope.into(),
            "gen".into(),
            crate::auth::workspace::fingerprint(&dir)?,
            dir.clone(),
        )?;
        Ok((tmp, root))
    }

    #[test]
    fn inv_df1_02_read_only_skill_paths() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let path = ".hexagon/skills/demo/SKILL.md";
        std::fs::create_dir_all(root.path().join(".hexagon/skills/demo"))?;
        std::fs::write(root.path().join(path), "safe text")?;
        let read = |r: Value| Operation::parse(&r, &root, &Red::new(), true, true);
        assert!(matches!(
            read(json!({"tool_name":"Read","input":{"file_path":path}})),
            Ok(Operation::Read)
        ));
        assert!(matches!(
            read(json!({"toolCall":{"kind":"read","rawInput":{"path":path}}})),
            Ok(Operation::Read)
        ));
        assert!(matches!(
            read(
                json!({"item":{"type":"commandExecution","command":format!("cat {path}"),"commandActions":[{"type":"read","path":path}]}})
            ),
            Ok(Operation::Read)
        ));
        assert!(
            read(json!({"tool_name":"Write","input":{"file_path":path,"content":"bad"}})).is_err()
        );
        assert!(recheck_direct_command(&format!("echo x > {path}"), None, &root).is_err());
        assert!(tools::fs_tools::read_file_at_root(&root, &json!({"rel_path":path}), &[]).is_ok());
        std::fs::hard_link(root.path().join(path), root.path().join("other"))?;
        assert!(validate_read_path(path, &root, false).is_err());
        Ok(())
    }

    #[test]
    fn inv_df1_07_complete_batch_targets() -> Result<()> {
        let (_tmp, root) = fixture()?;
        for count in [2, 8, 12] {
            let paths: Vec<_> = (0..count).map(|i| format!("public/页面{i}.js")).collect();
            let mut changes: Vec<_> = paths
                .iter()
                .map(|p| json!({"path":p,"kind":{"type":"add"}}))
                .collect();
            changes.push(changes[0].clone());
            let req = json!({"item":{"type":"fileChange","changes":changes}});
            let Operation::DirectWrite(actual, sum, _) =
                Operation::parse(&req, &root, &Red::new(), true, true)?
            else {
                return Err(Error::Invalid);
            };
            assert_eq!(actual, paths);
            assert_eq!(
                sum,
                paths[..count.min(8)].join(", ") + if count > 8 { " (+4 more)" } else { "" }
            );
        }
        let long = format_batch_approval_paths(&["文".repeat(80), "字".repeat(80)]);
        assert_eq!(long, format!("{} (+1 more)", "文".repeat(80)));
        Ok(())
    }

    #[test]
    fn r2_writes_require_one_consistent_target_or_two_move_endpoints() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let parse = |call: Value, direct| {
            Operation::parse(&json!({"toolCall":call}), &root, &Red::new(), direct, true)
        };
        for direct in [true, false] {
            let edit = json!({"kind":"edit","rawInput":{"path":"a.txt","Content":"ok"},"locations":[{"path":"a.txt"}]});
            assert!(parse(edit.clone(), direct).is_ok());
            for extra in [
                json!({"locations":[{"path":"a.txt","Path":"../b"}]}),
                json!({"content":[{"type":"diff","path":"b.txt"}]}),
                json!({"rawInput":{"Path":"a.txt","Content":"ok","Edits":[{"to":"../b"}]}}),
                json!({"rawInput":{"Path":"a.txt","Content":"ok","paths":["../b"]}}),
            ] {
                let mut conflict = edit.clone();
                for (key, value) in extra.as_object().ok_or(Error::Invalid)? {
                    conflict[key] = value.clone();
                }
                assert!(parse(conflict, direct).is_err(), "{extra}");
            }
            for bad in ["b.txt", "../out", ".env"] {
                let mut conflict = edit.clone();
                conflict["rawInput"]["FilePath"] = json!(bad);
                assert!(parse(conflict, direct).is_err());
                for locations in [
                    json!([{"path":bad}]),
                    json!([{"path":"a.txt"},{"path":bad}]),
                    json!([{}]),
                ] {
                    let mut extra = edit.clone();
                    extra["locations"] = locations;
                    assert!(parse(extra, direct).is_err());
                }
            }
        }
        let mv = json!({"kind":"move","rawInput":{"source":"a.txt","destination":"b.txt"},"locations":[{"path":"a.txt"},{"path":"b.txt"}]});
        assert!(
            matches!(parse(mv.clone(),true)?,Operation::DirectWrite(paths,summary,false) if paths==["a.txt","b.txt"] && summary=="move a.txt -> b.txt")
        );
        assert!(parse(mv.clone(), false).is_err());
        let mut nested = mv.clone();
        nested["content"] = json!([{"type":"diff","path":"third.txt"}]);
        assert!(parse(nested, true).is_err());
        for loc in [
            json!([{"path":"x.txt"},{"path":"b.txt"}]),
            json!([{"path":"a.txt"},{"path":"x.txt"}]),
            json!([{"path":"a.txt"},{"path":"b.txt"},{"path":"x.txt"}]),
        ] {
            let mut extra = mv.clone();
            extra["locations"] = loc;
            assert!(parse(extra, true).is_err());
        }
        assert!(
            parse(
                json!({"kind":"delete","rawInput":{"path":"a.txt","file_path":"b.txt"}}),
                true
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn r3_acp_target_shape_must_be_exhaustive_before_approval() -> Result<()> {
        let (_tmp, root) = fixture()?;
        for direct in [false, true] {
            let parse = |tc: Value| {
                Operation::parse(&json!({"toolCall":tc}), &root, &Red::new(), direct, true)
            };
            for kind in ["read", "search"] {
                assert!(
                    parse(json!({"kind":kind,"rawInput":null,"locations":[{"path":"ok.txt"}]}))
                        .is_ok()
                );
                for input in [
                    json!({"kind":kind,"rawInput":null,"locations":[{"path":"ok.txt"}],"content":[{"type":"diff","path":"../b"}]}),
                    json!({"kind":kind,"rawInput":{"filePath":"ok.txt","paths":["../b"]}}),
                    json!({"kind":kind,"rawInput":{"filePath":"ok.txt","path":"b.txt"}}),
                    json!({"kind":kind,"rawInput":{"filePath":"ok.txt"},"path":"b.txt"}),
                    json!({"kind":kind,"rawInput":{"filePath":"ok.txt"},"locations":[{"path":"b.txt"}]}),
                ] {
                    assert!(parse(input.clone()).is_err(), "{input} direct={direct}");
                }
            }
            for input in [
                json!({"kind":"execute","rawInput":{"cmd":"pwd","cwd":".","path":"../outside"}}),
                json!({"kind":"execute","rawInput":{"cmd":"pwd","cwd":"."},"content":[{"type":"diff","path":"another"}]}),
                json!({"kind":"execute","rawInput":{"CommandLine":"pwd","Cwd":".","paths":["a"]}}),
            ] {
                assert!(parse(input.clone()).is_err(), "{input} direct={direct}");
            }
        }
        Ok(())
    }

    #[test]
    fn d84_acp_every_path_must_be_authorized() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let dir = root.path();
        std::os::unix::fs::symlink("/private/tmp", dir.join("escape"))?;
        std::fs::write(dir.join(".hexignore"), "private/**\n")?;
        let mut runner = TestRunner::new(ProptestConfig {
            cases: 256,
            rng_seed: RngSeed::Fixed(0x000d_8402),
            failure_persistence: None,
            ..Default::default()
        });
        let inputs = (
            prop::sample::select(vec!["read", "search"]),
            prop::sample::select(vec![
                "filePath",
                "DirectoryPath",
                "SearchPath",
                "SearchDirectory",
                "TargetFile",
                "AbsolutePath",
            ]),
            prop::sample::select(vec!["..", ".git", "private", "escape", "bad\nsegment"]),
            "[a-z]{1,8}",
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
        );
        runner.run(&inputs, |(kind,key,bad,name,direct,alias,in_location)| {
            let prefix = if alias { dir.to_string_lossy().replacen("/private/tmp/", "/tmp/",1) } else { dir.display().to_string() };
            let ok = format!("{prefix}/{name}.rs");
            let denied = format!("{prefix}/{bad}/{name}.rs");
            let mut request = json!({"toolCall":{"kind":kind,"rawInput":{(key):ok},"locations":[{"path":ok}]}});
            let parse = |v:&Value| Operation::parse(v,&root,&Red::new(),direct,false);
            prop_assert!(matches!(parse(&request),Ok(Operation::Read)));
            if in_location {
                request["toolCall"]["locations"] = json!([{"path":ok},{"path":denied}]);
            } else {
                request["toolCall"]["rawInput"][key] = json!(denied);
            }
            prop_assert!(parse(&request).is_err());
            let mut extra=json!({"toolCall":{"kind":kind,"rawInput":{(key):ok}}});
            if in_location {extra["toolCall"]["content"]=json!([{"type":"diff","path":denied}]);}
            else {extra["toolCall"]["rawInput"]["paths"]=json!([denied]);}
            prop_assert!(parse(&extra).is_err());
            let mut write=json!({"toolCall":{"kind":"edit","rawInput":{"Path":"safe.txt","Content":"ok"},"locations":[{"path":"safe.txt"}]}});
            prop_assert!(parse(&write).is_ok());
            if in_location {write["toolCall"]["locations"][0]["path"]=json!(denied);}
            else {write["toolCall"]["rawInput"]["path"]=json!(denied);}
            prop_assert!(parse(&write).is_err());
            Ok(())
        }).map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(())
    }
}
