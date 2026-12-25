//! Dual-mode operation parser for Codex, Claude, and ACP native approval callbacks (`<= 450L`).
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
        if !dir {
            return parse_restricted(r, root);
        }
        let ctx = ParseCtx { root, red, shell };
        if let Some(n) = r["tool_name"].as_str() {
            ctx.parse_tool(n, &r["input"])
        } else if let Some(k) = r["item"]["type"].as_str() {
            ctx.parse_codex(k, &r["item"], &r["request"]["params"])
        } else if r["toolCall"]["kind"].is_string() {
            ctx.parse_acp(&r["toolCall"])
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
                    Some(p) => validate_path(p, self.root, dot).map(|_| Operation::Read),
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
    fn parse_acp(&self, tc: &Value) -> Result<Operation> {
        const P: &str = "file_path path file Path FilePath directory Directory";
        const B: &str = "content Content new_string old_string diff Target Replacement";
        const E: &str = "Target Replacement old_string new_string";
        const S: &str = "path file_path file source from Path FilePath Source From";
        const D: &str = "destination new_path to Destination NewPath To";
        let (kind, inp) = (tc["kind"].as_str().ok_or(Error::Denied)?, &tc["rawInput"]);
        let loc = |i: usize| tc["locations"].as_array()?.get(i)?["path"].as_str();
        let path = |k, i| str_any(inp, k).or_else(|| loc(i));
        match kind {
            "read" | "search" => match path(P, 0) {
                Some(p) => validate_path(p, self.root, true).map(|_| Operation::Read),
                None => root_healthy(self.root).map(|_| Operation::Read),
            },
            "edit" | "delete" => {
                let (rel, mut tot) = (self.wpath(path(P, 0))?, 0);
                self.scan_keys(&mut tot, inp, B)?;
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
            "move" => {
                let (s, d) = (self.wpath(path(S, 0))?, self.wpath(path(D, 1))?);
                let sum = format!("move {s} -> {d}");
                Ok(Operation::DirectWrite(vec![s, d], sum, false))
            }
            "execute" => {
                let cmd = str_any(inp, "command cmd CommandLine").ok_or(Error::Denied)?;
                self.parse_cmd(cmd, str_any(inp, "cwd Cwd"))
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
        let sum = match paths.len() {
            1 => paths[0].clone(),
            n => format!("{} (+{} more)", paths[0], n - 1),
        };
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
                    || p.is_some_and(|s| s.is_empty() || validate_path(s, self.root, true).is_ok());
                p_ok && matches!(a["type"].as_str(), Some("read" | "listFiles" | "search"))
            });
        }
        let u = shell_lex::unwrap_single_login_shell(c);
        let ok = |ps: Vec<String>| {
            ps.iter()
                .all(|x| validate_path(x, self.root, true).is_ok() && self.red.inspect(x).is_ok())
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
fn parse_restricted(req: &Value, root: &Root) -> Result<Operation> {
    let (inp, tool) = if let Some(n) = req["tool_name"].as_str() {
        (&req["input"], n)
    } else if req["item"]["type"] == "fileChange" {
        let ch = req["item"]["changes"].as_array().ok_or(Error::Denied)?;
        require(ch.len() == 1 && ch[0]["kind"]["type"] == "add")?;
        (&ch[0], "Add")
    } else {
        let t = match req["toolCall"]["kind"].as_str() {
            Some("edit") => "Write",
            Some("read" | "search") => "Read",
            _ => return Err(Error::Denied),
        };
        (&req["toolCall"]["rawInput"], t)
    };
    let raw = str_any(inp, "file_path path Path FilePath").ok_or(Error::Denied)?;
    require(!raw.starts_with("./"))?;
    let path = validate_path(raw, root, false)?.ok_or(Error::Denied)?;
    if matches!(tool, "Read" | "Grep" | "Glob") {
        return Ok(Operation::Read);
    }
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
