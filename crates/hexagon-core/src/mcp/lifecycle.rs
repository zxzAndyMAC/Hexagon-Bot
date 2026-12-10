//! I10. Admission, ownership of registrations and publication of a handshaken
//! generation share the host lock. Blocking protocol I/O never takes that lock.
use super::*;
use crate::tools::Registry;
use std::path::{Path, PathBuf};
use std::sync::Weak;

pub(super) struct HostInner {
    closed: bool,
    registry: Registry,
    revisions: std::collections::HashMap<String, u64>,
    pub(super) services: Vec<Service>,
}

impl HostInner {
    fn status(&self) -> Vec<McpServiceRow> {
        self.services
            .iter()
            .map(|s| McpServiceRow {
                blocks_startup: s.initial && s.fact.status == "starting",
                name: s.fact.name.clone(),
                command: s.command.clone(),
                status: s.fact.status.clone(),
                tools: s.fact.announced_tools.clone(),
                error: s.fact.reason.as_deref().map(|r| {
                    match r {
                        "interrupted" => {
                            "mcp: session interrupted; check action outcome before retrying"
                        }
                        "timeout" => "mcp: initialization deadline exceeded",
                        "protocol" => "mcp: unsupported protocol version",
                        "incompatible" => "mcp: incompatible server capabilities",
                        "duplicate" => "mcp: registration conflict",
                        "invalidName" => "mcp: invalid service name",
                        "unobserved" => "mcp: process status unavailable",
                        _ => "mcp: initialization failed; check local configuration",
                    }
                    .to_owned()
                }),
            })
            .collect()
    }
}

pub(super) struct Service {
    pub(super) fact: RunningService,
    command: String,
    generation: String,
    calls: usize,
    pub(super) server: Option<Arc<Server>>,
    initial: bool,
    processes: Arc<ServiceProcesses>,
    retiring: Vec<Arc<ServiceProcesses>>,
}

impl Service {
    fn starting(spec: &McpSpec) -> Self {
        let mut nonce = [0u8; 16];
        let available = getrandom::fill(&mut nonce).is_ok();
        Self {
            fact: RunningService {
                name: spec.name.clone(),
                version: version(spec),
                running_version: None,
                status: if available { "starting" } else { "down" }.into(),
                captured_at: crate::diag::now_iso(),
                reason: (!available).then(|| "initFailed".into()),
                announced_tools: vec![],
            },
            generation: format!("{:032x}", u128::from_be_bytes(nonce)),
            command: crate::data_boundary::hidden(&spec.command),
            calls: 0,
            server: None,
            initial: false,
            processes: ServiceProcesses::open(),
            retiring: vec![],
        }
    }

    fn publish(&mut self, status: &str, reason: Option<&str>, tools: Vec<String>) {
        self.fact.status = status.into();
        self.fact.running_version = (status == "up").then(|| self.fact.version.clone());
        self.fact.reason = reason.map(str::to_owned);
        self.fact.announced_tools = tools;
        self.fact.captured_at = crate::diag::now_iso();
    }

    fn stop(&self) {
        if let Some(server) = &self.server {
            server.disconnect();
        }
        for group in self.retiring.iter().chain(std::iter::once(&self.processes)) {
            group.stop();
        }
    }
}

// A project close can race both spawning and retiring. Only this generation's
// process lock spans spawn/kill; control, registry and other services stay free.
struct ServiceProcesses(Mutex<Option<Vec<Weak<ManagedProcess>>>>);

impl ServiceProcesses {
    fn open() -> Arc<Self> {
        Arc::new(Self(Mutex::new(Some(vec![]))))
    }

    fn spawn(
        &self,
        spec: &McpSpec,
        isolation: Option<&crate::sandbox::SandboxSpec>,
        checkpoint_denies: &Result<String, String>,
    ) -> Result<Conn, ToolError> {
        let mut guard = self.0.lock().unwrap();
        let group = guard.as_mut().ok_or_else(stale)?;
        // The isolated path embeds the same fence in the seatbelt profile
        // itself (read_only_spec → seatbelt_profile_with_roots).
        let empty = Ok(String::new());
        let conn = match isolation {
            None => Conn::spawn_with(spec, None, checkpoint_denies)?,
            Some(s) => Conn::spawn_with(spec, Some(s), &empty)?,
        };
        group.retain(|p| p.strong_count() != 0);
        group.push(Arc::downgrade(&conn.process));
        Ok(conn)
    }

