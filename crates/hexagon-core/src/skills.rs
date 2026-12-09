//! 技能层（openworker-borrow 票 09）：SKILL.md 渐进披露。
//!
//! 出处：OpenWorker `coworker/skills/{base,store}.py`（registry/store/mute
//! 三件套结构照搬）。一个技能 = 一个含 `SKILL.md` 的目录
//! （YAML frontmatter：name/description + 正文指令 + 可选资源文件）。
//!
//! 渐进披露：系统提示只注入一行式 catalog（`- name: desc`），全文经
//! `load_skill` 只读工具按需取——窄上下文只装指针，「接口设计规范」
//! 「测试约定」这类知识不再膨胀每个角色提示。
//!
//! 目录优先级：项目 `.hexagon/skills/` > 全局 `~/.hexagon/skills/`
//! （全局先扫，同名被项目覆盖——就近原则）。
//!
//! 边界（防自授）：skills 目录是负责人管理的提示词内容，agent 写入被
//! `tools::is_agent_policy_path` 硬拒——写进 SKILL.md = 给自己追加
//! 指令，与 permission_rules 同类。

use std::collections::{BTreeMap, HashSet};
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// 技能名长度上限（store.py `_MAX_NAME` 同值）。
const MAX_NAME: usize = 64;

/// 给 Agent 看的名字。目录仍是 `经验-<角色>`，避免两个角色互相覆盖。
/// 目录里只有一份经验时显示「经验」。两份同时出现时带上角色，否则两行名字一样，
/// 点名分不清该加载哪一份。
pub fn experience_display(name: &str) -> &str {
    if name.starts_with("经验-") {
        "经验"
    } else {
        name
    }
}

/// 目录行上的名字。`multi` 为真时写成 `经验（角色）`，点名加载认这个形状。
pub fn experience_catalog_label(name: &str, multi: bool) -> String {
    if multi {
        if let Some(role) = name.strip_prefix("经验-") {
            if !role.is_empty() {
                return format!("经验（{role}）");
            }
        }
    }
    experience_display(name).to_string()
}

/// `load_skill` 的名字落到目录名。`经验` 用当前角色；`经验（角色）` 用括号里的角色。
pub fn experience_load_name(requested: &str, role: &str) -> String {
    let requested = requested.trim();
    if requested == "经验" {
        return experience_dir_name(role);
    }
    if let Some(rest) = requested.strip_prefix("经验（") {
        if let Some(role) = rest.strip_suffix('）') {
            if !role.is_empty() && !role.contains('/') && !role.contains('\\') {
                return experience_dir_name(role);
            }
        }
    }
    requested.to_string()
}

pub fn experience_dir_name(role: &str) -> String {
    format!("经验-{role}")
}

#[derive(Debug, Clone)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// Owner-only invocation metadata; never inferred from model tool input.
    pub disable_model_invocation: bool,
    /// 完整正文——按需加载，不进系统提示。
    pub instructions: String,
    /// Digest of the exact source bytes parsed, before governed loading filters.
    pub(crate) source_digest: String,
    pub(crate) canonical_source: String,
    /// 技能目录（资源/脚本所在），agent 可按需 fs_read。
    pub path: PathBuf,
}

/// 技能名 = 目录名。禁 `..`、`/`、`\` 和空白——拒绝能逃出技能目录的形态。
/// 允许 Unicode 字母：经验技能的目录是 `经验-<角色名>`（ADR 0069）。
/// 被否决：只留 ASCII。那样经验技能在装载时被丢掉。
pub fn validate_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("skill name is required".into());
    }
    if name.len() > MAX_NAME {
        return Err(format!("skill name too long (limit {MAX_NAME})"));
    }
    if name.contains("..")
        || name.contains('/')
        || name.contains('\\')
        || name.chars().any(|c| c.is_whitespace() || c.is_control())
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return Err(
            "skill name may only contain letters, digits, dots, dashes, underscores".into(),
        );
    }
    Ok(name.to_string())
}

/// 加载器：构造即扫描；miss 时 rescan（会话中新建的技能也能取到——
/// catalog 行静止到下一会话，但显式点名不许 404）。
/// 三层就近优先：内置预置 < 全局 < 项目（内置是最底层种子——此前
/// presets/skills 嵌二进制却不在 loader 里，角色默认技能名全 404；
/// global-config 票 03 修）。
pub struct SkillLoader {
    inspect: bool,
    dirs: Vec<PathBuf>,
    skills: BTreeMap<String, Skill>,
    origins: BTreeMap<String, Vec<PathBuf>>,
}

/// Local regular-file reads yield to their caller's deadline between chunks.
pub(crate) struct CheckedRead<'a, R>(pub R, pub &'a dyn Fn() -> bool);
impl<R: std::io::Read> std::io::Read for CheckedRead<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !(self.1)() {
            return Err(std::io::Error::other("host read cancelled"));
        }
        let limit = buf.len().min(64 * 1024);
        self.0.read(&mut buf[..limit])
    }
}

impl SkillLoader {
    /// Resolve one selected source at the catalog's existing precedence.
    /// Suggestions and the live manual gate need only the selected metadata.
    pub(crate) fn resolve(
        root: &Path,
        name: &str,
        metadata_only: bool,
        active: &dyn Fn() -> bool,
    ) -> Option<Skill> {
        resolve_skill(name, &skill_dirs(root), metadata_only, true, active)
    }

    pub fn new(dirs: Vec<PathBuf>) -> Self {
        Self::scan(dirs, false)
    }

    fn scan(dirs: Vec<PathBuf>, inspect: bool) -> Self {
        let mut l = Self {
            inspect,
            dirs,
            skills: BTreeMap::new(),
            origins: BTreeMap::new(),
        };
        l.rescan();
        l
    }

    pub fn rescan(&mut self) {
        self.skills.clear();
        self.origins.clear();
        // 内置层垫底——必须在 rescan 里重插（曾在 new() 插入后被这里的
        // clear() 清掉：catalog 永远空、角色默认技能名全 404，e2e_live
        // 活测实证）。path 为空路径作标记（listing 判 origin="builtin"）。
        for (name, text) in crate::presets::SKILL_FILES {
            if let Some(s) = parse_text(text, name, PathBuf::new(), !self.inspect) {
                self.insert(s);
            }
        }
        // 顺序即优先级：先扫的被后扫的覆盖（内置 < 全局 → 项目）。
        for dir in self.dirs.clone() {
            self.discover(&dir);
        }
    }

