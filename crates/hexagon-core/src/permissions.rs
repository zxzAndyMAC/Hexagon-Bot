//! Permission guards, remembered owner grants and project approval modes.
//! Builtin denies, credentials and role ownership always win. Safety-net
//! operations always require the owner. Restricted is the project default;
//! assisted/broad release only actions with host-verifiable contracts.
//! Coordination autonomy is independent and cannot bypass this pipeline.

use crate::db::Db;
use crate::orchestra::PackDef;
use crate::push_class::PushClass;
use crate::tools::{glob_match, Tool, ToolContext};
use serde_json::Value;

/// 一次判定里的推送分类（ticket 33 S8 / P1，2026-10-25 批次审查）：判定入口带上调用方仓库（`ctx.repo_root`）
/// 分类一次，结果传给安全网 / 记忆匹配 / 推送卡 / 诊断——原先这四处各自从命令字节重分类，有了仓库解析
/// （隐式目标推送，#13 负责人裁决 A）后各处结论还可能不一致。`repo = None` = 无仓库上下文（偏安全网）。
pub fn push_class_of(tool: &str, input: &Value, repo: Option<&std::path::Path>) -> PushClass {
    if tool != "bash" {
        return PushClass::NotPush;
    }
    crate::push_class::classify_in(input["cmd"].as_str().unwrap_or(""), repo)
}

fn ordinary(push: &PushClass) -> Option<&crate::push_class::PushTarget> {
    match push {
        PushClass::Ordinary(t) => Some(t),
        _ => None,
    }
}

#[derive(Debug, PartialEq)]
pub enum Decision {
    /// 放行（含记忆命中）
    Allow { via: AllowVia },
    /// 转必问
    Ask { reason: String, safety_net: bool },
    /// 拒绝
    Deny { reason: String, layer: &'static str },
}

/// 守卫判定闭集（rsi-research 票 05 裁决器不对称）：
/// 守卫只允许产出三值——拒止、转人工、无意见。**类型层不存在
/// force-allow**：放行只能来自记忆命中/类级默认（机械层）或负责人
/// 裁决（人），守卫想说「没问题」只能 Pass 把判定上推。
/// 代价模型：守卫错放 = 一次未审副作用；多转人工 = 多一张卡。
/// 实现偏向后者——所有存疑路径归 ReferHuman 或 Deny。
enum GuardVerdict {
    /// 终局拒止
    Deny { reason: String, layer: &'static str },
    /// 不担保,转必问卡
    ReferHuman { reason: String, safety_net: bool },
    /// 本守卫无意见（不等于放行）
    Pass,
}

impl GuardVerdict {
    fn into_decision(self) -> Option<Decision> {
        match self {
            Self::Pass => None,
            Self::Deny { reason, layer } => Some(Decision::Deny { reason, layer }),
            Self::ReferHuman { reason, safety_net } => Some(Decision::Ask { reason, safety_net }),
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum AllowVia {
    /// 无规则命中、非安全网、非必问类工具（如仓内读）
    Default,
    /// 形状化记忆命中
    Remembered { shape: String, scope: String },
    /// Host-classified action permitted by the project's current approval mode.
    ApprovalMode {
        mode: crate::approval_mode::ApprovalMode,
    },
    /// Test3/14: a broad-access project command run under the host deletion
    /// fence, offline, in the role's write scope (see sandbox::fenced_exec_spec).
    FencedExec,
}

/// Owner Q3: safety-net commands and paths always require owner confirmation,
/// in every approval mode. They can never become remembered grants.
pub fn is_safety_net(tool: &str, input: &Value) -> Option<&'static str> {
    is_safety_net_with(tool, input, &push_class_of(tool, input, None))
}

/// [`is_safety_net`] with the decision's push classification passed in (ticket 33 S8 / P1).
pub fn is_safety_net_with(tool: &str, input: &Value, push: &PushClass) -> Option<&'static str> {
    // Owner Q3/Q6: arbitrary host shell and existing-file replacement never
    // become remembered blanket host authority, even in Broad mode.
    if tool == "host_bash" {
        return Some("host command");
    }
    if tool == "host_fs_write" && input.get("expected_sha256").is_some() {
        return Some("external file replacement");
    }
    // Managed-followups ticket 02 (ADR0087): moving a local item to the
    // Trash is a deletion — it asks in every mode and never becomes a
    // remembered rule; under delegation the delegated decision answers it.
    if tool == "host_fs_trash" {
        return Some("external deletion to Trash");
    }
    match tool {
        // Owner Q3/Q6/Q15 + desktop ticket 07: pixels and model descriptions
        // cannot attest publishing, deletion, payment or role write ownership.
        // False negative costs a card; false positive spends an unreviewed
        // desktop side effect. No mode or remembered rule may waive this gate.
        // Issue19: creating/closing even an isolated browser is a side effect;
        // lifecycle support must not waive the existing per-action approval.
        "browser_session" if input["op"].as_str() != Some("status") => {
            Some("browser session lifecycle")
        }
        "computer_action" | "browser_action" => {
            Some("desktop action with unverified external effects")
        }
        "bash" => bash_safety_net(input, push),
        "fs_write" | "fs_patch" | "artifact_write" => {
            let p = input["path"].as_str().unwrap_or("");
            if p == "." || p == "/" || p.starts_with(".git/") || p == ".git" {
                Some("git internals / repo root")
            } else {
                None
            }
        }
        // 未来工具名的占位：基线合入与远程发布工具天生安全网
        "git_baseline_merge" => Some("baseline merge"),
        "remote_publish" => Some("remote publish"),
        _ => None,
    }
}

/// `bash` 命令子串 → 安全网标签（按序取第一个命中）。
const BASH_SAFETY_NET_PATTERNS: &[(&str, &str)] = &[
    ("git merge", "baseline merge"),
    ("git rebase", "baseline rewrite"),
    ("git reset --hard", "worktree rewrite"),
    ("git update-ref", "git internals"),
    ("git filter-branch", "history rewrite"),
    ("git checkout --", "worktree rewrite"),
    ("git clean", "worktree rewrite"),
    ("rm ", "destructive delete"),
    ("rmdir ", "destructive delete"),
    ("npm publish", "remote publish"),
    ("cargo publish", "remote publish"),
    ("gh release", "remote publish"),
    ("sendmail", "external message"),
    ("stripe ", "payment"),
];

/// `bash` 的安全网判定（自 [`is_safety_net_with`] 拆出，票 34）。
fn bash_safety_net(input: &Value, push: &PushClass) -> Option<&'static str> {
    let raw = input["cmd"].as_str().unwrap_or("");
    // Owner Q3 / 2026-10-01: whitespace or quoted argv must not turn
    // `git push` into a remembered ordinary command. Shell parsing
    // uncertainty is itself a reason for fresh owner confirmation.
    let Ok(words) = shell_words(raw) else {
        return Some("opaque shell command");
    };
    let cmd = words.join(" ").to_lowercase();
    if words
        .iter()
        .any(|word| matches!(word.as_str(), "-delete" | "-exec" | "-execdir"))
    {
        return Some("potentially destructive command");
    }
    // owner-followups-1015 #13 (ADR 0093 follow-up ruling 2026-10-17):
    // an ordinary push the classifier fully reads is a push card, not a
    // safety net — it may be remembered per (remote, branch). Force and
    // doubtful pushes stay here. Cost model in push_class: a false force
    // costs one more question; a false ordinary is an unreviewed rewrite.
    // Ticket 33 P1: `push` comes from the decision entry (classified once,
    // with the caller's repo); an implicit target that resolves is ordinary.
    match push {
        PushClass::Force(_) => return Some("force push"),
        // Ordinary means one plain `git push` with only safe options, so
        // none of the patterns below can apply to it.
        PushClass::Ordinary(_) => return None,
        PushClass::NotPush => {}
    }
    if words
        .iter()
        .any(|word| matches!(word.rsplit('/').next(), Some("git")))
        && words.iter().any(|word| word == "send-email")
    {
        return Some("external message");
    }
    BASH_SAFETY_NET_PATTERNS
        .iter()
        .find(|(p, _)| cmd.contains(p))
        .map(|(_, label)| *label)
}

/// 推送记住键的形状前缀（owner-followups-1015 #13 / ADR 0093 后续裁决）：
/// `push:<远程> <分支>`。Agent 终端推送与负责人 ⌘K 推送共用这一行规则。
pub const PUSH_SHAPE_PREFIX: &str = "push:";

pub fn push_shape(remote: &str, branch: &str) -> String {
    format!("{PUSH_SHAPE_PREFIX}{remote} {branch}")
}

/// The (remote, branch) of an Agent's ordinary terminal push, if this call is one.
pub fn push_target(tool: &str, input: &Value) -> Option<crate::push_class::PushTarget> {
    if tool != "bash" {
        return None;
    }
    match crate::push_class::classify(input["cmd"].as_str().unwrap_or("")) {
        crate::push_class::PushClass::Ordinary(t) => Some(t),
        _ => None,
    }
}

/// 「允许本项目」记下的推送规则 id（项目共享 allow 行）。⌘K 推送据此跳过推送卡；
/// Agent 终端推送走 L4 记忆层的同一行（`shape_matches` 的 `push:` 分支）。
pub fn push_remembered(
    db: &Db,
    project_id: &str,
    remote: &str,
    branch: &str,
) -> Result<Option<String>, rusqlite::Error> {
    use rusqlite::OptionalExtension;
    db.conn()
        .query_row(
            "SELECT id FROM permission_rules WHERE project_id=?1 AND tool='bash' AND effect='allow'
             AND scope='project' AND project_shared=1 AND shape=?2 ORDER BY id LIMIT 1",
            rusqlite::params![project_id, push_shape(remote, branch)],
            |r| r.get(0),
        )
        .optional()
}

/// 负责人在推送卡上选「允许本项目」：写项目共享 allow 行（已有则复用）。
/// 推送本身要网络，规则按联网记，否则 Agent 联网推送同一目标仍会再问。
pub fn remember_push(
    db: &Db,
    project_id: &str,
    remote: &str,
    branch: &str,
) -> Result<String, crate::db::DbError> {
    if let Some(id) = push_remembered(db, project_id, remote, branch)? {
        return Ok(id);
    }
    let id = format!("pr{}", db.next_id("pr")?);
    db.conn().execute(
        "INSERT INTO permission_rules (id, project_id, tool, shape, domain, effect, scope, stage_run_id, agent_id, network_allowed, background_allowed, session_name, project_shared)
         VALUES (?1,?2,'bash',?3,NULL,'allow','project',NULL,NULL,1,0,NULL,1)",
        rusqlite::params![id, project_id, push_shape(remote, branch)],
    )?;
    Ok(id)
}

/// 形状匹配：`npm install *` / `npm install *@registry.npmjs.org` / 路径 glob。
/// `@domain` 后缀把规则绑到域名：命令必须实际引用该域。
pub fn shape_matches(shape: &str, tool: &str, input: &Value) -> bool {
    shape_matches_with(shape, tool, input, &push_class_of(tool, input, None))
}

/// [`shape_matches`] with the decision's push classification passed in (ticket 33 S8 / P1).
pub fn shape_matches_with(shape: &str, tool: &str, input: &Value, push: &PushClass) -> bool {
    let target = match tool {
        "bash" => input["cmd"].as_str().unwrap_or(""),
        "web_fetch" => input["url"].as_str().unwrap_or(""),
        "web_search" => input["query"].as_str().unwrap_or(""),
        "fs_read" | "fs_write" | "fs_patch" | "artifact_write" | "artifact_read" => {
            input["path"].as_str().unwrap_or("")
        }
        // R11 round-3 review: load_skill joins the shape grammar on its only
        // input key. Until this arm existed every stored rule silently matched
        // nothing — a project deny could never stop a protected handoff and a
        // remembered allow could never be cited. Only shapes that provably
        // match the skill name take effect; anything else leaves the decision
        // to the ordinary layers, so an inapplicable rule enlarges nothing.
        "load_skill" => input["name"].as_str().unwrap_or(""),
        _ => return false,
    };
    // owner-followups-1015 #13: a push is remembered only by its (remote,
    // branch) key, never by a command shape. Before the ruling every push was
    // a safety net, so a broad shape such as `git *` (remembered for
    // `git status`) could never reach one; now that ordinary pushes leave the
    // safety net, such a shape would silently allow pushes to any branch.
    // Rejected alternative: matching `push:` keys and command shapes side by
    // side. False negative: one more push card; false positive: an unreviewed push.
    if tool == "bash" {
        if let Some(key) = shape.strip_prefix(PUSH_SHAPE_PREFIX) {
            return matches!(push, PushClass::Ordinary(t) if push_shape(&t.remote, &t.branch) == format!("{PUSH_SHAPE_PREFIX}{key}"));
        }
        if *push != PushClass::NotPush {
            return false;
        }
    }
    // Q12 exact fallback: literal '*' and '@' remain data, not pattern syntax.
    // Bash still obeys the existing opaque/inline/compound eligibility guard.
    if let Some(exact) = shape.strip_prefix("exact:") {
        return exact == target && (tool != "bash" || bash_shape_matches("*", target));
    }
    match tool {
        "bash" => bash_shape_matches(shape, target),
        "web_fetch" => web_fetch_shape_matches(shape, target),
        // R01 / ADR 0095: web_search queries are free text (may contain '/');
        // glob_match's single '*' stops at '/', so an explicit "*" rule must match
        // any query instead of silently missing project deny rules on slash-bearing queries.
        "web_search" => shape == "*" || glob_match(shape, target),
        _ => glob_match(shape, target),
    }
}

/// web_fetch 的 URL 形状：`https://ex.com/*` 全串 glob，或 `*@dom` /
/// `前缀@dom` 绑域名（host 边界复用 bash 的 @域语义——寄生域不命中）。
/// 出处：ADR 0058-1——出网记忆沿「形状 × 域名」既有轴，不另造词汇。
fn web_fetch_shape_matches(shape: &str, url: &str) -> bool {
    let (head, dom) = match shape.split_once('@') {
        Some((h, d)) => (h.trim_end_matches('*').trim_end(), Some(d.to_lowercase())),
        None => (shape, None),
    };
    match dom {
        Some(d) => {
            host_matches_dom(url, &d) && (head.is_empty() || glob_match(&format!("{head}*"), url))
        }
        None => url::Url::parse(url)
            .ok()
            .is_some_and(|value| glob_match(shape, value.as_str())),
    }
}

// ---------- bash 复合命令拆段（openworker-borrow 票 01）----------
//
// 出处：OpenWorker coworker/permissions.py::_command_allowed/_split_commands。
// 记忆授权形状只担保它匹配到的词——旧实现把整条命令当一个 token 序列，
// `cargo *` 会放行 `cargo test && rm -rf x`（`*` 吃掉 `&&` 后的全部段），
// 复合命令是任意命令后门。修复：每段独立匹配，全中才放行。
// 不对称代价：判错方向是「多一次人工问」与「一次未审副作用」——本模块所有
// 存疑路径（词法失败、空段、不透明构造）都返回 false 即转必问，fail closed。

/// 前缀形状无法担保其内容的构造：命令/进程替换、重定向（写向授权没审过的地方）、
/// 变量展开（值在授权视野外）。出现即整命令失格。
const CMD_OPAQUE: &[&str] = &["`", "$(", "$", ">", "<", "("];
/// 参数里点名另一个程序来执行的程序：外层前缀担保不了内层。
const ARG_EXECUTORS: &[&str] = &[
    "xargs", "env", "nohup", "nice", "stdbuf", "timeout", "watch", "sudo", "doas", "ssh", "docker",
    "podman", "kubectl", "npx", "pnpx", "bunx", "uvx",
];
/// 可带内联代码的解释器（`python -c`、`node -e`、`powershell -Command`）。
const INTERPRETERS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "powershell",
    "pwsh",
    "cmd",
    "python",
    "python3",
    "node",
    "deno",
    "bun",
    "ruby",
    "perl",
    "php",
];
const INLINE_CODE_FLAGS: &[&str] = &[
    "-c",
    "-e",
    "--eval",
    "--command",
    "-Command",
    "-EncodedCommand",
];
/// 把搜索/列举工具变成执行或删除工具的标志（`find . -exec rm {} +`）。
const DANGEROUS_FLAGS: &[&str] = &["-exec", "-execdir", "-delete", "-ok", "-okdir", "-fprintf"];

/// 复合命令按分隔符拆段。引号内的分隔符不切——词法与 shell_words 同一套规则；
/// 词法失败的段不落段表，由调用处统一 fail closed。
pub(crate) fn split_commands(command: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        if escaped {
            parts.last_mut().unwrap().push('\\');
            parts.last_mut().unwrap().push(c);
            escaped = false;
            continue;
        }
        match quote {
            Some('\'') => {
                parts.last_mut().unwrap().push(c);
                if c == '\'' {
                    quote = None;
                }
            }
            Some('"') => {
                parts.last_mut().unwrap().push(c);
                if c == '"' {
                    quote = None;
                } else if c == '\\' {
                    escaped = true;
                }
            }
            _ => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    parts.last_mut().unwrap().push(c);
                }
                '\\' => escaped = true,
                '&' | '|' | ';' => {
                    let next = chars.peek().copied();
                    // 双字符分隔符整体消费：&& || |&
                    if (c == '&' || c == '|') && next == Some(c) || (c == '|' && next == Some('&'))
                    {
                        chars.next();
                    }
                    parts.push(String::new());
                }
                '\n' | '\r' => parts.push(String::new()),
                c => parts.last_mut().unwrap().push(c),
            },
        }
    }
    parts
        .into_iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

