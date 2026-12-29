//! Dual-mode operation parser for Codex, Claude, and ACP native approval callbacks.
use super::*;
use hex_core::{PrivacyShield as Shield, SecretRedactor as Red, ToolRiskClass as Risk};
use serde_json::Value;
use std::path::PathBuf;
use tools::{shell_lex, shell_risk};
use w3_work::files::Root;

const MAX_PAYLOAD: usize = 512 * 1024;
const MAX_CMD: usize = 4096;
const ACP_PATHS: &str = "file_path path file Path FilePath filePath directory Directory TargetFile AbsolutePath targetFile target_file absolutePath absolute_path";
const ACP_WRITE_TEXT: &str = "content Content new_string old_string diff Target Replacement CodeContent TargetContent ReplacementContent Instruction Description target replacement codeContent code_content targetContent target_content replacementContent replacement_content instruction description";
const ACP_READ_KEYS: &str = "DirectoryPath SearchPath SearchDirectory";

pub(super) fn is_exact_session_control_mcp_tool(name: &str) -> bool {
    name.strip_prefix("mcp__ade__")
        .is_some_and(crate::mcp::ade_server::GroupCoordBinding::is_group_tool)
        || matches!(
            name,
            "mcp__ade__hex_session_rotate"
                | "mcp__ade__hex_session_policy_set"
                | "mcp__ade__ask_question"
        )
}

/// Fail-closed parser for the exact pure-BYOS `SessionControlOnly` MCP tools when
/// `work_root` is `None`. Verifies exact full tool name (no prefix wildcards), zero privilege
/// expansion (`additionalPermissions`, `networkApprovalContext`, `grantRoot`), and redaction.
pub(super) fn parse_unbound_session_control_mcp(r: &Value, red: &Red) -> Result<Option<Operation>> {
    if let Some(tc) = r.get("toolCall") {
        let Some(name) = tc["name"].as_str().filter(|n| n.starts_with("mcp__")) else {
            return Ok(None);
        };
        require(
            matches!(tc["kind"].as_str(), Some("other" | "mcp"))
                && obj_all(r, |k, v| {
                    matches!(k, "sessionId" | "options" | "toolCall")
                        || k == "_meta" && acp_meta(v, red)
                }),
        )?;
        let args = &tc["rawInput"];
        require(obj_all(tc, |k, v| match k {
            "kind" | "name" | "toolCallId" => v.is_string(),
            "title" | "status" => v.is_string() || v.is_null(),
            "sessionUpdate" => v == "tool_call",
            "args" => v.is_null() || v == args,
            "locations" | "content" => v.is_null() || v.as_array().is_some_and(Vec::is_empty),
            "rawOutput" => v.is_null(),
            "rawInput" => v.is_object(),
            "_meta" => acp_meta(v, red),
            _ => false,
        }))?;
        for m in [&tc["_meta"], &r["_meta"]] {
            require(
                ["tool_name", "toolName"]
                    .iter()
                    .all(|k| m.get(k).is_none_or(|v| v == name)),
            )?;
        }
        let raw = tc.to_string();
        require(raw.len() <= MAX_PAYLOAD && red.inspect_workspace_source(&raw).is_ok())?;
        validate_control(name, args, red)?;
        return Ok(Some(Operation::Read(vec![])));
    }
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
    if name == "mcp__ade__ask_question" {
        require(tools::schema::valid_question(&r["input"]))?;
    } else {
        validate_control(name, &r["input"], red)?;
    }
    let raw = serde_json::to_string(&r["input"]).map_err(|_| Error::Denied)?;
    require(raw.len() <= MAX_PAYLOAD)?;
    red.inspect_workspace_source(&raw)
        .map_err(|_| Error::Denied)?;
    Ok(Some(Operation::Read(vec![])))
}

pub(super) fn inspect_fields(value: &Value, red: &Red) -> Result<()> {
    match value {
        Value::String(s) => red
            .inspect_workspace_source(s)
            .map_err(|_| Error::Denied)
            .map(drop),
        Value::Object(m) => m.values().try_for_each(|v| inspect_fields(v, red)),
        Value::Array(a) => a.iter().try_for_each(|v| inspect_fields(v, red)),
        _ => Ok(()),
    }
}

fn validate_control(name: &str, args: &Value, red: &Red) -> Result<()> {
    if name == "mcp__ade__ask_question" {
        require(tools::schema::valid_question(args))?;
        return inspect_fields(args, red);
    }
    let name = name.strip_prefix("mcp__ade__").ok_or(Error::Denied)?;
    require(
        tools::schema::group_tools()
            .into_iter()
            .chain(tools::session_control_tools())
            .any(|t| t.name == name && tools::schema::matches_schema(&t.schema, args)),
    )?;
    inspect_fields(args, red)
}