    fn discover(&mut self, dir: &Path) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut subs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        subs.sort();
        for sub in subs {
            let md = sub.join("SKILL.md");
            if md.is_file() {
                if let Some(s) = parse_skill_source(&md, false, !self.inspect) {
                    self.insert(s);
                }
            }
        }
    }

    fn insert(&mut self, skill: Skill) {
        if self.inspect {
            self.origins
                .entry(skill.name.clone())
                .or_default()
                .push(skill.path.clone());
        }
        self.skills.insert(skill.name.clone(), skill);
    }

    pub(crate) fn inspect(root: &Path, preferred: &[String]) -> Vec<SkillFact> {
        let loader = Self::scan(skill_dirs(root), true);
        // No stage/activation was supplied. Only the unconditional mute layers
        // apply here. The turn adds its own session row and explicit invocations.
        let muted = effective_muted(root, GLOBAL_MUTE_SESSION);
        loader
            .skills
            .values()
            .map(|skill| SkillFact {
                name: skill.name.clone(),
                sources: loader.origins[&skill.name]
                    .iter()
                    .map(|p| SkillSource {
                        directory: p.file_name().map(|n| n.to_string_lossy().into_owned()),
                        scope: if p.as_os_str().is_empty() {
                            "builtin"
                        } else if p.starts_with(root.join(".hexagon/skills")) {
                            "project"
                        } else {
                            "global"
                        }
                        .into(),
                    })
                    .collect(),
                manual_only: skill.disable_model_invocation,
                muted: muted.contains(&skill.name),
                preferred: preferred.contains(&skill.name),
                version: skill.source_digest.clone(),
            })
            .collect()
    }

    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.skills.get(name)
    }

    /// 可用的技能名（扣掉本会话 mute 的）。
    pub fn visible_names(&self, muted: &HashSet<String>) -> Vec<String> {
        self.skills
            .keys()
            .filter(|n| !muted.contains(*n))
            .cloned()
            .collect()
    }

    /// 2026-10-01 owner ticket 02: the imported catalog reached 159 KB.
    /// Bounded pointers + explicit search replace injecting every installed skill.
    pub fn catalog_text(&self, muted: &HashSet<String>) -> Option<String> {
        self.catalog_for_task(muted, "", &[], &HashSet::new())
    }

    pub fn catalog_for_task(
        &self,
        muted: &HashSet<String>,
        query: &str,
        preferred: &[String],
        manual: &HashSet<String>,
    ) -> Option<String> {
        let candidates = self.ranked(query, muted, preferred, manual);
        let mut text = String::from(
            "Skills: select a small relevant set before substantial work; call search_skills(query) for task-specific candidates (use English synonyms when useful), then load_skill(name). Search is discovery, load is reading instructions, neither proves the skill workflow was completed. All roles may discover skills. Respect the owner’s chosen design, role boundaries and permissions; ask when skills conflict or a design decision is required. Skills marked manual-only require an explicit owner $skill-name invocation. Candidate pointers (bounded; not the entire catalog):\n",
        );
        let multi = candidates
            .iter()
            .filter(|s| s.name.starts_with("经验-"))
            .count()
            > 1;
        for skill in candidates.into_iter().take(24) {
            let line = format!(
                "- {}: {}\n",
                experience_catalog_label(&skill.name, multi),
                excerpt(&skill.description, 180)
            );
            if text.len() + line.len() > 8192 {
                break;
            }
            text.push_str(&line);
        }
        Some(text)
    }

    /// One deterministic ranking serves both initial pointers and on-demand search.
    /// Search metadata never includes skill bodies, and exact names always win.
    pub fn search(
        &self,
        query: &str,
        muted: &HashSet<String>,
        manual: &HashSet<String>,
    ) -> Vec<&Skill> {
        self.ranked(query, muted, &[], manual)
            .into_iter()
            .take(12)
            .collect()
    }

    fn ranked(
        &self,
        query: &str,
        muted: &HashSet<String>,
        preferred: &[String],
        manual: &HashSet<String>,
    ) -> Vec<&Skill> {
        let query = query.chars().take(2048).collect::<String>().to_lowercase();
        let mut terms: Vec<String> = query
            .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
            .filter(|s| s.chars().count() >= 2)
            .take(64)
            .map(str::to_string)
            .collect();
        // The installed catalog is often English while owner requests are Chinese.
        // These are search synonyms, not authority or a claim that a skill fits.
        for (needle, synonyms) in [
            ("设计", "design ui ux"),
            ("界面", "design ui frontend"),
            ("性能", "performance profiling"),
            ("测试", "test testing qa"),
            ("安全", "security"),
            ("文档", "documentation writing"),
            ("前端", "frontend react"),
            ("后端", "backend api"),
            ("调试", "debug diagnosing"),
            ("研究", "research"),
        ] {
            if query.contains(needle) {
                terms.extend(synonyms.split_whitespace().map(str::to_string));
            }
        }
        terms.sort();
        terms.dedup();
        let mut ranked: Vec<_> = self
            .skills
            .values()
            .filter(|s| {
                !muted.contains(&s.name)
                    && (!s.disable_model_invocation || manual.contains(&s.name))
            })
            .map(|s| {
                let name = s.name.to_lowercase();
                let description = s.description.to_lowercase();
                let score = usize::from(!query.is_empty() && name == query) * 10000
                    + usize::from(manual.contains(&s.name)) * 5000
                    + usize::from(preferred.contains(&s.name)) * 1000
                    + terms
                        .iter()
                        .map(|term| {
                            usize::from(name.contains(term)) * 10
                                + usize::from(description.contains(term)) * 2
                        })
                        .sum::<usize>();
                (score, s)
            })
            .collect();
        ranked.sort_by(|(sa, a), (sb, b)| sb.cmp(sa).then(a.name.cmp(&b.name)));
        ranked
            .into_iter()
            .filter(|(score, _)| query.trim().is_empty() || *score > 0)
            .map(|(_, s)| s)
            .collect()
    }
}

fn unquote(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
        .unwrap_or(value)
}

/// Explicit invocation spelling in authenticated owner messages: $name or [$name].
/// Skill bodies, filenames, role prose and model-supplied flags grant nothing.
pub(crate) fn explicit_invocations(body: &str) -> HashSet<String> {
    body.split('$')
        .skip(1)
        .filter_map(|part| {
            let name: String = part
                .chars()
                .take_while(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
                .collect();
            validate_name(&name).ok()
        })
        .collect()
}

fn excerpt(text: &str, max: usize) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}

/// frontmatter 解析：只认 `---` 头块里的 name/description，
/// 缺 name 用目录名兜底（与 OpenWorker `_parse_skill` 同语义）。
fn parse_skill(md: &Path) -> Option<Skill> {
    parse_skill_source(md, false, true)
}

fn parse_skill_source(md: &Path, header_only: bool, report: bool) -> Option<Skill> {
    parse_confined(md, header_only, report, None, &|| true)
}

fn parse_confined(
    md: &Path,
    header_only: bool,
    report: bool,
    layer: Option<&Path>,
    active: &dyn Fn() -> bool,
) -> Option<Skill> {
    // reliability 03: metadata and instructions are content reads too. An
    // innocent SKILL.md alias must not import credential bytes into the prompt.
    let started = std::time::Instant::now();
    if crate::tools::sensitive_file_path(md) {
        if report {
            crate::tools::record_sensitive_read_rejection(started);
        }
        return None;
    }
    // Ticket 25: a project SKILL.md alias must not turn private worker state
    // into instructions. Check before reading; a later digest cannot undo a leak.
    if let Some(root) = md.ancestors().nth(4).filter(|r| is_evaluation_worker(r)) {
        let expected = root.canonicalize().ok()?.join(md.strip_prefix(root).ok()?);
        if md.canonicalize().ok()? != expected {
            if report {
                crate::tools::record_sensitive_read_rejection(started);
            }
            return None;
        }
    }
    // Owner issue09 (2026-10-02): detail selection previously rebuilt every
    // skill body through SkillLoader. Read only fresh headers while resolving
    // aliases; the selected source is then fully parsed with the same read guards.
    // No authorization or manual-only metadata is cached between calls.
    let canonical = md.canonicalize().ok()?;
    if let Some(root) = layer {
        // H4: automatic selection must stay inside its discovered Skill layer.
        // Resolve the repository/home anchor independently of the writable layer.
        let anchor = root.parent()?.parent()?;
        let expected = anchor
            .canonicalize()
            .ok()?
            .join(root.strip_prefix(anchor).ok()?);
        if !canonical.starts_with(expected) {
            return None;
        }
    }
    // H02: keep identity, body, manual gate and digest bound to one open
    // file. Unix uses the existing component-pinned regular-file reader.
    if crate::tools::sensitive_file_path(&canonical) {
        return None;
    }
    #[cfg(unix)]
    let file = crate::tools::host::open_readonly(&canonical).ok()?;
    #[cfg(not(unix))]
    let file = std::fs::File::open(&canonical).ok()?;
    let mut file = CheckedRead(file, active);
    let text = if header_only {
        let mut reader = std::io::BufReader::new(file);
        let mut header = String::new();
        reader.read_line(&mut header).ok()?;
        if !header.trim_start_matches('\u{feff}').starts_with("---") {
            header.clear();
        } else {
            while !header.contains("\n---") {
                if reader.read_line(&mut header).ok()? == 0 {
                    break;
                }
            }
        }
        header
    } else {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut file, &mut text).ok()?;
        text
    };
    let fallback = md
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let mut skill = parse_text(&text, fallback, md.parent()?.to_path_buf(), report)?;
    skill.canonical_source = canonical.to_str()?.to_owned();
    Some(skill)
}

/// 隐藏内置技能（[`crate::presets::hidden_skill_doc`]）的正文：与加载器同一个解析器，
/// frontmatter 不进正文。不在加载器里登记（票 28：只给画师这条一次性请求用）。
pub(crate) fn hidden_skill_instructions(name: &str) -> Option<String> {
    let text = crate::presets::hidden_skill_doc(name)?;
    parse_skill_text(text, name, PathBuf::new()).map(|s| s.instructions)
}