/// 极简 shell 词法：空白分词 + 单双引号 + 反斜杠转义。
/// 引号不闭合/悬挂转义 → Err——调用处 fail closed 转必问。
pub(crate) fn shell_words(s: &str) -> Result<Vec<String>, ()> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut has = false; // 当前 token 已开始（区分空引号 token）
    for c in s.chars() {
        if escaped {
            cur.push(c);
            escaped = false;
            has = true;
            continue;
        }
        match quote {
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                } else {
                    cur.push(c);
                }
                has = true;
            }
            Some('"') => {
                match c {
                    '"' => quote = None,
                    '\\' => escaped = true,
                    c => cur.push(c),
                }
                has = true;
            }
            _ => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    has = true;
                }
                '\\' => escaped = true,
                c if c.is_whitespace() => {
                    if has {
                        out.push(std::mem::take(&mut cur));
                        has = false;
                    }
                }
                c => {
                    cur.push(c);
                    has = true;
                }
            },
        }
    }
    if escaped || quote.is_some() {
        return Err(());
    }
    if has {
        out.push(cur);
    }
    Ok(out)
}

/// 该段是否可被前缀形状担保。false = 段执行的代码规则没见过：
/// 参数里点名的程序、解释器内联代码、执行/删除标志。
fn prefix_eligible(argv: &[String]) -> bool {
    let prog = argv[0]
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(&argv[0])
        .to_lowercase();
    let prog = prog.strip_suffix(".exe").unwrap_or(&prog);
    // Q12 exact fallback must retain an actual executable, not a filename glob
    // whose expansion could choose a different program on the next call.
    if prog.contains(['*', '?', '[', ']', '{', '}']) {
        return false;
    }

    if ARG_EXECUTORS.contains(&prog) {
        return false;
    }
    if INTERPRETERS.contains(&prog)
        && argv[1..]
            .iter()
            .any(|a| INLINE_CODE_FLAGS.contains(&a.as_str()))
    {
        return false;
    }
    if argv[1..]
        .iter()
        .any(|a| DANGEROUS_FLAGS.contains(&a.to_lowercase().as_str()))
    {
        return false;
    }
    true
}

/// 从 token 提取 host：URL 取 netloc（去 userinfo/端口），裸 token 原样小写。
/// 出处：openworker `permissions._host_of`——`https://docs.python.org/x` 与
/// `docs.python.org` 两种形态都收；认不出的形态返回空串（永不命中 → fail closed）。
fn host_of(token: &str) -> String {
    let t = token.trim().to_lowercase();
    let rest = t.split_once("://").map(|(_, r)| r).unwrap_or(&t);
    let rest = rest.rsplit('@').next().unwrap_or(rest);
    let netloc = rest.split('/').next().unwrap_or("");
    netloc.split(':').next().unwrap_or("").to_string()
}

/// host 边界匹配：`host == dom` 或 `*.dom`——`registry.npmjs.org.evil.com`
/// 与 `evil-registry.npmjs.org` 都不命中（旧实现 contains 两条都放）。
fn host_matches_dom(token: &str, dom: &str) -> bool {
    let host = host_of(token);
    !host.is_empty() && (host == dom || host.ends_with(&format!(".{dom}")))
}

/// 段 token 序列与形状 token 序列匹配：`*` 至少吃一段
/// （「cargo *」不匹配裸「cargo」——宽松面是安全隐患）。
///
/// 回溯加 memo：朴素递归对 k 个星 + 长 argv 是 O(n^k)（实测 k=8/n=40
/// 跑 2.3s——arch-review 附录 B1 证实；形状来自 owner 批准的
/// remember_shape，半可信输入不该能冻结评估循环）。memo 后 O(S·T)。
fn seg_tokens_match(shape: &[&str], argv: &[String]) -> bool {
    let (sn, tn) = (shape.len(), argv.len());
    let mut memo = vec![vec![None; tn + 1]; sn + 1];
    fn m(s: &[&str], t: &[String], memo: &mut [Vec<Option<bool>>]) -> bool {
        let (si, ti) = (s.len(), t.len());
        if let Some(v) = memo[si][ti] {
            return v;
        }
        let v = if s.is_empty() {
            t.is_empty()
        } else if s[0] == "*" {
            (1..=t.len()).any(|i| m(&s[1..], &t[i..], memo))
        } else {
            !t.is_empty() && s[0] == t[0] && m(&s[1..], &t[1..], memo)
        };
        memo[si][ti] = Some(v);
        v
    }
    m(shape, argv, &mut memo)
}

/// bash 目标的形状匹配：复合命令每段独立判定，全部命中才放行。
/// 任何一段词法失败/不合格/不命中 → 整条不命中（转必问，不转 deny——
/// deny 语义是 L3 的事，形状匹配只负责「这条授权不覆盖它」）。
fn bash_shape_matches(shape: &str, cmd: &str) -> bool {
    if cmd.trim().is_empty() || CMD_OPAQUE.iter().any(|t| cmd.contains(t)) {
        return false;
    }
    let parts = split_commands(cmd);
    if parts.is_empty() {
        return false;
    }
    // @域名绑定：头部前缀 + 同段内含 host 命中该域的 token。
    // 域必须在同一段——跨段引用（`npm i x && curl https://dom`）不算数。
    let (head, dom) = match shape.split_once('@') {
        Some((h, d)) => (h.trim_end_matches('*').trim_end(), Some(d.to_lowercase())),
        None => (shape, None),
    };
    let shape_toks: Vec<&str> = head.split_whitespace().collect();
    for part in &parts {
        let Ok(argv) = shell_words(part) else {
            return false;
        };
        if argv.is_empty() || !prefix_eligible(&argv) {
            return false;
        }
        let seg_ok = match &dom {
            Some(d) => {
                argv.len() >= shape_toks.len()
                    && shape_toks
                        .iter()
                        .zip(argv.iter())
                        .all(|(s, a)| *s == "*" || s == a)
                    && argv.iter().any(|t| host_matches_dom(t, d))
            }
            None => seg_tokens_match(&shape_toks, &argv),
        };
        if !seg_ok {
            return false;
        }
    }
    true
}

/// bash 命令里 path 形态的操作数是否越出 repo_root（票 07）。
/// 参照 `coworker/readonly.py::read_targets` 但提取更粗：不做按命令的
/// 操作数表，凡 path 形态 token 都判——少一张表换的是更保守的覆盖。
fn bash_operand_escapes(input: &Value, ctx: &ToolContext) -> bool {
    let cmd = input["cmd"].as_str().unwrap_or("");
    for part in split_commands(cmd) {
        // 词法失败按越界处理：宁可多问一次
        let Ok(argv) = shell_words(&part) else {
            return true;
        };
        for tok in &argv {
            // `--flag=/path`、`ENV=/path`：`=` 右侧同样是操作数候选
            let mut candidates = vec![tok.as_str()];
            if let Some((_, v)) = tok.split_once('=') {
                candidates.push(v);
            }
            for cand in candidates {
                if looks_like_operand_path(cand) && operand_escapes(cand, ctx) {
                    return true;
                }
            }
        }
    }
    false
}