pub(super) enum Operation {
    Read(Vec<String>),
    Write(String, String, Option<String>),
    DirectWrite(Vec<String>, String, bool),
    DirectCommand(String, String, Option<String>, Risk, bool),
}
impl Operation {
    pub(super) fn risk(&self) -> Risk {
        match self {
            Self::Read(_) => Risk::ReadOnlyProbe,
            Self::Write(_, _, Some(_)) | Self::DirectWrite(_, _, true) => Risk::DestructiveMutation,
            Self::Write(..) | Self::DirectWrite(..) => Risk::WorkspaceWrite,
            Self::DirectCommand(_, _, _, r, _) => *r,
        }
    }
    pub(super) fn is_push_or_hook(&self) -> bool {
        matches!(self, Self::DirectCommand(_, _, _, _, true))
    }
    #[cfg(test)]
    pub(super) fn parse(r: &Value, root: &Root, red: &Red, dir: bool, shell: bool) -> Result<Self> {
        Self::parse_bound(r, root, red, dir, shell, None)
    }
    pub(super) fn parse_bound(
        r: &Value,
        root: &Root,
        red: &Red,
        dir: bool,
        shell: bool,
        binding: Option<&agent::live::NativeBinding>,
    ) -> Result<Self> {
        let ctx = ParseCtx {
            root,
            red,
            shell,
            linked_roots: binding.map_or(&[], |b| b.linked_roots.as_slice()),
            skill: dir
                && binding.is_some_and(|b| {
                    b.workspace_bound
                        && matches!(
                            b.mode(),
                            hex_core::SessionPermissionMode::ControlledApproval
                                | hex_core::SessionPermissionMode::WorkspaceAuto
                        )
                }),
        };
        if let Some(op) = parse_unbound_session_control_mcp(r, red)? {
            return Ok(op);
        }
        if let Some(tc) = r.get("toolCall") {
            require(obj_all(r, |k, v| {
                matches!(k, "sessionId" | "options" | "toolCall")
                    || (k == "_meta" && acp_meta(v, red))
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
#[cfg(test)]
pub(super) fn recheck_read_paths(ps: &[String], root: &Root) -> Result<()> {
    ps.iter()
        .try_for_each(|p| require(validate_read_path(p, root, false)?.as_ref() == Some(p)))
}
fn recheck_direct_paths(
    paths: &[String],
    root: &Root,
    base: &Path,
    links: &[agent::live::LinkedNativeRoot],
    write: bool,
) -> Result<()> {
    for path in paths {
        require(!path.is_empty())?;
        let target = base.join(path);
        let raw = target.to_str().ok_or(Error::Denied)?;
        if links.iter().any(|l| target.starts_with(&l.root)) {
            bound_path(raw, root, links, write, !write, false)?;
        } else {
            validate_path(raw, root, !write)?;
        }
    }
    Ok(())
}
fn valid_acp_tool_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}

fn acp_meta(v: &Value, red: &Red) -> bool {
    let text = |v: &Value, limit| {
        v.as_str().is_some_and(|s| {
            s.len() <= limit
                && !s.chars().any(char::is_control)
                && red.inspect_workspace_source(s).is_ok()
        })
    };
    obj_all(v, |k, v| match k {
        "toolName" | "tool_name" => v.as_str().is_some_and(valid_acp_tool_name) && text(v, 128),
        "title" | "description" | "toolDescription" | "toolSummary" => v.is_null() || text(v, 4096),
        "antigravity" => {
            let r = &v["autoReview"];
            obj_all(v, |k, x| match k {
                "autoReview" => true,
                "toolName" | "toolCallId" | "stepId" | "trajectoryId" => text(x, 128),
                "toolSummary" | "description" => text(x, 4096),
                _ => false,
            }) && (r.is_null()
                || text(&r["decision"], 128)
                    && text(&r["mode"], 128)
                    && obj_all(r, |k, t| match k {
                        "decision" | "mode" => true,
                        "trigger" => {
                            text(&t["type"], 128)
                                && obj_all(t, |k, v| k == "type" || k == "detail" && text(v, 4096))
                        }
                        _ => false,
                    }))
        }
        _ => false,
    })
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
pub(super) fn format_batch_approval_paths(paths: &[String]) -> String {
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
    recheck_direct_command_inner(cmd, cwd, root, &[]).map(|_| ())
}
// Only literal argument positions in these grammars are data. File operands, option
// arguments and redirects still go through the normal path checks, even for identical bytes.
fn literal_arguments(scan: &str) -> Vec<String> {
    use shell_lex::ShellTokenKind::{Arg, Command};
    let mut literals = Vec::new();
    let word = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    };
    for (_, args) in shell_lex::split_shell_commands(scan).unwrap_or_default() {
        match args.as_slice() {
            [(Command, cmd), (Arg, fmt), ..] if cmd == "printf" => {
                let (label, format) = fmt
                    .split_once('=')
                    .map_or((None, fmt.as_str()), |(l, f)| (Some(l), f));
                if format == r"%s\n" && label.is_none_or(word) {
                    literals.push(fmt.clone());
                    // expand_command_candidates also checks the suffix after '='.
                    if label.is_some() {
                        literals.push(format.to_owned());
                    }
                }
            }
            [(Command, cmd), (Arg, flag), (Arg, pattern), (Arg, file)]
                if matches!(cmd.as_str(), "rg" | "grep")
                    && flag == "-q"
                    && !file.starts_with('-')
                    && pattern
                        .strip_prefix("http://")
                        .or_else(|| pattern.strip_prefix("https://"))
                        .is_some_and(|url| url.split(['/', '.']).all(word)) =>
            {
                literals.push(pattern.clone());
            }
            _ => {}
        }
    }
    literals
}

// Accept a single static in-place sed invocation. Never exempt matching text in other positions.
fn sed_file(args: &[String]) -> Result<&str> {
    let mut it = args.iter().map(String::as_str).peekable();
    let _ = it.next_if_eq(&"-E");
    require(it.next() == Some("-i") && it.next() == Some(""))?;
    let explicit = it.peek() == Some(&"-e");
    loop {
        if explicit {
            require(it.next() == Some("-e"))?;
        }
        let expr = it.next().ok_or(Error::Denied)?;
        require(!expr.chars().any(char::is_control) && !expr.contains(['\\', ';', '$', '\x60']))?;
        let sub = if let Some(rest) = expr.strip_prefix('/') {
            let (address, sub) = rest.split_once('/').ok_or(Error::Denied)?;
            require(!address.is_empty())?;
            sub
        } else {
            expr
        };
        let mut parts = sub.split('/');
        require(
            parts.next() == Some("s")
                && parts.next().is_some_and(|s| !s.is_empty())
                && parts.next().is_some()
                && matches!(parts.next(), Some("" | "g"))
                && parts.next().is_none(),
        )?;
        if !explicit || it.peek() != Some(&"-e") {
            break;
        }
    }
    let file = it.next().ok_or(Error::Denied)?;
    require(
        !file.is_empty() && !file.starts_with('-') && !file.contains('\'') && it.next().is_none(),
    )?;
    Ok(file)
}

// Re-quote static words so the shared extractor sees exactly one command at a time.
fn inspection_paths(seg: &shell_lex::StaticBucketCommand) -> Option<Vec<String>> {
    if !seg.env_assigns.is_empty() || !seg.redirects.is_empty() {
        return None;
    }
    // tree accepts an attached output filename as well as a separate -o argument.
    if seg.command.rsplit('/').next() == Some("tree")
        && seg
            .args
            .iter()
            .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('o'))
    {
        return None;
    }
    let mut line = String::new();
    for word in std::iter::once(&seg.command).chain(&seg.args) {
        if word.contains('\'') {
            return None;
        }
        line.push_str(" '");
        line.push_str(word);
        line.push('\'');
    }
    shell_risk::extract_readonly_inspection_paths(&line)
}

pub(super) fn recheck_direct_command_inner(
    cmd: &str,
    cwd: Option<&str>,
    root: &Root,
    links: &[agent::live::LinkedNativeRoot],
) -> Result<bool> {
    use shell_lex::ShellTokenKind::{Arg, Command};
    let (hdr, docs) = unwrap_heredoc(cmd)?;
    let segments = if links.is_empty() || !docs.is_empty() {
        vec![]
    } else {
        shell_lex::lex_static_bucket_tokens(&hdr).unwrap_or_default()
    };
    let mut reads = segments.iter().map(|s| inspection_paths(s).is_some());
    let write = segments.is_empty() || hdr.contains(['<', '>']) || !reads.clone().all(|r| r);
    let (mut base, mut canon, mut sh) = check_cwd_path(cwd.unwrap_or("."), root, links, write)?;
    let (mut py, mut scan_buf) = (false, String::new());
    if !docs.is_empty() {
        let ds: Vec<&str> = docs.iter().map(|(d, _)| d.as_str()).collect();
        let p: shell_lex::HeredocPlan =
            shell_lex::validate_heredoc_write_sinks(&hdr, &ds).ok_or(Error::Denied)?;
        recheck_direct_paths(&p.write_targets, root, &base, links, true)?;
        recheck_direct_paths(&p.read_paths, root, &base, links, false)?;
        (scan_buf, py) = (p.scan_header, p.has_inline_verifier);
    }
    let mut scan = if docs.is_empty() {
        hdr.as_str()
    } else {
        &scan_buf
    };
    let sens = shell_risk::has_sensitive_shell;
    require(!sens(&hdr) && (!docs.is_empty() || !sens(cmd)))?;
    // Only a leading static cd followed by && gives the next command a known directory.
    if let Some(first) = segments.first().filter(|s| s.command == "cd") {
        let [dir] = first.args.as_slice() else {
            return Err(Error::Denied);
        };
        require(
            !dir.is_empty()
                && !dir.starts_with(['-', '~'])
                && first.env_assigns.is_empty()
                && first.redirects.is_empty(),
        )?;
        let dir = base.join(dir);
        (base, canon, sh) = check_cwd_path(dir.to_str().ok_or(Error::Denied)?, root, links, true)?;
        if segments.len() == 1 {
            return Ok(false);
        }
        let (head, tail) = scan.split_once("&&").ok_or(Error::Denied)?;
        require(shell_lex::lex_static_bucket_tokens(head).as_deref() == Some(&segments[..1]))?;
        require(!tail.contains([';', '\n']) && !tail.contains("||"))?;
        scan = tail;
        let _ = reads.next();
    }
    let sed_scan;
    if docs.is_empty() {
        let commands = shell_lex::split_shell_commands(scan).ok_or(Error::Denied)?;
        for (_, words) in &commands {
            let Some((_, program)) = words.iter().find(|(kind, _)| *kind == Command) else {
                continue;
            };
            let bin = program.rsplit('/').next().ok_or(Error::Denied)?;
            let args: Vec<_> = words
                .iter()
                .filter(|(k, _)| *k == Arg)
                .map(|(_, s)| s.as_str())
                .collect();
            match bin {
                "python" | "python3" => require(!args.iter().any(|a| a.starts_with("-c")))?,
                "node" | "perl" => require(
                    !args
                        .iter()
                        .any(|a| a.starts_with("-e") || a.starts_with("--eval")),
                )?,
                "sed" if !shell_risk::is_safe_ro_sed_args(&args) => {
                    let tokens = shell_lex::lex_static_bucket_tokens(scan).ok_or(Error::Denied)?;
                    let [seg] = tokens.as_slice() else {
                        return Err(Error::Denied);
                    };
                    require(
                        seg.command == "sed"
                            && seg.redirects.is_empty()
                            && seg.env_assigns.is_empty()
                            && !scan.contains(['<', '>']),
                    )?;
                    sed_scan = format!("sed '{}'", sed_file(&seg.args)?);
                    scan = &sed_scan;
                    break;
                }
                _ => {}
            }
        }
    }
    let cands = shell_risk::expand_command_candidates(scan).ok_or(Error::Denied)?;
    let mut literals = None;
    let mut readonly = false;
    for (kind, candidate) in cands {
        if kind == Command {
            require(links.is_empty() || candidate != "cd")?;
            readonly = reads.next().unwrap_or(false);
        }
        require(!env_path(&candidate))?;
        if let Some(link) = links
            .iter()
            .find(|l| Path::new(&candidate).starts_with(&l.root))
        {
            require(!link.read_only || (kind == Arg && readonly))?;
            check_link_path(Path::new(&candidate), link, kind == Arg)?;
            continue;
        }
        let primary = (canon != root.path() && Path::new(&candidate).starts_with(root.path()))
            .then(|| root_healthy(root))
            .transpose()?;
        let (canon, sh) = primary.as_ref().map_or((&canon, &sh), |(c, s)| (c, s));
        if tools::check_shell_candidate(kind, &candidate, &base, canon, sh) {
            // The checked spelling must remain authoritative even for links inside the root.
            let path: std::path::PathBuf = base.join(&candidate).components().collect();
            if let Ok(rel) = path.strip_prefix(canon)
                && !rel.as_os_str().is_empty()
            {
                let path = super::super::validate_safe_rel_path(
                    canon,
                    rel.to_str().ok_or(Error::Denied)?,
                )?;
                require(
                    !path.symlink_metadata().is_ok_and(|m| {
                        m.is_file() && std::os::unix::fs::MetadataExt::nlink(&m) > 1
                    }),
                )?;
            }
            continue;
        }
        require(
            kind == shell_lex::ShellTokenKind::Arg
                && !tools::is_protected_workspace_metadata_path(&candidate)
                && matches!(
                    sh.evaluate(&candidate, false),
                    hex_core::PrivacyDecision::Blocked(hex_core::PrivacyBlockReason::InvalidPath)
                ),
        )?;
        let args = literals.get_or_insert_with(|| literal_arguments(scan));
        let index = args
            .iter()
            .position(|v| v == &candidate)
            .ok_or(Error::Denied)?;
        args.swap_remove(index);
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
    linked_roots: &'a [agent::live::LinkedNativeRoot],
    skill: bool,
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
        let raw = raw.ok_or(Error::Denied)?;
        let r = bound_path(raw, self.root, self.linked_roots, true, false, self.skill)?
            .ok_or(Error::Denied)?;
        self.red.inspect(&r).map_err(|_| Error::Denied)?;
        Ok(r)
    }
    fn parse_tool(&self, name: &str, inp: &Value) -> Result<Operation> {
        match name {
            "Read" | "Grep" | "Glob" => {
                let dot = name != "Read";
                let mut paths = vec![];
                let mut whole_root = false;
                for key in ["file_path", "path", "file", "directory"] {
                    if let Some(p) = inp.get(key) {
                        match bound_path(
                            p.as_str().ok_or(Error::Denied)?,
                            self.root,
                            self.linked_roots,
                            false,
                            dot,
                            false,
                        )? {
                            Some(path) if !paths.contains(&path) => paths.push(path),
                            None => whole_root = true,
                            _ => {}
                        }
                    }
                }
                // Ordinary callbacks may name several endpoints. A skill grant is for one file.
                if paths
                    .iter()
                    .any(|p| core::privacy_shield::is_safe_workspace_skill_path(p, false))
                {
                    require(!whole_root && paths.len() == 1)?;
                }
                if paths.is_empty() {
                    require(dot)?;
                    root_healthy(self.root)?;
                }
                Ok(Operation::Read(paths))
            }
            "Write" | "Edit" => {
                require(obj_all(inp, |key, value| match key {
                    "file_path" | "path" | "file" | "directory" => value.is_string(),
                    "content" => name == "Write",
                    "old_string" | "new_string" => name == "Edit",
                    "replace_all" => name == "Edit" && value.is_boolean(),
                    _ => false,
                }))?;
                let (rel, mut tot) = (self.wpath(str_any(inp, "file_path path file"))?, 0);
                for key in ["file_path", "path", "file", "directory"] {
                    if let Some(value) = inp.get(key) {
                        require(self.wpath(value.as_str())? == rel)?;
                    }
                }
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
            "Bash" => {
                let cmd = str_any(inp, "command cmd").ok_or(Error::Denied)?;
                require(
                    ["command", "cmd"]
                        .iter()
                        .all(|k| inp.get(k).is_none_or(|v| v == cmd)),
                )?;
                let cwd = inp["cwd"].as_str();
                if let Some(read) = self.git_status(cmd, cwd)? {
                    return Ok(read);
                }
                self.parse_cmd(cmd, cwd)
            }
            "mcp__ade__hex_session_rotate"
            | "mcp__ade__hex_session_policy_set"
            | "mcp__ade__ask_question" => {
                let raw = serde_json::to_string(inp).map_err(|_| Error::Denied)?;
                let mut tot = 0;
                self.body(&mut tot, &raw)?;
                Ok(Operation::Read(vec![]))
            }
            _ => Err(Error::Denied),
        }
    }
    // Aliases describe one endpoint. Additional files must be explicit locations,
    // never paths discovered solely inside free-form content.
    fn acp_write_targets(
        &self,
        tc: &Value,
        locations: &[Value],
        restricted: bool,
    ) -> Result<Vec<String>> {
        let inp = &tc["rawInput"];
        let moving = tc["kind"] == "move";
        let batch = tc["kind"] == "edit" && !restricted && locations.len() > 1;
        require(batch || locations.len() <= if moving { 2 } else { 1 })?;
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
                || (value.is_null()
                    && tc["kind"] == "edit"
                    && (matches!(
                        key,
                        "TargetLintErrorIds"
                            | "Classification"
                            | "Importance"
                            | "Overwrite"
                            | "overwrite"
                            | "Append"
                            | "EmptyFile"
                            | "allowMultiple"
                            | "AllowMultiple"
                            | "StartLine"
                            | "EndLine"
                            | "Complexity"
                            | "Edits"
                            | "ReplacementChunks"
                    ) || ACP_WRITE_TEXT.split_whitespace().any(|k| k == key)))
                || (tc["kind"] == "edit"
                    && match key {
                        "Edits" | "edits" | "replacementChunks" | "replacement_chunks"
                        | "ReplacementChunks" => value.is_array(),
                        "TargetLintErrorIds" => value.as_array().is_some_and(|a| {
                            a.len() <= 128
                                && a.iter().all(|id| {
                                    id.as_str().is_some_and(|s| {
                                        s.len() <= 128
                                            && !s.chars().any(char::is_control)
                                            && self.red.inspect_workspace_source(s).is_ok()
                                    })
                                })
                        }),
                        "Classification" | "Importance" => {
                            value.is_u64()
                                || value.as_str().is_some_and(|s| {
                                    s.len() <= 128 && !s.chars().any(char::is_control)
                                })
                        }
                        "Overwrite" | "overwrite" | "replace_all" | "Append" | "EmptyFile"
                        | "append" | "emptyFile" | "empty_file" | "allowMultiple"
                        | "allow_multiple" | "AllowMultiple" => value.is_boolean(),
                        "startLine" | "start_line" | "endLine" | "end_line" | "complexity"
                        | "StartLine" | "EndLine" | "Complexity" => value.is_u64(),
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
                .filter(|v| !v.is_null())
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
        let mut paths = vec![src];
        if let Some(d) = dest {
            paths.push(d);
        }
        if batch {
            for loc in &locations[1..] {
                let path = self.wpath(loc["path"].as_str())?;
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
        }
        let mut diffs = std::collections::HashSet::new();
        for (list, content) in [
            (&inp["Edits"], false),
            (&inp["edits"], false),
            (&inp["replacementChunks"], false),
            (&inp["replacement_chunks"], false),
            (&inp["ReplacementChunks"], false),
            (&tc["content"], true),
        ] {
            for part in list.as_array().into_iter().flatten() {
                if content && part["type"] == "content" {
                    continue;
                }
                let mut endpoint = None;
                for (key, value) in part.as_object().ok_or(Error::Denied)? {
                    if let Some(text) = value.as_str() {
                        self.body(&mut 0, text)?;
                    }
                    if ACP_PATHS.split_whitespace().any(|k| k == key) {
                        let rel = self.wpath(value.as_str())?;
                        require(
                            paths.contains(&rel)
                                && endpoint.as_ref().is_none_or(|prior| prior == &rel),
                        )?;
                        endpoint = Some(rel);
                    } else {
                        require(match key.as_str() {
                            "type" => value == "diff",
                            "startLine" | "start_line" | "endLine" | "end_line" | "StartLine"
                            | "EndLine" => value.is_u64(),
                            "AllowMultiple" | "allowMultiple" | "allow_multiple" => {
                                value.is_boolean()
                            }
                            "target"
                            | "replacement"
                            | "targetContent"
                            | "target_content"
                            | "replacementContent"
                            | "replacement_content"
                            | "oldText"
                            | "newText"
                            | "Target"
                            | "Replacement"
                            | "old_string"
                            | "new_string"
                            | "TargetContent"
                            | "ReplacementContent" => value.is_null() || value.is_string(),
                            "_meta" => acp_meta(value, self.red),
                            _ => false,
                        })?;
                    }
                }
                if part["type"] == "diff"
                    && part["newText"].is_string()
                    && let Some(path) = endpoint
                {
                    diffs.insert(path);
                }
            }
        }
        if inp.is_null() || (batch && from.split_whitespace().any(|k| inp.get(k).is_some())) {
            require(paths.iter().all(|p| diffs.contains(p)))?;
        }
        Ok(paths)
    }

    // Parse the whole target envelope before choosing direct or restricted
    // authorization. A tool cannot smuggle an additional endpoint via a diff.
    fn parse_acp(&self, tc: &Value, direct: bool) -> Result<Operation> {
        let kind = req_str(tc, "kind")?;
        let inp = &tc["rawInput"];
        require(obj_all(tc, |k, v| match k {
            "sessionUpdate" => v == "tool_call",
            "name" => v.as_str().is_some_and(valid_acp_tool_name),
            // The duplicated input is never a second source of authority.
            "args" => v.is_null() || v == inp,
            "kind" | "toolCallId" => v.is_string(),
            "title" | "status" => v.is_string() || v.is_null(),
            "rawInput" | "locations" => true,
            "content" => v.is_null() || v.is_array(),
            "_meta" => acp_meta(v, self.red),
            "rawOutput" => v.is_string() || acp_meta(v, self.red),
            _ => false,
        }))?;
        let locations = acp_locations(tc, self.red)?;
        inspect_fields(tc, self.red)?;
        let writing = matches!(kind, "edit" | "move" | "delete");
        self.body(&mut 0, &tc.to_string())?;
        // Check the original values as well as the envelope: escaping can mask secrets.
        let mut total = 0;
        for text in inp
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .filter_map(Value::as_str)
        {
            self.body(&mut total, text)?;
        }
        for part in tc["content"].as_array().into_iter().flatten() {
            if part["type"] == "content" {
                require(obj_all(part, |k, v| {
                    matches!(k, "type" | "content") || k == "_meta" && acp_meta(v, self.red)
                }))?;
                let data = &part["content"];
                self.body(&mut total, req_str(data, "text")?)?;
                require(
                    data["type"] == "text"
                        && data["text"].is_string()
                        && obj_all(data, |k, v| {
                            matches!(k, "type" | "text") || k == "_meta" && acp_meta(v, self.red)
                        }),
                )?;
            } else {
                require(writing && part["type"] == "diff")?;
            }
        }
        if matches!(kind, "read" | "search") {
            return parse_acp_read(inp, locations, self.root, direct, self.linked_roots);
        }
        require(
            inp.is_object() || (inp.is_null() && direct && kind == "edit" && !locations.is_empty()),
        )?;
        match kind {
            "edit" | "delete" if direct || kind == "edit" => {
                let mut paths = self.acp_write_targets(tc, locations, !direct)?;
                if !direct {
                    return self.restricted_file("Write", inp, paths.remove(0));
                }
                let sum = if paths.len() == 1 {
                    format!("{kind} {}", paths[0])
                } else {
                    format_batch_approval_paths(&paths)
                };
                Ok(Operation::DirectWrite(paths, sum, kind == "delete"))
            }
            "move" if direct => {
                let paths = self.acp_write_targets(tc, locations, false)?;
                let sum = format!("move {} -> {}", paths[0], paths[1]);
                Ok(Operation::DirectWrite(paths, sum, false))
            }
            "execute" if direct => {
                require(locations.is_empty())?;
                let cmd = str_any(inp, "command cmd CommandLine commandLine command_line")
                    .ok_or(Error::Denied)?;
                let cwd = str_any(inp, "cwd Cwd");
                require(obj_all(inp, |k, v| match k {
                    "command" | "cmd" | "CommandLine" | "commandLine" | "command_line" => v == cmd,
                    "RequestedTerminalID"
                    | "SandboxAllocationID"
                    | "cwd"
                    | "Cwd"
                    | "WaitMsBeforeAsync"
                    | "NotificationTimeoutSeconds"
                    | "timeout_ms"
                    | "SafeToAutoRun"
                    | "Blocking"
                    | "toolSummary"
                    | "description"
                    | "Description"
                        if v.is_null() =>
                    {
                        true
                    }
                    "SandboxAllocationID" => v == "",
                    "RequestedTerminalID" => v
                        .as_str()
                        .is_some_and(|s| s.len() <= 128 && s.bytes().all(|b| b.is_ascii_graphic())),
                    "RunPersistent" | "BypassSandbox" | "IsDaemon" => v == false,
                    "cwd" | "Cwd" => v.is_string() && v.as_str() == cwd,
                    "WaitMsBeforeAsync" | "NotificationTimeoutSeconds" | "timeout_ms" => v.is_u64(),
                    "SafeToAutoRun" | "Blocking" => v.is_boolean(),
                    "toolSummary" | "description" | "Description" => v.is_string(),
                    _ => false,
                }))?;
                if let Some(read) = self.git_status(cmd, cwd)? {
                    return Ok(read);
                }
                self.parse_cmd(cmd, cwd)
                    .map_err(|_| Error::Public(ErrorCode::PolicyHardRefusal, "CommandPolicyDenied"))
            }
            _ => Err(Error::Denied),
        }
    }
    fn parse_codex(&self, kind: &str, item: &Value, p: &Value) -> Result<Operation> {
        if kind == "commandExecution" {
            require(codex_hdr_ok(p))?;
            let (pcwd, icwd) = (&p["cwd"], &item["cwd"]);
            require([pcwd, icwd].iter().all(|v| v.is_null() || v.is_string()))?;
            let (pcwd, icwd) = (pcwd.as_str(), icwd.as_str());
            let cwd = pcwd.or(icwd);
            let resolve = |c| check_cwd_path(c, self.root, self.linked_roots, false).map(|v| v.0);
            let base = resolve(cwd.unwrap_or("."))?;
            if let Some(other) = icwd.filter(|_| pcwd.is_some() && pcwd != icwd) {
                require(resolve(other)? == base)?;
            }
            let pc = p["command"].as_str().filter(|s| !s.is_empty());
            let ic = item["command"].as_str().filter(|s| !s.is_empty());
            require(!(p["approvalId"].is_null() && pc.is_some() && ic.is_some() && pc != ic))?;
            let cmd = pc.or(ic).ok_or(Error::Denied)?;
            if let Some(read) = self.git_status(cmd, cwd)? {
                require(pc.is_none() || ic.is_none() || pc == ic)?;
                return Ok(read);
            }
            let inner = shell_lex::unwrap_single_login_shell(cmd);
            let skill = inner
                .as_str()
                .is_some_and(shell_risk::workspace_skill_reader);
            if skill {
                require(
                    [pcwd, icwd]
                        .into_iter()
                        .flatten()
                        .all(|c| matches!(c, "." | "./") || Path::new(c) == self.root.path()),
                )?;
                require(pc.is_none() || ic.is_none() || pc == ic)?;
            } else {
                recheck_direct_command_inner(cmd, cwd, self.root, self.linked_roots)?;
            }
            if let Some(paths) = self.codex_ro(cmd, pc, ic, p, item, &base)? {
                return Ok(Operation::Read(paths));
            }
            require(!skill)?;
            return self.parse_cmd(cmd, cwd);
        }
        require(kind == "fileChange")?;
        let chs = item["changes"].as_array().ok_or(Error::Denied)?;
        require(!chs.is_empty() && chs.len() <= 64)?;
        let (mut paths, mut tot, mut del) = (Vec::new(), 0, false);
        for ch in chs {
            require(obj_all(ch, |k, _| {
                matches!(k, "path" | "kind" | "diff" | "movePath" | "move_path")
            }))?;
            paths.push(self.wpath(ch["path"].as_str())?);
            let kind = &ch["kind"];
            require(obj_all(kind, |k, _| {
                matches!(k, "type" | "movePath" | "move_path")
            }))?;
            let mut dest = None;
            for v in [
                &kind["movePath"],
                &kind["move_path"],
                &ch["movePath"],
                &ch["move_path"],
            ]
            .into_iter()
            .filter(|v| !v.is_null())
            {
                let path = self.wpath(v.as_str())?;
                require(dest.as_ref().is_none_or(|d| d == &path))?;
                dest = Some(path);
            }
            match req_str(kind, "type")? {
                "add" if dest.is_none() => {}
                "delete" if dest.is_none() => del = true,
                "update" => paths.extend(dest),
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
    fn codex_ro(
        &self,
        c: &str,
        pc: Option<&str>,
        ic: Option<&str>,
        p: &Value,
        i: &Value,
        base: &Path,
    ) -> Result<Option<Vec<String>>> {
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
            return Ok(None);
        }
        let inner = shell_lex::unwrap_single_login_shell(c);
        let Some(segments) = inner
            .as_str()
            .filter(|s| !s.contains(['<', '>']))
            .and_then(shell_lex::lex_static_bucket_tokens)
        else {
            return Ok(None);
        };
        let read = |raw: &str| {
            require(!raw.is_empty() && !raw.starts_with('~') && !raw.contains(['$', '`']))?;
            let target = base.join(raw);
            bound_path(
                target.to_str().ok_or(Error::Denied)?,
                self.root,
                self.linked_roots,
                false,
                true,
                false,
            )
        };
        let mut paths = Vec::new();
        if base != self.root.path() {
            paths.extend(read(".")?);
        }
        for seg in segments {
            let Some(operands) = inspection_paths(&seg) else {
                return Ok(None);
            };
            for operand in operands {
                self.red.inspect(&operand).map_err(|_| Error::Denied)?;
                paths.extend(read(&operand)?);
            }
        }
        let skill = inner
            .as_str()
            .is_some_and(shell_risk::workspace_skill_reader);
        let mut declared = false;
        for action in [pa, ia].into_iter().filter_map(Value::as_array).flatten() {
            if !matches!(
                action["type"].as_str(),
                Some("read" | "listFiles" | "search")
            ) {
                return Ok(None);
            }
            declared = true;
            if !action["path"].is_null() && action["path"] != "" {
                let path = read(req_str(action, "path")?)?;
                if skill {
                    require(path.as_ref() == paths.first())?;
                } else if let Some(path) = path {
                    require(!core::privacy_shield::is_safe_workspace_skill_path(
                        &path, false,
                    ))?;
                    if !paths.contains(&path) {
                        paths.push(path);
                    }
                }
            }
        }
        Ok(declared.then_some(paths))
    }
    fn git_status(&self, cmd: &str, cwd: Option<&str>) -> Result<Option<Operation>> {
        if cmd.len() > MAX_CMD
            || !cmd
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" ./_-".contains(&b))
        {
            return Ok(None);
        }
        let args: Vec<_> = cmd.split_ascii_whitespace().collect();
        let path = match args.as_slice() {
            ["git" | "/usr/bin/git", "status", "--short" | "-s"] => ".",
            [
                "git" | "/usr/bin/git",
                "-C",
                path,
                "status",
                "--short" | "-s",
            ] => *path,
            _ => return Ok(None),
        };
        let (base, _, _) = check_cwd_path(cwd.unwrap_or("."), self.root, self.linked_roots, false)?;
        let dir = base.join(path);
        let (dir, owner, _) = check_cwd_path(
            dir.to_str().ok_or(Error::Denied)?,
            self.root,
            self.linked_roots,
            false,
        )?;
        // Resolve the same nearest repository as Git without walking above the workspace.
        let dir = dir.canonicalize()?;
        let mut repo = dir.as_path();
        loop {
            require(repo.starts_with(&owner))?;
            match repo.join(".git").symlink_metadata() {
                Ok(_) => break,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    repo = repo.parent().ok_or(Error::Denied)?
                }
                Err(_) => return Err(Error::Denied),
            }
        }
        crate::scm::audit_wt_git_config(repo)?;
        let paths = if owner == self.root.path() {
            vec![]
        } else {
            vec![dir.to_str().ok_or(Error::Denied)?.to_owned()]
        };
        Ok(Some(Operation::Read(paths)))
    }

    fn parse_cmd(&self, cmd: &str, cwd: Option<&str>) -> Result<Operation> {
        require(self.shell && !cmd.trim().is_empty())?;
        let (hdr, docs) = unwrap_heredoc(cmd)?;
        let display = hdr.trim().to_owned();
        require(!display.is_empty() && self.red.inspect_workspace_source(&hdr).is_ok())?;
        let mut tot = 0usize;
        docs.iter().try_for_each(|(_, b)| self.body(&mut tot, b))?;
        let mut r = shell_risk::classify_shell_risk(&display).max(Risk::CommandExec);
        if recheck_direct_command_inner(cmd, cwd, self.root, self.linked_roots)? {
            r = Risk::DestructiveMutation;
        }
        let h = shell_risk::is_push_or_setup_hook(&display);
        let c = cwd.map(str::to_owned);
        Ok(Operation::DirectCommand(cmd.into(), display, c, r, h))
    }
}
pub(super) fn controlled_command(root: &Root, red: &Red, cmd: &str) -> Result<Operation> {
    ParseCtx {
        root,
        red,
        shell: true,
        linked_roots: &[],
        skill: false,
    }
    .parse_cmd(cmd, None)
}

fn acp_locations<'a>(tc: &'a Value, red: &Red) -> Result<&'a [Value]> {
    let Some(v) = tc.get("locations").filter(|v| !v.is_null()) else {
        return Ok(&[]);
    };
    let locations = v.as_array().ok_or(Error::Denied)?;
    require(locations.len() <= 128)?;
    for loc in locations {
        require(
            loc["path"].is_string()
                && obj_all(loc, |k, v| {
                    k == "path"
                        || (k == "line" && (v.is_u64() || v.is_null()))
                        || k == "_meta" && acp_meta(v, red)
                }),
        )?;
    }
    Ok(locations)
}

fn parse_acp_read(
    input: &Value,
    locations: &[Value],
    root: &Root,
    direct: bool,
    links: &[agent::live::LinkedNativeRoot],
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
                "Includes" | "Excludes" | "Extensions" => {
                    v.is_null()
                        || v.as_array().is_some_and(|a| {
                            a.len() <= 128
                                && a.iter().all(|p| {
                                    p.as_str().is_some_and(|s| {
                                        s.len() <= 256
                                            && !s.starts_with('/')
                                            && !s.contains("..")
                                            && !s.contains('\\')
                                            && !tools::is_protected_workspace_metadata_path(s)
                                    })
                                })
                        })
                }
                "MaxDepth" => v.is_null() || v.is_u64(),
                "Type" => v.is_null() || v.is_string(),
                "FullPath" | "MatchPerLine" | "IsRegex" | "FixedStrings" | "CaseInsensitive"
                | "AllowMultiline" => v.is_null() || v.is_boolean(),
                "Pattern" => v.is_null() || v.is_string(),
                "StartLine" | "EndLine" | "ByteOffset" | "ContentOffset" => {
                    v.is_null() || v.is_u64()
                }
                "ImageOptions" | "DocumentOptions" | "SpreadsheetOptions" | "VideoOptions"
                | "AudioOptions" => {
                    v.is_null()
                        || obj_all(v, |key, value| match key {
                            "StartPage" | "EndPage" | "MaxWidth" | "MaxHeight" | "SheetIndex"
                            | "StartTimeMs" | "EndTimeMs" => {
                                value.as_u64().is_some_and(|n| n <= u32::MAX as u64)
                            }
                            "Detail" => matches!(value.as_str(), Some("auto" | "low" | "high")),
                            _ => false,
                        })
                }
                "query" | "pattern" | "Query" => v.is_string(),
                "limit" | "offset" | "startLine" | "endLine" | "ByteCount" | "Limit" | "Offset" => {
                    v.is_u64()
                }
                "case_sensitive" | "recursive" | "CaseSensitive" | "Recursive" => v.is_boolean(),
                _ => false,
            }
    }))?;
    let check = |path: &Value| {
        let raw = path.as_str().ok_or(Error::Denied)?;
        require(direct || !raw.starts_with("./"))?;
        bound_path(raw, root, links, false, direct, false)
    };
    let mut target = None;
    for path in keys().filter_map(|k| input.get(k)) {
        let p = check(path)?;
        require(target.as_ref().is_none_or(|prev| prev == &p))?;
        target = Some(p);
    }
    let mut paths: Vec<_> = target.clone().flatten().into_iter().collect();
    for loc in locations {
        let p = check(&loc["path"])?;
        if locations.len() == 1 {
            require(target.as_ref().is_none_or(|prev| prev == &p))?;
        }
        if let Some(p) = p
            && !paths.contains(&p)
        {
            paths.push(p);
        }
    }
    if target.is_none() && locations.is_empty() {
        require(direct)?;
        root_healthy(root)?;
    }
    Ok(Operation::Read(paths))
}

fn workspace_alias<'a>(raw: &'a str, root: &Root) -> Result<std::borrow::Cow<'a, str>> {
    let path = Path::new(raw);
    if !path.is_absolute() || path.starts_with(root.path()) {
        return Ok(raw.into());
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
            return Ok(mapped
                .into_os_string()
                .into_string()
                .map_err(|_| Error::Denied)?
                .into());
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
        let read = matches!(tool, "Read" | "Grep" | "Glob");
        let validate = if read {
            validate_read_path
        } else {
            validate_path
        };
        let mut target = None;
        for key in ["file_path", "path", "Path", "FilePath"] {
            if let Some(value) = inp.get(key) {
                let raw = value.as_str().ok_or(Error::Denied)?;
                require(!raw.starts_with("./"))?;
                let path = validate(raw, root, false)?.ok_or(Error::Denied)?;
                require(target.as_ref().is_none_or(|prior| prior == &path))?;
                target = Some(path);
            }
        }
        let path = target.ok_or(Error::Denied)?;
        if read {
            return Ok(Operation::Read(vec![path]));
        }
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
fn check_cwd_path(
    c: &str,
    root: &Root,
    links: &[agent::live::LinkedNativeRoot],
    write: bool,
) -> Result<(PathBuf, PathBuf, Shield)> {
    let path = Path::new(c);
    if let Some(link) = links.iter().find(|l| path.starts_with(&l.root)) {
        root_healthy(root)?;
        require(!write || !link.read_only)?;
        let shield = check_link_path(path, link, true)?;
        require(path.is_dir())?;
        return Ok((path.to_owned(), link.root.clone(), shield));
    }
    let (canon, sh) = root_healthy(root)?;
    let base = validate_path(c, root, true)?.map_or_else(|| canon.clone(), |p| canon.join(p));
    require(base.is_dir())?;
    Ok((base, canon, sh))
}
fn root_healthy(root: &Root) -> Result<(PathBuf, Shield)> {
    let sh = root.shield()?;
    let c = root.path().canonicalize().map_err(|_| Error::Denied)?;
    require(!matches!(sh.state(), core::HexignoreState::Error { .. }) && c == root.path())?;
    Ok((c, sh))
}
fn check_contained(joined: &Path, canon: &Path, sh: &Shield) -> Result<()> {
    require(tools::path_contained(joined, canon, sh, true))
}
fn env_path(path: &str) -> bool {
    path.split(['/', '\\', '=']).any(|part| {
        part.get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case(".env"))
    })
}

fn check_link_path(path: &Path, link: &agent::live::LinkedNativeRoot, dot: bool) -> Result<Shield> {
    use std::{
        fs::File,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    let fd = File::options()
        .read(true)
        .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW)
        .open(&link.root)?;
    let m = fd.metadata()?;
    require((m.dev(), m.ino()) == link.identity && link.root.canonicalize()? == link.root)?;
    let shield = crate::p2::shield(&fd)?;
    let rel = path
        .strip_prefix(&link.root)
        .map_err(|_| Error::Denied)?
        .to_str()
        .ok_or(Error::Denied)?;
    if rel.is_empty() {
        require(dot)?;
    } else {
        require(!env_path(rel) && !tools::is_protected_workspace_metadata_path(rel))?;
        let target = super::super::validate_safe_rel_path(&link.root, rel)?;
        check_contained(&target, &link.root, &shield)?;
        require(
            !target
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.nlink() != 1),
        )?;
        tools::check_ancestors_and_file(&shield, rel, target.is_dir())
            .map_err(|_| Error::Denied)?;
    }
    Ok(shield)
}
pub(super) fn bound_path(
    raw: &str,
    root: &Root,
    links: &[agent::live::LinkedNativeRoot],
    write: bool,
    dot: bool,
    skill: bool,
) -> Result<Option<String>> {
    use std::os::unix::fs::MetadataExt;
    let path = Path::new(raw);
    if let Some(link) = links.iter().find(|l| path.starts_with(&l.root)) {
        require(!write || !link.read_only)?;
        check_link_path(path, link, dot && !write)?;
        return Ok(Some(raw.to_owned()));
    }
    if write {
        let mapped = workspace_alias(raw, root)?;
        let rel = skill_relative(&mapped, root)?;
        if skill && core::privacy_shield::is_safe_workspace_skill_path(rel, false) {
            root.check_skill_target(rel)?;
            return Ok(Some(rel.into()));
        }
        let target = validate_path(raw, root, dot)?;
        if let Some(rel) = &target {
            require(
                !root
                    .path()
                    .join(rel)
                    .symlink_metadata()
                    .is_ok_and(|m| !m.is_file() || m.nlink() > 1),
            )?;
        }
        Ok(target)
    } else {
        validate_read_path(raw, root, dot)
    }
}

