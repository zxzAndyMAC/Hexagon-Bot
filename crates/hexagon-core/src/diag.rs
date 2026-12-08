//! 诊断记录（2026-09-23 负责人裁决 / diagnostic-records 票 01）。
//!
//! 一次内部判定的结构化记录，只用来在测试时对上「走了哪一支」——不是业务
//! 事实，不进轨迹、不进事件表。分类只有四档。判定、槽位的正常回退、宿主
//! 记 Debug。拒绝，以及槽位上的失败，记 Warn。
//!
//! 记录里是种类、id、分支、原因码、耗时。提示词、钥匙、工具输出和消息
//! 正文不进这里——它们留在轨迹和消息里。测试不断言日志字符串，断言的是
//! `records()` 读回的结构。
//!
//! 一本账：`<日志目录>/diagnostics.jsonl` 是记录的唯一存储，设置「日志」
//! 页经 [`records`] 读回这同一份文件——不落内存副本、不送外部观测服务。
//! 写盘与文本日志同一闸（`log::max_level`，开关的唯一真相）：关着只留
//! Warn——Debug 记录根本不落盘。读回再按当前开关过滤一次（关着时，开着
//! 期间写的旧 Debug 记录同样不显示）。
//! 被否决：写盘不受开关限制（重开开关能回放关掉期间的判定）——「关着只
//! 留 Warn」按负责人裁决是落盘语义，不只是视图过滤。

use serde::{Deserialize, Serialize};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

thread_local! {
    static CURRENT_SCOPE: std::cell::RefCell<Option<Scope>> = const { std::cell::RefCell::new(None) };
}

// I11: generations restart at one when the host restarts. A persisted
// diagnostic needs both identities before a support export may attribute it.
fn host_instance() -> Option<&'static str> {
    static INSTANCE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    INSTANCE
        .get_or_init(|| {
            let mut id = [0; 16];
            getrandom::fill(&mut id).ok()?;
            Some(format!("{:032x}", u128::from_le_bytes(id)))
        })
        .as_deref()
}

impl DiagRecord {
    pub(crate) fn is_from_current_host(&self) -> bool {
        host_instance().is_some_and(|id| self.host_instance.as_deref() == Some(id))
    }
}

/// 分类四档（词表定名，不可加档）。
pub const CLASS_JUDGE: &str = "判定";
pub const CLASS_REJECT: &str = "拒绝";
pub const CLASS_SLOT: &str = "槽位";
pub const CLASS_HOST: &str = "宿主";

const FILE_NAME: &str = "diagnostics.jsonl";
/// 落盘有界：超过即砍最旧段，只留最近的完整行。
const MAX_BYTES: u64 = 256 * 1024;
const KEEP_BYTES: usize = 128 * 1024;
/// 页面只服务「最近」——读回上限。
const READ_LIMIT: usize = 300;

fn belongs_to_identity(
    record: &DiagRecord,
    project: &str,
    project_root: &str,
    generation: u64,
) -> bool {
    record.class == CLASS_HOST
        || (record.project.as_deref() == Some(project)
            && record.project_root.as_deref() == Some(project_root)
            && record.project_generation == Some(generation))
}

/// A verified navigation target. The legacy `trace` string stays display-only;
/// callers may link only when this discriminated reference was supplied by a
/// host-owned producer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, ts_rs::TS)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub enum DiagReference {
    Event(i64),
    Action {
        id: String,
        /// The timeline event is included only when the producer proved the
        /// action/event relationship in the same project database.
        #[ts(type = "number | null")]
        event_id: Option<i64>,
    },
    Session(String),
    Item(String),
}

