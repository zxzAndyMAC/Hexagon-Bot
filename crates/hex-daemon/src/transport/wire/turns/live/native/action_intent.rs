//! Extract authority-bearing signals. Presentation data never grants access.
use super::{
    approval::*,
    approval_parse::{MAX_PAYLOAD, format_batch_approval_paths, parse_unbound_session_control_mcp},
    *,
};
use hex_core::{SecretRedactor as Red, ToolRiskClass as Risk};
use serde_json::Value;
use w3_work::files::Root;

const COMMAND: &str = NativeBinding::COMMAND_KEYS;
const TO: &str = "to To destination Destination new_path NewPath movePath move_path";
const FROM: &str = "source Source from From";
const PATHS: &str = NativeBinding::PATH_KEYS;

pub(super) enum Operation {
    Read(Vec<String>),
    DirectWrite(Vec<String>, String, bool),
    DirectCommand(String, String, Option<String>, Risk, bool),
    UnknownMutating(Vec<String>, String, Option<String>, Option<String>),
}

fn fields<'a>(v: &'a Value, keys: &'a str) -> impl Iterator<Item = &'a Value> + Clone {
    keys.split_ascii_whitespace().filter_map(move |k| v.get(k))
}

fn one<'a>(v: &'a Value, keys: &'static str) -> Result<Option<&'a str>> {
    let mut result = None;
    for val in fields(v, keys).filter(|v| !v.is_null()) {
        let s = val.as_str().ok_or(Error::Invalid)?;
        require(result.is_none_or(|prev| prev == s))?;
        result = Some(s);
    }
    Ok(result)
}

pub(super) fn array(v: &Value) -> Result<&[Value]> {
    if v.is_null() {
        return Ok(&[]);
    }
    v.as_array()
        .filter(|a| a.len() <= 64)
        .map(Vec::as_slice)
        .ok_or(Error::Invalid)
}

pub(super) struct ParseCtx<'a> {
    pub(super) root: &'a Root,
    pub(super) linked_roots: &'a [agent::live::LinkedNativeRoot],
    pub(super) skill: bool,
    pub(super) red: &'a Red,
    pub(super) shell: bool,
}

pub(super) fn inspect(v: &Value, red: &Red, ctx: Option<&ParseCtx<'_>>) -> Result<()> {
    let serialized = v.to_string();
    require(serialized.len() <= MAX_PAYLOAD && red.inspect_workspace_source(&serialized).is_ok())?;
    fn visit(
        v: &Value,
        frame: &Value,
        red: &Red,
        ctx: Option<&ParseCtx<'_>>,
        parent: &str,
    ) -> Result<()> {
        let check = |s: &str| require(red.inspect_workspace_source(s).is_ok());
        let obj = match v {
            Value::String(s) => return check(s),
            Value::Array(a) => return a.iter().try_for_each(|x| visit(x, frame, red, ctx, parent)),
            Value::Object(o) => o,
            _ => return Ok(()),
        };
        for (key, x) in obj {
            check(key)?;
            if frame["item"].is_object() && has(FROM, key) {
                require(key == "source" && NativeBinding::command_source(frame, v))?;
                continue;
            }
            let signals = [PATHS, FROM, TO, COMMAND, "cwd Cwd"];
            if signals.iter().any(|list| has(list, key)) {
                require(match parent {
                    "input" | "rawInput" | "args" => true,
                    "item" | "params" => has(COMMAND, key) || key == "cwd",
                    "changes" => has(TO, key) || has(PATHS, key),
                    "kind" => has(TO, key),
                    "commandActions" => matches!(key.as_str(), "path" | "command"),
                    "content" | "locations" | "ArtifactMetadata" => has(PATHS, key),
                    _ => false,
                })?;
            }
            if x.is_null() {
                continue;
            }
            match key.as_str() {
                "BypassSandbox" | "RunPersistent" | "IsDaemon" => require(x == false)?,
                "SandboxAllocationID" | "grantRoot" => require(x == "")?,
                "env" | "Env" | "networkApprovalContext" | "paths" => return Err(Error::Denied),
                "network" => {
                    require(x.is_object() && (x["enabled"].is_null() || x["enabled"] == false))?
                }
                "additionalPermissions" if std::ptr::eq(v, &frame["request"]["params"]) => {
                    ctx.ok_or(Error::Denied)?.permission_paths(x)?;
                    continue;
                }
                "permissions"
                    if frame["method"] == "item/permissions/requestApproval"
                        && std::ptr::eq(v, &frame["params"]) =>
                {
                    continue;
                }
                "additionalPermissions" | "fileSystem" => return Err(Error::Denied),
                "ArtifactMetadata" => {
                    require(parent == "rawInput" || parent == "input" || parent == "args")?
                }
                "Includes" | "Excludes" | "Extensions" => {
                    for p in array(x)? {
                        let path = p.as_str().ok_or(Error::Invalid)?;
                        require(
                            !path.starts_with('/')
                                && !path.contains("..")
                                && !path.contains('\\')
                                && !tools::is_protected_workspace_metadata_path(path),
                        )?;
                    }
                }
                _ => {}
            }
            visit(x, frame, red, ctx, key)?;
        }
        Ok(())
    }
    visit(v, v, red, ctx, "")
}

