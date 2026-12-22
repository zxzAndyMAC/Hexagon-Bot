//! Dual-mode operation parser for Codex, Claude, and ACP native approval callbacks (`<= 415L`).
use super::*;
use crate::transport::wire::turns::live::tools::shell_risk;
use hex_core::{PrivacyShield, SecretRedactor, ToolRiskClass as Risk};
use serde_json::Value;
use std::path::PathBuf;
use w3_work::files::Root;

const MAX_PAYLOAD: usize = 512 * 1024;
const MAX_CMD: usize = 4096;
const SENSITIVE: &str = "~/.ssh ~/.hexagon ~/.aws ~/.gnupg $home/.ssh $home/.hexagon \
$home/.aws $home/.gnupg /.ssh /.hexagon /.aws /.gnupg /etc/passwd /etc/shadow";
const SENSITIVE_ENV: &str = "HOME PWD OLDPWD USERPROFILE XDG_CONFIG_HOME XDG_DATA_HOME \
TMPDIR TEMP TMP APPDATA LOCALAPPDATA";

pub(super) enum Operation {
    Read,
    Write(String, String, Option<String>),
    DirectWrite(Vec<String>, String, bool),
    DirectCommand(String, Option<String>, Risk, bool),
}
impl Operation {
    pub(super) fn risk(&self) -> Risk {
        match self {
            Self::Read => Risk::ReadOnlyProbe,
            Self::Write(_, _, Some(_)) | Self::DirectWrite(_, _, true) => Risk::DestructiveMutation,
            Self::Write(..) | Self::DirectWrite(..) => Risk::WorkspaceWrite,
            Self::DirectCommand(_, _, r, _) => *r,
        }
    }
    pub(super) fn is_push_or_hook(&self) -> bool {
        matches!(self, Self::DirectCommand(_, _, _, true))
    }
    pub(super) fn parse(
        req: &Value,
        root: &Root,
        red: &SecretRedactor,
        direct: bool,
        shell: bool,
    ) -> Result<Self> {
        if !direct {
            return parse_restricted(req, root);
        }
        let ctx = ParseCtx { root, red, shell };
        if let Some(n) = req["tool_name"].as_str() {
            ctx.parse_tool(n, &req["input"])
        } else if let Some(k) = req["item"]["type"].as_str() {
            ctx.parse_codex(k, &req["item"], &req["request"]["params"])
        } else if let Some(k) = req["toolCall"]["kind"].as_str() {
            ctx.parse_tool(k, &req["toolCall"]["rawInput"])
        } else {
            Err(Error::Denied)
        }
    }
}
pub(super) fn recheck_direct_paths(paths: &[String], root: &Root) -> Result<()> {
    paths
        .iter()
        .try_for_each(|p| validate_path(p, root, false).map(|_| ()))
}
pub(super) fn recheck_direct_command(cmd: &str, cwd: Option<&str>, root: &Root) -> Result<()> {
    cwd.map_or(Ok(()), |c| check_cwd_path(c, root))?;
    let inner = shell_risk::unwrap_single_login_shell(cmd.trim());
    let (canon, shield) = root_healthy(root)?;
    let low = inner.to_ascii_lowercase();
    require(!SENSITIVE.split(' ').any(|p| low.contains(p)) && !has_sensitive_env(inner))?;
    let check_cand = |cand: &str, pos: bool| -> Result<()> {
        require(!cand.contains("..") && !cand.starts_with('~'))?;
        if cand.starts_with('/') {
            let sys = cand == "/dev/null"
                || (pos && (cand.starts_with("/bin/") || cand.starts_with("/usr/bin/")));
            if !sys {
                validate_path(cand, root, true)?;
            }
            return Ok(());
        }
        let clean = cand.strip_prefix("./").unwrap_or(cand);
        let clean = clean.trim_end_matches('/');
        if cand.starts_with('-') || matches!(cand, "." | "./") || clean.is_empty() {
            return Ok(());
        }
        require(!clean.split('/').any(core::is_builtin_high_risk_segment))?;
        if !clean.contains(':') && !clean.chars().any(char::is_whitespace) {
            tools::check_ancestors_and_file(&shield, clean, false).map_err(|_| Error::Denied)?;
            let j = canon.join(clean);
            if j.exists() || j.symlink_metadata().is_ok() {
                check_contained(&j, &canon, &shield)?;
            }
        }
        Ok(())
    };
    for (is_cmd, tok) in shell_risk::command_tokens(inner) {
        let norm = unescape_tok(&tok);
        let mut cands: Vec<(bool, &str)> = vec![(is_cmd, norm.as_str())];
        if let Some((_, rhs)) = norm.split_once('=').filter(|(_, r)| !r.is_empty()) {
            cands.push((false, rhs));
        }
        if norm.starts_with('-') && !norm.starts_with("--") && norm.len() > 2 {
            let tail = &norm[2..];
            cands.push((false, tail));
            if let Some(idx) = tail.find(['/', '.']) {
                cands.push((false, &tail[idx..]));
            }
        }
        for (pos, cand) in cands {
            check_cand(cand, pos)?;
            if let Some((_, rhs)) = cand.split_once(':').filter(|(_, r)| !r.is_empty()) {
                check_cand(rhs, false)?;
            }
        }
    }
    Ok(())
}
fn req_str<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().ok_or(Error::Denied)
}
fn str_any<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| v[k].as_str())
}
struct ParseCtx<'a> {
    root: &'a Root,
    red: &'a SecretRedactor,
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
    fn write_path(&self, raw: Option<&str>) -> Result<String> {
        let rel =
            validate_path(raw.ok_or(Error::Denied)?, self.root, false)?.ok_or(Error::Denied)?;
        self.red.inspect(&rel).map_err(|_| Error::Denied)?;
        Ok(rel)
    }
    fn parse_tool(&self, name: &str, inp: &Value) -> Result<Operation> {
        let pk = ["file_path", "path", "file"];
        match name {
            "Read" | "Grep" | "Glob" | "read" | "search" => {
                let dot = name != "Read";
                match str_any(inp, &["file_path", "path", "file", "directory"]) {
                    Some(p) => validate_path(p, self.root, dot).map(|_| Operation::Read),
                    None if dot => root_healthy(self.root).map(|_| Operation::Read),
                    None => Err(Error::Denied),
                }
            }
            "Write" | "Edit" | "edit" | "delete" => {
                let rel = self.write_path(str_any(inp, &pk))?;
                let mut tot = 0;
                match name {
                    "Write" => self.body(&mut tot, req_str(inp, "content")?)?,
                    "Edit" => {
                        let old = req_str(inp, "old_string")?;
                        require(!old.is_empty())?;
                        self.body(&mut tot, old)?;
                        self.body(&mut tot, req_str(inp, "new_string")?)?;
                    }
                    "edit" => ["content", "new_string", "old_string", "diff"]
                        .into_iter()
                        .filter_map(|k| inp[k].as_str())
                        .try_for_each(|s| self.body(&mut tot, s))?,
                    _ => {}
                }
                let sum = format!("{name} {rel}");
                Ok(Operation::DirectWrite(vec![rel], sum, name == "delete"))
            }
            "move" => {
                let s = self.write_path(str_any(
                    inp,
                    &["path", "file_path", "file", "source", "from"],
                ))?;
                let d = self.write_path(str_any(inp, &["destination", "new_path", "to"]))?;
                Ok(Operation::DirectWrite(
                    vec![s.clone(), d.clone()],
                    format!("move {s} -> {d}"),
                    false,
                ))
            }
            "Bash" | "execute" => {
                let cmd = str_any(inp, &["command", "cmd"]).ok_or(Error::Denied)?;
                self.parse_cmd(cmd, inp["cwd"].as_str())
            }
            _ => Err(Error::Denied),
        }
    }
    fn parse_codex(&self, kind: &str, item: &Value, p: &Value) -> Result<Operation> {
        if kind == "commandExecution" {
            for c in [p["cwd"].as_str(), item["cwd"].as_str()]
                .into_iter()
                .flatten()
            {
                check_cwd_path(c, self.root)?;
            }
            let pc = p["command"].as_str().filter(|s| !s.is_empty());
            let ic = item["command"].as_str().filter(|s| !s.is_empty());
            require(!(p["approvalId"].is_null() && pc.is_some() && ic.is_some() && pc != ic))?;
            let cmd = pc.or(ic).ok_or(Error::Denied)?;
            let cwd = p["cwd"].as_str().or_else(|| item["cwd"].as_str());
            return if self.codex_ro(cmd, pc, ic, p, item) {
                Ok(Operation::Read)
            } else {
                self.parse_cmd(cmd, cwd)
            };
        }
        require(kind == "fileChange")?;
        let chs = item["changes"].as_array().ok_or(Error::Denied)?;
        require(!chs.is_empty() && chs.len() <= 64)?;
        let (mut paths, mut tot, mut del) = (Vec::new(), 0, false);
        for ch in chs {
            paths.push(self.write_path(ch["path"].as_str())?);
            match req_str(&ch["kind"], "type")? {
                "add" => {}
                "delete" => del = true,
                "update" if ch["kind"]["move_path"].is_null() => {}
                "update" => paths.push(self.write_path(ch["kind"]["move_path"].as_str())?),
                _ => return Err(Error::Denied),
            }
            if !ch["diff"].is_null() {
                self.body(&mut tot, req_str(ch, "diff")?)?;
            }
        }
        let n = paths.len() - 1;
        let sum = if n == 0 {
            paths[0].clone()
        } else {
            format!("{} (+{n} more)", paths[0])
        };
        Ok(Operation::DirectWrite(paths, sum, del))
    }
    fn codex_ro(&self, c: &str, pc: Option<&str>, ic: Option<&str>, p: &Value, i: &Value) -> bool {
        let ok_hdr = p["grantRoot"].is_null()
            && p["additionalPermissions"].is_null()
            && p["networkApprovalContext"].is_null()
            && c.len() <= MAX_CMD
            && !c.contains('\0')
            && self.red.inspect_workspace_source(c).is_ok();
        let (pa, ia) = (&p["commandActions"], &i["commandActions"]);
        let sub = !p["approvalId"].is_null() && p["approvalId"].as_str() != Some("");
        if !ok_hdr
            || (sub && pa.is_null() && pc.is_some() && pc != ic)
            || !(pa.is_null() || pa.is_array())
            || !(ia.is_null() || ia.is_array())
            || pa.as_array().is_some_and(Vec::is_empty)
        {
            return false;
        }
        let mut cnt = 0usize;
        let act_ok = |a: &Value| {
            let p_ok = a["path"].is_null()
                || a["path"]
                    .as_str()
                    .is_some_and(|s| s.is_empty() || validate_path(s, self.root, true).is_ok());
            p_ok && matches!(a["type"].as_str(), Some("read" | "listFiles" | "search"))
        };
        let lists_ok = [pa, ia]
            .into_iter()
            .filter_map(|v| v.as_array().filter(|a| !a.is_empty()))
            .all(|l| {
                cnt += 1;
                l.iter().all(act_ok)
            });
        let inner = shell_risk::unwrap_single_login_shell(c);
        let ok = |ps: Vec<String>| {
            ps.iter()
                .all(|x| validate_path(x, self.root, true).is_ok() && self.red.inspect(x).is_ok())
        };
        lists_ok && cnt > 0 && shell_risk::extract_readonly_inspection_paths(inner).is_some_and(ok)
    }
    fn parse_cmd(&self, cmd: &str, cwd: Option<&str>) -> Result<Operation> {
        let ok = self.shell && !cmd.trim().is_empty() && cmd.len() <= MAX_CMD;
        require(ok && !cmd.contains('\0'))?;
        self.red
            .inspect_workspace_source(cmd)
            .map_err(|_| Error::Denied)?;
        recheck_direct_command(cmd, cwd, self.root)?;
        let inner = shell_risk::unwrap_single_login_shell(cmd.trim());
        let r = shell_risk::classify_shell_risk(inner).max(Risk::CommandExec);
        let h = shell_risk::is_push_or_setup_hook(inner);
        let c = cwd.map(str::to_owned);
        Ok(Operation::DirectCommand(inner.to_owned(), c, r, h))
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
    let raw = str_any(inp, &["file_path", "path"]).ok_or(Error::Denied)?;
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
        "Write" => req_str(inp, "content")?.to_owned(),
        "Edit" => {
            let cur = old.as_deref().ok_or(Error::Denied)?;
            let from = req_str(inp, "old_string")?;
            let to = req_str(inp, "new_string")?;
            require(!from.is_empty() && cur.matches(from).count() == 1)?;
            cur.replacen(from, to, 1)
        }
        _ => return Err(Error::Denied),
    };
    require(text.len() <= 48 * 1024)?;
    let sha = old.as_deref().map(w3_work::files::sha);
    Ok(Operation::Write(path, text, sha))
}
fn check_cwd_path(c: &str, root: &Root) -> Result<()> {
    let r = validate_path(c, root, true)?;
    require(
        r.map_or(root.path().to_path_buf(), |x| root.path().join(x))
            .is_dir(),
    )
}
fn unescape_tok(s: &str) -> String {
    let (mut out, mut it) = (String::with_capacity(s.len()), s.chars());
    while let Some(c) = it.next() {
        if let Some(ch) = if c == '\\' { it.next() } else { Some(c) } {
            out.push(ch);
        }
    }
    out
}
fn has_sensitive_env(s: &str) -> bool {
    let ok = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
    s.split('$').skip(1).any(|part| {
        let r = part.strip_prefix('{').unwrap_or(part);
        let n = r.bytes().take_while(ok).count();
        n > 0
            && SENSITIVE_ENV
                .split(' ')
                .any(|v| v.eq_ignore_ascii_case(&r[..n]))
    })
}
fn root_healthy(root: &Root) -> Result<(PathBuf, PrivacyShield)> {
    let shield = root.shield()?;
    let canon = root.path().canonicalize().map_err(|_| Error::Denied)?;
    require(!matches!(shield.state(), core::HexignoreState::Error { .. }) && canon == root.path())?;
    Ok((canon, shield))
}
fn check_contained(joined: &Path, canon: &Path, shield: &PrivacyShield) -> Result<()> {
    let mut cur = joined;
    while !cur.exists() && cur.symlink_metadata().is_err() {
        cur = cur.parent().ok_or(Error::Denied)?;
    }
    let res = cur.canonicalize().map_err(|_| Error::Denied)?;
    require(res.starts_with(canon))?;
    if res != canon {
        let rel = res
            .strip_prefix(canon)
            .map_err(|_| Error::Denied)?
            .to_str()
            .ok_or(Error::Denied)?;
        require(!rel.split('/').any(|s| s.is_empty() || s.starts_with('.')))?;
        tools::check_ancestors_and_file(shield, rel, res.is_dir()).map_err(|_| Error::Denied)?;
    }
    Ok(())
}
fn validate_path(raw: &str, root: &Root, allow_dot: bool) -> Result<Option<String>> {
    require(!raw.is_empty() && !raw.chars().any(char::is_control))?;
    let (canon, shield) = root_healthy(root)?;
    if matches!(raw, "." | "./") || Path::new(raw) == canon {
        require(allow_dot)?;
        return Ok(None);
    }
    let t = if allow_dot {
        raw.strip_suffix('/').unwrap_or(raw)
    } else {
        raw
    };
    let rel = if Path::new(t).is_absolute() {
        Path::new(t)
            .strip_prefix(&canon)
            .map_err(|_| Error::Denied)?
            .to_str()
            .ok_or(Error::Denied)?
    } else {
        require(!t.starts_with("../"))?;
        t.strip_prefix("./").unwrap_or(t)
    };
    let bad = rel.split('/').any(|s| s.is_empty() || s.starts_with('.'));
    require(!rel.is_empty() && rel.len() <= 240 && !rel.chars().any(char::is_control) && !bad)?;
    let joined = canon.join(rel);
    check_contained(&joined, &canon, &shield)?;
    let is_dir = allow_dot && joined.is_dir();
    tools::check_ancestors_and_file(&shield, rel, is_dir).map_err(|_| Error::Denied)?;
    Ok(Some(rel.to_owned()))
}