/// 一条诊断记录（ADR 0054）：唯一字段集，没有的 id 就是 null。
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct DiagRecord {
    /// RFC3339 UTC。
    pub ts: String,
    /// 四档之一：判定 / 拒绝 / 槽位 / 宿主。
    pub class: String,
    /// debug | warn。
    pub level: String,
    pub project: Option<String>,
    /// Canonical project root captured by the producer. `None` is intentionally
    /// unknown (old JSONL and host records must never be guessed into a project).
    pub project_root: Option<String>,
    /// Host incarnation that produced this record. A p1 id alone is not an
    /// identity: two projects reuse it, and reopening the same path creates a
    /// new generation.
    #[ts(type = "number | null")]
    pub project_generation: Option<u64>,
    // I11: the on-disk ledger carries the producing process. Exposing this
    // marker in the public diagnostics DTO broke its closed field contract.
    #[serde(default, skip_serializing)]
    #[ts(skip)]
    host_instance: Option<String>,
    /// Session identity is separate from the legacy `trace` display field.
    pub session_id: Option<String>,
    pub reference: Option<DiagReference>,
    pub agent: Option<String>,
    pub activation: Option<String>,
    pub trace: Option<String>,
    /// 走了哪一支（如 permission / pm_route / execute_judgment）。
    pub branch: String,
    /// 分支上的原因码（如 builtin_deny / fallback_default:chat）。
    pub code: String,
    #[ts(type = "number")] // JS number 域（ts-rs v11 默认 u64→bigint，与 wire 不符）
    pub ms: u64,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct DiagRead {
    pub records: Vec<DiagRecord>,
    /// missing | empty | records | truncated
    pub state: String,
    pub dropped_lines: u32,
    pub truncated: bool,
    /// Count only: legacy/foreign-origin rows are never returned as details.
    pub unknown_count: u32,
}

/// Producer-owned scope. A caller captures this before spawning delayed work;
/// the logger never consults the host's current project, which used to relabel
/// late writes after a same-path reopen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub project: String,
    pub project_root: String,
    pub generation: u64,
    pub session_id: Option<String>,
}

impl Scope {
    pub fn new(project_root: impl Into<String>, generation: u64) -> Self {
        Self {
            project: crate::PROJECT_ID.into(),
            project_root: project_root.into(),
            generation,
            session_id: None,
        }
    }
    pub fn session(mut self, id: impl Into<String>) -> Self {
        self.session_id = Some(id.into());
        self
    }
}

/// Run a synchronous producer under its captured project incarnation. The
/// scope is thread-local so a project switch cannot relabel an already-running
/// operation; delayed work must capture and pass `Scope` explicitly.
pub fn with_scope<R>(scope: Scope, f: impl FnOnce() -> R) -> R {
    let previous = CURRENT_SCOPE.with(|slot| slot.replace(Some(scope)));
    let result = f();
    CURRENT_SCOPE.with(|slot| slot.replace(previous));
    result
}

/// Snapshot the producer scope for a record that performs its own validation
/// before emitting a typed reference. The snapshot is never consulted by a
/// delayed writer to discover the host's current project.
pub fn current_scope() -> Option<Scope> {
    CURRENT_SCOPE.with(|slot| slot.borrow().clone())
}

static DIR: RwLock<Option<PathBuf>> = RwLock::new(None);
/// JSONL 追加序列化：多线程同写不串行（POSIX O_APPEND 单写是原子的，
/// 但行内多段 write 会交叠——一条 write_all 加一把锁最简单）。
static APPEND: Mutex<()> = Mutex::new(());

/// 落盘目录由壳层启动时注入（与 tauri-plugin-log 的 LogDir 同一目录，
/// 「日志目录里的文件是这些记录的落盘」）。
pub fn set_dir(dir: &Path) {
    *DIR.write().unwrap_or_else(|e| e.into_inner()) = Some(dir.to_path_buf());
}