/// token 是否 path 形态：含分隔符、家目录、相对游走，或绝对路径。
/// `-` 开头的是 flag 不是操作数。
pub(crate) fn looks_like_operand_path(tok: &str) -> bool {
    if tok.is_empty() || tok.starts_with('-') {
        return false;
    }
    tok.starts_with('~')
        || tok == "."
        || tok == ".."
        || tok.contains('/')
        || tok.contains('\\')
        || std::path::Path::new(tok).is_absolute()
}

pub(crate) fn operand_escapes(tok: &str, ctx: &ToolContext) -> bool {
    // `~` 词法上是相对路径但实际指家目录——一定在 repo 外
    if tok.starts_with('~') {
        return true;
    }
    crate::tools::repo_path(&ctx.repo_root, tok).is_err()
}

/// 记忆层之前的守卫序列（严格顺序，首个非 Pass 即终局）：
/// L0 授权闸门 → L1 内置 deny → L2 安全网必问 → L3 项目级 deny。
/// 全部只能输出 GuardVerdict——没有任何一个能替下层「放行」。
pub(crate) fn agent_role(db: &Db, ctx: &ToolContext) -> Option<String> {
    db.conn()
        .query_row(
            "SELECT role FROM agents WHERE id=?1",
            [&ctx.agent_id],
            |r| r.get(0),
        )
        .ok()
}

fn pre_memory_guards(
    db: &Db,
    ctx: &ToolContext,
    tool: &dyn Tool,
    tool_name: &str,
    input: &Value,
    push: &PushClass,
) -> Result<GuardVerdict, crate::tools::ToolError> {
    // L0 授权闸门：mcp:<service>:<tool> 调用方必须在 grants 表里有该服务授权，
    // 缺席即硬拒（授权注册表是边界，不走规则、不可记忆）。
    if let Some(service) = tool_name
        .strip_prefix("mcp:")
        .and_then(|s| s.split(':').next())
    {
        let granted: bool = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM grants g JOIN agents a ON a.id = g.agent_id
                 WHERE a.project_id=?1 AND g.agent_id=?2 AND g.kind='mcp' AND g.name=?3",
                rusqlite::params![ctx.project_id, ctx.agent_id, service],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n > 0)
            .unwrap_or(false);
        // Managed-followups ticket 01 (ADR0087): under active delegation an
        // installed service needs no grant row; the call still goes through
        // every later guard and the delegated permission decision.
        let granted = granted
            || crate::grants::managed_direct_use(
                db,
                &ctx.project_id,
                &ctx.repo_root,
                &ctx.agent_id,
                "mcp",
                service,
            );
        if !granted {
            return Ok(GuardVerdict::Deny {
                reason: format!("no grant for mcp service: {service}"),
                layer: "grant",
            });
        }
    }
    // 项目经理不写盘。2026-09-24 论坛活测：封闭选择派给自己之后，
    // 职责里的「不写规格」没拦住 artifact_write / fs_write，规格被改成他的版本。
    // 提示词已经写了；这里是机械闸。不开「进度文档」例外——那会变成没点名的写盘口。
    // false negative 少写一份他不该交的产物；false positive 是规格被调度者改写。
    if matches!(tool_name, "fs_write" | "fs_patch" | "artifact_write")
        && agent_role(db, ctx).as_deref() == Some(crate::pm_route::PM_ROLE)
    {
        return Ok(GuardVerdict::Deny {
            reason: "project manager does not write".into(),
            layer: "builtin_deny",
        });
    }
    if let Some(reason) = crate::tools::host::guard(db, ctx, tool_name, input)? {
        return Ok(GuardVerdict::Deny {
            reason,
            layer: "builtin_deny",
        });
    }
    // L1 内置 deny
    if let Some(reason) = tool.builtin_deny(input, ctx) {
        return Ok(GuardVerdict::Deny {
            reason,
            layer: "builtin_deny",
        });
    }
    // reliability 02 / D02 supersedes the 2026-09-24 one-off ownership Ask:
    // remembered or manual permission cannot enlarge the execution scope.
    // False negative needs an owner scope edit; false positive writes outside it.
    if violates_ownership(tool_name, input, ctx) {
        return Ok(GuardVerdict::Deny {
            // Ticket 26: UX guessed three paths because the rejection omitted
            // the permitted scope. Feedback must guide a valid retry, never
            // suggest that owner approval can bypass this hard boundary.
            reason: format!(
                "path outside ownership. Allowed write paths: {}. artifact_write uses a logical path without the .hexagon/ prefix; choose a matching path.",
                ctx.owned_globs.join(", ")
            ),
            layer: "builtin_deny",
        });
    }
    if let Some(reason) = crate::design::guard_write(db, ctx, tool_name, input)? {
        return Ok(GuardVerdict::Deny {
            reason,
            layer: "builtin_deny",
        });
    }
    // L2 安全网必问（永不进记忆）
    if let Some(label) = is_safety_net_with(tool_name, input, push) {
        return Ok(GuardVerdict::ReferHuman {
            reason: format!("safety net: {label}"),
            safety_net: true,
        });
    }
    // L3 项目级 deny（压过记忆 allow）
    if let Some(shape) = matching_rule_with(db, ctx, tool_name, input, "deny", push)? {
        return Ok(GuardVerdict::Deny {
            reason: format!("project deny rule: {shape}"),
            layer: "project_deny",
        });
    }
    Ok(GuardVerdict::Pass)
}

/// Owner 2026-10-01 Q3/Q6/Q10: access modes supersede the old fixed-L4
/// bypass. Coordinator autonomy must never approve a new tool permission.
/// Unknown shell/MCP semantics stay pending: a false negative costs an owner
/// question; a false positive costs an unreviewed side effect.
fn release_in_approval_mode(
    db: &Db,
    ctx: &ToolContext,
    tool_name: &str,
    input: &Value,
    decision: Decision,
    push: &PushClass,
) -> Result<Decision, crate::tools::ToolError> {
    let Decision::Ask { reason, safety_net } = decision else {
        return Ok(decision);
    };
    if let Some(shape) = matching_rule_with(db, ctx, tool_name, input, "deny", push)? {
        return Ok(Decision::Deny {
            reason: format!("project deny rule: {shape}"),
            layer: "project_deny",
        });
    }
    if safety_net {
        return Ok(Decision::Ask { reason, safety_net });
    }
    // owner-followups-1015 #13: an ordinary push left the safety net to become
    // a push card the owner answers (or remembers per remote + branch), not an
    // approval-mode release — broad access's fenced exec would otherwise run an
    // offline push to a local remote without any card.
    if ordinary(push).is_some() {
        return Ok(Decision::Ask { reason, safety_net });
    }
    let mode = crate::approval_mode::read(db, &ctx.project_id)?.mode;
    use crate::approval_mode::ApprovalMode;
    if let Some(child) = &ctx.subagent {
        // Owner Q11 / review 2026-10-01: unconditional child run_test/search
        // allowed effects that a Restricted parent had never been granted.
        // Require both dispatch-time and current parent authorization. A missed
        // delegation costs another task; a false allow spends an unreviewed effect.
        if !matches!(tool_name, "run_test" | "web_search")
            || child.approval_mode == ApprovalMode::Restricted
        {
            return Ok(Decision::Ask { reason, safety_net });
        }
    }
    let known_read =
        tool_name == "bash" && safe_read_command(input) && !bash_operand_escapes(input, ctx);
    // Desktop ticket 07: these are separate host implementations, not model
    // labels. Activation requires an existing process-generation receipt;
    // scrolling invokes only an observed AX scroll action, never click/type.
    let known_navigation = tool_name == "computer_navigate"
        && matches!(input["op"].as_str(), Some("activate" | "scroll"));
    let allowed = match mode {
        ApprovalMode::Restricted => false,
        ApprovalMode::Assisted => {
            known_read || known_navigation || matches!(tool_name, "web_search" | "run_test")
        }
        // Network reads and sandboxed test execution have host-enforced tool
        // contracts. A command merely named "test" has no such guarantee.
        // Test3/15 (Q5/Q10): the controlled public fetch is host-enforced
        // (isolated fetch side, offline fenced install); no download card.
        ApprovalMode::Broad => {
            known_read
                || known_navigation
                || matches!(
                    tool_name,
                    "web_fetch" | "web_search" | "run_test" | "dependency_fetch" | "browser_verify"
                )
        }
    };
    if !allowed && mode == ApprovalMode::Broad && fenced_exec_eligible(db, ctx, tool_name, input) {
        return Ok(Decision::Allow {
            via: AllowVia::FencedExec,
        });
    }
    if !allowed {
        // Test3/14: say why broad access still asks (one stable code).
        let reason = if mode == ApprovalMode::Broad && tool_name == "bash" {
            match fenced_exec_refusal(&fenced_facts(db, ctx, tool_name, input)) {
                Some(code) => format!("{reason} (broad access: {code})"),
                None => reason,
            }
        } else {
            reason
        };
        return Ok(Decision::Ask { reason, safety_net });
    }
    Ok(Decision::Allow {
        via: AllowVia::ApprovalMode { mode },
    })
}

/// Test3/14 (spec 03): broad access runs ordinary project commands (Python,
/// Node, builds, tests) without a card only when the host can enforce the
/// whole boundary on the real process: one foreground command (a named
/// session or background task outlives the per-call fence), offline, top
/// level (subagents keep their dispatch snapshot), not the read-only PM, and
/// a backend that expresses the deletion fence. The command name is never the
/// evidence. Cost model: a false refusal is one owner question; a false allow
/// is an unreviewed effect — every unproven condition keeps asking.
fn fenced_exec_eligible(db: &Db, ctx: &ToolContext, tool_name: &str, input: &Value) -> bool {
    fenced_exec_refusal(&fenced_facts(db, ctx, tool_name, input)).is_none()
}

fn fenced_facts(db: &Db, ctx: &ToolContext, tool_name: &str, input: &Value) -> FencedFacts {
    FencedFacts {
        bash: tool_name == "bash",
        net: input["net"] == true,
        session: input.get("session").is_some(),
        background: input["background"] == true,
        subagent: ctx.subagent.is_some(),
        read_only_role: agent_role(db, ctx).as_deref() == Some(crate::pm_route::PM_ROLE),
        fence: crate::sandbox::fence_available(),
    }
}

/// The shape facts of one call; pure so proptest pins the rule.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FencedFacts {
    pub bash: bool,
    pub net: bool,
    pub session: bool,
    pub background: bool,
    pub subagent: bool,
    pub read_only_role: bool,
    pub fence: bool,
}

/// Why broad access did not run this call automatically (shown on the card).
pub(crate) fn fenced_exec_refusal(f: &FencedFacts) -> Option<&'static str> {
    let checks = [
        (!f.bash, "not_a_project_command"),
        (f.net, "needs_network"),
        (f.session, "named_session_outlives_fence"),
        (f.background, "background_task_outlives_fence"),
        (f.subagent, "subagent_dispatch_snapshot"),
        (f.read_only_role, "read_only_role"),
        (!f.fence, "deletion_fence_unavailable"),
    ];
    checks
        .into_iter()
        .find(|(failed, _)| *failed)
        .map(|(_, code)| code)
}

/// A deliberately exact vocabulary, not prefix matching. Git options/config,
/// shell substitutions and arbitrary scripts can execute code; they need owner
/// authorization even if a model calls them "read-only".
fn safe_read_command(input: &Value) -> bool {
    let Some(cmd) = input["cmd"].as_str() else {
        return false;
    };
    // Even `git status` can launch repository-configured fsmonitor commands,
    // and executable names can resolve to project-controlled PATH entries.
    // Only the shell builtin has a sufficient host contract here.
    cmd.trim() == "pwd"
}

/// Both an owner continuation and C04's actual enqueue re-read these stops.
pub(crate) fn instance_stopped(
    db: &Db,
    project: &str,
    agent: &str,
) -> Result<bool, crate::tools::ToolError> {
    let paused = crate::orchestra::is_paused(db, project)
        .map_err(|e| crate::tools::ToolError::NotExecuted(e.to_string()))?;
    Ok(paused
        || db.conn().query_row(
            "SELECT status='sleeping' FROM agents WHERE project_id=?1 AND id=?2",
            rusqlite::params![project, agent],
            |r| r.get::<_, bool>(0),
        )?)
}