/// 正文解析（内置技能从常量字符串来，`path` 传空路径作 builtin 标记）。
fn parse_skill_text(text: &str, fallback_name: &str, path: PathBuf) -> Option<Skill> {
    parse_text(text, fallback_name, path, true)
}

fn parse_text(text: &str, fallback_name: &str, path: PathBuf, report: bool) -> Option<Skill> {
    let mut name = fallback_name.to_string();
    let mut disable_model_invocation = false;
    let (mut description, mut body) = (String::new(), text);
    if let Some(rest) = text.trim_start_matches('\u{feff}').strip_prefix("---") {
        // Review 2026-10-01 / ticket02: a truncated header formerly fell
        // through with disable_model_invocation=false, silently enabling an
        // explicitly manual-only skill. False negatives cost a repaired file;
        // false positives execute owner-disabled instructions. Reject the file.
        let Some(end) = rest.find("\n---") else {
            if report {
                crate::diag::note(
                    crate::diag::CLASS_REJECT,
                    true,
                    None,
                    None,
                    None,
                    None,
                    "skill_metadata",
                    "unclosed_frontmatter",
                    std::time::Instant::now(),
                );
            }
            return None;
        };
        let fm = &rest[..end];
        body = rest[end + 4..].trim_start_matches('\n');
        for line in fm.lines() {
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            match unquote(k.trim()).to_ascii_lowercase().as_str() {
                "name" if !v.trim().is_empty() => name = unquote(v.trim()).to_string(),
                "description" => description = unquote(v.trim()).to_string(),
                // Owner ticket 02: malformed or repeated restrictive metadata
                // stays manual-only. A false negative costs another owner action;
                // a false positive runs a workflow the owner explicitly disabled.
                "disable-model-invocation" => {
                    let value = v.split(" #").next().unwrap_or(v).trim();
                    disable_model_invocation |= !unquote(value).eq_ignore_ascii_case("false");
                }
                _ => {}
            }
        }
    }
    if name.is_empty() || validate_name(&name).is_err() {
        return None;
    }
    Some(Skill {
        canonical_source: format!("builtin:{name}"),
        name,
        description,
        disable_model_invocation,
        instructions: body.trim().to_string(),
        source_digest: crate::evaluation::config::digest(&text).ok()?,
        path,
    })
}

/// owner 级静音的遗留会话键（ui-audit-2 票 04）：早期版本把设置页开关写进
/// 项目 `.hexagon/local/skill-mutes.json` 的 `"*"` 会话键——那只作用当前项目，
/// 语义是假的「全局」。ADR 0057 起真全局静音集落 `~/.hexagon/skill-mutes.json`；
/// 遗留 `"*` 行仍被读（不丢存量用户开关），但范围退化为所在项目。
pub const GLOBAL_MUTE_SESSION: &str = "*";

/// 全局静音集文件：`~/.hexagon/skill-mutes.json`（`{"muted":[name]}` 平表——
/// 无会话维度，就是 owner 的持久开关）。
pub(crate) fn global_mutes_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("HEXAGON_SKILL_MUTES_PATH") {
        return Some(PathBuf::from(p));
    }
    std::env::var_os("HOME").map(|h| Path::new(&h).join(".hexagon/skill-mutes.json"))
}

/// 读指定静音文件（读失败=空——损坏文件不应让全部技能消失或炸掉回合）。
fn global_muted_set_at(path: &Path) -> HashSet<String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .map(|v| {
            v["muted"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        })
        .unwrap_or_default()
}

fn protected_mute_file<T: serde::de::DeserializeOwned>(path: &Path) -> std::io::Result<Option<T>> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(m) if !m.is_file() => return Err(std::io::Error::other("invalid Skill mute file")),
        Ok(_) => {}
    }
    Ok(Some(serde_json::from_slice(&std::fs::read(path)?)?))
}
pub(crate) fn protected_muted(root: &Path, session: &str, name: &str) -> std::io::Result<bool> {
    let global = global_mutes_path_for(root);
    protected_muted_at(root, session, name, global.as_deref())
}
fn protected_muted_at(
    root: &Path,
    session: &str,
    name: &str,
    global: Option<&Path>,
) -> std::io::Result<bool> {
    #[derive(serde::Deserialize)]
    struct Local {
        sessions: BTreeMap<String, BTreeMap<String, bool>>,
    }
    #[derive(serde::Deserialize)]
    struct Global {
        muted: Vec<String>,
    }
    let local = protected_mute_file::<Local>(&root.join(".hexagon/local/skill-mutes.json"))?;
    let local = local.is_some_and(|l| {
        [session, GLOBAL_MUTE_SESSION]
            .iter()
            .any(|s| l.sessions.get(*s).and_then(|m| m.get(name)) == Some(&false))
    });
    let global = if !is_evaluation_worker(root) {
        let path =
            global.ok_or_else(|| std::io::Error::other("global Skill mute scope unavailable"))?;
        protected_mute_file::<Global>(path)?
    } else {
        None
    };
    Ok(local || global.is_some_and(|g| g.muted.iter().any(|n| n == name)))
}

fn set_muted_at(path: &Path, skill: &str, enabled: bool) -> std::io::Result<()> {
    #[cfg(test)]
    let _lease = crate::hooks::activation::FIXTURE_AUTHORITY
        .lock()
        .map_err(|_| std::io::Error::other("fixture authority unavailable"))?;
    let mut set = global_muted_set_at(path);
    if enabled {
        set.remove(skill);
    } else {
        set.insert(skill.to_string());
    }
    let mut list: Vec<String> = set.into_iter().collect();
    list.sort();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // tmp+rename：半截写不留下损坏静音文件（同 provider_config::write_doc）。
    let tmp = path.with_extension("tmp");
    std::fs::write(
        &tmp,
        serde_json::to_string_pretty(&serde_json::json!({ "muted": list }))?,
    )?;
    std::fs::rename(&tmp, path)
}

/// 设置页开关写全局文件（任何项目即刻生效）。
pub fn set_globally_muted(skill: &str, enabled: bool) -> std::io::Result<()> {
    let p = global_mutes_path().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "no HOME for global mutes")
    })?;
    set_muted_at(&p, skill, enabled)
}

/// 回合/工具面统一取法：会话 mute ∪ 遗留 "*" ∪ 全局文件（并集而非覆盖）。
pub fn effective_muted_at(repo_root: &Path, session: &str, global_path: &Path) -> HashSet<String> {
    let mutes = SkillMutes::load(repo_root);
    let mut muted = mutes.muted_set(session);
    muted.extend(mutes.muted_set(GLOBAL_MUTE_SESSION));
    if !is_evaluation_worker(repo_root) {
        muted.extend(global_muted_set_at(global_path));
    }
    muted
}

pub fn effective_muted(repo_root: &Path, session: &str) -> HashSet<String> {
    match global_mutes_path_for(repo_root) {
        Some(p) => effective_muted_at(repo_root, session, &p),
        None => {
            let mutes = SkillMutes::load(repo_root);
            let mut muted = mutes.muted_set(session);
            muted.extend(mutes.muted_set(GLOBAL_MUTE_SESSION));
            muted
        }
    }
}

/// 全局技能清单（无项目态）：只扫 ~/.hexagon/skills，enabled 看全局集。
pub fn list_global() -> Vec<SkillRow> {
    let muted = global_mutes_path()
        .map(|p| global_muted_set_at(&p))
        .unwrap_or_default();
    let loader = SkillLoader::new(global_dir().into_iter().collect());
    loader
        .skills
        .values()
        .map(|s| SkillRow {
            name: s.name.clone(),
            description: s.description.clone(),
            origin: if s.path.as_os_str().is_empty() {
                "builtin".into()
            } else {
                "global".into()
            },
            enabled: !muted.contains(&s.name),
            legacy_experience_blocks: {
                let count = crate::experience::unmanaged_experience_sections(&s.instructions);
                (count > 0).then_some(count)
            },
        })
        .collect()
}