fn sink_path() -> PathBuf {
    if let Some(d) = DIR.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return d.join(FILE_NAME);
    }
    #[cfg(test)]
    {
        // 测试每个线程一本账：不写进真机的日志目录，也不共享给并行用例——
        // 断言记录的测试只读回自己写的那一份，并发用例写不进这本文件
        // （线程 id 进文件名；{:?} 形如 ThreadId(7)，文件名安全）。
        std::env::temp_dir()
            .join(format!(
                "hexagon-diag-test-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ))
            .join(FILE_NAME)
    }
    #[cfg(not(test))]
    {
        // set_dir 没跑过（壳层 setup 失败或非常规入口）时的兜底——
        // 落到 ~/.hexagon/logs 而不是 cwd 下一个裸文件名；拿不到 HOME
        // 才退到 cwd。与 hexagon.log 的 LogDir 不是同一目录时这里会偏，
        // 但比静默写 cwd 可预期。
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(".hexagon/logs").join(FILE_NAME))
            .unwrap_or_else(|| PathBuf::from(FILE_NAME))
    }
}

#[allow(clippy::too_many_arguments)]
pub fn note(
    class: &str,
    warn: bool,
    project: Option<&str>,
    agent: Option<&str>,
    activation: Option<&str>,
    trace: Option<&str>,
    branch: &str,
    code: &str,
    started: std::time::Instant,
) {
    CURRENT_SCOPE.with(|slot| {
        note_scoped(
            slot.borrow().as_ref(),
            class,
            warn,
            project,
            agent,
            activation,
            trace,
            branch,
            code,
            started,
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub fn note_scoped(
    scope: Option<&Scope>,
    class: &str,
    warn: bool,
    project: Option<&str>,
    agent: Option<&str>,
    activation: Option<&str>,
    trace: Option<&str>,
    branch: &str,
    code: &str,
    started: std::time::Instant,
) {
    note_scoped_with_reference(
        scope, None, class, warn, project, agent, activation, trace, branch, code, started,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn note_with_reference(
    reference: DiagReference,
    class: &str,
    warn: bool,
    project: Option<&str>,
    agent: Option<&str>,
    activation: Option<&str>,
    trace: Option<&str>,
    branch: &str,
    code: &str,
    started: std::time::Instant,
) {
    CURRENT_SCOPE.with(|slot| {
        note_scoped_with_reference(
            slot.borrow().as_ref(),
            Some(reference),
            class,
            warn,
            project,
            agent,
            activation,
            trace,
            branch,
            code,
            started,
        )
    });
}

#[allow(clippy::too_many_arguments)]
pub fn note_scoped_with_reference(
    scope: Option<&Scope>,
    reference: Option<DiagReference>,
    class: &str,
    warn: bool,
    project: Option<&str>,
    agent: Option<&str>,
    activation: Option<&str>,
    trace: Option<&str>,
    branch: &str,
    code: &str,
    started: std::time::Instant,
) {
    let ms = started.elapsed().as_millis() as u64;
    // 文本行照旧走 log——hexagon.log 由 tauri-plugin-log 落盘+轮转，
    // 开关经 max_level 收口（写盘继续走现在的插件，本模块不接管）。
    let line = format!(
        "diag class={class} project={} agent={} activation={} trace={} branch={branch} code={code} ms={ms}",
        project.unwrap_or("-"),
        agent.unwrap_or("-"),
        activation.unwrap_or("-"),
        trace.unwrap_or("-"),
    );
    if warn {
        log::warn!("{line}");
    } else {
        log::debug!("{line}");
    }
    // 结构化账本与文本行同一闸（模块头裁决）：关着只留 Warn。
    // 门用 max_level() 不是 log_enabled!——后者还问 logger().enabled()，
    // 测试进程没装 logger 时恒 false，记录会整批丢。
    let level = if warn {
        log::Level::Warn
    } else {
        log::Level::Debug
    };
    if level.to_level_filter() > log::max_level() {
        return;
    }
    append(&DiagRecord {
        ts: now_iso(),
        class: class.into(),
        level: if warn { "warn" } else { "debug" }.into(),
        project: scope
            .map(|s| s.project.clone())
            .or_else(|| project.map(Into::into)),
        project_root: scope.map(|s| s.project_root.clone()),
        project_generation: scope.map(|s| s.generation),
        host_instance: scope.and_then(|_| host_instance()).map(str::to_owned),
        session_id: scope.and_then(|s| s.session_id.clone()),
        reference: reference.filter(|r| match r {
            DiagReference::Event(id) => *id > 0,
            DiagReference::Action { id, .. }
            | DiagReference::Session(id)
            | DiagReference::Item(id) => !id.is_empty(),
        }),
        agent: agent.map(Into::into),
        activation: activation.map(Into::into),
        trace: trace.map(Into::into),
        branch: branch.into(),
        code: code.into(),
        ms,
    });
}

/// 宿主类记录的便捷入口：无项目/Agent/激活/轨迹 上下文（启动、开关、
/// 凭据库、沙箱）。
pub fn host(branch: &str, code: &str, started: std::time::Instant) {
    note(
        CLASS_HOST, false, None, None, None, None, branch, code, started,
    );
}

/// 「槽位」正常回退（Debug）：`slot` 没单独绑定，落到了 default——
/// 原因码写明哪个槽回退（票 03）。回退判定在调用点用
/// [`crate::provider_config::fell_back_to_default`]；没绑到任何东西
/// 是错误不是回退，那种地方别记。`started` 取解析前一刻，ms 量的是
/// 这次槽位解析本身，不是落记录这一刻。
pub fn slot_fallback(
    project: Option<&str>,
    agent: Option<&str>,
    activation: Option<&str>,
    branch: &str,
    slot: &str,
    started: std::time::Instant,
) {
    note(
        CLASS_SLOT,
        false,
        project,
        agent,
        activation,
        None,
        branch,
        &format!("fallback_default:{slot}"),
        started,
    );
}

#[derive(Serialize)]
struct StoredRecord<'a> {
    #[serde(flatten)]
    record: &'a DiagRecord,
    #[serde(skip_serializing_if = "Option::is_none")]
    host_instance: Option<&'a str>,
}

fn append(r: &DiagRecord) {
    let _g = APPEND.lock().unwrap_or_else(|e| e.into_inner());
    let path = sink_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > MAX_BYTES {
        truncate_oldest(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        if let Ok(mut line) = serde_json::to_string(&StoredRecord {
            record: r,
            host_instance: r.host_instance.as_deref(),
        }) {
            line.push('\n');
            let _ = f.write_all(line.as_bytes());
        }
    }
}

/// 只留文件尾部 KEEP_BYTES 的完整行（从最旧的段砍，不写第二本账）。
fn truncate_oldest(path: &Path) {
    let Ok(text) = std::fs::read(path) else {
        return;
    };
    let start = text.len().saturating_sub(KEEP_BYTES);
    let start = text[start..]
        .iter()
        .position(|b| *b == b'\n')
        .map(|i| start + i + 1)
        .unwrap_or(text.len());
    let _ = std::fs::write(path, &text[start..]);
}

/// 「日志」页读回（票 01）：与落盘文件同一份。
/// - project=Some(p)：本项目记录 + 宿主类记录（宿主不写 project id）；
/// - project=None：只回宿主类记录——非宿主类的 projectless 行是异常，
///   不借「没写 project」混进无项目视图（票 01「无项目只显示宿主」）；
/// - 开关关着（max_level < Debug）时 Debug 记录读回也滤掉——开着期间
///   写的旧 Debug 记录同样不显示；
/// - 最新在前，封顶 READ_LIMIT。
pub fn records(project: Option<&str>, class: Option<&str>) -> Vec<DiagRecord> {
    read_records(project, class).unwrap_or_default()
}

#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("diagnostic log unavailable: {0}")]
    Io(#[from] std::io::Error),
}

/// Fallible read used by IPC. Missing files are an empty, valid ledger; other
/// I/O failures remain errors so the UI can preserve stale rows and offer retry.
pub fn read_records(
    project: Option<&str>,
    class: Option<&str>,
) -> Result<Vec<DiagRecord>, ReadError> {
    let path = sink_path();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(error) => return Err(error.into()),
    };
    let debug_on = log::max_level() >= log::LevelFilter::Debug;
    let mut out: Vec<DiagRecord> = text
        .lines()
        // A truncated/corrupt line is not evidence of any project. Ignore it,
        // but keep valid neighbours; callers can still distinguish I/O failure.
        .filter_map(|l| serde_json::from_str(l).ok())
        .filter(|r: &DiagRecord| debug_on || r.level != "debug")
        .filter(|r| class.is_none_or(|c| r.class == c))
        .filter(|r| match project {
            Some(p) => r.project.as_deref() == Some(p) || r.class == CLASS_HOST,
            None => r.class == CLASS_HOST,
        })
        .collect();
    out.reverse();
    out.truncate(READ_LIMIT);
    Ok(out)
}

/// Read the ledger for the exact host incarnation. Legacy rows without an
/// origin root/generation are deliberately excluded from a project view; only
/// host rows remain visible. This prevents p1 reuse and same-path reopen from
/// making an old row look current.
pub fn read_records_for_identity(
    project: &str,
    project_root: &str,
    generation: u64,
    class: Option<&str>,
) -> Result<Vec<DiagRecord>, ReadError> {
    Ok(read_records_all(Some(project), class)?
        .into_iter()
        .filter(|record| belongs_to_identity(record, project, project_root, generation))
        .collect())
}

pub fn read_diagnostic_for_identity(
    project: &str,
    project_root: &str,
    generation: u64,
    class: Option<&str>,
) -> Result<DiagRead, ReadError> {
    let path = sink_path();
    let missing = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(DiagRead {
                records: vec![],
                state: "missing".into(),
                dropped_lines: 0,
                truncated: false,
                unknown_count: 0,
            })
        }
        Err(error) => return Err(error.into()),
    };
    Ok(project_diagnostics(
        &missing,
        project,
        project_root,
        generation,
        class,
    ))
}

/// Support export reads a single bounded snapshot, even if a previous host
/// left an oversized ledger. The file is the diagnostic owner's fixed sink.
pub(crate) fn support_diagnostics(
    project: &str,
    root: &str,
    generation: u64,
) -> Result<DiagRead, ReadError> {
    use std::io::Read;
    let path = sink_path();
    if !std::fs::symlink_metadata(&path)?.is_file() {
        return Err(std::io::Error::other("diagnostic sink is not a regular file").into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("diagnostic sink changed").into());
    }
    let mut text = String::new();
    file.take(MAX_BYTES + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_BYTES {
        return Ok(DiagRead {
            records: vec![],
            state: "truncated".into(),
            dropped_lines: 0,
            truncated: true,
            unknown_count: 0,
        });
    }
    Ok(project_diagnostics(&text, project, root, generation, None))
}

fn project_diagnostics(
    text: &str,
    project: &str,
    project_root: &str,
    generation: u64,
    class: Option<&str>,
) -> DiagRead {
    let all = parse_records(text, Some(project), class);
    let unknown_count = text
        .lines()
        .filter_map(|line| serde_json::from_str::<DiagRecord>(line).ok())
        .filter(|record| record.class != CLASS_HOST && record.project_root.is_none())
        .count() as u32;
    let mut records: Vec<_> = all
        .into_iter()
        .filter(|record| belongs_to_identity(record, project, project_root, generation))
        .collect();
    let truncated = records.len() > READ_LIMIT;
    records.truncate(READ_LIMIT);
    let state = if records.is_empty() {
        "empty"
    } else if truncated {
        "truncated"
    } else {
        "records"
    };
    DiagRead {
        records,
        state: state.into(),
        dropped_lines: text
            .lines()
            .filter(|line| {
                !line.trim().is_empty() && serde_json::from_str::<DiagRecord>(line).is_err()
            })
            .count() as u32,
        truncated,
        unknown_count,
    }
}

pub fn read_diagnostic(project: Option<&str>, class: Option<&str>) -> Result<DiagRead, ReadError> {
    let records = read_records(project, class)?;
    let truncated = records.len() >= READ_LIMIT;
    Ok(DiagRead {
        state: if records.is_empty() {
            "empty"
        } else if truncated {
            "truncated"
        } else {
            "records"
        }
        .into(),
        records,
        dropped_lines: 0,
        truncated,
        unknown_count: 0,
    })
}

fn read_records_all(
    project: Option<&str>,
    class: Option<&str>,
) -> Result<Vec<DiagRecord>, ReadError> {
    let path = sink_path();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(error) => return Err(error.into()),
    };
    Ok(parse_records(&text, project, class))
}

fn parse_records(text: &str, project: Option<&str>, class: Option<&str>) -> Vec<DiagRecord> {
    let debug_on = log::max_level() >= log::LevelFilter::Debug;
    let mut out: Vec<DiagRecord> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .filter(|r: &DiagRecord| debug_on || r.level != "debug")
        .filter(|r| class.is_none_or(|c| r.class == c))
        .filter(|r| match project {
            Some(p) => r.project.as_deref() == Some(p) || r.class == CLASS_HOST,
            None => r.class == CLASS_HOST,
        })
        .collect();
    out.reverse();
    out
}

/// Session recovery reads only the host evidence carrying that stable session
/// trace id; project-wide log views keep their existing host inclusion rules.
pub fn records_for_session(project: &str, session_id: &str, limit: usize) -> Vec<DiagRecord> {
    records(Some(project), None)
        .into_iter()
        .filter(|record| {
            record.project.as_deref() == Some(project)
                && record.trace.as_deref() == Some(session_id)
        })
        .take(limit)
        .collect()
}

/// epoch 秒 → RFC3339 UTC（不落 chrono；天→民用日期用标准换算）。
pub(crate) fn now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant civil_from_days
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// log::set_max_level 是进程全局——碰它且断言记录的用例必须同锁排队，
/// 否则并发用例会在「关着」窗口里丢 Debug 记录。diag.rs 与 api/tests.rs
/// 的记录用例共用这一把。
#[cfg(test)]
pub(crate) static TEST_LEVEL_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn set_level(f: log::LevelFilter) {
        log::set_max_level(f);
    }

    #[test]
    fn support_diagnostic_process_identity_excludes_previous_launch_and_legacy() {
        let base = serde_json::json!({"ts":"now","class":CLASS_REJECT,"level":"warn","project":"p1","project_root":"/synthetic","project_generation":1,"branch":"permission","code":"denied","ms":1});
        let mut current = base.clone();
        current["host_instance"] = serde_json::json!(host_instance().unwrap());
        let mut previous = current.clone();
        previous["host_instance"] = serde_json::json!("old-host");
        let log = project_diagnostics(
            &format!("{base}\n{previous}\n{current}"),
            "p1",
            "/synthetic",
            1,
            None,
        );
        assert_eq!(log.records.len(), 3);
        // I11: only the persisted line carries the producer marker.
        assert!(serde_json::to_value(&log.records[0])
            .unwrap()
            .get("host_instance")
            .is_none());
        assert_eq!(
            log.records
                .iter()
                .filter(|r| r.is_from_current_host())
                .count(),
            1
        );
    }

    #[test]
    fn iso_clock() {
        let s = now_iso();
        assert_eq!(s.len(), 20, "{s}");
        assert!(s.ends_with('Z') && s.contains('T'));
    }

    #[test]
    fn session_records_filter_by_trace_identity() {
        let _g = TEST_LEVEL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_level(log::LevelFilter::Debug);
        let t = std::time::Instant::now();
        note(
            CLASS_HOST,
            false,
            Some("p1"),
            None,
            None,
            Some("s-1"),
            "session",
            "one",
            t,
        );
        note(
            CLASS_HOST,
            false,
            Some("p1"),
            None,
            None,
            Some("s-2"),
            "session",
            "two",
            t,
        );
        note(
            CLASS_HOST,
            false,
            Some("another-project"),
            None,
            None,
            Some("s-1"),
            "session",
            "foreign-session",
            t,
        );
        let rs = records_for_session("p1", "s-1", 10);
        assert!(rs
            .iter()
            .all(|record| record.project.as_deref() == Some("p1")));
        assert!(rs
            .iter()
            .all(|record| record.trace.as_deref() == Some("s-1")));
        assert!(rs.iter().any(|record| record.code == "one"));
        assert!(!rs.iter().any(|record| record.code == "two"));
    }

    #[test]
    fn roundtrip_scope_and_level() {
        let _g = TEST_LEVEL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_level(log::LevelFilter::Debug);
        let t = std::time::Instant::now();
        note(
            CLASS_JUDGE,
            false,
            Some("p1"),
            Some("a9"),
            None,
            None,
            "test_branch",
            "ut_judge",
            t,
        );
        note(
            CLASS_REJECT,
            true,
            Some("p1"),
            None,
            None,
            None,
            "test_branch",
            "ut_reject",
            t,
        );
        host("test_host", "ut_host", t);
        note(
            CLASS_SLOT,
            false,
            Some("other-proj"),
            None,
            None,
            None,
            "test_branch",
            "ut_other",
            t,
        );

        // 有项目：本项目 + 宿主；别的项目不进列。
        let rs = records(Some("p1"), None);
        assert!(rs.iter().any(|r| r.code == "ut_judge"));
        assert!(rs.iter().any(|r| r.code == "ut_reject"));
        assert!(rs.iter().any(|r| r.code == "ut_host"));
        assert!(!rs.iter().any(|r| r.code == "ut_other"));
        assert!(rs
            .iter()
            .all(|r| r.project.is_none() || r.project.as_deref() == Some("p1")));
        // 无项目：只有宿主类——projectless 的非宿主行（异常行）
        // 不借「没写 project」混进无项目视图。
        note(
            CLASS_SLOT,
            false,
            None,
            None,
            None,
            None,
            "test_branch",
            "ut_stray",
            t,
        );
        let rs = records(None, None);
        assert!(rs.iter().all(|r| r.class == CLASS_HOST));
        assert!(rs.iter().any(|r| r.code == "ut_host"));
        assert!(!rs.iter().any(|r| r.code == "ut_judge"));
        assert!(!rs.iter().any(|r| r.code == "ut_stray"));
        // 分类过滤。
        let rs = records(Some("p1"), Some(CLASS_REJECT));
        assert!(rs.iter().all(|r| r.class == CLASS_REJECT));
        // 字段面：只有规格字段。
        let r = rs.iter().find(|r| r.code == "ut_reject").unwrap();
        assert_eq!(r.level, "warn");
        assert_eq!(r.branch, "test_branch");

        // 关着：读回滤 Debug（开着期间写的旧记录同样不显示），Warn 仍在。
        set_level(log::LevelFilter::Warn);
        let rs = records(Some("p1"), None);
        assert!(rs.iter().all(|r| r.level != "debug"));
        assert!(rs.iter().any(|r| r.code == "ut_reject"));
        // 关着时 Debug 不落盘；Warn 照落。
        note(
            CLASS_JUDGE,
            false,
            Some("p1"),
            None,
            None,
            None,
            "test_branch",
            "ut_off_debug",
            t,
        );
        note(
            CLASS_REJECT,
            true,
            Some("p1"),
            None,
            None,
            None,
            "test_branch",
            "ut_off_warn",
            t,
        );
        set_level(log::LevelFilter::Debug);
        let rs = records(Some("p1"), None);
        assert!(
            !rs.iter().any(|r| r.code == "ut_off_debug"),
            "关着期间 Debug 不落盘"
        );
        assert!(rs.iter().any(|r| r.code == "ut_off_warn"));
    }

    #[test]
    fn scoped_record_keeps_origin_generation_after_reopen() {
        let _g = TEST_LEVEL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_level(log::LevelFilter::Debug);
        let scope = Scope::new("/tmp/project-a", 41).session("session-a");
        note_scoped(
            Some(&scope),
            CLASS_JUDGE,
            false,
            Some("p1"),
            None,
            None,
            None,
            "scope_test",
            "origin",
            std::time::Instant::now(),
        );
        let row = read_records(Some("p1"), None)
            .unwrap()
            .into_iter()
            .find(|r| r.code == "origin")
            .expect("scoped row");
        assert_eq!(row.project_root.as_deref(), Some("/tmp/project-a"));
        assert_eq!(row.project_generation, Some(41));
        assert_eq!(row.session_id.as_deref(), Some("session-a"));
        // Old JSONL remains readable and intentionally has unknown scope.
        assert!(serde_json::from_str::<DiagRecord>(r#"{"ts":"t","class":"宿主","level":"debug","project":null,"agent":null,"activation":null,"trace":null,"branch":"b","code":"old","ms":0}"#).unwrap().project_root.is_none());
    }

    #[test]
    fn identity_read_rejects_reused_p1_and_old_generation() {
        let _g = TEST_LEVEL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_level(log::LevelFilter::Debug);
        let t = std::time::Instant::now();
        note_scoped(
            Some(&Scope::new("/tmp/same", 1)),
            CLASS_JUDGE,
            false,
            Some("p1"),
            None,
            None,
            None,
            "identity",
            "old",
            t,
        );
        note_scoped(
            Some(&Scope::new("/tmp/same", 2)),
            CLASS_JUDGE,
            false,
            Some("p1"),
            None,
            None,
            None,
            "identity",
            "new",
            t,
        );
        let current = read_records_for_identity("p1", "/tmp/same", 2, None).unwrap();
        assert!(current.iter().any(|row| row.code == "new"));
        assert!(!current.iter().any(|row| row.code == "old"));
    }

    proptest! {
        #[test]
        fn identity_membership_never_crosses_root_or_generation(
            root in "/[a-z]{1,8}/",
            other_root in "/[a-z]{1,8}/",
            generation in 0u64..1000,
            other_generation in 0u64..1000,
        ) {
            let record = DiagRecord {
                ts: "t".into(), class: CLASS_JUDGE.into(), level: "debug".into(),
                project: Some("p1".into()), project_root: Some(root.clone()),
                project_generation: Some(generation), host_instance: None, session_id: None,
                reference: None, agent: None, activation: None, trace: None,
                branch: "b".into(), code: "c".into(), ms: 0,
            };
            prop_assert!(belongs_to_identity(&record, "p1", &root, generation));
            if root != other_root {
                prop_assert!(!belongs_to_identity(&record, "p1", &other_root, generation));
            }
            if generation != other_generation {
                prop_assert!(!belongs_to_identity(&record, "p1", &root, other_generation));
            }
            prop_assert!(!belongs_to_identity(&record, "other", &root, generation));
        }
    }

    #[test]
    fn identity_read_names_malformed_rows_without_promoting_them() {
        let _g = TEST_LEVEL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_level(log::LevelFilter::Debug);
        let scope = Scope::new("/tmp/bad-lines", 7);
        note_scoped(
            Some(&scope),
            CLASS_JUDGE,
            false,
            Some("p1"),
            None,
            None,
            None,
            "read",
            "valid",
            std::time::Instant::now(),
        );
        let path = sink_path();
        let mut text = std::fs::read_to_string(&path).expect("diagnostic fixture exists");
        text.push_str("{not-json}\n");
        text.push_str(r#"{"ts":"t","class":"拒绝","level":"warn","project":"p1","agent":"old","branch":"legacy","code":"old-origin","ms":0}"#);
        text.push('\n');
        std::fs::write(&path, text).expect("synthetic malformed diagnostic row is writable");
        let read = read_diagnostic_for_identity("p1", "/tmp/bad-lines", 7, None)
            .expect("malformed rows do not turn a readable ledger into I/O failure");
        assert_eq!(read.state, "records");
        assert_eq!(read.dropped_lines, 1);
        assert_eq!(read.unknown_count, 1);
        assert!(read.records.iter().any(|row| row.code == "valid"));
        assert!(!read.records.iter().any(|row| row.code == "not-json"));
    }
}