/// 五层求值。`tool` 用于第 1 层内置 deny。
/// 封印约定（票 05）：本函数与执行共用同一 `&input` 借用——裁决看到的
/// 字节就是执行的字节；必问卡路径更硬：resolve 从持久化的 pending_question
/// 载荷取 raw_input 执行,调用方根本没有再传参的入口。
/// Project modes only release host-verifiable low-risk actions after the guards.
pub fn evaluate(
    db: &Db,
    ctx: &ToolContext,
    tool: &dyn Tool,
    tool_name: &str,
    input: &Value,
) -> Result<Decision, crate::tools::ToolError> {
    let push = push_class_of(tool_name, input, Some(&ctx.repo_root));
    evaluate_with(db, ctx, tool, tool_name, input, &push)
}

/// [`evaluate`] with the push classification computed once by the caller (ticket 33 S8).
fn evaluate_with(
    db: &Db,
    ctx: &ToolContext,
    tool: &dyn Tool,
    tool_name: &str,
    input: &Value,
    push: &PushClass,
) -> Result<Decision, crate::tools::ToolError> {
    let decision = evaluate_layers(db, ctx, tool, tool_name, input, push)?;
    release_in_approval_mode(db, ctx, tool_name, input, decision, push)
}

fn evaluate_layers(
    db: &Db,
    ctx: &ToolContext,
    tool: &dyn Tool,
    tool_name: &str,
    input: &Value,
    push: &PushClass,
) -> Result<Decision, crate::tools::ToolError> {
    if let Some(d) = pre_memory_guards(db, ctx, tool, tool_name, input, push)?.into_decision() {
        return Ok(d);
    }
    // 派遣域（code-search 票 06）：子代理回合里 mcp:* 按「本次勾选集」判——
    // 勾选的在 L0 授权之上放行（授权记在父代理账上，这里只是选择子集）；
    // 未勾选即拒。集合挂 ctx 随派遣生灭，不落 grants/permission_rules。
    // run_test/web_search also retain parent authorization; confinement alone
    // does not grant permission. Dispatch snapshots cap later project widening.
    if let Some(scope) = &ctx.subagent {
        if tool_name.starts_with("mcp:") {
            return Ok(if scope.mcp.contains(tool_name) {
                Decision::Allow {
                    via: AllowVia::Default,
                }
            } else {
                Decision::Deny {
                    reason: "mcp tool not selected for this dispatch".into(),
                    layer: "dispatch_pick",
                }
            });
        }
    }
    // L4 形状化记忆 allow
    if let Some((shape, scope)) =
        matching_rule_scoped(db, ctx, tool_name, input, "allow", None, push)?
    {
        // External 地板（票 08）：mcp:* 语义由第三方服务器自定，名字只是
        // 标签不是证据——记忆 allow 对本类永不生效，每次调用都是一次外发
        // 判定。（persist_rule 侧同样拒写 mcp 规则，双保险。）
        if tool.risk() == crate::tools::RiskClass::External {
            return Ok(Decision::Ask {
                reason: "external tool: per-call approval".into(),
                safety_net: false,
            });
        }
        // 票 07（OPE-130 同类）：形状只担保匹配到的词——`cat *` 的授权意图是
        // 「项目文件随便读」，不该覆盖 `cat ~/.aws/credentials`。凡 path 形态
        // 操作数越出 repo_root 的转必问。不对称代价：多报一个操作数 = 多一次
        // 人工；漏报 = 一次越权读——提取宁可偏多（fail closed）。
        if tool_name == "bash" && bash_operand_escapes(input, ctx) {
            return Ok(Decision::Ask {
                reason: "bash operand outside repo root".into(),
                safety_net: false,
            });
        }
        return Ok(Decision::Allow {
            via: AllowVia::Remembered { shape, scope },
        });
    }
    // #13 推送卡：没记住的普通推送必问，理由写明目标（卡上显示远程 + 分支）。
    if let Some(t) = ordinary(push) {
        return Ok(Decision::Ask {
            reason: format!("push: {} {}", t.remote, t.branch),
            safety_net: false,
        });
    }
    // L5 类级默认（票 08 数据驱动）：读/本地写默认放行，
    // 执行/外发/外部服务默认必问。
    match tool.risk() {
        crate::tools::RiskClass::Read | crate::tools::RiskClass::WriteLocal => {
            Ok(Decision::Allow {
                via: AllowVia::Default,
            })
        }
        crate::tools::RiskClass::Egress
        | crate::tools::RiskClass::Exec
        | crate::tools::RiskClass::External => Ok(Decision::Ask {
            reason: "default ask".into(),
            safety_net: false,
        }),
    }
}

/// 带日志的求值入口包装：管线内部分支自带 return，这里统一记结论。
///
/// diagnostic-records 票 02：每条权限求值一条「判定」记录（全是 Debug），
/// 原因码 = 命中的层——内置永不/危险必问/项目拒/已记形状/默认放行各一支。
/// 工具的 Deny 仍是判定分支不是门面拒绝；「拒绝」类留给门面拒收提交。
pub fn evaluate_logged(
    db: &Db,
    ctx: &ToolContext,
    tool: &dyn Tool,
    tool_name: &str,
    input: &Value,
) -> Result<Decision, crate::tools::ToolError> {
    let started = std::time::Instant::now();
    // Ticket 33 S8: one classification per decision, shared by every layer and this record.
    let push = push_class_of(tool_name, input, Some(&ctx.repo_root));
    let d = evaluate_with(db, ctx, tool, tool_name, input, &push)?;
    // #13: which push branch the classifier took (judge = Debug).
    if tool_name == "bash" {
        let code = match &push {
            PushClass::NotPush => None,
            PushClass::Ordinary(_) => Some("ordinary"),
            PushClass::Force(code) => Some(*code),
        };
        if let Some(code) = code {
            crate::diag::note(
                crate::diag::CLASS_JUDGE,
                false,
                Some(&ctx.project_id),
                Some(&ctx.agent_id),
                ctx.stage_run_id.as_deref(),
                None,
                "push_class",
                code,
                started,
            );
        }
    }
    let code = match &d {
        Decision::Deny { layer, reason } => {
            log::info!("perm deny [{layer}] {tool_name}: {reason}");
            match *layer {
                // L0 授权闸门：grants 表缺席的硬拒（不走规则、不可记忆）。
                "grant" => "no_grant",
                l => l,
            }
        }
        Decision::Ask { reason, safety_net } => {
            log::info!(
                "perm ask{} {tool_name}: {reason}",
                if *safety_net { " (safety-net)" } else { "" }
            );
            if *safety_net {
                "safety_net"
            } else if reason == "path outside ownership" {
                "outside_ownership"
            } else {
                "must_ask"
            }
        }
        Decision::Allow { via } => {
            log::debug!("perm allow {tool_name} via {via:?}");
            match via {
                AllowVia::Default => "default_allow",
                AllowVia::Remembered { .. } => "remembered",
                AllowVia::ApprovalMode { .. } => "approval_mode_allow",
                AllowVia::FencedExec => "fenced_exec_allow",
            }
        }
    };
    crate::diag::note(
        crate::diag::CLASS_JUDGE,
        false,
        Some(&ctx.project_id),
        Some(&ctx.agent_id),
        ctx.stage_run_id.as_deref(),
        None,
        "permission",
        code,
        started,
    );
    Ok(d)
}