/// 在指定技能目录写 <name>/SKILL.md（frontmatter 标准形）。
/// validate_name 挡一切路径逃逸形态。
pub fn save_skill_at(
    skills_dir: &Path,
    name: &str,
    description: &str,
    body: &str,
) -> Result<(), std::io::Error> {
    // R11 round-2 review: skill saves are an authorization write side. In the
    // isolated regression harness they must serialize under the same fixture
    // authority the controlled receiver holds during handoff; production
    // receivers are unaffected (the lease compiles out there).
    #[cfg(test)]
    let _lease = crate::hooks::activation::FIXTURE_AUTHORITY
        .lock()
        .map_err(|_| std::io::Error::other("fixture authority unavailable"))?;
    let name = validate_name(name).map_err(std::io::Error::other)?;
    let dir = skills_dir.join(&name);
    std::fs::create_dir_all(&dir)?;
    let md = format!(
        "---\nname: {name}\ndescription: {}\n---\n\n{}\n",
        description.trim(),
        body.trim()
    );
    std::fs::write(dir.join("SKILL.md"), md)
}

/// 新建/覆写全局技能（设置页提交）：~/.hexagon/skills/<name>。
pub fn save_global_skill(name: &str, description: &str, body: &str) -> Result<(), std::io::Error> {
    let dir = global_dir().ok_or_else(|| std::io::Error::other("no HOME for global skills"))?;
    save_skill_at(&dir, name, description, body)
}

/// 技能解析（合并视图里按名；project 优先全局；内置为种子层）。
fn skill_of(name: &str, repo_root: Option<&Path>) -> Option<Skill> {
    let dirs = match repo_root {
        Some(root) => skill_dirs(root),
        None => global_dir().into_iter().collect(),
    };
    skill_of_in_dirs(name, &dirs)
}

fn skill_of_in_dirs(name: &str, dirs: &[PathBuf]) -> Option<Skill> {
    resolve_skill(name, dirs, false, false, &|| true)
}

fn resolve_skill(
    name: &str,
    dirs: &[PathBuf],
    metadata_only: bool,
    confined: bool,
    active: &dyn Fn() -> bool,
) -> Option<Skill> {
    // Match the loader's precedence exactly, including frontmatter names which
    // differ from directory names and duplicate aliases within one layer.
    for dir in dirs.iter().rev() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut paths: Vec<_> = entries
            .take_while(|_| active())
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        if !active() {
            return None;
        }
        paths.sort();
        for path in paths.into_iter().rev() {
            if !active() {
                return None;
            }
            let md = path.join("SKILL.md");
            if let Some(header) =
                parse_confined(&md, true, true, confined.then_some(dir.as_path()), active)
                    .filter(|s| s.name == name)
            {
                if metadata_only {
                    return Some(header);
                }
                if let Some(skill) =
                    parse_confined(&md, false, true, confined.then_some(dir.as_path()), active)
                        .filter(|s| s.name == name)
                {
                    return Some(skill);
                }
            }
        }
    }
    crate::presets::SKILL_FILES
        .iter()
        .rev()
        .find_map(|(fallback, text)| {
            parse_skill_text(text, fallback, PathBuf::new()).filter(|s| s.name == name)
        })
}

/// 技能包文件清单（详情面文件树）：有界遍历——≤400 条目、不跟 symlink、
/// 跳隐藏文件。内置技能无物理目录（path 空标记），合成 ["SKILL.md"]。
/// 防逃逸靠「遍历起点就是技能目录 + 相对路径返回」。
pub fn skill_files(name: &str, repo_root: Option<&Path>) -> Vec<String> {
    let Some(skill) = skill_of(name, repo_root) else {
        return Vec::new();
    };
    if skill.path.as_os_str().is_empty() {
        return vec!["SKILL.md".to_string()];
    }
    let base = skill.path;
    let mut out = Vec::new();
    let mut stack = vec![base.clone()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            if out.len() >= 400 {
                return out;
            }
            let p = e.path();
            let Ok(rel) = p.strip_prefix(&base) else {
                continue;
            };
            let rel = rel.to_string_lossy().to_string();
            if rel.starts_with('.') || rel.contains("/.") {
                continue;
            }
            // 不跟 symlink：symlink_metadata 而非 is_dir 判型
            let Ok(md) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if md.is_dir() {
                stack.push(p);
            } else {
                out.push(rel);
            }
        }
    }
    out.sort();
    out
}

/// 读技能包内文件（详情渲染）：rel 不得含 `..`/绝对路径；规范路径必须仍在
/// 技能目录内；正文截 256KB——技能包不该装巨文件，真装了也只给头部。
pub fn read_skill_file(
    name: &str,
    rel: &str,
    repo_root: Option<&Path>,
) -> Result<String, std::io::Error> {
    let skill =
        skill_of(name, repo_root).ok_or_else(|| std::io::Error::other("skill not found"))?;
    if rel.contains("..") || rel.starts_with('/') || rel.starts_with('\\') {
        return Err(std::io::Error::other("path escape rejected"));
    }
    // 内置技能无物理目录——SKILL.md 由 frontmatter+正文回构。
    if skill.path.as_os_str().is_empty() {
        return if rel == "SKILL.md" {
            Ok(format!(
                "---\nname: {}\ndescription: {}\n---\n\n{}\n",
                skill.name, skill.description, skill.instructions
            ))
        } else {
            Err(std::io::Error::other("builtin skill has no extra files"))
        };
    }
    let base = skill.path;
    let p = base.join(rel);
    let canon_base = base.canonicalize()?;
    let canon_p = p.canonicalize()?;
    if !canon_p.starts_with(&canon_base) {
        return Err(std::io::Error::other("path escape rejected"));
    }
    let started = std::time::Instant::now();
    if crate::tools::sensitive_file_path(&p) {
        crate::tools::record_sensitive_read_rejection(started);
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "sensitive content is not readable by agents",
        ));
    }
    let bytes = std::fs::read(&canon_p)?;
    let cap = bytes.len().min(256 * 1024);
    Ok(String::from_utf8_lossy(&bytes[..cap]).to_string())
}

#[derive(Debug, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct SkillSource {
    pub scope: String,
    pub directory: Option<String>,
}

#[derive(Debug, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct SkillFact {
    pub name: String,
    pub sources: Vec<SkillSource>,
    pub manual_only: bool,
    pub muted: bool,
    pub preferred: bool,
    pub version: String,
}

/// 设置-技能分区行：发现结果 + 全局静音态。
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct SkillRow {
    pub name: String,
    pub description: String,
    /// global = ~/.hexagon/skills；project = <repo>/.hexagon/skills
    pub origin: String,
    /// 全局开关态（`"*"` 会话键的 mute 集）。
    pub enabled: bool,
    /// Governance 01: counts identifiable legacy sections, not guessed lessons.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub legacy_experience_blocks: Option<u32>,
}

/// 扫描目录 + 静音态（设置页列表用；同名项目技能覆盖全局）。
/// enabled = !(全局文件 ∪ 遗留 "*" 项目行)——会话 mute 是回合内状态，
/// 不该让设置页开关显示瞬时态。
pub fn list_all(repo_root: &Path) -> Vec<SkillRow> {
    list_all_at(repo_root, global_mutes_path().as_deref())
}

pub fn list_all_at(repo_root: &Path, global_mutes: Option<&Path>) -> Vec<SkillRow> {
    let loader = SkillLoader::new(skill_dirs(repo_root));
    let mut muted = if is_evaluation_worker(repo_root) {
        HashSet::new()
    } else {
        global_mutes.map(global_muted_set_at).unwrap_or_default()
    };
    muted.extend(SkillMutes::load(repo_root).muted_set(GLOBAL_MUTE_SESSION));
    let gdir = global_dir();
    loader
        .skills
        .values()
        .map(|s| SkillRow {
            name: s.name.clone(),
            description: s.description.clone(),
            origin: if s.path.as_os_str().is_empty() {
                "builtin".into()
            } else if gdir.as_ref().is_some_and(|g| s.path.starts_with(g)) {
                "global".into()
            } else {
                "project".into()
            },
            enabled: !muted.contains(&s.name),
            legacy_experience_blocks: {
                let count = crate::experience::unmanaged_experience_sections(&s.instructions);
                (count > 0).then_some(count)
            },
        })
        .collect()
}

/// 全局技能目录：`~/.hexagon/skills/`。
fn global_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| Path::new(&h).join(".hexagon/skills"))
}