fn has(list: &str, name: &str) -> bool {
    list.split_ascii_whitespace().any(|s| s == name)
}

impl ParseCtx<'_> {
    pub(super) fn path(&self, value: &Value, write: bool) -> Result<String> {
        let raw = value.as_str().ok_or(Error::Invalid)?;
        require(!raw.split('/').any(|s| s == ".."))?;
        let path = bound_path(raw, self.root, self.linked_roots, write, !write, self.skill)?;
        Ok(path.unwrap_or_else(|| ".".into()))
    }

    fn target(&self, v: &Value, write: bool) -> Result<String> {
        self.aliases(fields(v, PATHS), write)?.ok_or(Error::Invalid)
    }
    fn aliases<'a>(
        &self,
        values: impl Iterator<Item = &'a Value>,
        write: bool,
    ) -> Result<Option<String>> {
        let mut target = None;
        for value in values {
            let path = self.path(value, write)?;
            valid(target.as_ref().is_none_or(|p| p == &path))?;
            target = Some(path);
        }
        Ok(target)
    }

    pub(super) fn parse(&self, r: &Value, direct: bool) -> Result<Operation> {
        if let Some(op) = parse_unbound_session_control_mcp(r, self.red)? {
            return Ok(op);
        }
        inspect(r, self.red, Some(self))?;
        if r["method"] == "item/permissions/requestApproval" {
            require(
                direct
                    && ["item", "toolCall", "tool_name"]
                        .iter()
                        .all(|k| r.get(*k).is_none()),
            )?;
            let paths = self.permission_paths(&r["params"]["permissions"])?;
            require(!paths.is_empty())?;
            return Ok(Operation::Read(paths));
        }
        if let Some(item) = r.get("item") {
            require(direct && r.get("toolCall").is_none() && r.get("tool_name").is_none())?;
            let kind = item["type"].as_str().ok_or(Error::Invalid)?;
            return self.parse_codex(kind, item, &r["request"]["params"]);
        }
        let tc = &r["toolCall"];
        let acp = tc.is_object();
        valid(acp != r.get("tool_name").is_some())?;
        let (name, input, kind) = if acp {
            let inp = &tc["rawInput"];
            require(r.get("tool_name").is_none() && (tc["args"].is_null() || tc["args"] == *inp))?;
            require(fields(tc, PATHS).next().is_none())?;
            let k = tc["kind"].as_str().ok_or(Error::Invalid)?;
            (tc["name"].as_str().unwrap_or(k), inp, k)
        } else {
            let name = r["tool_name"].as_str().ok_or(Error::Invalid)?;
            (name, &r["input"], name)
        };
        require(!name.is_empty() && name.len() <= 128 && !name.chars().any(char::is_control))?;
        if name.starts_with("mcp__") {
            let tool = name.strip_prefix("mcp__ade__").ok_or(Error::Denied)?;
            require(
                !acp && direct
                    && crate::mcp::exposure::lazy_meta_tools().iter().any(|t| {
                        tool == t.name && agent::live::mcp_http::valid_arguments(&t.schema, input)
                    }),
            )?;
        }
        let loc = array(&tc["locations"])?;
        require(input.is_object() || acp && input.is_null() && !loc.is_empty())?;
        let read = matches!(
            (acp, kind),
            (false, "Read" | "Grep" | "Glob") | (true, "read" | "search")
        );
        let execute = matches!((acp, kind), (false, "Bash") | (true, "execute"));
        let moving = acp && kind == "move";
        let known = matches!(
            (acp, kind),
            (false, "Write" | "Edit") | (true, "edit" | "delete" | "move")
        );
        let cmd = one(input, COMMAND)?;
        let cwd = one(input, "cwd Cwd")?;
        if let Some(dir) = cwd {
            check_cwd_path(dir, self.root, self.linked_roots, !read && !execute)?;
        }
        if let Some(meta) = input.get("ArtifactMetadata") {
            let path = self.aliases(fields(meta, PATHS), true)?;
            valid(known && path.is_some() && path == self.aliases(fields(input, PATHS), true)?)?;
        }
        let mut paths = Vec::new();
        let mut diffs = Vec::new();
        for part in array(&tc["content"])? {
            if part["type"] == "diff" {
                require(!read && !execute && part["newText"].is_string())?;
                if let Some(path) = self.aliases(fields(part, PATHS), true)? {
                    diffs.push(path);
                } else {
                    require(loc.len() == 1 && fields(input, PATHS).next().is_some())?;
                }
            } else {
                valid(fields(part, PATHS).next().is_none())?;
            }
        }
        if execute {
            require(direct && loc.is_empty() && fields(input, PATHS).next().is_none())?;
            return self.command(cmd.ok_or(Error::Invalid)?, cwd, None);
        }
        if let Some(command) = cmd {
            require(!known && !read && self.shell)?;
            recheck_direct_command_inner(command, cwd, self.root, self.linked_roots)?;
        }
        let from = fields(input, FROM);
        let to = fields(input, TO);
        require(moving || from.clone().chain(to.clone()).next().is_none())?;
        let raw = fields(input, PATHS).chain(from);
        if !acp && direct && read {
            paths = raw.map(|v| self.path(v, false)).collect::<Result<_>>()?;
            paths.sort_unstable();
            paths.dedup();
        } else {
            paths.extend(self.aliases(raw, !read)?);
        }
        if moving {
            require(direct && paths.len() == 1)?;
            paths.push(self.aliases(to, true)?.ok_or(Error::Invalid)?);
            require(paths[0] != paths[1])?;
        }
        for (idx, l) in loc.iter().enumerate() {
            valid(l["path"].is_string())?;
            let path = self.target(l, !read)?;
            if moving {
                require(paths.get(idx) == Some(&path))?;
            } else if loc.len() == 1 || !read && diffs.is_empty() {
                require(paths.is_empty() || paths.contains(&path))?;
            }
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        for path in &diffs {
            if !paths.contains(path) {
                require(loc.is_empty() && fields(input, PATHS).next().is_none())?;
                paths.push(path.clone());
            }
        }
        if !read && !moving && loc.len() > 1 {
            require(paths.iter().all(|p| diffs.contains(p)))?;
        }
        require(paths.len() <= 64)?;
        if read {
            require(!paths.is_empty() || matches!(kind, "Grep" | "Glob" | "search"))?;
            let skill = |p: &String| tools::skill_operand(p);
            require(paths.len() == 1 || !paths.iter().any(skill))?;
            paths.retain(|p| p != ".");
            return Ok(Operation::Read(paths));
        }
        let edit_tools = "write_to_file write_file edit_file replace_file_content multi_replace_file_content Write Edit edit";
        let unknown_edit = acp && kind == "edit" && !has(edit_tools, name);
        if acp && kind == "other" && paths.is_empty() {
            valid(tc["name"].is_string() || input != &serde_json::json!({}))?;
        }
        if !known || unknown_edit {
            require(direct && self.shell)?;
            for p in &paths {
                require(!tools::is_protected_workspace_metadata_path(p))?;
            }
            let preview = format!("{name} {input} {}", paths.join(", "));
            let preview = preview[..preview.floor_char_boundary(512.min(preview.len()))].to_owned();
            return Ok(Operation::UnknownMutating(
                paths,
                preview,
                cmd.map(str::to_owned),
                cwd.map(str::to_owned),
            ));
        }
        valid(!paths.is_empty())?;
        match kind {
            "Write" => require(input["content"].is_string())?,
            "Edit" => require(
                input["old_string"].as_str().is_some_and(|s| !s.is_empty())
                    && input["new_string"].is_string(),
            )?,
            "delete" => require(direct)?,
            _ => {}
        }
        let summary = if moving {
            format!("move {} -> {}", paths[0], paths[1])
        } else {
            format_batch_approval_paths(&paths)
        };
        Ok(Operation::DirectWrite(paths, summary, kind == "delete"))
    }

    pub(super) fn parse_codex(&self, kind: &str, item: &Value, p: &Value) -> Result<Operation> {
        if kind == "commandExecution" {
            let cwd = one(p, "cwd")?.or(one(item, "cwd")?);
            let base = |d| check_cwd_path(d, self.root, self.linked_roots, false).map(|v| v.0);
            if let (Some(a), Some(b)) = (cwd, item["cwd"].as_str())
                && a != b
            {
                require(base(a)? == base(b)?)?;
            }
            let cmd = one(p, COMMAND)?
                .or(one(item, COMMAND)?)
                .ok_or(Error::Invalid)?;
            if let Some(original) = item["command"].as_str().filter(|s| *s != cmd) {
                require(p["approvalId"].as_str().is_some_and(|s| !s.is_empty()))?;
                recheck_direct_command_inner(original, cwd, self.root, self.linked_roots)?;
            }
            return self.command(cmd, cwd, Some((item, p)));
        }
        valid(kind == "fileChange")?;
        valid(
            [item, p]
                .iter()
                .all(|v| fields(v, COMMAND).next().is_none()),
        )?;
        valid(p["changes"].is_null() || p["changes"] == item["changes"])?;
        let mut paths = Vec::new();
        let mut delete = false;
        for change in array(&item["changes"])? {
            let kind = &change["kind"];
            let src = self.target(change, true)?;
            let moves = fields(change, TO).chain(fields(kind, TO));
            let dest = self.aliases(moves.filter(|v| !v.is_null()), true)?;
            match kind["type"].as_str() {
                Some("add") if dest.is_none() => {}
                Some("update") => {}
                Some("delete") if dest.is_none() => delete = true,
                _ => return Err(Error::Invalid),
            }
            for path in [Some(src), dest].into_iter().flatten() {
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
        }
        require(!paths.is_empty() && paths.len() <= 64)?;
        let summary = format_batch_approval_paths(&paths);
        Ok(Operation::DirectWrite(paths, summary, delete))
    }
}
