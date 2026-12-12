//! R2-P3（rearch-r2-spec §3.3 T1）：fs 路径判定链的 I/O 分解。
//!
//! legacy 的 agent_read_path/repo_path/sensitive_file_path 判定把文件系统 I/O
//! （canonicalize、exists、symlink metadata、nlink、env、开关文件）与控制流
//! 判定编织在一起。内核 decider 是纯函数不能碰 I/O——但判定语义必须 byte-equal。
//! 本模块把判定链重构为 [`PathIo`] 参数化的纯核：legacy 走 [`LiveIo`]（行为不变），
//! kernel 采集器走 [`RecordingIo`]（包裹 LiveIo，逐 query 落 evidence），decider
//! 走 [`ReplayIo`]（evidence 回放，缺 key=fail-closed）。控制流全仓单实现——
//! 对拍 harness 测的是 evidence 采集保真与时点解耦等价性，不是两份手抄的漂移。
//!
//! diag 观测性记录走 trait 的 diag_note：Live/Recording 转发真 diag，Replay no-op
//! （决策面事实进 kernel 事件流，不重复写 legacy 诊断线）。

use std::io;
use std::path::{Path, PathBuf};

pub trait PathIo {
    fn canonicalize(&self, p: &Path) -> io::Result<PathBuf>;
    /// `Path::exists()` 语义（follow symlinks）。
    fn exists(&self, p: &Path) -> bool;
    /// `symlink_metadata(p).is_ok()`——repo_path 的 dangling 检测。
    fn symlink_meta_ok(&self, p: &Path) -> bool;
    /// unix：`metadata().is_file() && nlink > 1`；非 unix 恒 false。
    fn hard_linked_file(&self, p: &Path) -> bool;
    /// `path.is_file()`（evaluation-worker 存在性检测）。
    fn is_file(&self, p: &Path) -> bool;
    fn home_env(&self) -> Option<PathBuf>;
    fn env_var(&self, key: &str) -> Option<String>;
    /// outside_read 应用开关（legacy 读设置文件；test 下 thread_local——
    /// 采集器在被测进程内跑，读到哪边算哪边，evidence 冻结即可）。
    fn outside_read_enabled(&self) -> bool;
    fn diag_note(&self, _class: &str, _is_reject: bool, _kind: &str, _code: &str) {}
}

pub struct LiveIo;

impl PathIo for LiveIo {
    fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
        p.canonicalize()
    }
    fn exists(&self, p: &Path) -> bool {
        p.exists()
    }
    fn symlink_meta_ok(&self, p: &Path) -> bool {
        std::fs::symlink_metadata(p).is_ok()
    }
    fn hard_linked_file(&self, p: &Path) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            p.metadata().is_ok_and(|m| m.is_file() && m.nlink() > 1)
        }
        #[cfg(not(unix))]
        {
            let _ = p;
            false
        }
    }
    fn is_file(&self, p: &Path) -> bool {
        p.is_file()
    }
    fn home_env(&self) -> Option<PathBuf> {
        std::env::var_os("HOME").map(PathBuf::from)
    }
    fn env_var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }
    fn outside_read_enabled(&self) -> bool {
        crate::outside_read::enabled()
    }
    fn diag_note(&self, class: &str, is_reject: bool, kind: &str, code: &str) {
        crate::diag::note(
            class,
            is_reject,
            None,
            None,
            None,
            None,
            kind,
            code,
            std::time::Instant::now(),
        );
    }
}

// ---------- 纯核：legacy 控制流的 byte-careful 抽取 ----------

/// `db::generic_file_access_allowed` 纯核。注意原实现在内部 canonicalize——
/// 调用方传入的 `path` 可以是任意形态，canonicalize 经 io 接口。
pub fn core_generic_file_access_allowed(io: &dyn PathIo, path: &Path) -> bool {
    let resolved = io.canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut previous_is_state_dir = false;
    for part in resolved.components() {
        let name = part.as_os_str().to_string_lossy().to_ascii_lowercase();
        if previous_is_state_dir && name.starts_with("state.db") {
            return false;
        }
        previous_is_state_dir = name == ".hexagon";
    }
    if io.hard_linked_file(&resolved) {
        return false;
    }
    true
}