fn skill_relative<'a>(raw: &'a str, root: &Root) -> Result<&'a str> {
    let rel = if Path::new(raw).is_absolute() {
        raw.strip_prefix(root.path().to_str().ok_or(Error::Denied)?)
            .and_then(|r| r.strip_prefix('/'))
            .unwrap_or(raw)
    } else {
        raw
    };
    Ok(rel.strip_prefix("./").unwrap_or(rel))
}

fn validate_read_path(raw: &str, root: &Root, dot: bool) -> Result<Option<String>> {
    let mapped = workspace_alias(raw, root)?;
    let rel = skill_relative(&mapped, root)?;
    if core::privacy_shield::is_safe_workspace_skill_path(rel, false) {
        let (_, shield) = root_healthy(root)?;
        root.read_skill(rel, &shield).map_err(|_| Error::Denied)?;
        return Ok(Some(rel.to_owned()));
    }
    validate_path(raw, root, dot)
}
fn validate_path(raw: &str, root: &Root, dot: bool) -> Result<Option<String>> {
    require(!raw.is_empty() && !raw.chars().any(char::is_control))?;
    let mapped = workspace_alias(raw, root)?;
    let raw = mapped.as_ref();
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
    require(!tools::is_protected_workspace_metadata_path(rel))?;
    let bad = rel.split('/').any(|s| s.is_empty() || s.starts_with('.'));
    require(!rel.is_empty() && rel.len() <= 240 && !rel.chars().any(char::is_control) && !bad)?;
    let j = super::super::validate_safe_rel_path(&c, rel)?;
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
    #[test]
    fn v44_agy_envelope_preserves_one_authorized_input() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let mut red = Red::new();
        red.register_canary("secret-marker");
        let meta = json!({"antigravity":{"autoReview":{"mode":"auto","decision":"allow","trigger":{"type":"edit","detail":"safe"}}}});
        let parse = |kind: &str, name: &str, args: Value| json!({"_meta":meta,"toolCall":{"_meta":meta,"kind":kind,"name":name,"toolCallId":"a","sessionUpdate":"tool_call","rawInput":args,"args":args}});
        let op = |r: &Value| Operation::parse(r, &root, &red, true, true);
        for (name, params) in [
            ("group_list_members", json!({})),
            ("group_list_tasks", json!({})),
            ("group_create_task", json!({"title":"Build"})),
            (
                "group_delegate_bot",
                json!({"task_id":"a","target_bot_id":"b","instruction":"Go"}),
            ),
            ("group_update_task", json!({"task_id":"a","rev":1})),
            ("hex_session_rotate", json!({"scope":"single_bot"})),
            ("hex_session_policy_set", json!({"threshold_pct":70})),
        ] {
            let tool = format!("mcp__ade__{name}");
            let mut r = parse("other", &tool, params);
            assert!(matches!(op(&r), Ok(Operation::Read(_))), "{name}");
            r["toolCall"]["args"]["extra"] = json!(true);
            assert!(op(&r).is_err());
            r["toolCall"]["rawInput"]["extra"] = json!(true);
            assert!(op(&r).is_err());
        }
        for name in [
            "mcp__unknown__group_list_tasks",
            "mcp__ade__apply_patch",
            "mcp__ade__group_delete_task",
        ] {
            assert!(op(&parse("other", name, json!({}))).is_err());
        }
        assert!(
            op(&parse(
                "other",
                "mcp__ade__group_create_task",
                json!({"title":"x","linked_rel_paths":["secret-marker"]})
            ))
            .is_err()
        );
        let edit = parse(
            "edit",
            "write_to_file",
            json!({"targetFile":"ok","codeContent":"ok","Classification":"code","Importance":1,"TargetLintErrorIds":["a"]}),
        );
        assert!(matches!(op(&edit),Ok(Operation::DirectWrite(p,_,false)) if p==["ok"]));
        let cmd = parse(
            "execute",
            "run_command",
            json!({"commandLine":"ls","RunPersistent":false,"BypassSandbox":false,"RequestedTerminalID":"term","SandboxAllocationID":""}),
        );
        assert!(op(&cmd).is_ok());
        for (key, v) in [
            ("SandboxAllocationID", json!("id")),
            ("BypassSandbox", json!(true)),
            ("CommandLine", json!("rm x")),
            ("RunPersistent", json!(1)),
        ] {
            let mut r = cmd.clone();
            for k in ["args", "rawInput"] {
                r["toolCall"][k][key] = v.clone();
            }
            assert!(op(&r).is_err());
        }
        for (key, v) in [
            ("targetFile", json!(".hexagon/hooks.json")),
            ("target_file", json!("other")),
            ("ArtifactMetadata", json!({})),
            ("TargetLintErrorIds", json!(["secret-marker"])),
        ] {
            let mut r = edit.clone();
            for k in ["args", "rawInput"] {
                r["toolCall"][k][key] = v.clone();
            }
            assert!(op(&r).is_err());
        }
        for key in ["detail", "extra"] {
            let mut r = edit.clone();
            r["_meta"]["antigravity"]["autoReview"]["trigger"][key] = json!(if key == "detail" {
                "secret-marker"
            } else {
                "extra"
            });
            assert!(op(&r).is_err());
        }
        TestRunner::new(ProptestConfig {
            cases: 128,
            rng_seed: RngSeed::Fixed(0x4401),
            failure_persistence: None,
            ..Default::default()
        })
        .run(&("[a-z]{1,20}", any::<bool>()), |(suffix, is_cmd)| {
            let mut r = if is_cmd { cmd.clone() } else { edit.clone() };
            r["toolCall"]["args"][if is_cmd { "commandLine" } else { "targetFile" }] =
                json!(format!("different-{suffix}"));
            prop_assert!(op(&r).is_err());
            Ok(())
        })
        .map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(())
    }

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
    fn inv_v46_agy_command_and_read_fields() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let run = |args: Value| {
            let request = json!({"toolCall":{"kind":"execute","name":"run_command","rawInput":args,
                "_meta":{"antigravity":{"autoReview":{"mode":"auto","decision":"allow","trigger":{"type":"command"}}}}}});
            Operation::parse(&request, &root, &Red::new(), true, true)
        };
        for cmd in [
            "sed -i '' '/白石/s/白石/红石/' 路书.txt",
            "sed -E -i '' -e 's/白石//g' -e 's/红+/青/' 路书.txt",
        ] {
            assert!(matches!(
                run(json!({"CommandLine":cmd,"SandboxAllocationID":"","IsDaemon":false})),
                Ok(Operation::DirectCommand(..))
            ));
        }
        for key in [
            "RunPersistent",
            "IsDaemon",
            "BypassSandbox",
            "ArtifactMetadata",
        ] {
            assert!(run(json!({"CommandLine":"pwd",(key):true})).is_err());
        }
        assert!(run(json!({"CommandLine":"pwd","SandboxAllocationID":"x"})).is_err());
        for cmd in [
            "sed -i '' 's/x/y/e' file",
            "sed -i '' 's/x/y/w out' file",
            "sed -i '' 's/x//g' .env",
            "sed -i '' 's/x//g' .envlocal",
            "sed -i '' 's/x//g' /outside",
            "python3 -c 'print(1)'",
            "sed -i '' 's/x/y/W out' file",
            "sed -i '' '/x/r file' file",
            "sed -i '' 's/x/y/;e' file",
            "sed -i '' 's/x/$(pwd)/' file",
            "node -e 'x'",
            "perl -e 'x'",
        ] {
            assert!(run(json!({"CommandLine":cmd})).is_err(), "{cmd}");
        }
        let read = |input: Value| parse_acp_read(&input, &[], &root, true, &[]);
        read(
            json!({"Path":"路书.txt","ContentOffset":0,"Pattern":null,"StartLine":null,
            "EndLine":null,"ByteOffset":null,"ImageOptions":{},"VideoOptions":null}),
        )?;
        for input in [
            json!({"Path":"a","ArtifactMetadata":null}),
            json!({"Path":"a","ImageOptions":{"path":"x"}}),
        ] {
            assert!(read(input).is_err());
        }
        let path = ".hexagon/skills/山泉便签/SKILL.md";
        for raw in [
            format!("./{path}"),
            root.path()
                .join(path)
                .to_string_lossy()
                .replacen("/private/tmp/", "/tmp/", 1),
        ] {
            assert_eq!(
                bound_path(&raw, &root, &[], true, false, true)?.as_deref(),
                Some(path)
            );
        }
        assert!(bound_path(&format!("././{path}"), &root, &[], true, false, true).is_err());
        Ok(())
    }

    #[test]
    fn inv_d57_03_codex_binds_each_inspection_and_cwd() -> Result<()> {
        use std::os::unix::fs::{MetadataExt, symlink};
        let (_main, root) = fixture()?;
        let (_rw, rw) = fixture()?;
        let (_ro, ro) = fixture()?;
        let (_other, other) = fixture()?;
        let link = |dir: &Root, read_only: bool| -> Result<_> {
            let meta = dir.path().metadata()?;
            Ok(agent::live::LinkedNativeRoot {
                root: dir.path().to_owned(),
                identity: (meta.dev(), meta.ino()),
                alias: if read_only { "ro" } else { "rw" }.into(),
                read_only,
            })
        };
        let links = [link(&rw, false)?, link(&ro, true)?];
        let red = Red::new();
        let ctx = ParseCtx {
            root: &root,
            linked_roots: &links,
            red: &red,
            skill: false,
            shell: true,
        };
        let parse = |cmd: &str, cwd: &Path, declared: &Path| {
            let item = json!({"command":cmd,"cwd":cwd,
                "commandActions":[{"type":"listFiles","path":declared}]});
            ctx.parse_codex("commandExecution", &item, &item)
        };
        let dot = Path::new(".");
        for dir in [root.path(), rw.path(), ro.path()] {
            std::fs::create_dir(dir.join("src"))?;
            symlink(other.path(), dir.join("escape"))?;
            for cmd in [
                "ls",
                "/bin/ls -la",
                "find",
                "rg --files",
                "tree",
                "/usr/bin/stat",
            ] {
                for (base, target) in [(root.path(), dir), (dir, dot)] {
                    let cmd = format!("{cmd} {}", target.display());
                    assert!(
                        matches!(parse(&cmd, base, target), Ok(Operation::Read(_))),
                        "{cmd}"
                    );
                }
            }
            for cmd in ["ls | head", "ls . && find src | head", "tree src; stat src"] {
                assert!(
                    matches!(parse(cmd, dir, dot), Ok(Operation::Read(_))),
                    "{cmd}"
                );
            }
            std::fs::write(dir.join("data"), "value")?;
            std::fs::hard_link(dir.join("data"), dir.join("hardlink"))?;
            for path in [
                ".env",
                ".git/config",
                ".hexagon/hooks.json",
                "escape/file",
                "../file",
            ] {
                assert!(parse(&format!("cat {path}"), dir, dot).is_err());
                assert!(parse(&format!("echo x > {path}"), dir, dot).is_err());
                assert!(parse("ls", dir, Path::new(path)).is_err());
                assert!(parse("pwd", &dir.join(path), dot).is_err());
            }
            assert!(parse("cat hardlink", dir, dot).is_err());
            assert!(parse("pwd", &dir.join("escape"), dot).is_err());
            assert_eq!(parse("echo ok > out", dir, dot).is_ok(), dir != ro.path());
        }
        let rw_dir = rw.path().display();
        let ro_dir = ro.path().display();
        let read = format!("ls {ro_dir} | head && /bin/ls {rw_dir}");
        assert!(matches!(
            parse(&read, root.path(), dot)?,
            Operation::Read(_)
        ));
        let Operation::Read(paths) = parse("ls src", ro.path(), Path::new("src"))? else {
            return Err(Error::Invalid);
        };
        assert!(paths.iter().any(|p| Path::new(p) == ro.path().join("src")));
        for cmd in [
            format!("cd {rw_dir}"),
            format!("cd {rw_dir} && echo ok > out"),
            format!("echo ok > {rw_dir}/out"),
            format!("ls {ro_dir} && echo ok > {rw_dir}/out"),
        ] {
            assert!(matches!(
                parse(&cmd, root.path(), dot)?,
                Operation::DirectCommand(..)
            ));
        }
        for cmd in [
            format!("cd {ro_dir} && touch x"),
            format!("ls {ro_dir} && touch {ro_dir}/new"),
            format!("ls {rw_dir} | tee {ro_dir}/new"),
            format!("find {ro_dir} -delete"),
            format!("ls > {rw_dir}"),
            format!("tree -o{ro_dir}/out ."),
            format!("ls {}", other.path().display()),
            format!("cd {rw_dir} && echo x > escape/out"),
        ] {
            assert!(parse(&cmd, root.path(), dot).is_err(), "{cmd}");
        }
        assert!(parse("ls", other.path(), dot).is_err());
        assert!(parse("ls", root.path(), other.path()).is_err());
        assert!(parse("ls", root.path(), Path::new("$UNKNOWN")).is_err());
        assert!(parse("tree -oout .", ro.path(), dot).is_err());
        std::fs::write(ro.path().join(".hexignore"), "hidden.txt\n")?;
        assert!(parse("cat hidden.txt", ro.path(), dot).is_err());
        assert!(parse("ls", ro.path(), Path::new("hidden.txt")).is_err());
        assert!(matches!(
            parse("cat hidden.txt", rw.path(), dot)?,
            Operation::Read(_)
        ));
        let item = json!({"command":"touch file","cwd":ro.path()});
        assert!(
            ctx.parse_codex("commandExecution", &item, &json!({"cwd":rw.path()}))
                .is_err()
        );
        TestRunner::new(ProptestConfig {
            cases: 128,
            rng_seed: RngSeed::Fixed(0x451d57),
            failure_persistence: None,
            ..Default::default()
        })
        .run(&("[a-z]{1,12}", 0..4usize), |(leaf, i)| {
            let op = ["ls >", "ls >>", "ls | tee", "stat . && rm"][i];
            let cmd = format!("{op} {ro_dir}/{leaf}");
            prop_assert!(parse(&cmd, root.path(), dot).is_err());
            Ok(())
        })
        .map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(())
    }

    #[test]
    fn v45_linked_paths_and_skill_preflight() -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let (_tmp, root) = fixture()?;
        let (_linked, other) = fixture()?;
        let meta = other.path().metadata()?;
        let mut link = agent::live::LinkedNativeRoot {
            root: other.path().to_owned(),
            identity: (meta.dev(), meta.ino()),
            alias: "docs".into(),
            read_only: true,
        };
        let raw = other.path().join("new/file.txt");
        let raw = raw.to_str().ok_or(Error::Invalid)?;
        let links = std::slice::from_ref(&link);
        let loc = json!([{"path":"ok.txt"},{"path":raw}]);
        let input = json!({"SearchDirectory":".","Includes":["*.rs"],"MatchPerLine":true,"AllowMultiline":false,"Excludes":[],"MaxDepth":4,"Type":"file","FullPath":true,"Extensions":["rs"]});
        assert!(
            matches!(parse_acp_read(&input,loc.as_array().ok_or(Error::Invalid)?,&root,true,links)?,Operation::Read(paths) if paths.len()==2)
        );
        assert!(bound_path(raw, &root, links, true, false, false).is_err());
        recheck_direct_command_inner("echo hi > file.txt", None, &root, links)?;
        assert!(
            recheck_direct_command_inner(&format!("echo hi > {raw}"), None, &root, links).is_err()
        );
        link.read_only = false;
        bound_path(raw, &root, std::slice::from_ref(&link), true, false, false)?;
        link.identity.1 += 1;
        assert!(bound_path(raw, &root, &[link], true, false, false).is_err());
        let target = ".hexagon/skills/demo/SKILL.md";
        bound_path(target, &root, &[], true, false, true)?;
        assert!(!root.path().join(".hexagon").exists());
        for bad in [
            ".git/config",
            ".env",
            ".env.local",
            ".hexagon/hooks.json",
            ".hexagon/mcp.json",
        ] {
            assert!(bound_path(bad, &root, &[], true, false, true).is_err());
        }
        Ok(())
    }

    #[test]
    fn v44_direct_command_operands_are_checked() -> Result<()> {
        let (_tmp, root) = fixture()?;
        std::fs::write(root.path().join("README.md"), "initial readme\n")?;
        std::fs::write(root.path().join("multi.txt"), "line 03\nline 17\n")?;
        // Preserve the original ADE requests as privacy negatives, including the inline script.
        for command in [
            "printf 'shell-modified\\n' > README.md && printf 'from-shell\\n' > shell_file.txt && /usr/bin/python3 -c 'p=\"multi.txt\"; s=open(p).read().replace(\"line 03\",\"SHELL_HUNK_A\").replace(\"line 17\",\"SHELL_HUNK_B\"); open(p,\"w\").write(s)'",
            "printf 'shell write\\n' > shell.txt",
        ] {
            assert!(recheck_direct_command(command, None, &root).is_err());
        }
        for command in [
            "printf '%s\\n' shell-modified > README.md",
            "printf '%s\\n' 'shell write' > shell.txt",
        ] {
            recheck_direct_command(command, None, &root)?;
        }
        Ok(())
    }

    #[test]
    fn callback_paths_and_ade_ask_have_exact_scope() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let path = root.path();
        std::fs::create_dir(path.join("real"))?;
        std::fs::write(path.join(".hexignore"), "real/new.txt\n")?;
        std::os::unix::fs::symlink(path.join("real"), path.join("alias"))?;
        assert!(recheck_direct_command("cat alias/new.txt", None, &root).is_err());
        assert!(!tools::mcp_input_allowed(
            &root,
            &json!({"alias/new.txt":"x"})
        ));
        assert!(!tools::mcp_input_allowed(
            &root,
            &json!({"x":["alias/new.txt"]})
        ));
        std::fs::remove_file(path.join("alias"))?;
        std::os::unix::fs::symlink(path.parent().ok_or(Error::Invalid)?, path.join("alias"))?;
        assert!(recheck_direct_command("cat alias/uncreated/leaf", None, &root).is_err());
        let read = json!({"tool_name":"Read","input":{"file_path":"safe.txt","path":"second.txt"}});
        assert!(
            matches!(Operation::parse(&read,&root,&Red::new(),true,true)?,Operation::Read(paths) if paths==["safe.txt","second.txt"])
        );
        let r = json!({"tool_name":"mcp__ade__ask_question","input":{"questions":[{"question_id":"one","header":"test","prompt":"test","options":[{"option_id":"a","label":"A"},{"option_id":"b","label":"B"}]}]}});
        assert!(parse_unbound_session_control_mcp(&r, &Red::new())?.is_some());
        let mut extra = r.clone();
        extra["grantRoot"] = json!("/");
        assert!(parse_unbound_session_control_mcp(&extra, &Red::new()).is_err());
        extra["tool_name"] = json!("mcp__ade__ask_question_more");
        assert!(parse_unbound_session_control_mcp(&extra, &Red::new())?.is_none());
        Ok(())
    }

    #[test]
    fn inv_df1_02_read_only_skill_paths() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let path = ".hexagon/skills/demo/SKILL.md";
        let file = root.path().join(path);
        std::fs::create_dir_all(root.path().join(".hexagon/skills/demo"))?;
        std::fs::write(&file, "safe text")?;
        let parse = |r: Value, direct| Operation::parse(&r, &root, &Red::new(), direct, true);
        let read = |p: &str| json!({"tool_name":"Read","input":{"file_path":p}});
        let codex = |cmd: &str, p: &str| json!({"item":{"type":"commandExecution","command":cmd,"commandActions":[{"type":"read","path":p}]}});
        let check = |request: Value, direct| -> Result<()> {
            let Operation::Read(paths) = parse(request, direct)? else {
                return Err(Error::Invalid);
            };
            assert_eq!(paths, [path]);
            recheck_read_paths(&paths, &root)
        };
        for direct in [true, false] {
            check(read(path), direct)?;
            check(
                json!({"toolCall":{"kind":"read","rawInput":{"path":path}}}),
                direct,
            )?;
            check(
                json!({"tool_name":"Read","input":{"file_path":path,"path":file}}),
                direct,
            )?;
            for blocked in [
                ".hexagon/hooks.json",
                ".hexagon/v2/main.sqlite",
                "~/.hexagon/skills/demo/SKILL.md",
                ".hexagon/skills/../SKILL.md",
                ".hexagon/skills/demo/README.md",
                ".hexagon/skills/a.b/SKILL.md",
            ] {
                assert!(parse(read(blocked), direct).is_err(), "{blocked}");
            }
            for key in [
                "file_path",
                "path",
                if direct { "file" } else { "Path" },
                if direct { "directory" } else { "FilePath" },
            ] {
                check(json!({"tool_name":"Read","input":{(key):path}}), direct)?;
                let other = if key == "file_path" {
                    "path"
                } else {
                    "file_path"
                };
                for value in [json!("other.txt"), json!(".hexagon/hooks.json"), json!(42)] {
                    assert!(
                        parse(
                            json!({"tool_name":"Read","input":{(other):path,(key):value}}),
                            direct
                        )
                        .is_err()
                    );
                }
            }
            assert!(
                parse(
                    json!({"tool_name":"Write","input":{"file_path":path,"content":"bad"}}),
                    direct
                )
                .is_err()
            );
        }
        for cmd in ["cat", "head", "tail", "wc", "nl"] {
            check(codex(&format!("{cmd} {path}"), path), true)?;
        }
        for cmd in [
            format!("cat {path} > out"),
            format!("cat {path} | wc"),
            format!("sh {path}"),
            format!("cat -n {path}"),
        ] {
            assert!(parse(codex(&cmd, path), true).is_err(), "{cmd}");
        }
        let cmd = format!("cat {path}");
        assert!(parse(codex(&cmd, "other.txt"), true).is_err());
        assert!(parse(codex("cat ordinary", path), true).is_err());
        for params in [
            json!({"grantRoot":root.path()}),
            json!({"approvalId":"sub","command":"cat ordinary","commandActions":[{"type":"read","path":path}]}),
            json!({"cwd":".hexagon"}),
            json!({"commandActions":[{"type":"read","path":"other.txt"}]}),
        ] {
            let mut request = codex(&cmd, path);
            request["request"] = json!({"params":params});
            assert!(parse(request, true).is_err());
        }
        for request in [
            json!({"tool_name":"Bash","input":{"command":"pwd","cmd":format!("sh {path}")}}),
            json!({"toolCall":{"kind":"execute","rawInput":{"command":cmd}}}),
            json!({"toolCall":{"kind":"edit","rawInput":{"path":path,"content":"bad"}}}),
            json!({"item":{"type":"fileChange","changes":[{"path":path,"kind":{"type":"add"}}]}}),
        ] {
            assert!(parse(request, true).is_err());
        }
        assert!(recheck_direct_paths(&[path.into()], &root, root.path(), &[], true).is_err());
        assert!(
            recheck_direct_command(&format!("cat >{path} <<'EOF'\na\nEOF"), None, &root).is_err()
        );
        assert!(recheck_direct_command(&format!("echo x > {path}"), None, &root).is_err());
        assert!(tools::fs_tools::read_file_at_root(&root, &json!({"rel_path":path}), &[]).is_ok());
        std::fs::write(root.path().join(".hexignore"), "skills/")?;
        assert!(parse(read(path), true).is_err());
        assert!(recheck_read_paths(&[path.into()], &root).is_err());
        std::fs::remove_file(root.path().join(".hexignore"))?;
        std::fs::hard_link(&file, root.path().join("other"))?;
        assert!(parse(read(path), true).is_err());
        assert!(validate_read_path(path, &root, false).is_err());
        std::fs::remove_file(&file)?;
        std::os::unix::fs::symlink("/private/tmp", &file)?;
        assert!(parse(read(path), true).is_err());
        assert!(recheck_read_paths(&[path.into()], &root).is_err());
        Ok(())
    }

    #[test]
    fn inv_df1_04_batch_approval_summary_lists_multiple_paths() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let changes = json!([{"path":"old.rs","kind":{"type":"update","move_path":"new.rs"}},
            {"path":"public/页面.js","kind":{"type":"add"}},{"path":"new.rs","kind":{"type":"delete"}}]);
        let req = json!({"item":{"type":"fileChange","changes":changes}});
        let Operation::DirectWrite(paths, summary, true) =
            Operation::parse(&req, &root, &Red::new(), true, true)?
        else {
            return Err(Error::Invalid);
        };
        assert_eq!(paths, ["old.rs", "new.rs", "public/页面.js"]);
        assert_eq!(summary, "old.rs, new.rs, public/页面.js");
        Ok(())
    }

    #[test]
    fn conflicting_read_aliases_and_hidden_writes_are_denied() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let parse = |req: Value, direct| Operation::parse(&req, &root, &Red::new(), direct, true);
        assert!(
            parse(
                json!({"tool_name":"Read","input":{"path":"one","FilePath":"two"}}),
                false
            )
            .is_err()
        );
        for direct in [true, false] {
            let req = json!({"tool_name":"Write","input":{"file_path":"safe.txt","path":".hexagon/hooks.json","content":"bad"}});
            assert!(parse(req, direct).is_err());
        }
        let req = json!({"item":{"type":"commandExecution","command":"cat first.txt second.txt","commandActions":[{"type":"read","path":"third.txt"}]}});
        let Operation::Read(paths) = parse(req, true)? else {
            return Err(Error::Invalid);
        };
        assert_eq!(paths, ["first.txt", "second.txt", "third.txt"]);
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
    fn v45_quoted_pipeline_format_does_not_grant_arbitrary_escape() -> Result<()> {
        let (_tmp, root) = fixture()?;
        for literal in [r"alpha\nbeta", "x", "slow", "bad", "noroute", "cancel-me"] {
            let sink = if literal == "x" { "cat" } else { "head -n 1" };
            let old = format!(r"printf '{literal}\n' | {sink}");
            assert!(recheck_direct_command(&old, None, &root).is_err());
            let words = literal.replace(r"\n", " ");
            recheck_direct_command(&format!(r"printf '%s\n' {words} | {sink}"), None, &root)?;
        }
        Ok(())
    }

    #[test]
    fn v43_direct_literals_do_not_exempt_file_operands() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let red = Red::new();
        let ctx = ParseCtx {
            root: &root,
            red: &red,
            shell: true,
            linked_roots: &[],
            skill: false,
        };
        let parse = |cmd: &str| {
            let item = json!({"command":cmd,"cwd":root.path()});
            ctx.parse_codex("commandExecution", &item, &item)
        };
        for cmd in [
            r"printf '%s\n' done > out.txt",
            r"printf 'bytes=%s\n' 8",
            "sed -i '' 's/foo//g' README.md",
            "rg -q 'http://www.w3.org/2000/svg' index.html",
        ] {
            assert_eq!(parse(cmd)?.risk(), Risk::CommandExec, "{cmd}");
        }
        for cmd in [
            r"cat '%s\n'",
            r"printf '%s\n' ok > '%s\n'",
            r"printf '%s\n' ok && cat '%s\n'",
            r"printf '%s\n' ok > .hexagon/skills/a",
            "sed -f 's/foo//g' README.md",
            "sed -i '' 's/foo//ge' README.md",
            "sed -i '' 's/foo//w .env' README.md",
            "sed -i '' 's/foo//g' .git/config",
            "rg -f 'http://example.org/a' index.html",
            "rg -q 'http://example.org/a' .env",
            "rg -q foo 'http://example.org/a'",
            "rg -q 'http://example.org/a' --file 'http://example.org/a'",
        ] {
            assert!(parse(cmd).is_err(), "{cmd}");
        }
        Ok(())
    }

    #[test]
    fn v43_acp_validates_all_locations_and_nested_fields() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let parse = |tc: Value| {
            Operation::parse(
                &json!({"toolCall":tc,"_meta":{}}),
                &root,
                &Red::new(),
                true,
                true,
            )
        };
        let mut batch = json!({"kind":"edit","locations":[],"content":[],"rawInput":null});
        for (name, raw) in [
            ("write_file", json!({"file_path":"a.txt","content":"ok"})),
            (
                "write_to_file",
                json!({"TargetFile":"a.txt","CodeContent":"ok","Append":false,"EmptyFile":false}),
            ),
            (
                "replace_file_content",
                json!({"AbsolutePath":"a.txt","TargetContent":"a","ReplacementContent":"b","StartLine":1,"EndLine":2,"AllowMultiple":false}),
            ),
            (
                "multi_replace_file_content",
                json!({"TargetFile":"a.txt","ReplacementChunks":[{"TargetContent":"a","ReplacementContent":"b"}]}),
            ),
        ] {
            let input = json!({"kind":"edit","title":name,"rawInput":raw,"locations":[{"path":"a.txt","line":null}],"_meta":{"toolName":name}});
            assert!(
                matches!(parse(input),Ok(Operation::DirectWrite(paths,_,false)) if paths==["a.txt"])
            );
        }
        let mut red = Red::new();
        red.register_canary("fixture-marker");
        let text = json!({"toolCall":{"kind":"edit","rawInput":{"TargetFile":"a.txt"},"content":[{"type":"content","content":{"type":"text","text":"fixture-marker"}}]}});
        assert!(Operation::parse(&text, &root, &red, true, true).is_err());
        for i in 0..8 {
            let p = format!("file-{i}.txt");
            batch["locations"]
                .as_array_mut()
                .ok_or(Error::Invalid)?
                .push(json!({"path":p,"line":null}));
            batch["content"]
                .as_array_mut()
                .ok_or(Error::Invalid)?
                .push(json!({"type":"diff","path":p,"newText":"ok"}));
        }
        let Operation::DirectWrite(paths, summary, false) = parse(batch.clone())? else {
            return Err(Error::Invalid);
        };
        assert_eq!(paths.len(), 8);
        assert_eq!(summary, paths.join(", "));
        let mut runner = TestRunner::new(ProptestConfig {
            cases: 128,
            rng_seed: RngSeed::Fixed(0x4303),
            failure_persistence: None,
            ..Default::default()
        });
        runner
            .run(
                &(
                    0..8usize,
                    any::<bool>(),
                    prop::sample::select(vec![
                        "../out",
                        ".hexagon/skills/a/SKILL.md",
                        ".git/config",
                        "/tmp/out",
                        ".env",
                    ]),
                ),
                |(i, loc, bad)| {
                    let mut v = batch.clone();
                    v[if loc { "locations" } else { "content" }][i]["path"] = json!(bad);
                    prop_assert!(parse(v).is_err());
                    Ok(())
                },
            )
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let cmd = json!({"kind":"execute","rawInput":{"CommandLine":"ls -la","Cwd":".","WaitMsBeforeAsync":50,"NotificationTimeoutSeconds":1,"timeout_ms":5000,"SafeToAutoRun":true,"IsDaemon":false,"Blocking":true,"toolSummary":"list","description":"list","Description":"list"}});
        assert!(parse(cmd.clone()).is_ok());
        for key in [
            "env",
            "Env",
            "grantRoot",
            "additionalPermissions",
            "Path",
            "networkApprovalContext",
        ] {
            let mut v = cmd.clone();
            v["rawInput"][key] = json!({"k":"v"});
            assert!(parse(v).is_err());
            let mut v = json!({"kind":"edit","rawInput":{"TargetFile":"a.txt","ReplacementChunks":[{"TargetContent":"a","ReplacementContent":"b"}]}});
            v["rawInput"]["ReplacementChunks"][0][key] = json!("x");
            assert!(parse(v.clone()).is_err());
            v["rawInput"]["ReplacementChunks"][0]["type"] = json!("content");
            assert!(parse(v).is_err());
        }
        assert!(parse(json!({"kind":"read","rawInput":{"AbsolutePath":"ok.txt","StartLine":1,"EndLine":3,"ByteOffset":0,"Query":"x","Pattern":"x"}})).is_ok());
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
            prop_assert!(matches!(parse(&request),Ok(Operation::Read(_))));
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