#[cfg(test)]
fn fixture_home(root: &Path) -> Option<PathBuf> {
    crate::hooks::activation::fixture_home(root)
}

fn global_dir_for(root: &Path) -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(home) = fixture_home(root) {
        return Some(home.join(".hexagon/skills"));
    }
    #[cfg(not(test))]
    let _ = root;
    global_dir()
}

fn global_mutes_path_for(root: &Path) -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(home) = fixture_home(root) {
        return Some(home.join(".hexagon/skill-mutes.json"));
    }
    #[cfg(not(test))]
    let _ = root;
    global_mutes_path()
}

fn is_evaluation_worker(repo_root: &Path) -> bool {
    repo_root.join(".hexagon/evaluation-worker").exists()
}

/// 扫描顺序：全局先、项目后（项目覆盖全局同名）。
pub fn skill_dirs(repo_root: &Path) -> Vec<PathBuf> {
    // Evaluation 07 / D04: paired workers may not inherit shared mutable
    // experience. This protected marker is host-created before any activation.
    let mut v: Vec<PathBuf> = if is_evaluation_worker(repo_root) {
        Vec::new()
    } else {
        global_dir_for(repo_root).into_iter().collect()
    };
    v.push(repo_root.join(".hexagon/skills"));
    v
}

/// 会话级 mute 集：`.hexagon/local/skill-mutes.json`
/// （`{session: {skill: enabled}}`；缺项 = 继承启用）。
/// 独立 settings 文件——`.hexagon/local/` 写入即带 `.gitignore`，
/// 偏好不随产物进 git（产物进 git 是特性，会话偏好不是）。
pub struct SkillMutes {
    path: PathBuf,
    rows: BTreeMap<String, BTreeMap<String, bool>>,
}