/// `safety::sensitive_file_path` 纯核。
pub fn core_sensitive_file_path(io: &dyn PathIo, path: &Path) -> bool {
    if crate::tools::safety::is_credential_path(&path.to_string_lossy()) {
        return true;
    }
    let resolved = io.canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !core_generic_file_access_allowed(io, &resolved) {
        return true;
    }
    let normalized = resolved.to_string_lossy().replace('\\', "/").to_lowercase();
    if normalized.contains("/.hexagon/computer-use/")
        || normalized.ends_with("/.hexagon/computer-use")
    {
        return true;
    }
    if crate::tools::safety::is_credential_path(&resolved.to_string_lossy()) {
        return true;
    }
    if active_file_path_via(io)
        .is_some_and(|p| io.canonicalize(&p).unwrap_or(p.clone()) == resolved)
    {
        return true;
    }
    false
}

/// `credentials::active_file_path` 的 io 参数化：backend 判定只取决于 env。
fn active_file_path_via(io: &dyn PathIo) -> Option<PathBuf> {
    // credentials::backend 判定复刻：非空且非 "keychain" 才走 FileStore。
    match io.env_var("HEXAGON_CREDENTIALS_PATH") {
        Some(p) if !p.is_empty() && p != "keychain" => Some(PathBuf::from(p)),
        _ => None,
    }
}

/// `outside_read::expand_tilde` 纯核（env HOME 走 io）。
pub fn core_expand_tilde(io: &dyn PathIo, p: &str) -> PathBuf {
    match (p.strip_prefix("~/"), io.home_env()) {
        (Some(rest), Some(h)) => h.join(rest),
        _ if p == "~" => io.home_env().unwrap_or_else(|| PathBuf::from(p)),
        _ => PathBuf::from(p),
    }
}

// ---------- repo_path / agent_read_path 纯核 ----------

/// `safety::repo_path` 纯核——仓内路径归一化，拒绝越出 root。
/// 控制流逐行复刻 safety.rs:467（lexical 归一→最近存在祖先 canonicalize→
/// 拼 tail→root 前缀校验）；所有文件系统触碰走 io。
pub fn core_repo_path(
    io: &dyn PathIo,
    root: &Path,
    rel: &str,
) -> Result<PathBuf, crate::tools::ToolError> {
    use std::path::Component;
    let joined = if Path::new(rel).is_absolute() {
        PathBuf::from(rel)
    } else {
        root.join(rel)
    };
    let mut norm = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                norm.pop();
            }
            Component::CurDir => {}
            other => norm.push(other),
        }
    }
    // reliability 02 原注释（legacy 同文）：old lexical OR accepted a symlink
    // inside the repo even when its target escaped.
    let mut existing = norm.as_path();
    let mut tail = Vec::new();
    while !io.exists(existing) {
        if io.symlink_meta_ok(existing) {
            return Err(crate::tools::ToolError::PathEscape(rel.into()));
        }
        let Some(name) = existing.file_name() else {
            return Err(crate::tools::ToolError::PathEscape(rel.into()));
        };
        tail.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            return Err(crate::tools::ToolError::PathEscape(rel.into()));
        };
        existing = parent;
    }
    let mut check = io
        .canonicalize(existing)
        .map_err(crate::tools::ToolError::from)?;
    for part in tail.iter().rev() {
        check.push(part);
    }
    let root_c = io
        .canonicalize(root)
        .map_err(crate::tools::ToolError::from)?;
    if !check.starts_with(&root_c) {
        return Err(crate::tools::ToolError::PathEscape(rel.into()));
    }
    Ok(check)
}

/// readable_repo_path 纯核：repo_path+凭据/sensitive 拒。
pub fn core_readable_repo_path(
    io: &dyn PathIo,
    root: &Path,
    rel: &str,
) -> Result<PathBuf, crate::tools::ToolError> {
    let path = core_repo_path(io, root, rel)?;
    if crate::tools::safety::is_credential_path(rel) || core_sensitive_file_path(io, &path) {
        io.diag_note(
            crate::diag::CLASS_REJECT,
            true,
            "content_read",
            "sensitive_content",
        );
        return Err(crate::tools::ToolError::BadInput(
            "sensitive content is not readable by agents".into(),
        ));
    }
    Ok(path)
}