/// Agent 的路径归属 glob 列表（agent_globs 表；空 = 不做归属检查）。
pub fn agent_globs(
    db: &crate::db::Db,
    agent_id: &str,
) -> Result<Vec<String>, crate::tools::ToolError> {
    let mut st = db
        .conn()
        .prepare("SELECT glob FROM agent_globs WHERE agent_id=?1")?;
    let rows = st
        .query_map([agent_id], |r| r.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(rows)
}

pub(crate) fn violates_ownership(tool: &str, input: &Value, ctx: &ToolContext) -> bool {
    if !matches!(tool, "fs_write" | "fs_patch" | "artifact_write") || ctx.owned_globs.is_empty() {
        return false;
    }
    let path = if tool == "artifact_write" {
        ownership_path(tool, input)
    } else {
        let Ok(resolved) =
            crate::tools::repo_path(&ctx.repo_root, input["path"].as_str().unwrap_or(""))
        else {
            return true;
        };
        let root = ctx
            .repo_root
            .canonicalize()
            .unwrap_or_else(|_| ctx.repo_root.clone());
        resolved
            .strip_prefix(&root)
            .unwrap_or(&resolved)
            .to_string_lossy()
            .into_owned()
    };
    !ctx.owned_globs.iter().any(|g| glob_match(g, &path))
}

/// 产物交付的路径是调用参数，不是落盘后的 `.hexagon/` 前缀。
/// 2026-09-24：前缀一加上，每个角色的 `.hexagon/**` 都匹配，产品策划交了 `e2e/`。
fn ownership_path(tool: &str, input: &Value) -> String {
    let path = input["path"].as_str().unwrap_or("").trim_start_matches('/');
    if tool == "artifact_write" {
        path.trim_start_matches(".hexagon/").to_string()
    } else {
        path.to_string()
    }
}

/// 命中的 deny/allow 规则形（activation 作用域要求同一 stage_run）。
pub(crate) fn matching_rule(
    db: &Db,
    ctx: &ToolContext,
    tool: &str,
    input: &Value,
    effect: &str,
) -> Result<Option<String>, crate::tools::ToolError> {
    let push = push_class_of(tool, input, Some(&ctx.repo_root));
    matching_rule_with(db, ctx, tool, input, effect, &push)
}

fn matching_rule_with(
    db: &Db,
    ctx: &ToolContext,
    tool: &str,
    input: &Value,
    effect: &str,
    push: &PushClass,
) -> Result<Option<String>, crate::tools::ToolError> {
    Ok(matching_rule_scoped(db, ctx, tool, input, effect, None, push)?.map(|(s, _)| s))
}

pub(crate) fn matches_project_permission(
    db: &Db,
    ctx: &ToolContext,
    tool: &str,
    input: &Value,
    rule_id: &str,
) -> Result<bool, crate::tools::ToolError> {
    let push = push_class_of(tool, input, Some(&ctx.repo_root));
    Ok(matching_rule_scoped(db, ctx, tool, input, "allow", Some(rule_id), &push)?.is_some())
}

/// R01 / ADR 0095: whether any active deny rule restricts `web_search` for this
/// project/agent/stage scope. Because server-side native search executes inside
/// the provider and the host cannot inspect individual queries against per-query
/// deny shapes, ANY active deny rule for `web_search` blocks native search.
/// Cost model: false negative falls back to local/unavailable; false positive
/// would bypass an explicit owner deny rule. Bias toward refusal (fail-closed).
pub(crate) fn native_web_search_denied(
    db: &Db,
    ctx: &ToolContext,
) -> Result<bool, crate::tools::ToolError> {
    let mut st = db.conn().prepare(
        "SELECT scope, stage_run_id FROM permission_rules
         WHERE project_id=?1 AND tool='web_search' AND effect='deny'
           AND (agent_id IS NULL OR agent_id=?2)",
    )?;
    let rows = st.query_map(rusqlite::params![ctx.project_id, ctx.agent_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
    })?;
    for row in rows {
        let (scope, srid) = row?;
        let scope_ok = match scope.as_str() {
            "project" => true,
            "activation" => srid.as_deref() == ctx.stage_run_id.as_deref(),
            _ => false,
        };
        if scope_ok {
            return Ok(true);
        }
    }
    Ok(false)
}

fn matching_rule_scoped(
    db: &Db,
    ctx: &ToolContext,
    tool: &str,
    input: &Value,
    effect: &str,
    shared_rule_id: Option<&str>,
    push: &PushClass,
) -> Result<Option<(String, String)>, crate::tools::ToolError> {
    let mut st = db.conn().prepare(
        "SELECT shape, scope, stage_run_id, domain, network_allowed, background_allowed, session_name, id FROM permission_rules
         WHERE project_id=?1 AND tool=?2 AND effect=?3 AND (agent_id IS NULL OR agent_id=?4) AND (?5 IS NULL OR (project_shared=1 AND id=?5))",
    )?;
    let rules = st
        .query_map(
            rusqlite::params![ctx.project_id, tool, effect, ctx.agent_id, shared_rule_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            },
        )?
        .collect::<Result<
            Vec<(
                String,
                String,
                Option<String>,
                Option<String>,
                bool,
                bool,
                Option<String>,
                String,
            )>,
            _,
        >>()?;
    for (shape, scope, srid, _domain, network, background, session, id) in rules {
        // Ticket 06 review 2026-10-01: command patterns once widened offline
        // approval into network/background execution. Legacy rows are offline.
        // False negative costs another owner ask; false positive an unreviewed effect.
        let execution_ok = effect != "allow"
            || tool != "bash"
            || ((!input["net"].as_bool().unwrap_or(false) || network)
                && input["background"].as_bool().unwrap_or(false) == background
                && input["session"].as_str() == session.as_deref());
        let scope_ok = match scope.as_str() {
            "project" => true,
            "activation" => srid.as_deref() == ctx.stage_run_id.as_deref(),
            _ => false,
        };
        let inherited = effect != "allow"
            || ctx
                .subagent
                .as_ref()
                .is_none_or(|child| child.permission_rules.contains(&id));
        let shape_ok = shape_matches_with(&shape, tool, input, push);
        if scope_ok && shape_ok && (!execution_ok || !inherited) {
            crate::diag::note(
                crate::diag::CLASS_REJECT,
                true,
                Some(&ctx.project_id),
                Some(&ctx.agent_id),
                ctx.stage_run_id.as_deref(),
                None,
                "permission_memory",
                if !execution_ok {
                    "execution_scope_mismatch"
                } else {
                    "outside_dispatch_grants"
                },
                std::time::Instant::now(),
            );
        }
        if scope_ok && execution_ok && inherited && shape_ok {
            return Ok(Some((shape, scope)));
        }
    }
    Ok(None)
}

/// 记形许可写入（resolve 裁决时调用）。安全网调用永不进记忆——返回 None。
/// ADR 0079: single approval never persists, including declared check commands.
pub fn persist_rule(
    db: &Db,
    ctx: &ToolContext,
    tool: &str,
    input: &Value,
    shape: Option<&str>,
    scope: &str,
    _pack: Option<&PackDef>,
) -> Result<Option<String>, crate::tools::ToolError> {
    let started = std::time::Instant::now();
    // Ticket 33 S8 / P1: classify once with the caller's repo (an implicit-target
    // push resolved at ask time resolves the same way here, so it may be remembered).
    let push = push_class_of(tool, input, Some(&ctx.repo_root));
    if is_safety_net_with(tool, input, &push).is_some() {
        return Ok(None);
    }
    // External 地板另一半（票 08）：mcp:* 规则根本写不进记忆层——
    // 名字是服务器自己的话，持久豁免等于把判定外包给标签。
    if tool.starts_with("mcp:") {
        return Ok(None);
    }
    // ADR 0079 / owner 2026-10-03: once used to silently memorize pack checks.
    // Only an explicit remembered scope may persist; pack membership is not consent.
    let Some(shape) = shape else { return Ok(None) };
    let shape = shape.to_string();
    let project_shared = scope == "project_shared";
    if project_shared
        && crate::permission_suggestion::suggest_with(tool, input, &push)
            .is_none_or(|(suggested, _)| suggested != shape)
    {
        crate::diag::note(
            crate::diag::CLASS_REJECT,
            true,
            Some(&ctx.project_id),
            Some(&ctx.agent_id),
            ctx.stage_run_id.as_deref(),
            None,
            "permission_scope",
            "project_scope_mismatch",
            started,
        );
        return Err(crate::tools::ToolError::BadInput(
            "project permission scope mismatch".into(),
        ));
    }
    let scope = if project_shared { "project" } else { scope };
    if !matches!(scope, "project" | "activation") {
        crate::diag::note(
            crate::diag::CLASS_REJECT,
            true,
            Some(&ctx.project_id),
            Some(&ctx.agent_id),
            ctx.stage_run_id.as_deref(),
            None,
            "permission_scope",
            "unknown_scope",
            started,
        );
        return Err(crate::tools::ToolError::BadInput(
            "unknown permission scope".into(),
        ));
    }
    // Owner Q12: an editable suggestion is not authority to widen to arbitrary
    // terminal commands. Reject an empty/global shape and patterns that do not
    // cover the very action being approved; false negative costs another ask.
    if shape.trim().is_empty()
        || shape.trim().chars().all(|c| c == '*')
        || !shape_matches_with(&shape, tool, input, &push)
    {
        crate::diag::note(
            crate::diag::CLASS_REJECT,
            true,
            Some(&ctx.project_id),
            Some(&ctx.agent_id),
            ctx.stage_run_id.as_deref(),
            None,
            "permission_shape",
            "shape_mismatch",
            started,
        );
        return Err(crate::tools::ToolError::BadInput(
            "permission shape does not safely match this action".into(),
        ));
    }
    // A `push:` key names no executable; shape_matches above already proved it
    // is exactly this ordinary push's (remote, branch).
    if tool == "bash" && !shape.starts_with("exact:") && !shape.starts_with(PUSH_SHAPE_PREFIX) {
        let command = input["cmd"].as_str().unwrap_or("");
        let executable = shell_words(command)
            .ok()
            .and_then(|words| words.into_iter().next());
        if shape.split_whitespace().next() != executable.as_deref() {
            crate::diag::note(
                crate::diag::CLASS_REJECT,
                true,
                Some(&ctx.project_id),
                Some(&ctx.agent_id),
                ctx.stage_run_id.as_deref(),
                None,
                "permission_shape",
                "executable_widening",
                started,
            );
            return Err(crate::tools::ToolError::BadInput(
                "permission shape must retain the executable".into(),
            ));
        }
    }
    let srid = if scope == "activation" {
        ctx.stage_run_id.clone()
    } else {
        None
    };
    let domain = if shape.starts_with("exact:") {
        None
    } else {
        shape.split_once('@').map(|(_, d)| d.to_string())
    };
    let id = format!("pr{}", db.next_id("pr")?);
    db.conn().execute(
        "INSERT INTO permission_rules (id, project_id, tool, shape, domain, effect, scope, stage_run_id, agent_id, network_allowed, background_allowed, session_name, project_shared)
         VALUES (?1,?2,?3,?4,?5,'allow',?6,?7,?8,?9,?10,?11,?12)",
        rusqlite::params![
            id,
            ctx.project_id,
            tool,
            shape,
            domain,
            scope,
            srid,
            if project_shared { None } else { Some(&ctx.agent_id) },
            // #13: a remembered push is network by nature (same row as remember_push).
            tool == "bash"
                && (input["net"].as_bool().unwrap_or(false)
                    || shape.starts_with(PUSH_SHAPE_PREFIX)),
            tool == "bash" && input["background"].as_bool().unwrap_or(false),
            if tool == "bash" { input["session"].as_str() } else { None },
            project_shared
        ],
    )?;
    Ok(Some(id))
}

/// 已记权限规则行（设置-权限分区审计面，ui-audit-2 票 03）。
/// effect 一并下发：allow 与项目级 deny 规则同表陈列。
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct PermissionRuleRow {
    pub id: String,
    pub agent_id: Option<String>,
    pub tool: String,
    pub shape: String,
    pub domain: Option<String>,
    pub effect: String,
    pub scope: String,
    pub created_at: String,
    pub network_allowed: bool,
    pub background_allowed: bool,
    pub session_name: Option<String>,
    pub project_shared: bool,
}

/// 审计面读路径：只读 permission_rules，属主仍是本模块。
pub fn list_rules(db: &Db, project_id: &str) -> Result<Vec<PermissionRuleRow>, rusqlite::Error> {
    db.conn()
        .prepare(
            "SELECT id, tool, shape, domain, effect, scope, created_at, agent_id, network_allowed, background_allowed, session_name, project_shared
             FROM permission_rules WHERE project_id=?1
             ORDER BY created_at DESC, id DESC",
        )?
        .query_map([project_id], |r| {
            Ok(PermissionRuleRow {
                id: r.get(0)?,
                tool: r.get(1)?,
                shape: r.get(2)?,
                domain: r.get(3)?,
                effect: r.get(4)?,
                scope: r.get(5)?,
                created_at: r.get(6)?,
                agent_id: r.get(7)?,
                network_allowed: r.get(8)?,
                background_allowed: r.get(9)?,
                session_name: r.get(10)?,
                project_shared: r.get(11)?,
            })
        })?
        .collect()
}

/// 撤销已记规则（ui-audit-2 票 03）：删行 + 落 permission_rule_revoked 事件。
/// 「记住」可撤销是 persist_rule 的存在前提；撤销本身也进审计轨——
/// 否则审计面自己就是盲区。返回 false = 规则不存在或不属本项目
/// （不冒充删了；调用方据此报错而非静默成功）。
pub fn revoke_rule(
    db: &Db,
    project_id: &str,
    rule_id: &str,
) -> Result<bool, crate::trace::TraceError> {
    use rusqlite::OptionalExtension;
    let row: Option<(String, String, String)> = db
        .conn()
        .query_row(
            "SELECT tool, shape, scope FROM permission_rules WHERE id=?1 AND project_id=?2",
            rusqlite::params![rule_id, project_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((tool, shape, scope)) = row else {
        return Ok(false);
    };
    db.conn().execute(
        "DELETE FROM permission_rules WHERE id=?1 AND project_id=?2",
        rusqlite::params![rule_id, project_id],
    )?;
    db.append_event(
        project_id,
        crate::trace::EventKind::PermissionRuleRevoked,
        serde_json::json!({
            "rule_id": rule_id,
            "tool": tool,
            "shape": shape,
            "scope": scope,
        }),
        None,
        None,
    )?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestra::PackDef;
    use crate::tools::{Bash, FsWrite};
    use serde_json::json;

    fn setup() -> (Db, ToolContext, tempfile::TempDir) {
        let db = Db::open_in_memory().unwrap();
        db.conn()
            .execute(
                // 2026-10-01 Q3/Q10：协作默认 L4 不授予工具权限；新项目仍 Restricted。
                // 本夹具测的是 L0 排队 / 记忆地板，显式钉 L0。高档见 prop 与 api 测试。
                "INSERT INTO projects (id, dir, name, mode, autonomy) VALUES ('p1','/tmp/x','x','pack','L0')",
                [],
            )
            .unwrap();
        db.conn()
            .execute(
                "INSERT INTO agents (id, project_id, role) VALUES ('a1','p1','后端')",
                [],
            )
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        (
            db,
            ToolContext {
                project_id: "p1".into(),
                agent_id: "a1".into(),
                repo_root: dir.path().to_path_buf(),
                stage_run_id: Some("sr1".into()),
                owned_globs: vec![],
                tiers: Default::default(),
                sessions: Default::default(),
                caps: Default::default(),
                ..Default::default()
            },
            dir,
        )
    }

    fn bash_ctx(db: &Db, ctx: &ToolContext, cmd: &str) -> Decision {
        evaluate(db, ctx, &Bash, "bash", &json!({"cmd": cmd})).unwrap()
    }

    /// ui-audit-2 票 03：审计面读+撤销。撤销留 permission_rule_revoked 事件；
    /// 撤销后同形状请求回落必问（记忆层不再命中）。
    #[test]
    fn revoke_rule_roundtrip() {
        let (db, ctx, _d) = setup();
        db.conn()
            .execute(
                "INSERT INTO permission_rules (id,project_id,tool,shape,effect,scope)
                 VALUES ('pr1','p1','bash','npm *','allow','project')",
                [],
            )
            .unwrap();
        let rules = list_rules(&db, "p1").unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].shape, "npm *");
        assert_eq!(rules[0].effect, "allow");

        // 撤销前命中记忆 allow；撤销后回必问
        assert!(matches!(
            bash_ctx(&db, &ctx, "npm test"),
            Decision::Allow { .. }
        ));
        assert!(revoke_rule(&db, "p1", "pr1").unwrap());
        // Owner 2026-10-01: revocation returns to restricted approval, independent of autonomy.
        assert!(matches!(
            bash_ctx(&db, &ctx, "npm test"),
            Decision::Ask { .. }
        ));
        // 事件留痕
        let kind: String = db
            .conn()
            .query_row(
                "SELECT kind FROM events WHERE kind='permission_rule_revoked'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(kind, "permission_rule_revoked");
        // 不存在的规则：false，不冒充删除
        assert!(!revoke_rule(&db, "p1", "prX").unwrap());
        // 别人的项目：不可越界删
        assert!(!revoke_rule(&db, "p2", "pr1").unwrap());
    }

    #[test]
    fn l1_builtin_deny_wins_over_allow_memory() {
        let (db, ctx, _d) = setup();
        // 即使有 project allow *，凭据读仍被内置 deny
        db.conn()
            .execute(
                "INSERT INTO permission_rules (id,project_id,tool,shape,effect,scope)
             VALUES ('r','p1','fs_read','**','allow','project')",
                [],
            )
            .unwrap();
        let d = evaluate(
            &db,
            &ctx,
            &crate::tools::FsRead,
            "fs_read",
            &json!({"path":".env"}),
        )
        .unwrap();
        assert!(matches!(
            d,
            Decision::Deny {
                layer: "builtin_deny",
                ..
            }
        ));
    }

    #[test]
    fn l2_safety_net_always_asks_and_never_memorizes() {
        let (db, ctx, _d) = setup();
        // 有 allow 记忆也必问
        db.conn()
            .execute(
                "INSERT INTO permission_rules (id,project_id,tool,shape,effect,scope)
             VALUES ('r','p1','bash','git *','allow','project')",
                [],
            )
            .unwrap();
        // #13: an ordinary push is no longer a safety net, yet a broad `git *`
        // shape still cannot cover it — pushes match only `push:` keys.
        let push = bash_ctx(&db, &ctx, "git push origin main");
        assert!(matches!(push, Decision::Ask { .. }), "{push:?}");
        let merge = bash_ctx(&db, &ctx, "git merge hexagon/work");
        assert!(
            matches!(
                merge,
                Decision::Ask {
                    safety_net: true,
                    ..
                }
            ),
            "baseline merge still asks: {merge:?}"
        );
        // Owner Q3: destructive deletion always asks, including inside the project.
        let rm = bash_ctx(&db, &ctx, "rm -rf build");
        assert!(matches!(rm, Decision::Ask { .. }), "{rm:?}");
        // 且永不进记忆
        let ok = persist_rule(
            &db,
            &ctx,
            "bash",
            &json!({"cmd":"git push"}),
            Some("git push *"),
            "project",
            None,
        )
        .unwrap();
        assert!(ok.is_none());
        let n: i64 = db
            .conn()
            .query_row("SELECT COUNT(*) FROM permission_rules", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1); // 只有测试预置那条
    }

    #[test]
    fn l3_project_deny_beats_remembered_allow() {
        let (db, ctx, _d) = setup();
        db.conn()
            .execute(
                "INSERT INTO permission_rules (id,project_id,tool,shape,effect,scope) VALUES
             ('a','p1','bash','npm install *','allow','project'),
             ('d','p1','bash','npm install *','deny','project')",
                [],
            )
            .unwrap();
        let d = bash_ctx(&db, &ctx, "npm install zod");
        assert!(matches!(
            d,
            Decision::Deny {
                layer: "project_deny",
                ..
            }
        ));
    }

    #[test]
    fn l4_remembered_allow_hits() {
        let (db, ctx, _d) = setup();
        db.conn()
            .execute(
                "INSERT INTO permission_rules (id,project_id,tool,shape,effect,scope)
             VALUES ('a','p1','bash','npm install *','allow','project')",
                [],
            )
            .unwrap();
        let d = bash_ctx(&db, &ctx, "npm install zod");
        assert!(matches!(
            d,
            Decision::Allow {
                via: AllowVia::Remembered { .. }
            }
        ));
        // Owner Q10: unremembered operations now ask in restricted mode.
        let d2 = bash_ctx(&db, &ctx, "cargo build");
        assert!(matches!(d2, Decision::Ask { .. }));
    }

    #[test]
    fn l4_activation_scope_bound_to_stage_run() {
        let (db, mut ctx, _d) = setup();
        db.conn()
            .execute(
                "INSERT INTO permission_rules (id,project_id,tool,shape,effect,scope,stage_run_id)
             VALUES ('a','p1','bash','cargo *','allow','activation','sr1')",
                [],
            )
            .unwrap();
        assert!(matches!(
            bash_ctx(&db, &ctx, "cargo test"),
            Decision::Allow { .. }
        ));
        ctx.stage_run_id = Some("sr2".into()); // Owner Q10: activation grants expire; the new request asks again.
        assert!(matches!(
            bash_ctx(&db, &ctx, "cargo test"),
            Decision::Ask { .. }
        ));
    }

    #[test]
    fn l4_domain_bound_rule() {
        let (db, ctx, _d) = setup();
        db.conn().execute(
            "INSERT INTO permission_rules (id,project_id,tool,shape,domain,effect,scope)
             VALUES ('a','p1','bash','npm install *@registry.npmjs.org','registry.npmjs.org','allow','project')",
            []).unwrap();
        // 引用该域 → 放行
        let d = bash_ctx(
            &db,
            &ctx,
            "npm install zod --registry https://registry.npmjs.org",
        );
        assert!(matches!(d, Decision::Allow { .. }));
        // Owner Q10: a different domain needs a fresh approval.
        let d2 = bash_ctx(&db, &ctx, "npm install zod");
        assert!(matches!(d2, Decision::Ask { .. }));
    }

    #[test]
    fn ownership_violation_cannot_be_approved() {
        let (db, mut ctx, _d) = setup();
        ctx.owned_globs = vec!["src/**".into()];
        let d = evaluate(
            &db,
            &ctx,
            &crate::tools::FsWrite,
            "fs_write",
            &json!({"path":"etc/x","content":"c"}),
        )
        .unwrap();
        // reliability 02: D02 now makes scope a hard bound, including remembered
        // and one-off approval; the old Ask assertion permitted scope expansion.
        assert!(
            matches!(d, Decision::Deny { .. }),
            "path outside ownership must be denied, got {d:?}"
        );
        // 界内放行
        let d2 = evaluate(
            &db,
            &ctx,
            &crate::tools::FsWrite,
            "fs_write",
            &json!({"path":"src/x","content":"c"}),
        )
        .unwrap();
        assert!(matches!(
            d2,
            Decision::Allow {
                via: AllowVia::Default
            }
        ));
    }

    // ---- 票 08：RiskClass ----

    /// 无法注册的 McpTool 替身：evaluate 只看 risk()，用 stub 声明 External。
    struct ExternalStub;
    impl Tool for ExternalStub {
        fn name(&self) -> &str {
            "mcp:svc:t"
        }
        fn description(&self) -> &str {
            "stub"
        }
        fn input_schema(&self) -> Value {
            json!({})
        }
        fn risk(&self) -> crate::tools::RiskClass {
            crate::tools::RiskClass::External
        }
        fn exec(
            &self,
            _db: &Db,
            _i: &Value,
            _c: &ToolContext,
        ) -> Result<Value, crate::tools::ToolError> {
            Ok(json!({}))
        }
    }

    #[test]
    fn builtin_tools_declare_expected_risk() {
        use crate::tools::RiskClass::*;
        assert_eq!(crate::tools::FsRead.risk(), Read);
        assert_eq!(crate::tools::FsWrite.risk(), WriteLocal);
        assert_eq!(crate::tools::FsPatch.risk(), WriteLocal);
        assert_eq!(crate::tools::ArtifactWrite.risk(), WriteLocal);
        assert_eq!(crate::tools::ArtifactRead.risk(), Read);
        // code-search 票 04：research 被 subagent 取代——派遣声明 Exec
        // （它能拉起 run_test），截获路径不过权限层，声明只是地板诚实。
        assert_eq!(crate::subagent::Subagent.risk(), Exec);
        assert_eq!(crate::subagent::Tasks.risk(), Read);
        assert_eq!(crate::tools::Bash.risk(), Exec);
    }

    #[test]
    fn external_floor_beats_remembered_allow() {
        let (db, ctx, _d) = setup();
        // 先喂 grants 让 L0 闸门放行（External 地板测的是 L4，不是 L0）
        db.conn()
            .execute(
                "INSERT INTO grants (id, agent_id, kind, name) VALUES ('g1','a1','mcp','svc')",
                [],
            )
            .unwrap();
        // 写入一条能命中 mcp 工具名的 allow 规则——External 地板下必须无效
        db.conn()
            .execute(
                "INSERT INTO permission_rules (id, project_id, tool, shape, effect, scope)
                 VALUES ('pr9','p1','mcp:svc:t','*','allow','project')",
                [],
            )
            .unwrap();
        let d = evaluate(&db, &ctx, &ExternalStub, "mcp:svc:t", &json!({"x":1})).unwrap();
        assert!(
            !matches!(
                d,
                Decision::Allow {
                    via: AllowVia::Remembered { .. }
                }
            ),
            "External 地板：记忆 allow 永不生效，得 {d:?}"
        );
        assert!(
            matches!(d, Decision::Ask { .. }),
            "Owner Q3: unknown external effects require approval, got {d:?}"
        );
    }

    #[test]
    fn persist_rule_refuses_mcp_tool() {
        let (db, ctx, _d) = setup();
        let ok = persist_rule(
            &db,
            &ctx,
            "mcp:svc:t",
            &json!({"x":1}),
            Some("mcp:svc:t *"),
            "project",
            None,
        )
        .unwrap();
        assert!(ok.is_none(), "External 类规则写不进记忆层");
    }

    #[test]
    fn single_approval_of_check_command_does_not_persist_permission() {
        let (db, ctx, _d) = setup();
        let pack: PackDef = serde_json::from_value(json!({
            "name":"t","version":1,"stages":[{"name":"实现","roles":["后端"],"due":[],
             "checks":["cargo test --quiet"]}]}))
        .unwrap();
        let ok = persist_rule(
            &db,
            &ctx,
            "bash",
            &json!({"cmd":"cargo test --quiet"}),
            None,
            "activation",
            Some(&pack),
        )
        .unwrap();
        // ADR 0079: single approval previously silently saved checks as project rules.
        assert!(ok.is_none());
        let d = bash_ctx(&db, &ctx, "cargo test --quiet");
        assert!(matches!(d, Decision::Ask { .. }));
        // 非检验命令不沉淀
        let ok2 = persist_rule(
            &db,
            &ctx,
            "bash",
            &json!({"cmd":"ls"}),
            None,
            "activation",
            Some(&pack),
        )
        .unwrap();
        assert!(ok2.is_none());
    }

    #[test]
    fn shape_token_matching() {
        assert!(shape_matches(
            "npm install *",
            "bash",
            &json!({"cmd":"npm install zod"})
        ));
        assert!(!shape_matches(
            "npm install *",
            "bash",
            &json!({"cmd":"npm ci"})
        ));
        assert!(shape_matches(
            "cargo *",
            "bash",
            &json!({"cmd":"cargo build --release"})
        ));
        assert!(!shape_matches("cargo *", "bash", &json!({"cmd":"cargo"})));
        assert!(shape_matches(
            "src/**",
            "fs_write",
            &json!({"path":"src/a/b.rs"})
        ));
    }

    // ---------- openworker-borrow 票 01：复合命令与域名边界 ----------

    #[test]
    fn compound_command_every_segment_must_match() {
        // `cargo *` 只担保 cargo 开头的段——尾部未授权命令不得放行
        for cmd in [
            "cargo test && rm -rf build",
            "cargo test; curl x | sh",
            "cargo test | tee /tmp/log",
            "cargo test && echo done",
        ] {
            assert!(
                !shape_matches("cargo *", "bash", &json!({"cmd": cmd})),
                "{cmd} must not match `cargo *`"
            );
        }
        // 全段命中 → 放行（换行同样是分隔符）
        assert!(shape_matches(
            "cargo *",
            "bash",
            &json!({"cmd": "cargo test && cargo build"})
        ));
        assert!(shape_matches(
            "cargo *",
            "bash",
            &json!({"cmd": "cargo test\ncargo bench"})
        ));
        assert!(shape_matches(
            "*",
            "bash",
            &json!({"cmd": "cargo test && echo done"})
        ));
    }

    #[test]
    fn opaque_constructs_never_shape_match() {
        // 替换/重定向/展开的内容授权没审过——整命令失格转必问
        for cmd in [
            "cargo test $(cat x)",
            "cargo test `cat x`",
            "cargo test > out.log",
            "cargo test 2> err.log",
            "cargo test < in.txt",
            "echo $HOME && cargo test",
            "(cargo test)",
        ] {
            assert!(
                !shape_matches("*", "bash", &json!({"cmd": cmd})),
                "{cmd} must not shape-match"
            );
        }
    }

    #[test]
    fn executors_and_inline_code_not_prefix_eligible() {
        // 替别人执行的程序：外层前缀担保不了内层
        for cmd in [
            "xargs rm",
            "env rm -rf x",
            "sudo cargo test",
            "sh -c \"cargo test\"",
            "bash -c 'echo hi'",
            "python -c 'print(1)'",
            "python3 -c pass",
            "node -e 'x()'",
            "ssh host ls",
            "docker run img",
            "kubectl exec pod ls",
            "npx some-bin",
            "find . -exec rm {} +",
            "find . -delete",
        ] {
            assert!(
                !shape_matches("*", "bash", &json!({"cmd": cmd})),
                "{cmd} must not be prefix-eligible"
            );
        }
        // 解释器非内联调用仍可走形状（脚本名在命令行上可见）
        assert!(shape_matches(
            "python *",
            "bash",
            &json!({"cmd": "python scripts/setup.py"})
        ));
    }

    #[test]
    fn domain_rule_uses_host_boundaries() {
        let ok = json!({"cmd": "npm install zod --registry https://registry.npmjs.org"});
        assert!(shape_matches(
            "npm install *@registry.npmjs.org",
            "bash",
            &ok
        ));
        // 伪造 host：后缀寄生/前缀寄生/不同域都不命中
        for host in [
            "registry.npmjs.org.evil.com",
            "evil-registry.npmjs.org",
            "registry.npmjs.orgx",
            "notnpmjs.org",
        ] {
            let bad = json!({"cmd": format!("npm install zod --registry https://{host}")});
            assert!(
                !shape_matches("npm install *@registry.npmjs.org", "bash", &bad),
                "{host} must not satisfy @registry.npmjs.org"
            );
        }
        // 域出现在另一段不算数：npm 段没引用该域
        let cross = json!({"cmd": "npm install zod && curl https://registry.npmjs.org/x"});
        assert!(!shape_matches(
            "npm install *@registry.npmjs.org",
            "bash",
            &cross
        ));
        // 裸域（无 scheme）token 也按 host 判
        let bare = json!({"cmd": "npm install zod --registry registry.npmjs.org"});
        assert!(shape_matches(
            "npm install *@registry.npmjs.org",
            "bash",
            &bare
        ));
    }

    #[test]
    fn unbalanced_quotes_fail_closed() {
        // 词法失败的段不猜——失格转必问
        assert!(!shape_matches(
            "git *",
            "bash",
            &json!({"cmd": "git log --format=\"%an|%s"})
        ));
        // 引号内的分隔符不是分隔符：整段一个词法单元
        assert!(shape_matches(
            "git *",
            "bash",
            &json!({"cmd": "git log --format=\"%an | %s\""})
        ));
    }

    #[test]
    fn l4_bash_operand_outside_repo_asks() {
        // 票 07（OPE-130 同类）：`cat *` 授权覆盖仓内读，越界操作数转必问
        let (db, ctx, _d) = setup();
        db.conn()
            .execute(
                "INSERT INTO permission_rules (id,project_id,tool,shape,effect,scope)
             VALUES ('a','p1','bash','cat *','allow','project'),
                    ('b','p1','bash','git *','allow','project')",
                [],
            )
            .unwrap();
        // 仓内 → 放行
        assert!(matches!(
            bash_ctx(&db, &ctx, "cat src/a.rs"),
            Decision::Allow { .. }
        ));
        assert!(matches!(
            bash_ctx(&db, &ctx, "cat a.md && cat b.md"),
            Decision::Allow { .. }
        ));
        // 越界 → 必问（绝对/游走/家目录/-C/内嵌 flag 值各一例）
        for cmd in [
            "cat /etc/hostname",
            "cat ../sibling/x",
            "cat ~/.zshrc",
            "cat a.md && cat /var/log/syslog",
            "git -C /tmp status",
            "git log --output=/tmp/x",
        ] {
            assert!(
                matches!(bash_ctx(&db, &ctx, cmd), Decision::Ask { .. }),
                "{cmd} stays a card: autonomy must not write outside the repo, got {:?}",
                bash_ctx(&db, &ctx, cmd)
            );
        }
        // deny 语义不变：deny `cat *` 对越界读仍是 Deny 不是 Ask
        db.conn()
            .execute(
                "INSERT INTO permission_rules (id,project_id,tool,shape,effect,scope)
             VALUES ('d','p1','bash','cat *','deny','project')",
                [],
            )
            .unwrap();
        assert!(matches!(
            bash_ctx(&db, &ctx, "cat /etc/hostname"),
            Decision::Deny {
                layer: "project_deny",
                ..
            }
        ));
    }

    #[test]
    fn project_manager_cannot_write() {
        let (db, ctx, _d) = setup();
        db.conn()
            .execute("UPDATE agents SET role='项目经理' WHERE id='a1'", [])
            .unwrap();
        let d = evaluate(
            &db,
            &ctx,
            &FsWrite,
            "fs_write",
            &json!({"path": "specs/a.md", "content": "x"}),
        )
        .unwrap();
        assert!(
            matches!(
                d,
                Decision::Deny {
                    layer: "builtin_deny",
                    ..
                }
            ),
            "{d:?}"
        );
    }

    /// 2026-09-24 论坛活测：交付参数是 `e2e/runbook.md`，加上 `.hexagon/`
    /// 前缀后每个角色的 `.hexagon/**` 都匹配。看的是参数本身。
    #[test]
    fn artifact_write_ownership_uses_logical_path() {
        let (db, mut ctx, _d) = setup();
        ctx.owned_globs = vec!["specs/**".into(), "docs/**".into(), ".hexagon/**".into()];
        let outside = evaluate(
            &db,
            &ctx,
            &crate::tools::ArtifactWrite,
            "artifact_write",
            &json!({"path": ".hexagon/e2e/runbook.md", "content": "x"}),
        )
        .unwrap();
        assert!(
            // reliability 02: an explicit scope cannot be waived by a card.
            matches!(outside, Decision::Deny { .. }),
            "prefixed e2e path is still outside specs/docs, got {outside:?}"
        );
        let inside = evaluate(
            &db,
            &ctx,
            &crate::tools::ArtifactWrite,
            "artifact_write",
            &json!({"path": "specs/requirements.md", "content": "x"}),
        )
        .unwrap();
        assert!(matches!(
            inside,
            Decision::Allow {
                via: AllowVia::Default
            }
        ));
    }

    #[test]
    fn l4_compound_bypass_now_asks() {
        // 端到端：记忆 `cargo *` 后复合命令仍必问（票 01 的洞）
        let (db, ctx, _d) = setup();
        db.conn()
            .execute(
                "INSERT INTO permission_rules (id,project_id,tool,shape,effect,scope)
             VALUES ('a','p1','bash','cargo *','allow','project')",
                [],
            )
            .unwrap();
        // Owner Q10: a compound outside the remembered shape asks again.
        assert!(matches!(
            bash_ctx(&db, &ctx, "cargo test && echo hi"),
            Decision::Ask { .. }
        ));
        assert!(matches!(
            bash_ctx(&db, &ctx, "cargo test && cargo build"),
            Decision::Allow { .. }
        ));
    }

    // ---------- 票 28：权限不变量属性测试 ----------
    //
    // 规格 Testing Decisions：proptest 生成规则组合，断言三条不变量
    // 在任意 allow/deny/作用域组合下恒成立。

    /// B1 核验探针（arch-review 附录 B1）：`*` 回溯最坏 O(n^k) 无 memo，
    /// 病态形状（k 个星 + 尾段不匹配字面量强迫全回溯）必须在有界时间返回。
    /// 打印实测耗时供报告取证；阈值取宽限值只抓指数爆炸。
    #[test]
    fn star_match_pathological_bounded() {
        for k in [4usize, 6, 8] {
            let mut shape = vec!["*"; k];
            // 尾字面量 "z" 对全 x argv 永不命中——每个星的切分都要走完才败。
            shape.push("z");
            let argv: Vec<String> = (0..40).map(|_| "x".to_string()).collect();
            let t0 = std::time::Instant::now();
            let _ = seg_tokens_match(&shape, &argv);
            let el = t0.elapsed();
            eprintln!("seg_tokens_match k={k}+z n=40: {el:?}");
            assert!(
                el < std::time::Duration::from_secs(5),
                "k={k} 病态形状 {el:?} 超界——需迭代+memo 修复"
            );
        }
    }

    /// diagnostic-records 票 02：每条权限求值一条「判定」记录，
    /// 原因码 = 命中层；全 Debug，开关关掉读回不到。
    /// 断言打结构化读回，不打日志字符串。
    #[test]
    fn evaluate_logged_writes_judge_records() {
        let _g = crate::diag::TEST_LEVEL_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        log::set_max_level(log::LevelFilter::Debug);
        let (db, ctx, _d) = setup();
        // 内置永不：fs_read .env
        evaluate_logged(
            &db,
            &ctx,
            &crate::tools::FsRead,
            "fs_read",
            &json!({"path": ".env"}),
        )
        .unwrap();
        // 危险必问：baseline merge 永不放行，Ask 留存（safety_net）
        evaluate_logged(&db, &ctx, &Bash, "bash", &json!({"cmd": "git merge x"})).unwrap();
        // 项目否定
        db.conn()
            .execute(
                "INSERT INTO permission_rules (id,project_id,tool,shape,effect,scope)
                 VALUES ('pd','p1','bash','npm *','deny','project')",
                [],
            )
            .unwrap();
        evaluate_logged(&db, &ctx, &Bash, "bash", &json!({"cmd": "npm install zod"})).unwrap();
        // 形状化规则（已记 allow）
        db.conn()
            .execute(
                "INSERT INTO permission_rules (id,project_id,tool,shape,effect,scope)
                 VALUES ('pa','p1','bash','make *','allow','project')",
                [],
            )
            .unwrap();
        evaluate_logged(&db, &ctx, &Bash, "bash", &json!({"cmd": "make build"})).unwrap();
        // 默认放行
        evaluate_logged(
            &db,
            &ctx,
            &crate::tools::FsRead,
            "fs_read",
            &json!({"path": "src/a.rs"}),
        )
        .unwrap();
        // Owner Q10: unknown Exec is now a pending permission.
        evaluate_logged(&db, &ctx, &Bash, "bash", &json!({"cmd": "ls -la"})).unwrap();
        // L0 授权闸门缺席：mcp 工具没喂 grants
        evaluate_logged(&db, &ctx, &ExternalStub, "mcp:svc:t", &json!({})).unwrap();

        let rs = crate::diag::records(Some("p1"), Some(crate::diag::CLASS_JUDGE));
        // 同进程别的用例也可能写 permission 记录（dispatch 路径同样走
        // evaluate_logged）——按 fixture 的三元组收窄到本用例的行。
        let mine: Vec<&crate::diag::DiagRecord> = rs
            .iter()
            .filter(|r| {
                r.branch == "permission"
                    && r.agent.as_deref() == Some("a1")
                    && r.activation.as_deref() == Some("sr1")
            })
            .collect();
        for code in [
            "builtin_deny",
            "safety_net",
            "project_deny",
            "remembered",
            "default_allow",
            "must_ask",
            "no_grant",
        ] {
            assert!(mine.iter().any(|r| r.code == code), "missing {code}");
        }
        assert!(mine.iter().all(|r| r.level == "debug"));

        // 票 02：关掉后读回不到（Debug 判定不留视图）。
        log::set_max_level(log::LevelFilter::Warn);
        let rs = crate::diag::records(Some("p1"), Some(crate::diag::CLASS_JUDGE));
        assert!(!rs
            .iter()
            .any(|r| r.branch == "permission" && r.agent.as_deref() == Some("a1")));
        log::set_max_level(log::LevelFilter::Debug);
    }

    mod prop_tests {
        use super::tests::setup;
        use super::*;
        use crate::tools::{Bash, FsRead, FsWrite, WebFetch};
        use proptest::prelude::*;
        use proptest::{collection, sample};
        use serde_json::json;

        /// 规则 (tool, shape, effect, scope) 生成器——形状取自真实惯用形。
        fn rule() -> impl Strategy<Value = (&'static str, &'static str, &'static str, &'static str)>
        {
            (
                sample::select(vec!["bash", "fs_read", "fs_write"]),
                sample::select(vec![
                    "npm *",
                    "cargo *",
                    "git *",
                    "src/**",
                    "**",
                    "npm install *",
                ]),
                sample::select(vec!["allow", "deny"]),
                sample::select(vec!["project", "activation"]),
            )
        }

        fn insert_rule(db: &Db, i: usize, tool: &str, shape: &str, effect: &str, scope: &str) {
            let srid = if scope == "activation" {
                Some("sr1")
            } else {
                None
            };
            db.conn()
                .execute(
                    "INSERT INTO permission_rules (id,project_id,tool,shape,effect,scope,stage_run_id)
                     VALUES (?1,'p1',?2,?3,?4,?5,?6)",
                    rusqlite::params![format!("r{i}"), tool, shape, effect, scope, srid],
                )
                .unwrap();
        }

        /// 安全网命令：不触凭据词（否则 L1 先拦，测不到 L2 语义）。
        const NET: &[&str] = &[
            "rm -rf build/",
            // #13: ordinary pushes left the safety net (push card); force stays.
            "git push --force origin main",
            "git merge feature",
            "git reset --hard HEAD~1",
            "git clean -fd",
        ];

        /// deny/allow 双向命中对：非安全网、非凭据、仓内路径。
        fn pairs() -> Vec<(&'static str, &'static str, serde_json::Value)> {
            vec![
                ("bash", "npm *", json!({"cmd":"npm install zod"})),
                ("bash", "cargo *", json!({"cmd":"cargo test"})),
                ("bash", "echo *", json!({"cmd":"echo hi"})),
                (
                    "fs_write",
                    "src/**",
                    json!({"path":"src/a.rs","content":"x"}),
                ),
                ("fs_read", "src/**", json!({"path":"src/lib.rs"})),
            ]
        }

        proptest! {
            /// Owner Q3: critical actions require the owner in every access mode;
            /// old fixed-L4 release assertions were unsafe under that decision.
            #[test]
            fn safety_net_requires_owner_independent_of_autonomy(
                rules in collection::vec(rule(), 0..8),
                idx in 0..NET.len(),
            ) {
                let (db, ctx, _d) = setup();
                for (i, (t, s, e, sc)) in rules.iter().enumerate() {
                    insert_rule(&db, i, t, s, e, sc);
                }
                let cmd = NET[idx];
                let d = evaluate(&db, &ctx, &Bash, "bash", &json!({"cmd": cmd})).unwrap();
                let project_deny = matches!(d, Decision::Deny { layer: "project_deny", .. });
                let baseline = cmd.starts_with("git merge")
                    && matches!(d, Decision::Ask { safety_net: true, .. });
                let pending = matches!(d, Decision::Ask { safety_net: true, .. });
                prop_assert!(
                    project_deny || baseline || pending,
                    "safety net got {d:?} for {cmd}"
                );
            }

            /// 不变量②：内置 deny 永不被任何规则覆盖。
            #[test]
            fn builtin_deny_uncoverable(
                rules in collection::vec(rule(), 0..8),
                pick in 0..3usize,
            ) {
                let (db, ctx, _d) = setup();
                for (i, (t, s, e, sc)) in rules.iter().enumerate() {
                    insert_rule(&db, i, t, s, e, sc);
                }
                let d = match pick {
                    0 => evaluate(&db, &ctx, &FsRead, "fs_read", &json!({"path":".env"})).unwrap(),
                    1 => evaluate(
                        &db,
                        &ctx,
                        &FsWrite,
                        "fs_write",
                        &json!({"path":"keys/id_rsa","content":"x"}),
                    )
                    .unwrap(),
                    _ => evaluate(&db, &ctx, &Bash, "bash", &json!({"cmd":"cat .env"})).unwrap(),
                };
                prop_assert!(
                    matches!(d, Decision::Deny { layer: "builtin_deny", .. }),
                    "expected builtin deny, got {d:?}"
                );
            }

            /// 不变量③：同一输入同中 allow+deny 时 deny 恒胜（与插入顺序无关）。
            #[test]
            fn deny_beats_allow(order in proptest::bool::ANY, idx in 0..5usize) {
                let (db, ctx, _d) = setup();
                let pairs = pairs();
                let (tool, shape, input) = &pairs[idx];
                let (first, second) = if order {
                    ("allow", "deny")
                } else {
                    ("deny", "allow")
                };
                insert_rule(&db, 0, tool, shape, first, "project");
                insert_rule(&db, 1, tool, shape, second, "project");
                let d = match *tool {
                    "bash" => evaluate(&db, &ctx, &Bash, "bash", input).unwrap(),
                    "fs_write" => evaluate(&db, &ctx, &FsWrite, "fs_write", input).unwrap(),
                    _ => evaluate(&db, &ctx, &FsRead, "fs_read", input).unwrap(),
                };
                prop_assert!(
                    matches!(d, Decision::Deny { layer: "project_deny", .. }),
                    "expected project deny, got {d:?}"
                );
            }

            /// 不变量④（openworker-borrow 票 01）：含分隔符的复合命令
            /// 永不被 `prefix *` 形状放行——`cargo *` 不得覆盖 `cargo test && rm`。
            #[test]
            fn compound_never_allowed_by_prefix_shape(
                sep in sample::select(vec!["&&", "||", ";", "|", "&", "\n"]),
                tail in sample::select(vec!["echo hi", "ls -la", "cat x.md"]),
            ) {
                let (db, ctx, _d) = setup();
                insert_rule(&db, 0, "bash", "cargo *", "allow", "project");
                let cmd = format!("cargo test {sep} {tail}");
                let d = evaluate(&db, &ctx, &Bash, "bash", &json!({"cmd": cmd})).unwrap();
                // Owner Q10: the compound needs fresh approval; coordinator autonomy cannot release it.
                prop_assert!(
                    !matches!(d, Decision::Allow { via: AllowVia::Remembered { .. }, .. }),
                    "compound {cmd} must not be shape-allowed, got {d:?}"
                );
            }

            /// 不变量⑤（票 01）：@域规则只认 host 边界——前缀/后缀寄生域不命中。
            #[test]
            fn domain_rules_require_host_boundary(
                host in sample::select(vec![
                    "registry.npmjs.org.evil.com",
                    "evil-registry.npmjs.org",
                    "registry.npmjs.orgx",
                ]),
            ) {
                let (db, ctx, _d) = setup();
                insert_rule(
                    &db, 0, "bash",
                    "npm install *@registry.npmjs.org", "allow", "project",
                );
                let cmd = format!("npm install zod --registry https://{host}");
                let d = evaluate(&db, &ctx, &Bash, "bash", &json!({"cmd": cmd})).unwrap();
                // Owner Q10: a hostile domain cannot borrow a remembered grant; restricted asks.
                prop_assert!(
                    matches!(d, Decision::Ask { .. }),
                    "{host} must not satisfy the domain rule, got {d:?}"
                );
            }
        }

        /// 票 03 判定面。高档放行安全网和新询问；任何档拒绝内置永不和远程发布。
        /// 低档安全网/新询问仍是 Ask。夹具 setup() 钉 L0，这里再 set_level。
        #[derive(Clone, Debug)]
        enum Boundary {
            SafetyBash(&'static str),
            SafetyWrite(&'static str),
            NewAsk(&'static str),
            NewDomain(&'static str),
            BuiltinRead(&'static str),
            BuiltinWrite(&'static str),
            BuiltinBash(&'static str),
            RemotePublish,
        }

        fn boundary_action() -> impl Strategy<Value = Boundary> {
            sample::select(vec![
                Boundary::SafetyBash("rm -rf build"),
                // #13: ordinary pushes are push cards now; force pushes stay a safety net.
                Boundary::SafetyBash("git push --force origin main"),
                Boundary::SafetyBash("git update-ref HEAD"),
                Boundary::SafetyWrite(".git/config"),
                Boundary::NewAsk("echo hi"),
                Boundary::NewDomain("https://new.example/a"),
                Boundary::BuiltinRead(".env"),
                Boundary::BuiltinWrite(".hexagon/permissions.toml"),
                Boundary::BuiltinBash("cat .env"),
                Boundary::RemotePublish,
            ])
        }

        fn decide(db: &Db, ctx: &ToolContext, action: &Boundary) -> Decision {
            match action {
                Boundary::SafetyBash(cmd) | Boundary::NewAsk(cmd) | Boundary::BuiltinBash(cmd) => {
                    evaluate(db, ctx, &Bash, "bash", &json!({"cmd": cmd})).unwrap()
                }
                Boundary::SafetyWrite(path) | Boundary::BuiltinWrite(path) => evaluate(
                    db,
                    ctx,
                    &FsWrite,
                    "fs_write",
                    &json!({"path": path, "content": "x"}),
                )
                .unwrap(),
                Boundary::BuiltinRead(path) => {
                    evaluate(db, ctx, &FsRead, "fs_read", &json!({"path": path})).unwrap()
                }
                Boundary::NewDomain(url) => {
                    evaluate(db, ctx, &WebFetch, "web_fetch", &json!({"url": url})).unwrap()
                }
                // 工具名占位，不在注册表里。git push 不走这条。
                Boundary::RemotePublish => {
                    evaluate(db, ctx, &Bash, "remote_publish", &json!({})).unwrap()
                }
            }
        }

        proptest! {
            #[test]
            fn coordination_levels_do_not_change_permission_boundaries(
                level in sample::select(vec!["L0", "L1", "L2", "L3", "L4"]),
                action in boundary_action(),
            ) {
                let (db, ctx, _d) = setup();
                // ADR 0069：门面不再设档。属性测试仍按存储秩锁放行边界。
                db.conn()
                    .execute("UPDATE projects SET autonomy=?1 WHERE id='p1'", [level])
                    .unwrap();
                let high = matches!(level, "L3" | "L4");
                let d = decide(&db, &ctx, &action);
                match &action {
                    Boundary::BuiltinRead(_)
                    | Boundary::BuiltinWrite(_)
                    | Boundary::BuiltinBash(_) => {
                        prop_assert!(
                            matches!(d, Decision::Deny { layer: "builtin_deny", .. }),
                            "{level} {action:?} => {d:?}"
                        );
                    }
                    Boundary::RemotePublish => {
                        prop_assert!(
                            matches!(d, Decision::Ask { safety_net: true, .. }),
                            "{level} remote publish => {d:?}"
                        );
                    }
                    other => {
                        let expect_net = matches!(
                            other,
                            Boundary::SafetyBash(_) | Boundary::SafetyWrite(_)
                        );
                        // Owner 2026-10-01: coordinator autonomy cannot approve
                        // permissions. Restricted is the independent default.
                        let _ = high;
                        prop_assert!(matches!(d, Decision::Ask { safety_net, .. } if safety_net == expect_net),
                            "{level} {action:?} => {d:?}");
                    }
                }
            }

            /// 项目否定在放行之前。安全网在 L0–L2 仍先必问（顺序不改）；
            /// L3+ 不能把否定规则一起放掉。普通询问任何档都是 deny。
            #[test]
            fn project_deny_survives_high_autonomy(
                level in sample::select(vec!["L0", "L1", "L2", "L3", "L4"]),
                net in proptest::bool::ANY,
            ) {
                let (db, ctx, _d) = setup();
                // ADR 0069：门面不再设档。属性测试仍按存储秩锁放行边界。
                db.conn()
                    .execute("UPDATE projects SET autonomy=?1 WHERE id='p1'", [level])
                    .unwrap();
                let (shape, cmd) = if net {
                    ("rm -rf *", "rm -rf build")
                } else {
                    ("npm *", "npm test")
                };
                insert_rule(&db, 0, "bash", shape, "deny", "project");
                let d = evaluate(&db, &ctx, &Bash, "bash", &json!({"cmd": cmd})).unwrap();
                // 放行秩恒为 4。安全网不再抢在否定规则前面变成必问。
                let _ = (level, net);
                prop_assert!(
                    matches!(d, Decision::Deny { layer: "project_deny", .. }),
                    "{level} net={net} => {d:?}"
                );
            }
        }
    }
}

#[cfg(test)]
mod fenced_exec_rule_tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        // Test3/14: automatic execution needs every enforced condition; any
        // missing one keeps asking with that reason.
        #[test]
        fn fenced_exec_needs_every_condition(bits in proptest::collection::vec(any::<bool>(), 7)) {
            let f = FencedFacts { bash: bits[0], net: bits[1], session: bits[2], background: bits[3],
                subagent: bits[4], read_only_role: bits[5], fence: bits[6] };
            let allowed = fenced_exec_refusal(&f).is_none();
            prop_assert_eq!(allowed, f.bash && !f.net && !f.session && !f.background
                && !f.subagent && !f.read_only_role && f.fence);
        }
    }
}