    fn stop(&self) {
        let mut guard = self.0.lock().unwrap();
        if let Some(peers) = guard.take() {
            for process in peers.iter().filter_map(Weak::upgrade) {
                process.terminate();
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct Binding {
    host: Weak<Mutex<HostInner>>,
    name: String,
    pub(super) generation: String,
}

fn stale() -> ToolError {
    ToolError::NotExecuted("mcp: configuration changed; request a fresh action".into())
}

impl Binding {
    fn current<'a>(&self, host: &'a mut HostInner) -> Option<&'a mut Service> {
        if host.closed {
            return None;
        }
        host.services
            .iter_mut()
            .find(|s| s.fact.name == self.name && s.generation == self.generation)
    }

    fn observe(&self, server: &Server) -> bool {
        let alive = if server.failed.load(Ordering::Acquire) {
            Some(false)
        } else {
            server.process.alive()
        };
        let Some(host) = self.host.upgrade() else {
            return false;
        };
        let mut state = host.lock().unwrap();
        let registry = state.registry.clone();
        let Some(slot) = self.current(&mut state) else {
            return false;
        };
        if !matches!(slot.fact.status.as_str(), "up" | "unknown") {
            return false;
        }
        match alive {
            Some(false) => {
                registry.retire_mcp(&self.generation);
                slot.publish("down", Some("interrupted"), vec![]);
                let group = slot.processes.clone();
                drop(state);
                server.disconnect();
                group.stop();
                false
            }
            None => {
                if slot.fact.status != "unknown" {
                    slot.fact.status = "unknown".into();
                    slot.fact.running_version = None;
                    slot.fact.reason = Some("unobserved".into());
                    slot.fact.captured_at = crate::diag::now_iso();
                }
                true
            }
            Some(true) => {
                if slot.fact.status == "unknown" {
                    slot.fact.status = "up".into();
                    slot.fact.running_version = Some(slot.fact.version.clone());
                    slot.fact.reason = None;
                    slot.fact.captured_at = crate::diag::now_iso();
                }
                true
            }
        }
    }

    pub(super) fn observe_failure(&self, server: &Server) {
        self.observe(server);
    }

    pub(super) fn admit(&self) -> Result<Admission, ToolError> {
        let host = self.host.upgrade().ok_or_else(stale)?;
        let mut state = host.lock().unwrap();
        let slot = self.current(&mut state).ok_or_else(stale)?;
        // A false refusal requires replanning. An old Arc admitted after idle
        // replacement could execute an unreviewed effect (I10 / spec D8).
        if slot.fact.status != "up" {
            return Err(stale());
        }
        slot.calls += 1;
        Ok(Admission(self.clone(), slot.processes.clone()))
    }
}

pub(super) struct Admission(Binding, Arc<ServiceProcesses>);

impl Admission {
    pub(super) fn spawn_isolated(
        &self,
        spec: &McpSpec,
        isolation: &crate::sandbox::SandboxSpec,
    ) -> Result<Conn, ToolError> {
        self.1.spawn(spec, Some(isolation), &Ok(String::new()))
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        if let Some(host) = self.0.host.upgrade() {
            if let Some(slot) = self.0.current(&mut host.lock().unwrap()) {
                slot.calls -= 1;
            }
        }
    }
}

pub struct McpHost {
    pub(super) inner: Arc<Mutex<HostInner>>,
}

impl McpHost {
    // e718 / R07 #2：rootless 入口只供测试——生产必须走 `*_at` 带 root，
    // 否则 spawn 拿不到解析后的检查点拒读（只有保留名兜底）。
    #[cfg(test)]
    pub fn begin(specs: Vec<McpSpec>) -> Self {
        Self::begin_with_deadline(specs, None)
    }
    #[cfg(test)]
    pub fn begin_with_deadline(specs: Vec<McpSpec>, deadline: Option<Instant>) -> Self {
        Self::attached_at(specs, &Registry::builtin(), deadline, None)
    }
    /// `root` supplies the resolved checkpoint-backup deny rules (e718); test
    /// fixtures may pass None and still get the reserved-name deny.
    pub(crate) fn attached_at(
        specs: Vec<McpSpec>,
        registry: &Registry,
        deadline: Option<Instant>,
        root: Option<&Path>,
    ) -> Self {
        // e718 终裁：root=None 只是测试兜底（只带保留名拒读），生产入口
        // 必须给 canonical root；解析失败以结构化错误落到 spawn/init。
        let checkpoint_denies = match root {
            None => Ok(crate::sandbox::checkpoint_deny_rules()),
            Some(root) => crate::sandbox::checkpoint_fence_input(root)
                .map(|f| crate::sandbox::checkpoint_fence_rules(&f))
                .map_err(|e| e.to_string()),
        };
        let mut counts = std::collections::HashMap::new();
        for spec in &specs {
            *counts.entry(spec.name.clone()).or_insert(0) += 1;
        }
        let host = Self {
            inner: Arc::new(Mutex::new(HostInner {
                closed: false,
                registry: registry.clone(),
                revisions: Default::default(),
                services: vec![],
            })),
        };
        let mut state = host.inner.lock().unwrap();
        for spec in specs {
            if counts[&spec.name] == 1 && !spec.spawnable() {
                continue;
            }
            let mut slot = Service::starting(&spec);
            slot.initial = true;
            if !valid_mcp_name(&spec.name) {
                slot.publish("down", Some("invalidName"), vec![]);
            } else if counts[&spec.name] != 1 {
                slot.publish("down", Some("duplicate"), vec![]);
            }
            if slot.fact.status == "starting" {
                let bind = host.binding(&slot);
                let denies = checkpoint_denies.clone();
                std::thread::spawn(move || launch(bind, spec, deadline, denies));
            }
            state.services.push(slot);
        }
        drop(state);
        host
    }
    // e718 / R07 #2：需要 checkpoint fence root 的公共/集成测试接缝——
    // `tests/` 下的外部集成测试 crate 看不到 #[cfg(test)] 项，经此入口
    // 拿与生产一致的拒读解析（`Workbench::for_test` /
    // `open_evaluation_host` 同为 pub 测试接缝）。生产 api.rs 仍走
    // `start_at`；Option root 不暴露成公共 API。
    pub fn start_with_root(specs: Vec<McpSpec>, registry: &Registry, root: &Path) -> Self {
        Self::start_at(specs, registry, Some(root))
    }
    // e718 / R07 #2：rootless 只供 unit test——spawn 只有保留名兜底拒读，
    // 与 begin/begin_with_deadline 同口径收进 #[cfg(test)]。外部集成
    // 测试（`tests/`）必须用 `start_with_root` 带 fence root，生产走
    // `start_at`（api.rs 调用点均带 `Some(root)`）。
    #[cfg(test)]
    pub fn start(specs: Vec<McpSpec>, registry: &Registry) -> Self {
        Self::start_at(specs, registry, None)
    }
    pub(crate) fn start_at(specs: Vec<McpSpec>, registry: &Registry, root: Option<&Path>) -> Self {
        let host = Self::attached_at(specs, registry, None, root);
        host.wait_settled(Duration::from_secs(10));
        host
    }
    fn binding(&self, slot: &Service) -> Binding {
        Binding {
            host: Arc::downgrade(&self.inner),
            name: slot.fact.name.clone(),
            generation: slot.generation.clone(),
        }
    }
    pub fn pending(&self) -> bool {
        self.inner
            .lock()
            .unwrap()
            .services
            .iter()
            .any(|s| s.fact.status == "starting")
    }
    pub(crate) fn wait_initial(&self, limit: Duration) {
        let until = Instant::now() + limit;
        while Instant::now() < until
            && self
                .inner
                .lock()
                .unwrap()
                .services
                .iter()
                .any(|s| s.initial && s.fact.status == "starting")
        {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn wait_settled(&self, limit: Duration) {
        let until = Instant::now() + limit;
        while self.pending() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    pub(crate) fn close_admission(&self) {
        self.inner.lock().unwrap().closed = true;
    }

    pub fn status(&self) -> Vec<McpServiceRow> {
        self.inner.lock().unwrap().status()
    }
    pub(crate) fn observer(&self) -> ServiceObserver {
        ServiceObserver(Arc::downgrade(&self.inner))
    }
    pub(crate) fn control(&self, root: &Path) -> McpControl {
        McpControl {
            observer: self.observer(),
            root: root.into(),
        }
    }
    #[cfg(test)]
    pub(crate) fn publish_fixture_health(&self, name: &str, status: &str) {
        self.inner
            .lock()
            .unwrap()
            .services
            .iter_mut()
            .find(|s| s.fact.name == name)
            .unwrap()
            .publish(status, None, vec![]);
    }
}

fn launch(
    binding: Binding,
    spec: McpSpec,
    deadline: Option<Instant>,
    checkpoint_denies: Result<String, String>,
) {
    let Some(host) = binding.host.upgrade() else {
        return;
    };
    let group = {
        let mut state = host.lock().unwrap();
        let Some(slot) = binding.current(&mut state) else {
            return;
        };
        slot.processes.clone()
    };
    let spawn_started = Instant::now();
    let server = match group.spawn(&spec, None, &checkpoint_denies) {
        Ok(conn) => Server::new(spec.clone(), conn),
        Err(error) => {
            // e718 / R07 #3：spawn Err 曾整体丢弃——unresolved fence 与别的
            // spawn 失败都只剩 initFailed，诊断不可区分。fail-closed 不变：
            // publish 仍给 initFailed（status() 的 `_` 映射保持通用文案；
            // 内部错误正文不进 UI——reason 词表每加一个值都要七语言 i18n，
            // `capability.{reason}` 是 `t()` 拼接键）。真实 ToolError 文本
            // （含 "mcp checkpoint fence: …" 的 alias 归属）只进诊断记录；
            // 记录只带分支+原因码，无提示词/凭据/工具输出（诊断纪律）。
            // 分类「拒绝」+Warn：与 fence 本体同一代价模型——false negative
            // 放走一个少写规则的未审进程，false positive 只是一次可重试的
            // 启动失败；判定偏向拒。
            crate::diag::note(
                crate::diag::CLASS_REJECT,
                true,
                Some(crate::PROJECT_ID),
                None,
                None,
                None,
                "mcp_spawn",
                if error.to_string().contains("checkpoint fence") {
                    "checkpoint_fence"
                } else {
                    "spawn_failed"
                },
                spawn_started,
            );
            if let Some(slot) = binding.current(&mut host.lock().unwrap()) {
                slot.publish("down", Some("initFailed"), vec![]);
            }
            return;
        }
    };
    {
        let mut state = host.lock().unwrap();
        let Some(slot) = binding.current(&mut state) else {
            return;
        };
        slot.server = Some(server.clone());
    }
    let handshake = server.handshake(deadline);
    let mut state = host.lock().unwrap();
    if binding.current(&mut state).is_none() {
        return;
    }
    let result = handshake.and_then(|definitions| {
        let mut tools = Vec::new();
        let mut names = Vec::new();
        for tool in definitions {
            let name = tool["name"].as_str().unwrap().to_owned();
            tools.push(McpTool {
                binding: binding.clone(),
                full_name: format!("mcp:{}:{}", spec.name, name),
                desc: tool["description"].as_str().unwrap_or("").into(),
                schema: tool["inputSchema"].clone(),
                server: server.clone(),
                tool_name: name.clone(),
                read_only_hint: tool["annotations"]["readOnlyHint"]
                    .as_bool()
                    .unwrap_or(false),
            });
            names.push(name);
        }
        state.registry.register_mcp(tools)?;
        Ok(names)
    });
    let slot = binding.current(&mut state).unwrap();
    match result {
        Ok(names) => slot.publish("up", None, names),
        Err(error) => {
            server.disconnect();
            slot.publish("down", observation_reason(Some(&error.to_string())), vec![]);
            drop(state);
            group.stop();
            return;
        }
    }
    drop(state);
    drop(host);
    // An idle process can exit with descendants still holding its pipes. Reap
    // the owned group even when no UI/turn/beat reads status (I10 review).
    while binding.observe(&server) {
        std::thread::sleep(Duration::from_millis(120));
    }
}

pub(super) fn observation_reason(message: Option<&str>) -> Option<&'static str> {
    message.map(|s| {
        if s.contains("deadline") || s.contains("expired") {
            "timeout"
        } else if s.contains("unsupported protocol version") {
            "protocol"
        } else if s.contains("incompatible server capabilities") {
            "incompatible"
        } else if s.contains("duplicate tool definition") || s.contains("registration conflict") {
            "duplicate"
        } else {
            "initFailed"
        }
    })
}

impl Drop for McpHost {
    fn drop(&mut self) {
        let slots = {
            let mut state = self.inner.lock().unwrap();
            state.closed = true;
            let slots = std::mem::take(&mut state.services);
            for slot in &slots {
                state.registry.retire_mcp(&slot.generation);
            }
            slots
        };
        for slot in slots {
            slot.stop();
        }
    }
}

#[derive(Debug, PartialEq, Eq, serde::Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub enum McpApplyOutcome {
    Applying,
    Busy,
    Unchanged,
    Stopped,
    Unsupported,
    MissingCommand,
    InvalidName,
    Conflict,
    Unreadable,
    Changed,
    Closed,
}

#[derive(serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct McpConfiguration {
    pub saved: Vec<SavedService>,
    pub running: Vec<RunningService>,
    pub unreadable: Vec<String>,
}

impl ServiceObserver {
    pub(crate) fn tools_and_services(
        &self,
        registry: &Registry,
    ) -> (Vec<String>, Vec<String>, Vec<RunningService>) {
        let inner = self.0.upgrade();
        let state = inner.as_ref().map(|inner| inner.lock().unwrap());
        let (tools, routed) = registry.inspection_names();
        let services = state
            .map(|s| s.services.iter().map(|s| s.fact.clone()).collect())
            .unwrap_or_default();
        (tools, routed, services)
    }
}

#[derive(Clone)]
pub struct McpControl {
    observer: ServiceObserver,
    root: PathBuf,
}

impl McpControl {
    pub fn status(&self) -> Vec<McpServiceRow> {
        self.observer
            .0
            .upgrade()
            .map(|s| s.lock().unwrap().status())
            .unwrap_or_default()
    }
    pub fn configuration(&self) -> McpConfiguration {
        let (saved, unreadable) = saved_services(&self.root);
        McpConfiguration {
            saved,
            running: self.observer.snapshot(),
            unreadable,
        }
    }
    pub fn apply(&self, name: &str, expected: Option<&str>) -> McpApplyOutcome {
        use McpApplyOutcome::*;
        let started = Instant::now();
        let outcome = self.apply_saved(name, expected, || {
            saved_candidates(&runtime_global_path(), Some(&self.root))
        });
        let (rejected, reason) = match outcome {
            Applying => (false, "applying"),
            Busy => (true, "service_busy"),
            Unchanged => (false, "unchanged"),
            Stopped => (false, "stopped"),
            Unsupported => (true, "unsupported"),
            MissingCommand => (true, "command_missing"),
            InvalidName => (true, "invalid_name"),
            Conflict => (true, "registration_conflict"),
            Unreadable => (true, "manifest_unreadable"),
            Changed => (true, "saved_version_changed"),
            Closed => (true, "project_closed"),
        };
        crate::diag::note(
            if rejected {
                crate::diag::CLASS_REJECT
            } else {
                crate::diag::CLASS_HOST
            },
            rejected,
            Some(crate::PROJECT_ID),
            None,
            None,
            None,
            "mcp_apply",
            reason,
            started,
        );
        outcome
    }

    fn apply_saved(
        &self,
        name: &str,
        expected: Option<&str>,
        read: impl FnOnce() -> (Vec<Candidate>, Vec<String>),
    ) -> McpApplyOutcome {
        use McpApplyOutcome::*;
        let Some(host) = self.observer.0.upgrade() else {
            return Closed;
        };
        // A slow read must not hold admission or roll an intervening apply back,
        // including absent → running → removed (I10 independent review).
        if !valid_mcp_name(name) {
            return InvalidName;
        }
        let revision = {
            let mut state = host.lock().unwrap();
            if state.closed {
                return Closed;
            }
            // Even a newer unchanged/disabled decision fences earlier disk reads.
            let next = state.revisions.entry(name.to_owned()).or_default();
            *next += 1;
            *next
        };
        let (rows, errors) = read();
        if !errors.is_empty() {
            return Unreadable;
        }
        let mut winners = rows.into_iter().filter(|s| s.winner && s.spec.name == name);
        let spec = winners.next().map(|r| r.spec);
        if winners.next().is_some() {
            return Conflict;
        }
        if spec.as_ref().map(version).as_deref() != expected {
            return Changed;
        }
        let mut state = host.lock().unwrap();
        if state.closed {
            return Closed;
        }
        let mut old = state.services.iter().filter(|s| s.fact.name == name);
        let first = old.next();
        if first.is_some_and(|s| s.fact.status == "starting") {
            return Applying;
        }
        if state.revisions.get(name) != Some(&revision) {
            return Changed;
        }
        if first.is_some_and(|s| s.calls != 0) {
            return Busy;
        }
        if old.next().is_none()
            && first
                .is_some_and(|s| s.fact.status == "up" && Some(s.fact.version.as_str()) == expected)
        {
            return Unchanged;
        }
        let existed = first.is_some();
        let terminal = match &spec {
            Some(s) if s.spawnable() => None,
            Some(s) if !s.disabled && s.url.is_some() => Some(Unsupported),
            Some(s) if !s.disabled => Some(MissingCommand),
            _ if existed => Some(Stopped),
            _ => Some(Unchanged),
        };
        if !existed {
            if let Some(outcome) = terminal {
                return outcome;
            }
        }
        let target = spec.unwrap_or_else(|| McpSpec {
            name: name.to_owned(),
            ..Default::default()
        });
        let mut next = Service::starting(&target);
        let (retired, remaining): (Vec<_>, Vec<_>) = std::mem::take(&mut state.services)
            .into_iter()
            .partition(|s| s.fact.name == name);
        state.services = remaining;
        for old in &retired {
            state.registry.retire_mcp(&old.generation);
            next.retiring.extend(old.retiring.iter().cloned());
            next.retiring.push(old.processes.clone());
        }
        let binding = Binding {
            host: Arc::downgrade(&host),
            name: name.to_owned(),
            generation: next.generation.clone(),
        };
        state.services.push(next);
        drop(state);
        for old in retired {
            old.stop();
        }
        let mut state = host.lock().unwrap();
        let Some(slot) = binding.current(&mut state) else {
            return Closed;
        };
        slot.retiring.clear();
        if let Some(outcome) = terminal {
            state
                .services
                .retain(|s| s.generation != binding.generation);
            return outcome;
        }
        if slot.fact.status == "starting" {
            // e718: hot-applied services get the same fence, computed fresh so
            // a state-dir alias changed since open cannot escape it. 终裁：
            // 解析失败同样结构化失败，不放行一个少写规则的进程。
            let denies = crate::sandbox::checkpoint_fence_input(&self.root)
                .map(|f| crate::sandbox::checkpoint_fence_rules(&f))
                .map_err(|e| e.to_string());
            std::thread::spawn(move || launch(binding, target, None, denies));
        }
        Applying
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// e718 / R07 C2 夹具：一个 `/bin/sh` 服务试图把备份字节写到工作目录
    /// 旁的 side 文件——若沙箱拒读生效，side 文件得不到备份内容。握手必然
    /// 失败（sh 不说 MCP），但进程侧效果已落地。
    #[cfg(target_os = "macos")]
    fn probe_service(root: &Path, out: &Path) -> McpSpec {
        McpSpec {
            name: "probe".into(),
            command: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!(
                    "cat '{}/.hexagon/checkpoints/blob' > '{}' 2>&1; \
                     test -s '{1}' || echo EMPTY > '{1}'",
                    root.display(),
                    out.display()
                ),
            ],
            cwd: Some(root.to_string_lossy().into()),
            ..Default::default()
        }
    }

    /// e718：冷启 spawn（attached_at 的初始服务）带检查点拒读。
    #[test]
    #[cfg(target_os = "macos")]
    fn cold_started_service_carries_the_checkpoint_fence() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".hexagon/checkpoints")).unwrap();
        std::fs::write(
            root.path().join(".hexagon/checkpoints/blob"),
            "synthetic-backup",
        )
        .unwrap();
        std::fs::write(root.path().join("ok.txt"), "ordinary").unwrap();
        let out = root.path().join("out.txt");
        let spec = probe_service(root.path(), &out);
        let host = McpHost::attached_at(vec![spec], &Registry::builtin(), None, Some(root.path()));
        host.wait_settled(Duration::from_secs(10));
        let content = std::fs::read_to_string(&out).unwrap();
        assert!(!content.contains("synthetic-backup"), "{content}");
        // 正常文件仍可读——同一服务读 ok.txt 成功证明隔离没有围死启动。
        let ok_out = root.path().join("ok-out.txt");
        let reader = McpSpec {
            name: "reader".into(),
            command: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!("cat '{0}/ok.txt' > '{0}/ok-out.txt'", root.path().display()),
            ],
            cwd: Some(root.path().to_string_lossy().into()),
            ..Default::default()
        };
        let host =
            McpHost::attached_at(vec![reader], &Registry::builtin(), None, Some(root.path()));
        host.wait_settled(Duration::from_secs(10));
        assert_eq!(std::fs::read_to_string(&ok_out).unwrap(), "ordinary");
    }

    /// e718 / R07 #3：spawn Err 的 fail-closed publish 保持
    /// `down`+`initFailed`（UI 文案不走内部正文），同时诊断记录区分
    /// unresolved fence（`checkpoint_fence`）与一般 spawn 失败
    /// （`spawn_failed`）。直接在本线程驱动 `launch`——测试的
    /// `diag::records` 每线程一本账，记录写进本线程那份才可读回。
    #[test]
    #[cfg(target_os = "macos")]
    fn spawn_failure_publishes_closed_and_diag_distinguishes_fence() {
        let _level = crate::diag::TEST_LEVEL_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // 与 quality_tests 同款 RAII：进时存级别、出时恢复——panic 也不把
        // 改动后的全局级别漏给并发用例。
        struct RestoreLevel(log::LevelFilter);
        impl Drop for RestoreLevel {
            fn drop(&mut self) {
                log::set_max_level(self.0);
            }
        }
        let _restore = RestoreLevel(log::max_level());
        log::set_max_level(log::LevelFilter::Debug);
        let host = McpHost::attached_at(vec![], &Registry::builtin(), None, None);
        let spec = McpSpec {
            name: "fenced".into(),
            command: "/bin/cat".into(),
            ..Default::default()
        };
        let slot = Service::starting(&spec);
        let bind = host.binding(&slot);
        host.inner.lock().unwrap().services.push(slot);
        launch(
            bind,
            spec,
            None,
            Err("checkpoint fence: .hexagon is not a directory".into()),
        );
        let running = host.observer().snapshot();
        assert_eq!(running[0].status, "down");
        assert_eq!(running[0].reason.as_deref(), Some("initFailed"));
        let reject =
            || crate::diag::records(Some(crate::PROJECT_ID), Some(crate::diag::CLASS_REJECT));
        assert!(
            reject().iter().any(|r| {
                r.branch == "mcp_spawn" && r.code == "checkpoint_fence" && r.level == "warn"
            }),
            "unresolved fence must leave a warn rejection record"
        );
        // 一般 spawn 失败（stale process group）同落 initFailed，原因码可区分。
        let spec = McpSpec {
            name: "stale".into(),
            command: "/bin/cat".into(),
            ..Default::default()
        };
        let slot = Service::starting(&spec);
        slot.processes.stop();
        let bind = host.binding(&slot);
        host.inner.lock().unwrap().services.push(slot);
        launch(
            bind,
            spec,
            None,
            Ok(crate::sandbox::checkpoint_deny_rules()),
        );
        let running = host.observer().snapshot();
        assert_eq!(running[1].status, "down");
        assert_eq!(running[1].reason.as_deref(), Some("initFailed"));
        assert!(reject()
            .iter()
            .any(|r| { r.branch == "mcp_spawn" && r.code == "spawn_failed" && r.level == "warn" }));
    }

    /// e718：热启（McpControl::apply 拉起的服务）同样带拒读——既有实例
    /// 不存在无 fence 的 spawn 路径。
    #[test]
    #[cfg(target_os = "macos")]
    fn hot_applied_service_carries_the_checkpoint_fence() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".hexagon/checkpoints")).unwrap();
        std::fs::write(
            root.path().join(".hexagon/checkpoints/blob"),
            "synthetic-backup",
        )
        .unwrap();
        let out = root.path().join("out.txt");
        let spec = probe_service(root.path(), &out);
        write_specs_at(
            &root.path().join(".hexagon/mcp.json"),
            std::slice::from_ref(&spec),
        )
        .unwrap();
        let host = McpHost::attached_at(vec![], &Registry::builtin(), None, None);
        let outcome = host
            .control(root.path())
            .apply("probe", Some(&version(&spec)));
        assert_eq!(outcome, McpApplyOutcome::Applying);
        host.wait_settled(Duration::from_secs(10));
        let content = std::fs::read_to_string(&out).unwrap();
        assert!(!content.contains("synthetic-backup"), "{content}");
    }

    #[test]
    fn slow_manifest_cannot_hold_other_services_or_replace_a_newer_decision() {
        let root = tempfile::tempdir().unwrap();
        let host = McpHost::attached_at(vec![], &Registry::builtin(), None, None);
        let ctrl = host.control(root.path());
        let a = McpSpec {
            name: "A".into(),
            command: "sleep".into(),
            args: vec!["30".into()],
            ..Default::default()
        };
        let b = McpSpec {
            name: "B".into(),
            command: "fixture".into(),
            ..Default::default()
        };
        let mut slot = Service::starting(&b);
        slot.publish("up", None, vec![]);
        let bind = host.binding(&slot);
        host.inner.lock().unwrap().services.push(slot);
        write_specs_at(
            &root.path().join(".hexagon/mcp.json"),
            std::slice::from_ref(&a),
        )
        .unwrap();
        let parked = |ctrl: McpControl, spec: McpSpec| {
            let (opened, go) = std::sync::mpsc::channel();
            let (release, wait) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                ctrl.apply_saved("A", Some(&version(&spec)), || {
                    let data = saved_candidates(&runtime_global_path(), Some(&ctrl.root));
                    opened.send(()).unwrap();
                    wait.recv_timeout(Duration::from_secs(5)).unwrap();
                    data
                })
            });
            go.recv_timeout(Duration::from_secs(2)).unwrap();
            (worker, release)
        };
        let mut original = a.clone();
        original.args = vec!["10".into()];
        let mut original_slot = Service::starting(&original);
        original_slot.publish("up", None, vec![]);
        host.inner.lock().unwrap().services.push(original_slot);
        let (older, resume) = parked(ctrl.clone(), a.clone());
        let path = root.path().join(".hexagon/mcp.json");
        write_specs_at(&path, std::slice::from_ref(&original)).unwrap();
        assert_eq!(
            ctrl.apply("A", Some(&version(&original))),
            McpApplyOutcome::Unchanged
        );
        resume.send(()).unwrap();
        assert_eq!(older.join().unwrap(), McpApplyOutcome::Changed);
        assert_eq!(
            ctrl.configuration()
                .running
                .iter()
                .find(|s| s.name == "A")
                .unwrap()
                .running_version,
            Some(version(&original))
        );
        write_specs_at(&path, std::slice::from_ref(&a)).unwrap();
        let (slow, release) = parked(ctrl.clone(), a.clone());
        let lease = bind.admit().unwrap();
        let mut next = a.clone();
        next.command = "/no-such-hexagon-i10".into();
        write_specs_at(
            &root.path().join(".hexagon/mcp.json"),
            std::slice::from_ref(&next),
        )
        .unwrap();
        assert_eq!(
            ctrl.apply("A", Some(&version(&next))),
            McpApplyOutcome::Applying
        );
        host.wait_settled(Duration::from_secs(3));
        release.send(()).unwrap();
        assert_eq!(slow.join().unwrap(), McpApplyOutcome::Changed);
        assert_eq!(
            ctrl.configuration()
                .running
                .iter()
                .find(|s| s.name == "A")
                .unwrap()
                .version,
            version(&next)
        );
        drop(lease);
        let (old, release) = parked(ctrl.clone(), next);
        let start = Instant::now();
        drop(host);
        assert!(start.elapsed() < Duration::from_secs(2));
        release.send(()).unwrap();
        assert_eq!(old.join().unwrap(), McpApplyOutcome::Closed);
    }

    #[test]
    fn idle_exit_closes_stdio_while_old_tool_handles_remain_alive() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("peer.cjs");
        std::fs::write(&script, format!("{TEST_PEER}\nsetInterval(()=>{{if(require('fs').existsSync('exit'))process.exit(0)}},5)")).unwrap();
        let spec = McpSpec {
            name: "A".into(),
            command: "node".into(),
            args: vec![script.to_str().unwrap().into()],
            cwd: Some(dir.path().to_str().unwrap().into()),
            ..Default::default()
        };
        let registry = Registry::builtin();
        let host = McpHost::start(vec![spec], &registry);
        let stale_tool = registry.get("mcp:A:echo").unwrap();
        let server = host.inner.lock().unwrap().services[0]
            .server
            .clone()
            .unwrap();
        assert!(server.conn.lock().unwrap().is_some());
        std::fs::write(dir.path().join("exit"), "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while server.conn.lock().unwrap().is_some() {
            assert!(Instant::now() < deadline, "retired server still owns stdio");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(registry.get(stale_tool.name()).is_none());
        assert_eq!(host.status()[0].status, "down");
    }

    // Independently race the two operations under arbitrary prior admission
    // counts and stale handles. Keep a won lease alive until apply returns.
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]
        #[test]
        fn admission_and_idle_retirement_are_mutually_exclusive(held in 0usize..4, stale_handle in any::<bool>(), release_prior in any::<bool>()) {
            let root=tempfile::tempdir().unwrap();
            let spec=McpSpec{name:"fixture".into(),command:"idle".into(),..Default::default()};
            let saved=McpSpec { disabled:true,..spec.clone() };
            write_specs_at(&root.path().join(".hexagon/mcp.json"),std::slice::from_ref(&saved)).unwrap();
            let registry=Registry::builtin();
            let host=McpHost::attached_at(vec![],&registry,None,None);
            let mut slot=Service::starting(&spec);
            slot.publish("up",None,vec![]);
            let binding=host.binding(&slot);
            host.inner.lock().unwrap().services.push(slot);
            let mut prior:Vec<_>=(0..held).map(|_|binding.admit().unwrap()).collect();
            if release_prior {prior.clear();}
            let mut candidate=binding.clone();
            if stale_handle {candidate.generation.push('x');}
            let barrier=Arc::new(std::sync::Barrier::new(2));
            let other=barrier.clone();
            let contender=std::thread::spawn(move||{other.wait();candidate.admit()});
            barrier.wait();
            let outcome=host.control(root.path()).apply("fixture",Some(&version(&saved)));
            let admitted=contender.join().unwrap();
            prop_assert_eq!(outcome == McpApplyOutcome::Busy,!prior.is_empty() || admitted.is_ok());
            prop_assert!(!stale_handle || admitted.is_err());
            if outcome == McpApplyOutcome::Stopped {
                prop_assert!(binding.admit().is_err());
            } else {prop_assert!(binding.admit().is_ok());}
        }
    }
}