/// agent_readable_repo_path 纯核：evaluation 隔离拒 .hexagon 首段。
pub fn core_agent_readable_repo_path(
    io: &dyn PathIo,
    root: &Path,
    rel: &str,
) -> Result<PathBuf, crate::tools::ToolError> {
    let path = core_readable_repo_path(io, root, rel)?;
    // legacy 原义：eval-worker 存在时 canonicalize(root) 的 Err 经 `?` 整体
    // 报错传播（不是吞掉放行）——byte-careful 保持。
    if io.is_file(&root.join(".hexagon/evaluation-worker")) {
        let root_c = io
            .canonicalize(root)
            .map_err(crate::tools::ToolError::from)?;
        let first = path.strip_prefix(&root_c).ok().and_then(|p| {
            p.components().next().map(|c| {
                c.as_os_str()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(".hexagon")
            })
        });
        if first == Some(true) {
            io.diag_note(
                crate::diag::CLASS_REJECT,
                true,
                "content_read",
                "evaluation_private_state",
            );
            return Err(crate::tools::ToolError::BadInput(
                "evaluation host state requires a registered artifact".into(),
            ));
        }
    }
    Ok(path)
}

/// agent_read_path 纯核（ADR 0103 仓外读全链）。返回 (path, outside)。
pub fn core_agent_read_path(
    io: &dyn PathIo,
    root: &Path,
    raw: &str,
) -> Result<(PathBuf, bool), crate::tools::ToolError> {
    let expanded = core_expand_tilde(io, raw);
    if !expanded.is_absolute() {
        return core_agent_readable_repo_path(io, root, raw).map(|path| (path, false));
    }
    let root_c = io
        .canonicalize(root)
        .map_err(crate::tools::ToolError::from)?;
    let resolved = match io.canonicalize(&expanded) {
        Ok(p) => p,
        // 不存在的仓外路径无可读字节；仓内的交原规则给出同样的报错口径。
        Err(e) if !expanded.starts_with(&root_c) && !expanded.starts_with(root) => {
            return Err(crate::tools::ToolError::from(e))
        }
        Err(_) => {
            return core_agent_readable_repo_path(io, root, raw).map(|path| (path, false));
        }
    };
    if resolved.starts_with(&root_c) {
        let rel = resolved.strip_prefix(&root_c).unwrap_or(&resolved);
        return core_agent_readable_repo_path(io, root, &rel.to_string_lossy())
            .map(|path| (path, false));
    }
    if !io.outside_read_enabled() {
        return Err(crate::tools::ToolError::PathEscape(format!(
            "{raw} (reading outside the project is turned off in Hexagon settings)"
        )));
    }
    if io.is_file(&root.join(".hexagon/evaluation-worker")) {
        io.diag_note(
            crate::diag::CLASS_REJECT,
            true,
            "outside_read",
            "evaluation_isolated",
        );
        return Err(crate::tools::ToolError::BadInput(
            "sensitive content is not readable by agents".into(),
        ));
    }
    if core_sensitive_file_path(io, &resolved) || crate::outside_read::denied(&resolved, None) {
        io.diag_note(
            crate::diag::CLASS_REJECT,
            true,
            "outside_read",
            "sensitive_outside",
        );
        return Err(crate::tools::ToolError::BadInput(
            "sensitive content is not readable by agents".into(),
        ));
    }
    Ok((resolved, true))
}

// ---------- evidence 采集与回放（kernel 侧基建） ----------

/// evidence 单条 query 记录。key 形状：`op|path-or-key`；value 为结果编码。
/// canonicalize 结果：Ok→`ok:<path>`，Err→`err:<io ErrorKind debug>`——
/// ErrorKind 是判定面唯一被分支消费的 io 错误属性（NotFound vs 其他）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IoEvidenceEntry {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct IoEvidence {
    pub entries: Vec<IoEvidenceEntry>,
}

impl IoEvidence {
    fn lookup(&self, key: &str) -> Option<&str> {
        // 同一 key 在一次判定链内幂等（纯查询、时点冻结）——取首条。
        self.entries
            .iter()
            .find(|e| e.key == key)
            .map(|e| e.value.as_str())
    }
}