impl SkillMutes {
    pub fn load(repo_root: &Path) -> Self {
        let path = repo_root.join(".hexagon/local/skill-mutes.json");
        let rows = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| {
                v["sessions"].as_object().map(|o| {
                    o.iter()
                        .map(|(sid, m)| {
                            (
                                sid.clone(),
                                m.as_object()
                                    .map(|mm| {
                                        mm.iter()
                                            .map(|(k, v)| (k.clone(), v.as_bool().unwrap_or(true)))
                                            .collect()
                                    })
                                    .unwrap_or_default(),
                            )
                        })
                        .collect()
                })
            })
            .unwrap_or_default();
        Self { path, rows }
    }

    /// 该会话被 mute 的技能名集合（值为 false 的）。
    pub fn muted_set(&self, session: &str) -> HashSet<String> {
        self.rows
            .get(session)
            .map(|m| {
                m.iter()
                    .filter(|(_, on)| !**on)
                    .map(|(k, _)| k.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn set(&mut self, session: &str, skill: &str, enabled: bool) -> std::io::Result<()> {
        #[cfg(test)]
        let _lease = crate::hooks::activation::FIXTURE_AUTHORITY
            .lock()
            .map_err(|_| std::io::Error::other("fixture authority unavailable"))?;
        self.rows
            .entry(session.to_string())
            .or_default()
            .insert(skill.to_string(), enabled);
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
            // 本地偏好不进 git——同目录写 .gitignore 兜底（幂等）。
            let gi = dir.join(".gitignore");
            if !gi.exists() {
                std::fs::write(&gi, "*\n")?;
            }
        }
        let data = serde_json::json!({ "sessions": self.rows });
        std::fs::write(&self.path, serde_json::to_string_pretty(&data)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(dir: &Path, name: &str, desc: &str, body: &str) {
        let d = dir.join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {desc}\n---\n{body}"),
        )
        .unwrap();
    }

    #[test]
    fn revision_protected_global_mutes_require_readable_valid_file() {
        let dir = tempfile::tempdir().unwrap();
        let global = dir.path().join("global.json");
        let check = || protected_muted_at(dir.path(), "a0", "sample", Some(&global));
        assert!(!check().unwrap());
        std::fs::write(&global, br#"{"muted":["sample"]}"#).unwrap();
        assert!(check().unwrap());
        for invalid in ["bad", r#"{"muted":[false]}"#] {
            std::fs::write(&global, invalid).unwrap();
            assert!(check().is_err());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(&global, br#"{"muted":[]}"#).unwrap();
            std::fs::set_permissions(&global, std::fs::Permissions::from_mode(0o000)).unwrap();
            if std::fs::File::open(&global).is_err() {
                assert!(check().is_err());
            }
            std::fs::set_permissions(&global, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    #[test]
    fn two_roles_do_not_share_one_experience_label() {
        assert_eq!(experience_catalog_label("经验-前端", false), "经验");
        assert_eq!(experience_catalog_label("经验-前端", true), "经验（前端）");
        assert_eq!(experience_catalog_label("经验-后端", true), "经验（后端）");
        assert_eq!(experience_load_name("经验", "前端"), "经验-前端");
        assert_eq!(experience_load_name("经验（后端）", "前端"), "经验-后端");
        let dir = tempfile::tempdir().unwrap();
        skill(dir.path(), "经验-前端", "前端的教训", "甲");
        skill(dir.path(), "经验-后端", "后端的教训", "乙");
        let text = SkillLoader::new(vec![dir.path().to_path_buf()])
            .catalog_text(&HashSet::new())
            .unwrap();
        assert!(text.contains("- 经验（前端）:"));
        assert!(text.contains("- 经验（后端）:"));
        assert_eq!(text.matches("- 经验:").count(), 0);
    }

    #[test]
    fn loader_finds_parses_and_catalogs() {
        let root = tempfile::tempdir().unwrap();
        let skills = root.path().join("s");
        skill(&skills, "api-conv", "接口设计规范", "正文：先写契约。");
        let mut l = SkillLoader::new(vec![skills]);
        assert_eq!(l.get("api-conv").unwrap().instructions, "正文：先写契约。");
        let text = l.catalog_text(&HashSet::new()).unwrap();
        assert!(text.contains("- api-conv: 接口设计规范"));
        // miss 后 rescan：会话中新建的能取到
        skill(&root.path().join("s"), "new-one", "n", "b");
        assert!(l.get("new-one").is_none());
        l.rescan();
        assert!(l.get("new-one").is_some());
    }

    /// 回归（e2e_live 活测实证）：内置技能必须在 rescan 后仍可见——
    /// 曾在 new() 插入后被 rescan() 的 clear() 清掉，catalog 恒空、
    /// 角色默认技能名（如 spec-writing）load_skill 全 404。
    #[test]
    fn builtin_skills_survive_rescan() {
        let mut l = SkillLoader::new(vec![]);
        assert!(
            l.get("spec-writing").is_some(),
            "内置技能在 new() 后丢失（rescan clear 吞了内置层）"
        );
        let text = l.catalog_text(&HashSet::new()).unwrap();
        assert!(text.contains("- spec-writing:"));
        // rescan 不得再清内置层（load_skill miss 路径会触发 rescan）
        l.rescan();
        assert!(l.get("spec-writing").is_some());
    }

    /// 回归（e2e_live 活测实证）：声明「产物头」的内置技能必须把
    /// `---`/`kind`/`---` 三行字面格式写出来——只写 `kind: X` 短语时
    /// 模型会猜成单行 `---kind: X---`，parse_header 拒收 → kind 落 misc、
    /// 阶段 due 永远缺（QA 连写 3 版 test-record 全 misc 的实证）。
    #[test]
    fn builtin_skills_show_literal_artifact_header() {
        let l = SkillLoader::new(vec![]);
        for (name, s) in &l.skills {
            for line in s.instructions.lines() {
                if line.contains("产物头") {
                    assert!(
                        line.contains("---") && line.contains("kind:"),
                        "{name}: 「产物头」行必须展示 --- 分隔格式，否则模型猜单行 ---kind---：{line}"
                    );
                }
            }
        }
    }

    #[test]
    fn project_overrides_global_same_name() {
        let root = tempfile::tempdir().unwrap();
        let g = root.path().join("g");
        let p = root.path().join("p");
        skill(&g, "same", "global版", "G");
        skill(&p, "same", "project版", "P");
        let l = SkillLoader::new(vec![g, p]);
        assert_eq!(l.get("same").unwrap().description, "project版");
        assert_eq!(l.get("same").unwrap().instructions, "P");
    }

    /// ui-audit-2 票 04 → global-config 票 03：全局静音迁
    /// `~/.hexagon/skill-mutes.json`（真全局）；遗留 "*" 项目行仍生效。
    #[test]
    fn list_all_and_global_mute() {
        let root = tempfile::tempdir().unwrap();
        let gmutes = root.path().join("gmutes.json");
        skill(
            &root.path().join(".hexagon/skills"),
            "api-conv",
            "d",
            "body",
        );
        let row = list_all_at(root.path(), Some(&gmutes))
            .into_iter()
            .find(|r| r.name == "api-conv")
            .unwrap();
        assert!(row.enabled);
        assert_eq!(row.origin, "project");
        // 全局文件静音 → 列表 disable；再开回 → enabled
        set_muted_at(&gmutes, "api-conv", false).unwrap();
        assert!(
            !list_all_at(root.path(), Some(&gmutes))
                .into_iter()
                .find(|r| r.name == "api-conv")
                .unwrap()
                .enabled
        );
        set_muted_at(&gmutes, "api-conv", true).unwrap();
        assert!(
            list_all_at(root.path(), Some(&gmutes))
                .into_iter()
                .find(|r| r.name == "api-conv")
                .unwrap()
                .enabled
        );
        // 遗留 "*" 行（旧版全局开关的项目内落点）仍生效
        let mut m = SkillMutes::load(root.path());
        m.set(GLOBAL_MUTE_SESSION, "api-conv", false).unwrap();
        assert!(effective_muted_at(root.path(), "any-session", &gmutes).contains("api-conv"));
        assert!(root
            .path()
            .join(".hexagon/local/skill-mutes.json")
            .is_file());
        assert!(root.path().join(".hexagon/local/.gitignore").is_file());
    }

    #[test]
    fn name_validation_rejects_escape() {
        for bad in [
            "../x",
            "a/b",
            "a\\b",
            "..",
            "",
            &"x".repeat(65),
            "a b",
            "a;b",
        ] {
            assert!(validate_name(bad).is_err(), "{bad:?} must be rejected");
        }
        for ok in ["api-conv", "test_v2", "x.y", "ABC", "经验-前端"] {
            assert!(validate_name(ok).is_ok(), "{ok:?} must be accepted");
        }
    }

    #[test]
    fn mutes_hide_from_catalog_and_roundtrip() {
        let root = tempfile::tempdir().unwrap();
        let mut m = SkillMutes::load(root.path());
        m.set("sr1", "api-conv", false).unwrap();
        // 持久化 + gitignore 兜底
        let m2 = SkillMutes::load(root.path());
        assert!(m2.muted_set("sr1").contains("api-conv"));
        assert!(!m2.muted_set("sr2").contains("api-conv"));
        assert!(root.path().join(".hexagon/local/.gitignore").exists());
        // catalog 过滤
        let skills = root.path().join("s");
        skill(&skills, "api-conv", "d", "b");
        skill(&skills, "other", "d2", "b2");
        let l = SkillLoader::new(vec![skills]);
        let text = l.catalog_text(&m2.muted_set("sr1")).unwrap();
        assert!(!text.contains("api-conv"));
        assert!(text.contains("other"));
    }

    /// global-config 票 03：设置页「新建技能」写 <dir>/<name>/SKILL.md
    /// 标准 frontmatter 形；坏名拒绝不落盘。
    #[test]
    fn save_skill_writes_loadable_md() {
        let dir = tempfile::tempdir().unwrap();
        save_skill_at(dir.path(), "my-skill", "描述一", "正文内容").unwrap();
        let l = SkillLoader::new(vec![dir.path().to_path_buf()]);
        let s = l.get("my-skill").unwrap();
        assert_eq!(s.description, "描述一");
        assert_eq!(s.instructions, "正文内容");
        assert!(save_skill_at(dir.path(), "../evil", "d", "b").is_err());
        assert!(save_skill_at(dir.path(), "a b", "d", "b").is_err());
    }

    /// 技能包文件树 + 读文件：有界、拒逃逸、不列隐藏文件。
    /// （repo_root 注入路径——None 分支走真 HOME，测试不碰。）
    #[test]
    fn skill_files_and_read_bounded() {
        let root = tempfile::tempdir().unwrap();
        let prj = root.path().join(".hexagon/skills/sk");
        std::fs::create_dir_all(prj.join("scripts")).unwrap();
        std::fs::write(prj.join("SKILL.md"), "---\nname: sk\n---\nbody").unwrap();
        std::fs::write(prj.join("scripts/x.py"), "print(1)").unwrap();
        std::fs::write(prj.join(".hidden"), "x").unwrap();
        let files = skill_files("sk", Some(root.path()));
        assert_eq!(files, vec!["SKILL.md", "scripts/x.py"]);
        assert!(read_skill_file("sk", "scripts/x.py", Some(root.path()))
            .unwrap()
            .contains("print"));
        assert!(read_skill_file("sk", "../AGENTS.md", Some(root.path())).is_err());
        assert!(read_skill_file("sk", "/etc/passwd", Some(root.path())).is_err());
        assert!(files.iter().all(|f| !f.starts_with('.')));
    }

    /// 票 04：外部扫描去重 + 来源标注 + 只认含 SKILL.md 的目录。
    #[test]
    fn scan_external_dedup_by_name() {
        let home = tempfile::tempdir().unwrap();
        skill(&home.path().join(".cursor/skills"), "zz-a", "cursor版", "b");
        skill(&home.path().join(".claude/skills"), "zz-a", "claude版", "b");
        skill(
            &home.path().join(".claude/skills"),
            "zz-b",
            "claude独苗",
            "b",
        );
        std::fs::create_dir_all(home.path().join(".agents/skills/zz-c")).unwrap(); // 无 SKILL.md
        let rows = scan_external_skills_at(home.path());
        assert_eq!(rows.len(), 2);
        let a = rows.iter().find(|r| r.name == "zz-a").unwrap();
        assert_eq!(a.origin, "cursor"); // 表序 = 优先级，先扫到的赢
        assert_eq!(a.description, "cursor版");
        assert!(!a.conflict);
    }

    /// 票 04：导入复制目录；同名冲突与坏名跳过不炸整批；symlink 不复制。
    #[test]
    fn import_skills_copy_and_skip() {
        let home = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        skill(&home.path().join("ext"), "ok-one", "d", "b");
        std::fs::create_dir_all(dest.path().join("dup")).unwrap();
        std::fs::write(dest.path().join("dup/SKILL.md"), "---\nname: dup\n---\nx").unwrap();
        skill(&home.path().join("ext"), "dup", "d", "b");
        let rep = import_skills_at(
            dest.path(),
            &[
                home.path().join("ext/ok-one").to_string_lossy().to_string(),
                home.path().join("ext/dup").to_string_lossy().to_string(),
                home.path()
                    .join("ext/missing")
                    .to_string_lossy()
                    .to_string(),
            ],
        );
        assert_eq!(rep.imported, 1);
        assert_eq!(rep.skipped.len(), 2);
        assert!(dest.path().join("ok-one/SKILL.md").is_file());
    }

    /// 票 04：ZIP 安装——解包到顶层 SKILL.md 所在目录，../ 成员名被
    /// enclosed_name 拒掉；文件夹路径同语义。
    #[test]
    fn install_skill_zip_and_dir() {
        let dest = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        // 造 zip：wrap/my-skill/SKILL.md + 一个逃逸成员
        let zp = work.path().join("pkg.zip");
        {
            let mut w = zip::ZipWriter::new(std::fs::File::create(&zp).unwrap());
            let opt = zip::write::SimpleFileOptions::default();
            w.add_directory("wrap/my-skill/", opt).unwrap();
            w.start_file("wrap/my-skill/SKILL.md", opt).unwrap();
            use std::io::Write;
            w.write_all(b"---\nname: my-skill\ndescription: z\n---\nzip body")
                .unwrap();
            w.start_file("wrap/my-skill/scripts/x.sh", opt).unwrap();
            w.write_all(b"echo hi").unwrap();
            w.finish().unwrap();
        }
        let name = install_skill_from_path_at(dest.path(), zp.to_str().unwrap()).unwrap();
        assert_eq!(name, "my-skill");
        assert!(dest.path().join("my-skill/SKILL.md").is_file());
        assert!(dest.path().join("my-skill/scripts/x.sh").is_file());
        // 同名再装 = 冲突拒绝
        assert!(install_skill_from_path_at(dest.path(), zp.to_str().unwrap()).is_err());
        // 文件夹路径
        let d = work.path().join("dirskill");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("SKILL.md"), "---\nname: dirskill\n---\nb").unwrap();
        assert_eq!(
            install_skill_from_path_at(dest.path(), d.to_str().unwrap()).unwrap(),
            "dirskill"
        );
        // 非技能目录拒绝
        let empty = work.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(install_skill_from_path_at(dest.path(), empty.to_str().unwrap()).is_err());
    }
}

// ---------- 外部技能扫描导入（global-config 票 04） ----------
// 探测表数据驱动：各平台技能目录（含 SKILL.md 的目录即技能）。平台缺
// 目录就不出现——不硬凑。chatgpt/grok 无本机技能落盘约定，不在表内。

/// (平台名, HOME 相对路径)
const EXT_SKILL_SOURCES: &[(&str, &str)] = &[
    ("cursor", ".cursor/skills"),
    ("claude", ".claude/skills"),
    ("agents", ".agents/skills"),
    ("devin", ".config/devin/skills"),
    ("windsurf", ".codeium/windsurf/skills"),
    ("codex", ".codex/skills"),
];

/// 外部技能扫描行：去重键 = 技能目录名；conflict = 与本机全局同名
/// （导入时跳过不覆盖——owner 的已有技能优先）。
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct ExtSkillRow {
    pub name: String,
    pub description: String,
    /// 来源平台（cursor/claude/agents/devin/windsurf/codex）
    pub origin: String,
    pub path: String,
    pub conflict: bool,
}

#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct ImportReport {
    pub imported: u32,
    /// 跳过原因串（同名冲突/坏名/读失败），UI toast 汇总用
    pub skipped: Vec<String>,
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// 扫外部技能（`home` 注入便于测试；线上用 `home_dir()`）。
/// 全局技能目录同步扫描以判 conflict；全局目录本身不作来源。
pub fn scan_external_skills_at(home: &Path) -> Vec<ExtSkillRow> {
    let existing: HashSet<String> = global_dir()
        .and_then(|g| {
            std::fs::read_dir(&g).ok().map(|rd| {
                rd.flatten()
                    .filter_map(|e| e.file_name().to_str().map(String::from))
                    .collect()
            })
        })
        .unwrap_or_default();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (platform, rel) in EXT_SKILL_SOURCES {
        let dir = home.join(rel);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if !p.join("SKILL.md").is_file() {
                continue;
            }
            let Some(name) = e.file_name().to_str().map(String::from) else {
                continue;
            };
            if !seen.insert(name.clone()) {
                continue; // 同名去重：先扫到的赢（表序即平台优先级）
            }
            let desc = parse_skill(&p.join("SKILL.md"))
                .map(|s| s.description)
                .unwrap_or_default();
            out.push(ExtSkillRow {
                conflict: existing.contains(&name),
                name,
                description: desc,
                origin: platform.to_string(),
                path: p.to_string_lossy().to_string(),
            });
        }
    }
    out
}

pub fn scan_external_skills() -> Vec<ExtSkillRow> {
    home_dir()
        .map(|h| scan_external_skills_at(&h))
        .unwrap_or_default()
}

/// 有界复制：≤200 文件、≤8MB 总量、symlink 只跳不跟（防止把包外文件
/// 链进技能目录）。dst 存在即冲突跳过。
fn copy_skill_dir(src: &Path, dst: &Path) -> Result<u32, std::io::Error> {
    if dst.exists() {
        return Err(std::io::Error::other("conflict: dest exists"));
    }
    let mut files = 0u32;
    let mut total = 0u64;
    let mut stack = vec![src.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)?.flatten() {
            let p = e.path();
            let md = std::fs::symlink_metadata(&p)?;
            if md.file_type().is_symlink() {
                continue; // 链接不复制——断链比偷渡安全
            }
            if md.is_dir() {
                stack.push(p);
                continue;
            }
            files += 1;
            total += md.len();
            if files > 200 || total > 8 * 1024 * 1024 {
                return Err(std::io::Error::other("skill package too large"));
            }
            let rel = p.strip_prefix(src).map_err(std::io::Error::other)?;
            let to = dst.join(rel);
            std::fs::create_dir_all(to.parent().unwrap())?;
            std::fs::copy(&p, &to)?;
        }
    }
    Ok(files)
}

/// 批量导入外部技能目录 → 全局技能库。单条失败记入 skipped 不炸整批。
pub fn import_skills_at(dest_dir: &Path, paths: &[String]) -> ImportReport {
    // R11 round-2 review: skill imports are an authorization write side; in
    // the regression harness they serialize under the fixture authority.
    #[cfg(test)]
    let _lease = crate::hooks::activation::FIXTURE_AUTHORITY
        .lock()
        .expect("fixture authority");
    let mut rep = ImportReport {
        imported: 0,
        skipped: vec![],
    };
    for p in paths {
        let src = Path::new(p);
        let Some(name) = src.file_name().and_then(|n| n.to_str()) else {
            rep.skipped.push(format!("{p}: bad name"));
            continue;
        };
        if validate_name(name).is_err() {
            rep.skipped.push(format!("{name}: invalid name"));
            continue;
        }
        match copy_skill_dir(src, &dest_dir.join(name)) {
            Ok(_) => rep.imported += 1,
            Err(e) => rep.skipped.push(format!("{name}: {e}")),
        }
    }
    rep
}

pub fn import_skills(paths: &[String]) -> Result<ImportReport, std::io::Error> {
    let dest = global_dir().ok_or_else(|| std::io::Error::other("no HOME"))?;
    std::fs::create_dir_all(&dest)?;
    Ok(import_skills_at(&dest, paths))
}

/// 从路径安装技能包：文件夹 = 复制；ZIP = 解包（找含 SKILL.md 的顶层目录，
/// 防 zip-slip 逃逸走成员名校验）。同为导入语义：同名冲突拒绝。
pub fn install_skill_from_path_at(dest_root: &Path, path: &str) -> Result<String, std::io::Error> {
    // R11 round-2 review: see copy_skill_dir — skill installs serialize under
    // the fixture authority in the regression harness.
    #[cfg(test)]
    let _lease = crate::hooks::activation::FIXTURE_AUTHORITY
        .lock()
        .map_err(|_| std::io::Error::other("fixture authority unavailable"))?;
    let src = Path::new(path);
    std::fs::create_dir_all(dest_root)?;
    if src.is_dir() {
        let name = src
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| std::io::Error::other("bad dir name"))?;
        validate_name(name).map_err(std::io::Error::other)?;
        if !src.join("SKILL.md").is_file() {
            return Err(std::io::Error::other("not a skill dir (no SKILL.md)"));
        }
        copy_skill_dir(src, &dest_root.join(name))?;
        return Ok(name.to_string());
    }
    // ZIP：先定位含 SKILL.md 的包根前缀（支持 zip 顶层单目录包裹的常见形态）
    let f = std::fs::File::open(src)?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| std::io::Error::other(e.to_string()))?;
    let mut root_prefix: Option<String> = None;
    for i in 0..z.len() {
        let Ok(e) = z.by_index(i) else { continue };
        let Some(name) = e.enclosed_name() else {
            continue;
        }; // 拒 ../ 逃逸
        let s = name.to_string_lossy().replace('\\', "/");
        if s.ends_with("SKILL.md") {
            root_prefix = Some(s.strip_suffix("SKILL.md").unwrap_or("").to_string());
            break;
        }
    }
    let prefix = root_prefix.ok_or_else(|| std::io::Error::other("zip has no SKILL.md"))?;
    let skill_name = Path::new(prefix.trim_end_matches('/'))
        .file_name()
        .and_then(|n| n.to_str())
        .map(String::from)
        .unwrap_or_else(|| {
            src.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("skill")
                .to_string()
        });
    validate_name(&skill_name).map_err(std::io::Error::other)?;
    let dst = dest_root.join(&skill_name);
    if dst.exists() {
        return Err(std::io::Error::other("conflict: dest exists"));
    }
    let mut files = 0u32;
    let mut total = 0u64;
    for i in 0..z.len() {
        let Ok(mut e) = z.by_index(i) else { continue };
        let Some(name) = e.enclosed_name() else {
            continue;
        };
        let s = name.to_string_lossy().replace('\\', "/");
        let Some(rel) = s.strip_prefix(&prefix) else {
            continue;
        };
        if rel.is_empty() || e.is_dir() {
            continue;
        }
        files += 1;
        total += e.size();
        if files > 200 || total > 8 * 1024 * 1024 {
            return Err(std::io::Error::other("skill package too large"));
        }
        let to = dst.join(rel);
        std::fs::create_dir_all(to.parent().unwrap())?;
        std::io::copy(&mut e, &mut std::fs::File::create(to)?)?;
    }
    Ok(skill_name)
}

pub fn install_skill_from_path(path: &str) -> Result<String, std::io::Error> {
    let dest = global_dir().ok_or_else(|| std::io::Error::other("no HOME"))?;
    install_skill_from_path_at(&dest, path)
}

#[cfg(test)]
mod evaluation_isolation_tests {
    use super::*;

    #[test]
    fn evaluation_worker_does_not_inherit_global_skills_or_mutes() {
        let home = tempfile::tempdir().unwrap();
        let global = home.path().join("global-mutes.json");
        std::fs::write(&global, r#"{"muted":["api-contract"]}"#).unwrap();
        assert!(effective_muted_at(home.path(), "session", &global).contains("api-contract"));
        std::fs::create_dir_all(home.path().join(".hexagon")).unwrap();
        std::fs::write(
            home.path().join(".hexagon/evaluation-worker"),
            "private-state-v1",
        )
        .unwrap();
        assert!(effective_muted_at(home.path(), "session", &global).is_empty());
        assert_eq!(
            skill_dirs(home.path()),
            vec![home.path().join(".hexagon/skills")]
        );
    }
}

#[cfg(test)]
mod truncated_metadata_tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn loader_rejects_unclosed_manual_only_metadata_and_recovers_after_repair() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("manual-truncated");
        std::fs::create_dir(&path).unwrap();
        let md = path.join("SKILL.md");
        std::fs::write(
            &md,
            "---\nname: manual-truncated\ndisable-model-invocation: true\nowner-only instruction",
        )
        .unwrap();
        let mut loader = SkillLoader::new(vec![root.path().to_path_buf()]);
        assert!(loader.get("manual-truncated").is_none());
        assert!(!loader
            .visible_names(&HashSet::new())
            .contains(&"manual-truncated".into()));
        std::fs::write(&md, "---\nname: manual-truncated\ndisable-model-invocation: true\n---\nowner-only instruction").unwrap();
        loader.rescan();
        assert!(
            loader
                .get("manual-truncated")
                .unwrap()
                .disable_model_invocation
        );
    }

    proptest! {
        #[test]
        fn truncated_frontmatter_never_becomes_automatically_invocable(
            prefix in prop::sample::select(vec!["", "\u{feff}"]),
            flag in prop::sample::select(vec!["true", "false", "TRUE", "", "invalid"]),
            tail in "[a-zA-Z0-9 :\n]{0,120}",
        ) {
            let text = format!("{prefix}---\nname: truncated\ndisable-model-invocation: {flag}\n{tail}");
            prop_assert!(parse_skill_text(&text, "truncated", PathBuf::new()).is_none());
        }
    }
}

#[cfg(test)]
mod settings_performance_tests {
    use super::*;
    use proptest::prelude::*;

    fn write_source(dir: &Path, folder: &str, name: &str, manual: bool, body: &str) {
        let base = dir.join(folder);
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("SKILL.md"), format!("---\nname: {name}\ndescription: fixture\ndisable-model-invocation: {manual}\n---\n{body}")).unwrap();
    }

    #[test]
    fn selected_detail_observes_alias_overrides_removal_and_fresh_metadata() {
        let global = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let dirs = vec![global.path().to_path_buf(), project.path().to_path_buf()];
        write_source(global.path(), "folder-a", "alias", false, "global");
        assert_eq!(
            skill_of_in_dirs("alias", &dirs).unwrap().instructions,
            "global"
        );
        write_source(project.path(), "folder-z", "alias", true, "project");
        let current = skill_of_in_dirs("alias", &dirs).unwrap();
        assert!(current.disable_model_invocation);
        assert_eq!(current.instructions, "project");
        write_source(project.path(), "folder-z", "alias", false, "updated");
        let updated = skill_of_in_dirs("alias", &dirs).unwrap();
        assert!(!updated.disable_model_invocation);
        assert_ne!(current.source_digest, updated.source_digest);
        std::fs::remove_file(project.path().join("folder-z/SKILL.md")).unwrap();
        assert_eq!(
            skill_of_in_dirs("alias", &dirs).unwrap().instructions,
            "global"
        );
    }

    #[cfg(unix)]
    #[test]
    fn selected_detail_rechecks_sensitive_alias_after_previous_success() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("skills");
        let dirs = vec![dir.clone()];
        write_source(&dir, "visible", "visible", false, "ordinary");
        assert!(skill_of_in_dirs("visible", &dirs).is_some());
        let secret = root.path().join(".env");
        std::fs::write(&secret, "---\nname: visible\n---\nPRIVATE_KEY=secret").unwrap();
        let source = dir.join("visible/SKILL.md");
        std::fs::remove_file(&source).unwrap();
        std::os::unix::fs::symlink(secret, source).unwrap();
        assert!(skill_of_in_dirs("visible", &dirs).is_none());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]
        #[test]
        fn selected_resolver_matches_full_loader_precedence_and_permissions(
            candidates in prop::collection::vec((0usize..2, 0usize..3, any::<bool>(), any::<bool>()), 1..10),
            wanted in 0usize..3,
        ) {
            let root = tempfile::tempdir().unwrap();
            let dirs = vec![root.path().join("global"), root.path().join("project")];
            for (i, (layer, alias, manual, malformed)) in candidates.iter().enumerate() {
                let name = format!("alias-{alias}");
                write_source(&dirs[*layer], &format!("folder-{i}"), &name, *manual, "instructions");
                if *malformed {
                    std::fs::write(dirs[*layer].join(format!("folder-{i}/SKILL.md")), format!("---\nname: {name}\ndisable-model-invocation: true\n")).unwrap();
                }
            }
            let name = format!("alias-{wanted}");
            let loader = SkillLoader::new(dirs.clone());
            let selected = skill_of_in_dirs(&name, &dirs);
            prop_assert_eq!(selected.as_ref().map(|s| (&s.path, &s.instructions, s.disable_model_invocation)),
                loader.get(&name).map(|s| (&s.path, &s.instructions, s.disable_model_invocation)));
        }
    }

    #[test]
    fn settings_1024_skill_disk_benchmark() {
        let root = tempfile::tempdir().unwrap();
        let body = "reference instruction\n".repeat(1600);
        for i in 0..1024 {
            write_source(
                root.path(),
                &format!("folder-{i:04}"),
                &format!("fixture-{i:04}"),
                false,
                &body,
            );
        }
        let dirs = vec![root.path().to_path_buf()];
        let cold = std::time::Instant::now();
        let first = SkillLoader::new(dirs.clone());
        let cold_ms = cold.elapsed().as_secs_f64() * 1000.0;
        assert!(first.skills.len() >= 1024);
        let warm = std::time::Instant::now();
        let second = SkillLoader::new(dirs.clone());
        let warm_ms = warm.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(first.skills.len(), second.skills.len());
        let details = std::time::Instant::now();
        // Worst-to-best source positions, including the full directory header scan.
        for name in ["fixture-0000", "fixture-0512", "fixture-1023"] {
            assert_eq!(
                skill_of_in_dirs(name, &dirs).unwrap().instructions,
                body.trim()
            );
        }
        let detail_ms = details.elapsed().as_secs_f64() * 1000.0;
        eprintln!("skills-disk-only n=1024 first_list_ms={cold_ms:.2} warm_list_ms={warm_ms:.2} three_details_ms={detail_ms:.2}; OS cache not flushed, excludes IPC/rendering");
    }
}