fn canon_key(p: &Path) -> String {
    format!("canon|{}", p.to_string_lossy())
}

fn canon_val(r: &io::Result<PathBuf>) -> String {
    match r {
        Ok(p) => format!("ok:{}", p.to_string_lossy()),
        Err(e) => format!("err:{}", e.kind()),
    }
}

fn decode_canon(v: &str) -> io::Result<PathBuf> {
    if let Some(p) = v.strip_prefix("ok:") {
        Ok(PathBuf::from(p))
    } else if let Some(k) = v.strip_prefix("err:") {
        let kind = match k {
            "NotFound" => io::ErrorKind::NotFound,
            "PermissionDenied" => io::ErrorKind::PermissionDenied,
            _ => io::ErrorKind::Other,
        };
        Err(io::Error::new(kind, "replayed io error"))
    } else {
        Err(io::Error::other("corrupt evidence"))
    }
}

/// 采集器：包裹 LiveIo，逐 query 落 evidence。kernel completion 提交前由
/// worker/observer 驱动——同一进程同一时刻，与 legacy inline 判定的时点差
/// 是对拍 harness 的测试对象不是假设。
pub struct RecordingIo {
    pub inner: LiveIo,
    pub evidence: std::sync::Mutex<IoEvidence>,
}

impl RecordingIo {
    pub fn new() -> Self {
        Self {
            inner: LiveIo,
            evidence: std::sync::Mutex::new(IoEvidence::default()),
        }
    }
    fn record(&self, key: String, value: String) {
        let mut ev = self.evidence.lock().unwrap();
        if ev.lookup(&key).is_none() {
            ev.entries.push(IoEvidenceEntry { key, value });
        }
    }
}

impl PathIo for RecordingIo {
    fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
        let r = self.inner.canonicalize(p);
        self.record(canon_key(p), canon_val(&r));
        r
    }
    fn exists(&self, p: &Path) -> bool {
        let r = self.inner.exists(p);
        self.record(format!("exists|{}", p.to_string_lossy()), r.to_string());
        r
    }
    fn symlink_meta_ok(&self, p: &Path) -> bool {
        let r = self.inner.symlink_meta_ok(p);
        self.record(format!("syml|{}", p.to_string_lossy()), r.to_string());
        r
    }
    fn hard_linked_file(&self, p: &Path) -> bool {
        let r = self.inner.hard_linked_file(p);
        self.record(format!("nlink|{}", p.to_string_lossy()), r.to_string());
        r
    }
    fn is_file(&self, p: &Path) -> bool {
        let r = self.inner.is_file(p);
        self.record(format!("isfile|{}", p.to_string_lossy()), r.to_string());
        r
    }
    fn home_env(&self) -> Option<PathBuf> {
        let r = self.inner.home_env();
        self.record(
            "home|".into(),
            r.as_ref()
                .map(|p| p.to_string_lossy().into())
                .unwrap_or_default(),
        );
        r
    }
    fn env_var(&self, key: &str) -> Option<String> {
        let r = self.inner.env_var(key);
        self.record(format!("env|{key}"), r.clone().unwrap_or_default());
        r
    }
    fn outside_read_enabled(&self) -> bool {
        let r = self.inner.outside_read_enabled();
        self.record("outread|".into(), r.to_string());
        r
    }
    fn diag_note(&self, _class: &str, _is_reject: bool, _kind: &str, _code: &str) {
        // 采集不是判定——decider  replay 才判定，诊断线只能由真正的
        // 判定写（legacy live 路径 / kernel 事件流），采集期写诊断会让
        // 「走了哪一支」对不上实际决策点。
    }
}

/// 回放器：decider 纯函数侧。缺 key=证据不足——fail-closed 报错向拒绝侧倒
/// （io error 在判定链里的传播方向全部是 Err/deny，绝不放行）。
pub struct ReplayIo<'a> {
    pub evidence: &'a IoEvidence,
}

impl ReplayIo<'_> {
    fn miss(&self) -> io::Error {
        io::Error::new(io::ErrorKind::NotFound, "evidence insufficient")
    }
}

impl PathIo for ReplayIo<'_> {
    fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
        match self.evidence.lookup(&canon_key(p)) {
            Some(v) => decode_canon(v),
            None => Err(self.miss()),
        }
    }
    fn exists(&self, p: &Path) -> bool {
        self.evidence
            .lookup(&format!("exists|{}", p.to_string_lossy()))
            .map(|v| v == "true")
            // 缺 evidence 按不存在处理——驱动 repo_path 走向祖先 walk 的
            // 收敛方向，最终落 PathEscape/io err 的拒绝侧。
            .unwrap_or(false)
    }
    fn symlink_meta_ok(&self, p: &Path) -> bool {
        self.evidence
            .lookup(&format!("syml|{}", p.to_string_lossy()))
            .map(|v| v == "true")
            .unwrap_or(false)
    }
    fn hard_linked_file(&self, p: &Path) -> bool {
        self.evidence
            .lookup(&format!("nlink|{}", p.to_string_lossy()))
            .map(|v| v == "true")
            // 缺 evidence 按硬链处理（validate_generic_file_access 拒绝向）。
            .unwrap_or(true)
    }
    fn is_file(&self, p: &Path) -> bool {
        self.evidence
            .lookup(&format!("isfile|{}", p.to_string_lossy()))
            .map(|v| v == "true")
            .unwrap_or(false)
    }
    fn home_env(&self) -> Option<PathBuf> {
        self.evidence
            .lookup("home|")
            .and_then(|v| (!v.is_empty()).then(|| PathBuf::from(v)))
    }
    fn env_var(&self, key: &str) -> Option<String> {
        self.evidence
            .lookup(&format!("env|{key}"))
            .and_then(|v| (!v.is_empty()).then(|| v.to_string()))
    }
    fn outside_read_enabled(&self) -> bool {
        self.evidence
            .lookup("outread|")
            .map(|v| v == "true")
            .unwrap_or(false)
    }
    // diag_note 默认 no-op——决策面事实由 kernel 事件承载。
}

// ---------- fs_write/fs_patch 写面判定纯核（T2） ----------

/// `builtin.rs` FsWrite::builtin_deny 纯核（R2-P3 T2）。控制流逐行复刻：
/// repo_path 逃逸→canonical strip root 得 relative→permission_rule 词表→
/// agent_policy 词表→sensitive。返回 Some(reason)=拒，None=通过本层。
/// ownership 判定独立（glob 匹配纯函数不需要 io——但它消费 repo_path
/// 结果，故也走本模块 evidence 链）。
pub fn core_fs_write_builtin_deny(io: &dyn PathIo, root: &Path, raw: &str) -> Option<String> {
    let resolved = match core_repo_path(io, root, raw) {
        Ok(path) => path,
        Err(_) => return Some("path escapes repo root".into()),
    };
    let root_c = io.canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let canonical = io.canonicalize(&resolved).unwrap_or(resolved.clone());
    let relative = canonical
        .strip_prefix(&root_c)
        .unwrap_or(&canonical)
        .to_string_lossy()
        .into_owned();
    let p = relative.as_str();
    if crate::tools::is_permission_rule_path(p) {
        return Some("agents cannot modify permission rules".into());
    }
    if crate::tools::is_agent_policy_path(p) {
        return Some("skill/policy files are owner-managed".into());
    }
    if core_sensitive_file_path(io, &canonical) {
        return Some("sensitive files are not writable by agents".into());
    }
    None
}

/// legacy violates_ownership 的写面纯核（permissions.rs:1156）：输入路径经
/// repo_path 解析后 strip root，对 owned_globs 做 glob_match——全链唯一
/// I/O 是 repo_path/canonicalize（走 io 接口）。返回 true=越权。
/// 注意 legacy 原义：repo_path 失败即 true（越权 fail-closed）。
pub fn core_write_ownership_violates(
    io: &dyn PathIo,
    root: &Path,
    raw: &str,
    owned_globs: &[String],
) -> bool {
    if owned_globs.is_empty() {
        return false;
    }
    let Ok(resolved) = core_repo_path(io, root, raw) else {
        return true;
    };
    let root_c = io.canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let path: String = resolved
        .strip_prefix(&root_c)
        .unwrap_or(&resolved)
        .to_string_lossy()
        .into_owned();
    !owned_globs
        .iter()
        .any(|g| crate::tools::glob_match(g, &path))
}
