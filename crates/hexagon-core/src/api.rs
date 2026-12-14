//! 核内 API 面：全项目唯一测试主接缝，也是 UI 与核的唯一边界。
//!
//! `Workbench` 把一个项目的 Db + 工具注册表 + 供应商槽 + 包副本捏在一起；
//! UI（Tauri command 层）和场景 DSL 都只过这层，没有旁路通道。

use crate::artifacts::TierMap;
use crate::commands::TextCommand;
use crate::db::Db;
use crate::orchestra::{self, OrchError, PackDef};
use crate::provider::ModelProvider;
use crate::tools::{Registry, ToolContext};
use crate::trace::{EventKind, TraceError};
use crate::turn::{self, TurnOutcome};
use rusqlite::OptionalExtension;
use serde_json::json;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::Mutex;

mod effective_capabilities;
#[cfg(test)]
mod effective_capabilities_tests;
mod kernel_seam;
#[cfg(test)]
mod kernel_seam_tests;
#[cfg(test)]
mod mcp_apply_tests;
mod permission_control;
mod release;
#[cfg(test)]
mod release_chat_tests;
mod release_targets;
#[cfg(test)]
mod release_targets_tests;
#[cfg(test)]
mod release_tests;
mod session_resume;
mod session_schedule;
mod session_worktree;
pub use effective_capabilities::{AgentCapabilities, CapabilityObservation, CapabilityReader};
pub use permission_control::PermissionControl;
pub use session_worktree::{WorktreeError, WorktreeRequest};

/// 一条派活链上最多再派这么多次。
///
/// 代价：再放行 = 模型互相点名可以无人值守烧完额度（false continue）；
/// 停下来 = 这一轮之后要负责人再说一句（false stop）。偏向停。
/// 出处：票 09。被否决：不设上限，只靠「先不派活」——模型不选那一项就停不下来。
const DISPATCH_CHAIN_CAP: u32 = 8;

thread_local! {
    static DISPATCH_CHAIN: Cell<u32> = const { Cell::new(0) };
}

struct ChainGuard(u32);

impl ChainGuard {
    fn enter() -> Option<Self> {
        let cur = DISPATCH_CHAIN.get();
        if cur >= DISPATCH_CHAIN_CAP {
            return None;
        }
        DISPATCH_CHAIN.set(cur + 1);
        Some(Self(cur))
    }
}

impl Drop for ChainGuard {
    fn drop(&mut self) {
        DISPATCH_CHAIN.set(self.0);
    }
}

/// 回合或封闭选择在飞的计数守卫。失速监视的「回合在飞不计时」看它（ADR 0074）。
/// 计数不是布尔：派活链上回合里套着封闭选择、封闭选择里又套着回合。
struct InFlight<'a>(&'a AtomicUsize);

impl<'a> InFlight<'a> {
    fn enter(c: &'a AtomicUsize) -> Self {
        c.fetch_add(1, Ordering::SeqCst);
        Self(c)
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 失速监视一拍（或失速卡上一次按钮）之后发生了什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StallTick {
    /// 没出手。原因码同诊断记录（in_flight / frozen / clock / owner_waits …）。
    Wait(&'static str),
    /// 无回复：对同一个 Agent 重触发了一轮。
    Retriggered { agent_id: String },
    /// 空转：项目经理的封闭选择派给了这个角色。
    Investigated { role: String },
    /// 调查请求了但没开回合（例如项目经理的槽没配上）。等满预算入卡。
    InvestigationPending,
    /// 入了失速卡。
    Carded {
        question_id: String,
        branch: crate::stallwatch::Branch,
        retry: bool,
    },
    /// 失速收场（调查里先不派活，或负责人点了「知道了」）。
    Closed,
}

/// 花名册里的点名，按出现顺序去重。说话人自己不算「下一位」。
fn roster_mentions(body: &str, roster: &[String], speaker: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in crate::commands::parse_tokens(body) {
        let crate::trace::MessageToken::Mention { agent_role } = token else {
            continue;
        };
        if agent_role == speaker || out.iter().any(|r| r == &agent_role) {
            continue;
        }
        if roster.iter().any(|r| r == &agent_role) {
            out.push(agent_role);
        }
    }
    out
}

/// 指令变体名——诊断记录的原因码用（diagnostic-records 票 02）。
/// 只给变体名不带参数：Override/Install 的参数是自由文本，不进记录。
fn command_name(cmd: &TextCommand) -> &'static str {
    match cmd {
        TextCommand::Rewind(_) => "rewind",
        TextCommand::Skip => "skip",
        TextCommand::Stamp => "stamp",
        TextCommand::Pause => "pause",
        TextCommand::Resume => "resume",
        TextCommand::SleepAll => "sleep",
        TextCommand::Install(_) => "install",
        TextCommand::Override(_) => "override",
    }
}

/// 回合 delta 外发钩子类型（票 03）：壳层注入，emit 到 webview。
pub type TurnDeltaHook = Box<dyn FnMut(&turn::TurnDelta) + Send>;

/// 升级卡裁决回执（ADR 0054）：两个子型共享一条命令，serde(untagged)
/// 平铺——wire 形状与旧 json! 一致（{resumed:...} 或 {adjudicated:...}）。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(untagged)]
#[derive(ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub enum AdjudicateOutcome {
    /// context_overflow 子型（US37）：放行=续跑一回合。
    Resumed {
        resumed: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        outcome: Option<String>,
    },
    /// 普通打回卡：agree→退回重跑 / reject→留痕。
    Flag(crate::review::FlagOutcome),
}

/// open_stage 回执（ADR 0054）。
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct OpenStageOutcome {
    pub run_id: String,
    pub skipped: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("data boundary configuration unavailable")]
    DataBoundaryUnavailable,
    #[error(transparent)]
    Db(#[from] crate::db::DbError),
    #[error(transparent)]
    Trace(#[from] TraceError),
    #[error(transparent)]
    Orch(#[from] OrchError),
    #[error(transparent)]
    Turn(#[from] turn::TurnError),
    #[error(transparent)]
    Tool(#[from] crate::tools::ToolError),
    #[error(transparent)]
    Artifact(#[from] crate::artifacts::ArtifactError),
    #[error(transparent)]
    Push(#[from] crate::push::PushError),
    #[error(transparent)]
    Release(#[from] crate::release_targets::ReleaseError),
    #[error(transparent)]
    ReleaseRun(#[from] crate::release::ReleaseRunError),
    #[error(transparent)]
    Autonomy(#[from] crate::autonomy::AutonomyError),
    #[error(transparent)]
    Proposal(#[from] crate::proposals::PropError),
    #[error(transparent)]
    Review(#[from] crate::review::ReviewError),
    #[error(transparent)]
    PolicyDev(#[from] crate::policydev::PolicyDevError),
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Cards(#[from] crate::cards::CardsError),
    #[error(transparent)]
    Worktree(#[from] WorktreeError),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("agent role not found: {0}")]
    NoRole(String),
    #[error("agent role is ambiguous; select an instance: {0}")]
    AmbiguousRole(String),
    #[error("agent instance not found: {0}")]
    NoAgent(String),
    #[error("no provider configured for slot: {0}")]
    NoProvider(String),
    #[error("no active stage")]
    NoStage,
    #[error("stage run interrupted; recover first: {0}")]
    Interrupted(String),
    #[error(transparent)]
    Install(#[from] crate::install::InstallError),
    #[error(transparent)]
    Grant(#[from] crate::grants::GrantError),
    #[error(transparent)]
    Delegation(#[from] crate::delegation::DelegationError),
    #[error(transparent)]
    Session(#[from] crate::session_host::SessionError),
    #[error(transparent)]
    Git(#[from] crate::git::GitError),
    #[error(transparent)]
    Roles(#[from] crate::roles::RoleError),
    #[error(transparent)]
    PackEdit(#[from] crate::packedit::PackEditError),
    #[error(transparent)]
    Judge(#[from] crate::judge::JudgeError),
    #[error("bad input: {0}")]
    BadInput(String),
    /// R2-P5a kernel routing seam 的 typed surfacing（spec §4.2：无
    /// silent fallback——runtime init/configure/admission 失败显式化）。
    /// 串内首段是 typed 词（inflight_turn_exists/runtime_start/configure/
    /// submit/turn_row_missing），冒号后上下文。
    #[error("kernel admission: {0}")]
    KernelAdmission(String),
    /// 封闭选择的模型调用失败（不是聊天回合的 Turn 错）。
    #[error("decision model: {0}")]
    Decision(String),
    /// 开场草案还没产生，或已经写过。点头没有对象。
    #[error("no opening draft to confirm")]
    NoIntakeDraft,
    /// 仓库里已经有项目说明。开场分析只引用，确认也不覆盖。
    #[error("project instructions already exist")]
    IntakeBriefExists,
}

/// 下一手派完之后的结果。
///
/// `Skipped` = 不派：整句是指令、接话人就是刚说完的那位，或链到了上限。
/// `KeptInChat` = 角色点名在 L0/L1，只留在时间线上，不唤醒。
/// `Noted` = 没有接话人，工作台自己写了说明，作者不是角色。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnnamedRoute {
    Skipped,
    Dispatched {
        role: String,
        via: String,
    },
    Held {
        via: String,
    },
    Rejected {
        raw: String,
        via: String,
    },
    /// 点名直接派了，没有做「先不派活」的封闭选择。
    Mentioned {
        roles: Vec<String>,
    },
    KeptInChat {
        roles: Vec<String>,
    },
    Noted,
}

/// 开场分析跑完（或决定不跑）之后，门面外能看见的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntakeRun {
    /// 空目录、已经分析过、或另一次调用正在跑。没叫模型。
    Skipped,
    /// 没有接话人。时间线上是工作台的说明，作者不是角色。
    Noted,
    /// 接话人把分析写进了时间线。`draft` = 磁盘上还没有项目说明。
    Posted { role: String, draft: bool },
}

/// `prepare` 的结果。`Call` 的模型调用必须在工作台锁外面做，
/// 否则负责人打字要等模型返回。
pub enum IntakePrepared {
    Finished(IntakeRun),
    Call {
        request: crate::provider::ChatRequest,
        provider: Arc<dyn ModelProvider>,
        context: Box<crate::tools::ToolContext>,
    },
}

/// 工作台实例：一个打开的项目。
/// What the runtime beat saw on its previous run in this process.
#[derive(Debug)]
struct RuntimeObserved {
    seen: HashMap<String, crate::session_host::CapabilityHealth>,
    /// While reconnecting, at most one budget slot per window. Golden path
    /// 2026-10-13: spending one per 2-second beat exhausted the budget in six
    /// seconds, before the owner could reopen the project (the only way a
    /// lost MCP worker comes back; the host does not restart workers).
    reconnect_window: std::time::Duration,
    last_spent: Option<std::time::Instant>,
    /// capability key -> safe reason, for capabilities seen healthy and then
    /// unavailable and not yet healthy again.
    lost: std::collections::BTreeMap<String, &'static str>,
}

#[derive(Debug, Clone, Copy)]
struct RuntimeObservation {
    newly_lost: bool,
    lost_code: Option<&'static str>,
}

impl Default for RuntimeObserved {
    fn default() -> Self {
        Self {
            seen: HashMap::new(),
            reconnect_window: std::time::Duration::from_secs(30),
            last_spent: None,
            lost: Default::default(),
        }
    }
}

impl RuntimeObserved {
    /// Whether a still-lost capability may spend another budget slot now.
    fn may_spend(&mut self) -> bool {
        let now = std::time::Instant::now();
        if self
            .last_spent
            .is_some_and(|at| now.duration_since(at) < self.reconnect_window)
        {
            return false;
        }
        self.last_spent = Some(now);
        true
    }

    fn observe(
        &mut self,
        capabilities: &[crate::capabilities::CapabilityStatus],
    ) -> RuntimeObservation {
        use crate::session_host::CapabilityHealth as H;
        let mut newly_lost = false;
        let mut seen = HashMap::new();
        for cap in capabilities {
            let key = format!("{:?}:{}", cap.kind, cap.id);
            match cap.health {
                H::Healthy => {
                    self.lost.remove(&key);
                }
                H::Unavailable if self.seen.get(&key) == Some(&H::Healthy) => {
                    let code = match cap.kind {
                        crate::capabilities::CapabilityKind::Browser => "browser_worker_exited",
                        _ => "mcp_worker_exited",
                    };
                    newly_lost |= self.lost.insert(key.clone(), code).is_none();
                }
                _ => {}
            }
            seen.insert(key, cap.health);
        }
        // A lost capability that is no longer reported at all cannot prove
        // recovery; it stays lost until it is observed healthy.
        self.seen = seen;
        if self.lost.is_empty() {
            self.last_spent = None;
        }
        RuntimeObservation {
            newly_lost,
            lost_code: self.lost.values().next().copied(),
        }
    }
}

pub struct Workbench {
    pub db: Db,
    pub registry: Arc<Registry>,
    /// 票 05：槽位表不外泄——壳层热刷新走 reload_providers()，
    /// 测试注入走 register_provider()，直改本字段的路已断（ADR 0053）。
    pub(crate) providers: HashMap<String, Arc<dyn ModelProvider>>,
    inspection_models: effective_capabilities::PublishedModels,
    permission_slots: Arc<std::sync::RwLock<HashMap<String, ()>>>,
    /// 配置文档拥有的运行槽；register_provider 的显式注入不属于文档。
    managed_provider_slots: HashSet<String>,
    pub creds: Arc<dyn crate::credentials::CredentialStore>,
    pub project_id: String,
    pub repo_root: PathBuf,
    pub pack: Option<PackDef>,
    /// 回合 delta hook（turn-streaming 票 03）：壳层挂 Tauri emit；
    /// None=静默（测试/CLI 路径不变）。Mutex 包住——turn 入口全是 &self；
    /// Send 约束在这里（hook 要跨线程 emit），turn 层的 DeltaSink 本身无此要求。
    /// 注意：锁跨越整个回合，hook 内回调 Workbench 会死锁。
    delta_hook: Mutex<Option<TurnDeltaHook>>,
    skill_hooks: crate::hooks::SkillHooks,
    /// MCP 宿主（ui-audit-2 票 06）：持全部服务子进程，Drop 时全停。
    /// `.hexagon/mcp.json` 缺席/为空 → None（MCP 是可选项）。
    mcp_host: Option<crate::mcp::McpHost>,
    /// 终端会话表（agent-senses 票 05）：ctx_for 注入共享表；
    /// Drop 时 kill_all——项目关闭/切换不留 sh 孤儿。
    sessions: crate::sessions::SessionTable,
    /// 开场分析已经领走、还没落时间线的接话人。模型调用在壳层的锁外面，
    /// 所以接话人不能只放在栈上。
    intake_speaker: Mutex<Option<(String, String)>>,
    /// R2-P5a kernel runtime per-project 懒起（spec §4.1）：首个
    /// kernel-routed admission 启动；None=未启动/项目非 internal_kernel。
    kernel_runtime: Mutex<Option<Arc<crate::kernel::runtime::KernelRuntime>>>,
    /// Per-process runtime observation for the SessionHost beat: what each
    /// capability looked like on the previous beat and which ones were seen
    /// healthy and then lost. Deliberately not persisted (a new process has
    /// new workers).
    runtime_observed: Mutex<RuntimeObserved>,
    /// 激活任务清单（code-search 票 07）：Workbench 级共享——同一激活的
    /// 各回合 ctx 看到同一块板；激活边界在回合起跑线清场。
    pub tasks: crate::subagent::TaskBoard,
    /// 断网等待策略（network-resilience 票 01）：生产默认常量；
    /// 测试直接改写本字段注入毫秒级预算。
    pub wait_policy: crate::turn::WaitPolicy,
    pub call_deadline: Option<std::time::Instant>,
    pub mcp_timeout: std::time::Duration,
    /// web 搜索摘要槽（票 03）：attach/reload 时按 providers 文档重建；
    /// 测试注入替身直接写本字段。
    pub websearch: Option<Arc<dyn crate::websearch::SearchBackend>>,
    /// 最近一次 `reload_providers` 托管构造的本地搜索后端，用于 `Arc::ptr_eq`
    /// 区分托管配置与测试显式覆盖的 `wb.websearch`。
    managed_websearch: Option<Arc<dyn crate::websearch::SearchBackend>>,
    /// 语义索引嵌入器（票 02）：None = 默认本地哈希嵌入器；测试注替身。
    pub embedder: Option<Arc<dyn crate::semsearch::Embedder>>,
    /// 失速监视预算（stall-watch 票 01）：生产 60 秒；测试直接改写。
    pub stall_policy: crate::stallwatch::StallPolicy,
    /// 失速监视时钟：生产单调时钟；测试注入可拨的假钟。
    pub stall_clock: Arc<dyn crate::stallwatch::StallClock>,
    /// 监视状态只在进程内：重开项目从零计时。被否决：落库——
    /// 重开时上一次的回合早已结束，拿旧锚点一开就判失速是误报。
    stall: Mutex<crate::stallwatch::Watch>,
    turn_depth: AtomicUsize,
    /// MR-04: the owner message being routed right now, so a dispatch that
    /// meets an open failed role request can ask the owner instead of running.
    owner_message: Mutex<Option<i64>>,
    /// Test3/18: who is deciding through the owner facades right now. None =
    /// the owner. The managed processor sets its grant actor for one commit so
    /// recovery paths record `managed:<id>:<generation>`, never a fake owner.
    decider: Arc<Mutex<Option<String>>>,
}

/// Restores the owner as decider when a managed commit ends (also on error).
pub(crate) struct ActingAs(Arc<Mutex<Option<String>>>);

impl Drop for ActingAs {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

impl Drop for Workbench {
    fn drop(&mut self) {
        self.stop_owned_work();
    }
}

impl Workbench {
    /// Benchmark I1: project replacement must halt children and owned processes
    /// while both old handles remain valid. Reuse Drop's cleanup through the
    /// facade; the shell must not reach into private session ownership.
    pub fn stop_owned_work(&self) {
        self.tasks.halt_all();
        self.sessions.kill_all();
    }

    /// Open the durable host identity once per project task chain. The host
    /// records context; turn admission still owns provider and grant checks.
    pub fn ensure_session(&self) -> Result<crate::session_host::SessionRecord, ApiError> {
        let baseline =
            crate::git::baseline_branch(&self.repo_root).unwrap_or_else(|_| "main".to_string());
        Ok(crate::session_host::ensure_current(
            &self.db,
            &self.project_id,
            &self.repo_root.to_string_lossy(),
            &baseline,
            3,
        )?)
    }

    /// Recheck the same owner decision surface before a recovery side effect.
    /// A queued permission or capability grant is still awaiting the owner, so
    /// the shell must not manufacture a resume proof from an IPC boolean.
    pub fn recheck_session_permissions(
        &self,
    ) -> Result<crate::session_host::PermissionRecheck, ApiError> {
        self.recheck_session_permissions_for("generic")
    }

    /// Bind the proof to the concrete side effect before a physical or
    /// recovery mutation. A later caller cannot reuse it for another action.
    pub fn recheck_session_permissions_for(
        &self,
        operation: &'static str,
    ) -> Result<crate::session_host::PermissionRecheck, ApiError> {
        let pending = crate::cards::queued(&self.db, &self.project_id)?;
        if pending
            .iter()
            .any(|card| matches!(card.kind.as_str(), "permission" | "grant"))
        {
            return Err(crate::session_host::SessionError::DecisionPending.into());
        }
        Ok(crate::session_host::PermissionRecheck::confirmed_for(
            operation,
        ))
    }

    /// Verify the persisted worktree against current git state before a
    /// recovery or trigger can re-enter the original turn.
    pub fn validate_session_worktree(&self) -> Result<(), ApiError> {
        let Some(session) = crate::session_host::current(&self.db, &self.project_id)? else {
            return Ok(());
        };
        crate::session_host::validate_worktree(
            &self.db,
            &session.session_id,
            &self.repo_root.to_string_lossy(),
            &session.baseline,
        )?;
        // An executing intent seen outside its own confirmation means the
        // process stopped between git and metadata: settle it first.
        if session.worktree_intent.as_ref().is_some_and(|intent| {
            intent.state == crate::session_host::WorktreeIntentState::Executing
        }) {
            return Err(WorktreeError::WorktreeOutcomeUnknown.into());
        }
        let Some(attachment) = session.worktree else {
            return Ok(());
        };
        let root = crate::git::canonical_root(&self.repo_root)?;
        let path = crate::git::canonical_worktree_path(std::path::Path::new(&attachment.path))?;
        let entry = crate::git::worktree_registered(&root, &path)?;
        let baseline_commit = crate::git::baseline_commit(&root, &session.baseline)?;
        let drifted = match entry {
            None => Some("worktree is no longer registered"),
            Some(entry) if entry.head != baseline_commit => Some("worktree HEAD moved"),
            Some(_) if attachment.baseline_commit.as_deref() != Some(baseline_commit.as_str()) => {
                Some("baseline moved")
            }
            Some(_) => None,
        };
        if let Some(detail) = drifted {
            self.db.append_event(
                &self.project_id,
                crate::trace::EventKind::System,
                serde_json::json!({
                    "kind": "worktree_binding_drift",
                    "session_id": session.session_id,
                    "path": attachment.path,
                    "baseline_commit": attachment.baseline_commit,
                    "branch": "worktree_validate",
                    "reason_code": "worktree_binding_drift",
                }),
                None,
                None,
            )?;
            crate::diag::note(
                crate::diag::CLASS_REJECT,
                true,
                Some(&self.project_id),
                None,
                None,
                Some(&session.session_id),
                "worktree_validate",
                "worktree_binding_drift",
                std::time::Instant::now(),
            );
            return Err(WorktreeError::WorktreeBindingDrift(detail.into()).into());
        }
        Ok(())
    }

    /// Observe owned adapters from the existing managed/stall beat. A session
    /// status alone is not runtime evidence: no active probe stays unknown,
    /// while an observed worker exit consumes the normal reconnect budget.
    pub fn session_runtime_beat(&self) -> Result<(), ApiError> {
        let Some(session) = crate::session_host::current(&self.db, &self.project_id)? else {
            return Ok(());
        };
        let binding = format!("project:{}", self.repo_root.display());
        let mut capabilities = Vec::new();
        match crate::api::browser_status(&self.repo_root) {
            Ok(Some(browser)) => capabilities.push(crate::capabilities::browser(
                "browser",
                Some(browser.connected),
                None,
                &binding,
            )),
            Ok(None) => {}
            // A probe error is evidence of uncertainty, never a healthy
            // adapter. Keep the error code safe; details stay in logs.
            Err(_) => capabilities.push(crate::capabilities::browser(
                "browser", None, None, &binding,
            )),
        }
        if let Some(host) = self.mcp_host.as_ref() {
            for row in host.status() {
                let (live, health, error) = match row.status.as_str() {
                    "up" => (true, crate::session_host::CapabilityHealth::Healthy, None),
                    "down" => (
                        false,
                        crate::session_host::CapabilityHealth::Unavailable,
                        Some("mcp_worker_exited"),
                    ),
                    _ => (
                        false,
                        crate::session_host::CapabilityHealth::Unknown,
                        Some("mcp_starting"),
                    ),
                };
                capabilities.push(crate::capabilities::mcp_observed(
                    &row.name, live, health, error, &binding,
                ));
            }
        }
        // Re-audit 2026-10-13 (golden path): every "down" row used to count
        // as a worker exit, so a global MCP server that never started failed
        // any running session within three 2-second beats. Only a capability
        // this process saw healthy and then unavailable is a runtime loss;
        // one that never came up is shown as unavailable and leaves the
        // session alone. Cost model: a missed loss leaves the turn to fail on
        // its own tool call; a false loss fails unrelated work.
        let mut memory = self
            .runtime_observed
            .lock()
            .map_err(|_| ApiError::BadInput("runtime observation lock poisoned".into()))?;
        let observation = memory.observe(&capabilities);
        let observed = !capabilities.is_empty();
        let probe_unknown = capabilities
            .iter()
            .any(|cap| cap.health == crate::session_host::CapabilityHealth::Unknown);
        let all_healthy = capabilities
            .iter()
            .all(|cap| cap.health == crate::session_host::CapabilityHealth::Healthy);
        let failure_code = observation.lost_code;

        let mut durable = session;
        let first_loss = durable.status == crate::session_host::SessionStatus::Running
            && durable.current_turn_id.is_some()
            && observation.newly_lost;
        let still_lost = durable.status == crate::session_host::SessionStatus::Reconnecting
            && failure_code.is_some();
        if first_loss || (still_lost && memory.may_spend()) {
            if first_loss {
                memory.last_spent = Some(std::time::Instant::now());
            }
            self.session_runtime_failed()?;
            durable =
                crate::session_host::current(&self.db, &self.project_id)?.ok_or_else(|| {
                    crate::session_host::SessionError::NotFound(self.project_id.clone())
                })?;
        } else if durable.status == crate::session_host::SessionStatus::Reconnecting
            && observed
            && failure_code.is_none()
            && !probe_unknown
        {
            durable = crate::session_host::transition(
                &self.db,
                &durable.session_id,
                crate::session_host::Transition::Reconnected,
                0,
            )?;
        }
        let (health, reason) = match durable.status {
            crate::session_host::SessionStatus::Reconnecting => (
                crate::session_host::CapabilityHealth::Reconnecting,
                Some(failure_code.unwrap_or("runtime_reconnecting")),
            ),
            crate::session_host::SessionStatus::Failed => (
                crate::session_host::CapabilityHealth::Unavailable,
                Some(failure_code.unwrap_or("runtime_failed")),
            ),
            crate::session_host::SessionStatus::Running if observed && all_healthy => {
                (crate::session_host::CapabilityHealth::Healthy, None)
            }
            crate::session_host::SessionStatus::Running if observed && !probe_unknown => (
                crate::session_host::CapabilityHealth::Degraded,
                Some("capability_unavailable"),
            ),
            crate::session_host::SessionStatus::Running => (
                crate::session_host::CapabilityHealth::Unknown,
                Some("runtime_probe_unknown"),
            ),
            _ => (
                crate::session_host::CapabilityHealth::Unknown,
                Some("runtime_idle"),
            ),
        };
        crate::session_host::runtime_beat_with_capabilities(
            &self.db,
            &durable.session_id,
            "session_host",
            health,
            reason,
            durable.reconnect_attempts,
            capabilities,
        )?;
        Ok(())
    }

    /// The first admitted turn moves a newly-created host into `running`;
    /// approval and grant decisions remain owned by their existing seams.
    ///
    /// `continuation` is a re-entry of the current chain (recovery item,
    /// permission continuation, trigger); otherwise this is a new owner
    /// instruction. Re-audit 2026-10-13: the earlier version refused every
    /// turn on a paused or failed host, which blocked ADR 0083 model-request
    /// recovery, managed retries and the owner's next instruction. SessionHost
    /// records and coordinates; it does not take over those paths.
    fn ensure_session_running(
        &self,
        continuation: bool,
    ) -> Result<crate::session_host::SessionRecord, ApiError> {
        use crate::session_host::{SessionStatus, Transition};
        let session = if continuation {
            self.ensure_session()?
        } else {
            let baseline =
                crate::git::baseline_branch(&self.repo_root).unwrap_or_else(|_| "main".to_string());
            crate::session_host::start_task_chain(
                &self.db,
                &self.project_id,
                &self.repo_root.to_string_lossy(),
                &baseline,
                3,
            )?
        };
        let step = |action| -> Result<crate::session_host::SessionRecord, ApiError> {
            Ok(crate::session_host::transition(
                &self.db,
                &session.session_id,
                action,
                0,
            )?)
        };
        match session.status {
            SessionStatus::Created => step(Transition::Start),
            SessionStatus::Running | SessionStatus::Reconnecting => Ok(session),
            SessionStatus::WaitingUser if !continuation => Ok(session),
            SessionStatus::WaitingUser => {
                // Saved permission/grant controls answer the card first and
                // then re-enter this same activation. While such a decision
                // card is still queued, the continuation must wait for it.
                let pending = crate::cards::queued(&self.db, &self.project_id)?
                    .into_iter()
                    .any(|card| matches!(card.kind.as_str(), "permission" | "grant"));
                if pending {
                    Err(crate::session_host::SessionError::InvalidTransition {
                        from: session.status,
                        action: "start_turn",
                        code: "transition_not_allowed",
                    }
                    .into())
                } else {
                    step(Transition::Resume)
                }
            }
            // Any admitted turn on a paused host is an explicit owner act
            // (instruction, recovery click, or the owner's own trigger);
            // automatic flows are already stopped by the orchestra pause.
            // A new instruction also lifts the pause the host set (window
            // close / session pause): otherwise the turn stops at its first
            // pause check and the instruction is lost (golden path
            // 2026-10-13). Continuations keep the existing gate: recovery and
            // triggers lift it through `resume_session` and the trigger path.
            SessionStatus::Paused => {
                let resumed = step(Transition::Resume)?;
                if !continuation && orchestra::is_paused(&self.db, &self.project_id)? {
                    orchestra::resume(&self.db, &self.project_id)?;
                }
                Ok(resumed)
            }
            // A continuation of a failed chain is the explicit reconnect of
            // the state table; an exhausted budget stays terminal and the
            // owner starts a new task instead.
            SessionStatus::Failed => {
                self.validate_session_worktree()?;
                Ok(crate::session_host::reconnect(
                    &self.db,
                    &session.session_id,
                    &session.project_root,
                    &session.baseline,
                    0,
                )?)
            }
            SessionStatus::Completed => Err(crate::session_host::SessionError::InvalidTransition {
                from: session.status,
                action: "start_turn",
                code: "terminal_session",
            }
            .into()),
        }
    }

    /// Host bookkeeping must not rewrite a turn's real result: a failure to
    /// record is logged and kept in diag, and the caller's outcome stands.
    fn session_note(&self, branch: &'static str, result: Result<(), ApiError>) {
        if let Err(error) = result {
            log::warn!("session host {branch}: {error}");
            crate::diag::note(
                crate::diag::CLASS_REJECT,
                true,
                Some(&self.project_id),
                None,
                None,
                None,
                branch,
                "session_record_failed",
                std::time::Instant::now(),
            );
        }
    }

    fn session_chain_complete(&self) -> Result<bool, ApiError> {
        Ok(self.active_run()?.is_none()
            && crate::cards::queued(&self.db, &self.project_id)?.is_empty()
            && !self.tasks.project_unfinished(&self.db, &self.project_id)?)
    }

    fn session_runtime_failed(&self) -> Result<(), ApiError> {
        let Some(session) = crate::session_host::current(&self.db, &self.project_id)? else {
            return Ok(());
        };
        match session.status {
            crate::session_host::SessionStatus::Running => {
                crate::session_host::transition(
                    &self.db,
                    &session.session_id,
                    crate::session_host::Transition::RuntimeFailed,
                    0,
                )?;
            }
            crate::session_host::SessionStatus::Reconnecting => {
                // The last retry is a distinct state-machine action so the
                // reconnect budget is visible in trace/diag, rather than a
                // generic turn failure (P0-1, 2026-10-12).
                let action =
                    if session.reconnect_attempts.saturating_add(1) >= session.reconnect_budget {
                        crate::session_host::Transition::ReconnectExhausted
                    } else {
                        crate::session_host::Transition::RuntimeFailed
                    };
                crate::session_host::transition(&self.db, &session.session_id, action, 0)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn session_turn_error(&self, error: &turn::TurnError) -> Result<(), ApiError> {
        let Some(session) = crate::session_host::current(&self.db, &self.project_id)? else {
            return Ok(());
        };
        use crate::session_host::{SessionStatus, Transition};
        match error {
            // ADR 0083: the failed request is a queued owner decision, not a
            // runtime outage; waiting keeps the reconnect budget for workers.
            turn::TurnError::Provider(_) => {
                if matches!(
                    session.status,
                    SessionStatus::Running | SessionStatus::Reconnecting
                ) {
                    crate::session_host::transition(
                        &self.db,
                        &session.session_id,
                        Transition::WaitUser,
                        0,
                    )?;
                }
                Ok(())
            }
            // Network suspension already has its own wait-and-resume; the
            // host shows reconnecting once and does not escalate from here.
            turn::TurnError::Suspended => {
                if session.status == SessionStatus::Running {
                    crate::session_host::transition(
                        &self.db,
                        &session.session_id,
                        Transition::RuntimeFailed,
                        0,
                    )?;
                }
                Ok(())
            }
            _ => self.session_turn_failed(&session),
        }
    }

    /// A turn error is a task failure unless an owner card is waiting: then
    /// the error is the existing gate asking the owner first (e.g. test3/04
    /// "authorized action must be resumed before new work"), and failing the
    /// chain would discard a task that only needs a decision (golden path
    /// 2026-10-13).
    fn session_turn_failed(
        &self,
        session: &crate::session_host::SessionRecord,
    ) -> Result<(), ApiError> {
        if session.status == crate::session_host::SessionStatus::Running {
            let owner_waits = !owner_pending(&self.db, &self.project_id)?.is_empty();
            let action = if owner_waits {
                crate::session_host::Transition::WaitUser
            } else {
                crate::session_host::Transition::Fail
            };
            crate::session_host::transition(&self.db, &session.session_id, action, 0)?;
        }
        Ok(())
    }

    fn session_turn_outcome(&self, outcome: &TurnOutcome) -> Result<(), ApiError> {
        let Some(mut session) = crate::session_host::current(&self.db, &self.project_id)? else {
            return Ok(());
        };
        // A successful provider response proves the reconnect, but the task
        // outcome still decides whether the chain waits, fails, or completes.
        if session.status == crate::session_host::SessionStatus::Reconnecting
            && !matches!(outcome, TurnOutcome::Interrupted | TurnOutcome::Suspended)
        {
            session = crate::session_host::transition(
                &self.db,
                &session.session_id,
                crate::session_host::Transition::Reconnected,
                0,
            )?;
        }
        match outcome {
            TurnOutcome::AwaitingPermission(_) | TurnOutcome::HeldForChoice(_) => {
                if session.status == crate::session_host::SessionStatus::Running {
                    crate::session_host::transition(
                        &self.db,
                        &session.session_id,
                        crate::session_host::Transition::WaitUser,
                        0,
                    )?;
                }
            }
            TurnOutcome::Finished => {
                if session.status == crate::session_host::SessionStatus::Running
                    && self.session_chain_complete()?
                {
                    crate::session_host::transition(
                        &self.db,
                        &session.session_id,
                        crate::session_host::Transition::Complete,
                        0,
                    )?;
                }
            }
            TurnOutcome::Failed(_) | TurnOutcome::Truncated => {
                if session.status == crate::session_host::SessionStatus::Running {
                    crate::session_host::transition(
                        &self.db,
                        &session.session_id,
                        crate::session_host::Transition::Fail,
                        0,
                    )?;
                }
            }
            // The owner stopped or paused the turn: that is a pause, not a
            // runtime outage, and it must not spend the reconnect budget.
            TurnOutcome::Interrupted => {
                if session.status == crate::session_host::SessionStatus::Running {
                    crate::session_host::transition(
                        &self.db,
                        &session.session_id,
                        crate::session_host::Transition::Pause,
                        0,
                    )?;
                }
            }
            // Network suspension: show reconnecting once; the existing net
            // wait resumes it and a later success records Reconnected.
            TurnOutcome::Suspended => {
                if session.status == crate::session_host::SessionStatus::Running {
                    crate::session_host::transition(
                        &self.db,
                        &session.session_id,
                        crate::session_host::Transition::RuntimeFailed,
                        0,
                    )?;
                }
            }
            TurnOutcome::SkippedSleeping | TurnOutcome::SkippedCap => {}
        }
        Ok(())
    }

    /// 打开/初始化项目：db 落 `<dir>/.hexagon/state.db`，钉住包副本。
    pub fn open(
        dir: impl AsRef<Path>,
        name: &str,
        roles: &[(String, String)], // (agent_id, role)
        pack: Option<PackDef>,
    ) -> Result<Self, ApiError> {
        Self::open_scoped(dir.as_ref(), name, roles, pack, true)
    }

    // Evaluation 01: an offline run must not start globally configured MCP
    // services or select the user's credential store as a side effect of open.
    fn open_scoped(
        dir: &Path,
        name: &str,
        roles: &[(String, String)],
        pack: Option<PackDef>,
        external_services: bool,
    ) -> Result<Self, ApiError> {
        std::fs::create_dir_all(dir.join(".hexagon"))?;
        let dir = dir.canonicalize()?;
        let db = Db::open(dir.join(".hexagon/state.db"))?;
        let project_id = crate::PROJECT_ID.to_string();
        // 票 01 / ADR 0064：省略 autonomy → 列默认 L4。再次打开走 OR IGNORE，不改已选档。
        db.conn().execute(
            "INSERT OR IGNORE INTO projects (id, dir, name, mode)
             VALUES (?1, ?2, ?3, 'pack')",
            rusqlite::params![crate::PROJECT_ID, dir.to_string_lossy(), name],
        )?;
        for (aid, role) in roles {
            db.conn().execute(
                "INSERT OR IGNORE INTO agents (id, project_id, role) VALUES (?1,?2,?3)",
                rusqlite::params![aid, crate::PROJECT_ID, role],
            )?;
        }
        // A reopened project only marks due one-time requests expired; it never
        // starts a continuation or bypasses the existing approval/grant path.
        crate::session_host::expire_due_now(&db, &project_id)?;
        // Reliability 21: reopening must not rewrite the evidence of an
        // interrupted policy replacement before recovery inspects it.
        let recovering_policy: bool = db.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM policy_changes WHERE project_id=?1 AND state IN ('pending','conflict'))",
            [&project_id], |r| r.get(0))?;
        if !recovering_policy && !dir.join(".hexagon/pack.active.json").exists() {
            if let Some(p) = &pack {
                p.pin(&dir)?;
            }
        }
        crate::proposals::recover_policy(&db, &dir, &project_id)?;
        let mut recovery_ctx = crate::tools::ToolContext::owner(&db, &dir);
        recovery_ctx.project_id = project_id.clone();
        crate::experience::recover(&db, &recovery_ctx)?;
        let pack = if dir.join(".hexagon/pack.active.json").exists() {
            Some(PackDef::pinned(&dir)?)
        } else if recovering_policy {
            None
        } else {
            pack
        };
        crate::actions::recover(&db, &project_id)?;
        crate::usage::recover_requests(&db, &dir, &project_id)?;
        crate::artifacts::recover(&db, &dir, &project_id)?;
        // 票 37：检出上次被杀留下的中断回合（无收束的 turn_started）。
        let interrupted = orchestra::detect_interrupted(&db, &project_id)?;
        if interrupted > 0 {
            log::warn!("recovered {interrupted} interrupted run(s)");
        }
        // ui-audit-2 票 06：MCP 端到端——`.hexagon/mcp.json` 配置的服务
        // 在 open 时 spawn+握手，工具注册进统一管线（权限照常求值，
        // grants 表 mcp 授权闸门在 evaluate L0）。
        let registry = Arc::new(Registry::builtin());
        let specs = if external_services {
            crate::mcp::configured_specs(&dir)
        } else {
            Vec::new()
        };
        // 2026-09-22：握手不挡进入工作台。工具在后台就绪后由 poll / 回合入口装上。
        let mcp_host = external_services
            .then(|| crate::mcp::McpHost::attached_at(specs, &registry, None, Some(&dir)));
        let wb = Self {
            db,
            registry,
            providers: HashMap::new(),
            inspection_models: Default::default(),
            permission_slots: Default::default(),
            managed_provider_slots: HashSet::new(),
            creds: if external_services {
                crate::credentials::active()
            } else {
                Arc::new(crate::credentials::MemoryStore::default())
            },
            project_id,
            repo_root: dir,
            pack,
            delta_hook: Mutex::new(None),
            skill_hooks: Default::default(),
            mcp_host,
            sessions: Default::default(),
            intake_speaker: Mutex::new(None),
            kernel_runtime: Mutex::new(None),
            runtime_observed: Mutex::new(RuntimeObserved::default()),
            tasks: Default::default(),
            wait_policy: Default::default(),
            call_deadline: None,
            mcp_timeout: std::time::Duration::from_secs(120),
            websearch: None,
            managed_websearch: None,
            embedder: None,
            stall_policy: Default::default(),
            stall_clock: Arc::new(crate::stallwatch::SystemClock),
            stall: Default::default(),
            turn_depth: AtomicUsize::new(0),
            owner_message: Mutex::new(None),
            decider: Arc::new(Mutex::new(None)),
        };
        // MR-04: reopening restores entries but never sends; an attempt that
        // was in flight at exit becomes `unknown`, never `retrying` or failed.
        wb.reconcile_model_requests_after_reopen()?;
        Ok(wb)
    }

    /// 打开 + 接线（壳层 open_project/open_recent 共用序列，票 05）：
    /// open → 凭据库 → 按 providers 文档注册运行槽位。
    pub fn open_with(
        dir: impl AsRef<Path>,
        name: &str,
        roles: &[(String, String)],
        pack: Option<PackDef>,
        store: Arc<dyn crate::credentials::CredentialStore>,
    ) -> Result<Self, ApiError> {
        let mut wb = Self::open(dir, name, roles, pack)?;
        wb.attach_providers(store);
        Ok(wb)
    }

    /// 接线尾步（create_project 等自建 Workbench 的路径共用）：
    /// 设凭据库 + 按当前 providers 文档挂槽位。
    pub fn attach_providers(&mut self, store: Arc<dyn crate::credentials::CredentialStore>) {
        self.creds = store;
        self.reload_providers();
    }

    /// 热刷新运行中的供应商注册（保存/删除/绑定变更后调）：
    /// 撤掉上次文档拥有的槽再按单次快照重挂；显式注入原样保留。
    pub fn reload_providers(&mut self) {
        let started = std::time::Instant::now();
        let doc = crate::provider_config::load().unwrap_or_default();
        // test3/04: hold only the runtime-registration update, never a model
        // call; the short owner control must not see a withdrawn slot.
        let mut permission_slots = self.permission_slots.write().unwrap();
        // Competitor improvements 05 / V02 (2026-10-06): deleting only keys
        // still present in the new document left removed suppliers executable.
        // Ownership, not the new key set, decides what gets revoked. Explicit
        // injection wins even for a same-named configured slot; replacing it
        // during refresh would silently switch the caller's chosen supplier.
        for slot in self.managed_provider_slots.drain() {
            self.providers.remove(&slot);
        }
        let mut configured = HashMap::new();
        crate::provider_config::register_document(&doc, &mut configured, self.creds.clone());
        for (slot, provider) in configured {
            if let std::collections::hash_map::Entry::Vacant(entry) =
                self.providers.entry(slot.clone())
            {
                entry.insert(provider);
                self.managed_provider_slots.insert(slot);
            } else {
                crate::diag::note(
                    crate::diag::CLASS_HOST,
                    false,
                    Some(&self.project_id),
                    None,
                    None,
                    None,
                    "provider_reload",
                    &format!("preserve_explicit:{slot}"),
                    started,
                );
            }
        }
        *permission_slots = self
            .providers
            .keys()
            .map(|slot| (slot.clone(), ()))
            .collect();
        drop(permission_slots);
        self.publish_model_facts(&doc);
        // 票 03：web 搜索槽随 providers 文档热刷——配置变了即重建，
        // 未配置即 None（工具回报槽未配置而不是隐式失败）。
        let configured_search = crate::websearch::configured(self.creds.clone());
        self.websearch = configured_search.clone();
        self.managed_websearch = configured_search;
        // 决策槽绑上了就交给项目经理。槽名固定 decision，不和主对话槽合成一个。
        // 没这个角色（测试夹具）就略过。卸掉绑定且当前正指着 decision 时清空。
        let points_at_decision = self
            .agent_by_role(crate::pm_route::PM_ROLE)
            .ok()
            .and_then(|id| {
                self.db
                    .conn()
                    .query_row(
                        "SELECT decision_slot FROM agents WHERE project_id=?1 AND id=?2",
                        rusqlite::params![self.project_id, id],
                        |r| r.get::<_, Option<String>>(0),
                    )
                    .ok()
            });
        if self.providers.contains_key("decision") {
            let _ = self.set_decision_slot(crate::pm_route::PM_ROLE, Some("decision"));
        } else if points_at_decision.flatten().as_deref() == Some("decision") {
            let _ = self.set_decision_slot(crate::pm_route::PM_ROLE, None);
        }
    }

    /// 测试构造：内存库 + 临时仓。
    pub fn for_test(dir: &Path, roles: &[&str], pack: Option<PackDef>) -> Result<Self, ApiError> {
        // REV19-FIX: canonicalize the explicitly selected fixture root once at
        // the harness boundary. macOS /var symlinks must not leak into source
        // closure or receiver authority checks as a spelling-only difference.
        let dir = dir.canonicalize()?;
        let db = Db::open_in_memory()?;
        // 票 01：for_test 不是新项目。钉 L0，避免把「默认 L4、执行如 L2」灌进
        // 既有「未声明档位 = 全部排队」的执行语义用例。用户路径是 open / create_project。
        db.conn().execute(
            "INSERT INTO projects (id, dir, name, mode, autonomy) VALUES (?1,?2,'t','pack','L0')",
            rusqlite::params![crate::PROJECT_ID, dir.to_string_lossy().to_string()],
        )?;
        for (i, r) in roles.iter().enumerate() {
            db.conn().execute(
                "INSERT INTO agents (id, project_id, role) VALUES (?1,?2,?3)",
                rusqlite::params![format!("a{i}"), crate::PROJECT_ID, r],
            )?;
        }
        if let Some(p) = &pack {
            p.pin(&dir)?;
        }
        // for_test 同样接 MCP（票 06）——测试仓写 .hexagon/mcp.json
        // 即得端到端覆盖；无配置则 None。
        let registry = Arc::new(Registry::builtin());
        let specs = crate::mcp::configured_specs(&dir);
        let mcp_host = Some(crate::mcp::McpHost::start_at(specs, &registry, Some(&dir)));
        let wb = Self {
            db,
            registry,
            providers: HashMap::new(),
            inspection_models: Default::default(),
            permission_slots: Default::default(),
            managed_provider_slots: HashSet::new(),
            creds: Arc::new(crate::credentials::MemoryStore::default()),
            project_id: crate::PROJECT_ID.into(),
            repo_root: dir.clone(),
            pack,
            delta_hook: Mutex::new(None),
            skill_hooks: Default::default(),
            mcp_host,
            sessions: Default::default(),
            intake_speaker: Mutex::new(None),
            kernel_runtime: Mutex::new(None),
            runtime_observed: Mutex::new(RuntimeObserved::default()),
            tasks: Default::default(),
            wait_policy: Default::default(),
            call_deadline: None,
            mcp_timeout: std::time::Duration::from_secs(120),
            websearch: None,
            managed_websearch: None,
            // Deterministic default for synthetic Workbench fixtures; real-model
            // tests opt back into production selection explicitly.
            embedder: Some(Arc::new(crate::semsearch::HashEmbedder)),
            stall_policy: Default::default(),
            stall_clock: Arc::new(crate::stallwatch::SystemClock),
            stall: Default::default(),
            turn_depth: AtomicUsize::new(0),
            owner_message: Mutex::new(None),
            decider: Arc::new(Mutex::new(None)),
        };
        // REV19-FIX / architect fixture ruling: the test harness explicitly
        // selects the project root it was handed, canonicalized once inside
        // own_fixture. This replaces the former ambient HEXAGON_JOINT_* parent.
        #[cfg(test)]
        wb.skill_hooks.own_fixture(&dir);
        Ok(wb)
    }

    /// H02: trusted embedding host only, intentionally absent from tool/IPC
    /// registration. Replacing the policy also revokes its old entries.
    pub fn set_skill_hook_reviews(&self, reviews: Vec<crate::hooks::ReviewedSkillHook>) {
        self.skill_hooks.replace(reviews);
    }

    /// Register a static source whose identity the embedding host has verified.
    /// Skill versions still require separate review at the point of delivery.
    pub fn register_host_hooks(
        &self,
        source: crate::hooks::Source,
        document: &[u8],
        mandatory: &std::collections::BTreeSet<String>,
    ) -> Result<(), crate::hooks::ContractError> {
        self.skill_hooks.register_host(source, document, mandatory)
    }

    /// 注册回合 delta hook（票 03）：壳层在 open 后调一次挂上 emit。
    /// hook 不得回调 Workbench——锁跨越整个回合，回调即死锁。
    pub fn set_turn_delta_hook(&self, hook: Option<TurnDeltaHook>) {
        *self.delta_hook.lock().unwrap() = hook;
    }

    /// 注册 bash 输出 delta hook（exec-cards 票 04）：与 turn-delta
    /// 同纪律的瞬时展示通道——不落库、只增不重放，持久层照旧是
    /// tool_result 事件。直接挂进共享 SessionTable（经 ToolContext
    /// 注入每个调用），spawn/run_in 时绑归属。
    pub fn set_tool_output_hook(&self, hook: Option<crate::sessions::OutputTapCb>) {
        self.sessions.set_output_tap(hook);
    }

    pub fn register_provider(&mut self, slot: &str, p: impl crate::provider::RegisterModel) {
        let p = p.into_registered();
        let mut permission_slots = self.permission_slots.write().unwrap();
        self.managed_provider_slots.remove(slot);
        self.publish_explicit_model(slot, p.as_ref());
        self.providers.insert(slot.into(), p);
        permission_slots.insert(slot.into(), ());
    }

    /// 项目经理的决策槽（票 08）。`None` 或空白 = 没配，封闭选择改走主对话槽。
    /// 只写这一列，不碰 `model_slot`——两个槽不许合成一个。
    pub fn set_decision_slot(&self, role: &str, slot: Option<&str>) -> Result<(), ApiError> {
        let aid = self.agent_by_role(role)?;
        let slot = slot.map(str::trim).filter(|s| !s.is_empty());
        let n = self.db.conn().execute(
            "UPDATE agents SET decision_slot=?1 WHERE project_id=?2 AND id=?3",
            rusqlite::params![slot, self.project_id, aid],
        )?;
        if n == 0 {
            return Err(ApiError::NoRole(role.into()));
        }
        Ok(())
    }

    /// MCP 服务实况（ui-audit-2 票 06）：每配置服务一行（含失败原因）。
    /// 无 `.hexagon/mcp.json` → 空表。
    pub fn mcp_services(&self) -> Vec<crate::mcp::McpServiceRow> {
        self.mcp_host
            .as_ref()
            .map(|h| h.status())
            .unwrap_or_default()
    }

    pub fn mcp_control(&self) -> Option<crate::mcp::McpControl> {
        self.mcp_host
            .as_ref()
            .map(|host| host.control(&self.repo_root))
    }

    /// I10: fence checked-out control/tool handles before the shell swaps projects.
    /// Drop can then reap this project's processes after releasing both shell locks.
    pub fn close_mcp_admission(&self) {
        if let Some(host) = &self.mcp_host {
            host.close_admission();
        }
    }

    /// 回合要工具清单之前只等首次握手，最多 8 秒。
    /// 失败的服务保持 down，不在这里抛——调用时由工具缺失或状态行提示。
    pub fn ensure_mcp_for_turn(&self) {
        if let Some(host) = self.mcp_host.as_ref() {
            host.wait_initial(std::time::Duration::from_secs(8));
        }
    }

    /// 测试/桌面端注入凭据实现（默认内存库；生产壳换成 OsKeychain）。
    pub fn set_credential_store(&mut self, store: Arc<dyn crate::credentials::CredentialStore>) {
        self.creds = store;
    }

    /// Project approval mode never changes coordinator autonomy or role ownership.
    pub fn approval_mode(&self) -> Result<crate::approval_mode::ApprovalModeStatus, ApiError> {
        Ok(crate::approval_mode::read(&self.db, &self.project_id)?)
    }

    pub fn set_approval_mode(
        &self,
        mode: crate::approval_mode::ApprovalMode,
    ) -> Result<crate::approval_mode::ApprovalModeStatus, ApiError> {
        set_approval_mode(&self.db, &self.project_id, mode)
    }

    /// 自治读口。ADR 0069：不再返回可调档。离开时的放行是固定范围，
    /// 不是 L0–L4 里的一项。存储列仍给既有判定读，不从这扇门暴露。
    pub fn autonomy(&self) -> Result<&'static str, ApiError> {
        let _ = self;
        Ok("fixed")
    }

    /// 改自治档。一律拒绝，已存列不动。
    pub fn set_autonomy(&self, level: &str) -> Result<(), ApiError> {
        crate::autonomy::set_level(&self.db, &self.project_id, level)?;
        Ok(())
    }

    /// 发起推送（原「远程发布」，ADR 0093）：入队确认卡。任何自治档都不自动放行（票 03 / ADR 0034）；
    /// 唯一的免卡路径是负责人自己在推送卡上「允许本项目」过同一（远程, 分支）（#13）。
    pub fn request_push(&self, remote: &str) -> Result<crate::push::PushRequest, ApiError> {
        Ok(crate::push::request_or_push(
            &self.db,
            &self.project_id,
            remote,
            self.creds.as_ref(),
        )?)
    }

    /// 自然语言安装：所有模式先确认解析后的新能力方案。
    pub fn request_install(&self, desc: &str) -> Result<String, ApiError> {
        Ok(crate::install::request_install(
            &self.db,
            &self.project_id,
            &self.repo_root,
            desc,
        )?)
    }

    /// 上级复审结论。通过且存储档为 L4 时，负责人盖章自动生效（可回滚）。
    /// 驳回不生效。无上级的提案不走这里，仍等负责人。
    pub fn review_proposal(
        &self,
        proposal_id: &str,
        pass: bool,
        reason: &str,
    ) -> Result<(), ApiError> {
        let author: String = self.db.conn().query_row(
            "SELECT author_agent_id FROM proposals WHERE id=?1 AND project_id=?2",
            rusqlite::params![proposal_id, self.project_id],
            |r| r.get(0),
        )?;
        let ctx = self.ctx_for(&author, None);
        // 只取 Jev 槽，而且必须是决策接口。没绑、或绑的是聊天模型，都不调用。
        // 被否决：没配 Jev 就 resolve_slot 到 default。那是用聊天模型顶替判定。
        let jev = crate::provider_config::resolve_exact(
            &self.providers,
            crate::provider_config::JEV_SLOT,
        )
        .filter(|p| p.uses_decision_api())
        .map(|p| p.as_ref());
        crate::proposals::review(&self.db, &ctx, proposal_id, pass, reason, jev)?;
        Ok(())
    }

    /// 复审通过之后提交经验。还不写技能。执行判定通过才落盘。
    pub fn propose_experience(
        &self,
        agent_id: &str,
        lesson: &str,
        read: &[String],
    ) -> Result<String, ApiError> {
        let ctx = self.ctx_for(agent_id, self.active_run()?.map(|r| r.id));
        Ok(crate::experience::propose(&self.db, &ctx, lesson, read)?)
    }

    #[cfg(test)]
    pub fn fail_next_experience(&self, point: crate::experience::ExperienceFault) {
        crate::experience::fail_next(point);
    }

    pub fn experience_source_document(
        &self,
        request: &crate::experience::ExperienceSourceRequest,
    ) -> Result<crate::experience::ExperienceSourceDocument, ApiError> {
        Ok(crate::experience::source_document(
            &self.db,
            &self.ctx_for("owner", None),
            request,
        )?)
    }

    pub fn experience_history(
        &self,
        request: &crate::experience::ExperienceHistoryRequest,
    ) -> Result<crate::experience::ExperienceHistoryPage, ApiError> {
        Ok(crate::experience::history(
            &self.db,
            &self.ctx_for("owner", None),
            request,
        )?)
    }

    pub fn curate_legacy_experience(
        &self,
        request: &crate::experience::ExperienceCuration,
    ) -> Result<String, ApiError> {
        Ok(crate::experience::curate_legacy(
            &self.db,
            &self.ctx_for("owner", None),
            request,
        )?)
    }

    pub fn revoke_experience(
        &self,
        request: &crate::experience::ExperienceRevocation,
    ) -> Result<crate::experience::ExperienceEntryView, ApiError> {
        Ok(crate::experience::revoke(
            &self.db,
            &self.ctx_for("owner", None),
            request,
        )?)
    }

    pub fn project_skill_document(
        &self,
        skill: &str,
    ) -> Result<crate::experience::ProjectSkillDocument, ApiError> {
        Ok(crate::experience::read_project_skill(
            &self.db,
            &self.ctx_for("owner", None),
            skill,
        )?)
    }
    pub fn save_project_skill_document(
        &self,
        document: &crate::experience::ProjectSkillDocument,
    ) -> Result<crate::experience::ProjectSkillDocument, ApiError> {
        Ok(crate::experience::save_project_skill(
            &self.db,
            &self.ctx_for("owner", None),
            document,
        )?)
    }

    pub fn experience_limits(&self) -> Result<crate::experience::ExperienceLimits, ApiError> {
        Ok(crate::experience::loading_limits(
            &self.db,
            &self.project_id,
        )?)
    }
    pub fn set_experience_limits(
        &self,
        limits: &crate::experience::ExperienceLimits,
    ) -> Result<crate::experience::ExperienceLimits, ApiError> {
        Ok(crate::experience::set_loading_limits(
            &self.db,
            &self.ctx_for("owner", None),
            limits,
        )?)
    }

    pub fn recover_experience(
        &mut self,
    ) -> Result<Vec<crate::experience::ExperienceRecovery>, ApiError> {
        Ok(crate::experience::recover(
            &self.db,
            &self.ctx_for("owner", None),
        )?)
    }

    /// R05: a missing host observation is unknown, including pre-0075 actions.
    pub fn experience_load_audit(
        &self,
        action_id: &str,
    ) -> Result<crate::experience::ExperienceLoadAudit, ApiError> {
        Ok(crate::experience::audit::read(
            &self.db,
            &self.project_id,
            action_id,
        )?)
    }

    pub fn experience_entries(
        &self,
        skill: &str,
    ) -> Result<Vec<crate::experience::ExperienceEntryView>, ApiError> {
        Ok(crate::experience::entries(
            &self.db,
            &self.ctx_for("owner", None),
            skill,
        )?)
    }

    pub fn experience_proposal(
        &self,
        proposal_id: &str,
    ) -> Result<Option<crate::experience::ExperienceProposalView>, ApiError> {
        Ok(crate::experience::proposal_view(
            &self.db,
            &self.project_id,
            proposal_id,
        )?)
    }

    pub fn propose_experience_entry(
        &self,
        agent_id: &str,
        request: &crate::experience::ExperienceRequest,
    ) -> Result<String, ApiError> {
        let ctx = self.ctx_for(agent_id, self.active_run()?.map(|r| r.id));
        Ok(crate::experience::propose_entry(&self.db, &ctx, request)?)
    }

    /// 激活简报里的技能目录。经验正文不在这里。
    pub fn skill_catalog(&self) -> Result<String, ApiError> {
        let loader = crate::skills::SkillLoader::new(crate::skills::skill_dirs(&self.repo_root));
        Ok(loader.catalog_text(&Default::default()).unwrap_or_default())
    }

    /// Controlled owner adoption synchronizes runtime knobs before returning.
    pub fn confirm_proposal(&mut self, question_id: &str) -> Result<String, ApiError> {
        crate::proposals::recover_policy(&self.db, &self.repo_root, &self.project_id)?;
        self.refresh_policy()?;
        let pid = crate::proposals::activate(&self.db, &self.ctx_for("owner", None), question_id)?;
        self.refresh_policy()?;
        Ok(pid)
    }

    fn refresh_policy(&mut self) -> Result<(), ApiError> {
        if self.repo_root.join(".hexagon/pack.active.json").exists() {
            self.pack = Some(PackDef::pinned(&self.repo_root)?);
        }
        Ok(())
    }

    pub fn rollback_proposal(&mut self, proposal_id: &str) -> Result<(), ApiError> {
        let (author, surface): (String, String) = self.db.conn().query_row(
            "SELECT author_agent_id,surface FROM proposals WHERE id=?1 AND project_id=?2",
            rusqlite::params![proposal_id, self.project_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        // Governance 11: this facade is an owner control; entry withdrawal
        // must retain that identity rather than impersonating the proposal author.
        let ctx = self.ctx_for(if surface == "skill" { "owner" } else { &author }, None);
        crate::proposals::recover_policy(&self.db, &self.repo_root, &self.project_id)?;
        self.refresh_policy()?;
        crate::proposals::rollback(&self.db, &ctx, proposal_id)?;
        self.refresh_policy()?;
        Ok(())
    }

    /// 技能或 MCP 授权确认。L4 只写入当前项目 grants；L0–L3 入队等人。
    pub fn request_grant(
        &self,
        agent_id: &str,
        kind: &str,
        name: &str,
    ) -> Result<crate::grants::GrantOutcome, ApiError> {
        // Managed-followups ticket 01 (ADR0087): while delegation is active an
        // installed capability is usable directly — no card, no grants row.
        if crate::grants::managed_direct_use(
            &self.db,
            &self.project_id,
            &self.repo_root,
            agent_id,
            kind,
            name,
        ) {
            return Ok(crate::grants::GrantOutcome {
                granted: true,
                question_id: None,
                via: "managed_installed".into(),
            });
        }
        Ok(crate::grants::request(
            &self.db,
            &self.project_id,
            agent_id,
            kind,
            name,
        )?)
    }

    /// 负责人裁决授权卡。允许才写入项目 grants，不写用户全局。
    pub fn confirm_grant(
        &self,
        qid: &str,
        allow: bool,
    ) -> Result<crate::grants::GrantOutcome, ApiError> {
        Ok(crate::grants::confirm(
            &self.db,
            &self.project_id,
            qid,
            allow,
        )?)
    }

    /// 确认推送：凭据闸 + push。`remember` = 推送卡上的「允许本项目」（#13）：
    /// 记（远程, 基线分支），之后 ⌘K 与 Agent 终端推送同一目标不再问。
    pub fn confirm_push(
        &self,
        qid: &str,
        remember: bool,
    ) -> Result<crate::push::PushOutcome, ApiError> {
        let store = self.creds.as_ref();
        Ok(if remember {
            crate::push::confirm_remembering(&self.db, &self.project_id, qid, store)?
        } else {
            crate::push::confirm(&self.db, &self.project_id, qid, store)?
        })
    }

    /// ⌘K「推送」的目标候选：基线上游远程 + 已配置远程（#13）。
    pub fn push_targets(&self) -> Result<crate::push::PushTargets, ApiError> {
        Ok(crate::push::targets(&self.db, &self.project_id)?)
    }

    /// 升级卡裁决：payload 取 flag_id → review::adjudicate_flag；标记问题已答。
    /// sub=context_overflow（US37）走撞限语义：放行=续跑回合，驳回=回合收场。
    pub fn adjudicate_flag(&self, qid: &str, agree: bool) -> Result<AdjudicateOutcome, ApiError> {
        // 卡表读写归 cards.rs（arch-review 票 04）；sub 分发也归它（票 05）
        let card = crate::cards::get_queued(&self.db, qid, crate::cards::CardKind::Escalation)?;
        let pv = &card.payload;
        // Owner Q5 / ticket 03: a binary escalation decision cannot select a
        // versioned visual option. Both generic approve and reject must preserve it.
        if pv["sub"] == "design_direction" {
            return Err(ApiError::BadInput(
                "choose a versioned design option or confirm existing guidance".into(),
            ));
        }
        if crate::cards::escalation_sub(&card) == crate::cards::EscalationSub::ContextOverflow {
            let started = std::time::Instant::now();
            let missing = |reason: &str| {
                crate::diag::note(
                    crate::diag::CLASS_REJECT,
                    true,
                    Some(&self.project_id),
                    card.agent_id.as_deref(),
                    None,
                    Some(qid),
                    "context_resume",
                    reason,
                    started,
                );
                ApiError::BadInput(format!("context overflow: {reason}"))
            };
            let resume = if agree {
                let aid = card
                    .agent_id
                    .as_deref()
                    .ok_or_else(|| missing("instance_missing"))?;
                self.instance_role(aid)?;
                let turn = pv["trigger_turn_id"]
                    .as_i64()
                    .filter(|id| *id > 0)
                    .ok_or_else(|| missing("parent_turn_missing"))?;
                let run = self.active_run()?.map(|run| run.id);
                let resume = self.activation_resume(aid, run.as_deref(), Some(turn))?;
                // I2 admission: the original context card remains the retry
                // boundary until a model can actually enter the exact task.
                self.turn_provider(aid)?;
                Some(resume)
            } else {
                None
            };

            crate::cards::answer(&self.db, qid, "owner")?;
            self.db.append_event(
                &self.project_id,
                EventKind::System,
                json!({
                    "kind": if agree { "context_resumed" } else { "context_denied" },
                    "question_id": qid,
                    "est_tokens": pv["est_tokens"],
                    "by": "owner",
                }),
                None,
                None,
            )?;
            if !agree {
                return Ok(AdjudicateOutcome::Resumed {
                    resumed: false,
                    outcome: None,
                });
            }
            // I2 / V05: approving a real cap resumes its recorded task and
            // observations. A generic nudge lost the question after cursor delivery.
            let aid = card
                .agent_id
                .as_deref()
                .expect("agree validated the instance");
            let resume = resume.expect("agree validates the exact activation before answering");
            let out = self.run_turn_agent_with_history(
                aid,
                &resume.instruction,
                &[],
                false,
                &resume.history,
                Some(&resume),
                true,
                None,
            )?;
            return Ok(AdjudicateOutcome::Resumed {
                resumed: true,
                outcome: Some(format!("{out:?}")),
            });
        }
        let flag_id = pv["flag_id"].as_str().unwrap_or_default().to_string();
        let ctx = self.ctx_for("owner", None);
        let v = crate::review::adjudicate_flag(&self.db, &ctx, self.pack()?, &flag_id, agree)?;
        crate::cards::answer(&self.db, qid, "owner")?;
        Ok(AdjudicateOutcome::Flag(v))
    }

    /// 非最终盖章点驳回：退上一阶段。停在最终验收上时拒绝——要阶段名和修改意见。
    pub fn reject_stamp(&self) -> Result<orchestra::StageAction, ApiError> {
        Ok(crate::review::reject_stamp(
            &self.db,
            &self.project_id,
            self.pack()?,
        )?)
    }

    /// 最终验收退回。缺阶段名或修改意见（空白不算）则拒绝。只重开被点名的阶段。
    pub fn reject_final(
        &self,
        stage_name: &str,
        note: &str,
    ) -> Result<orchestra::StageAction, ApiError> {
        let stage_name = stage_name.trim();
        let note = note.trim();
        if stage_name.is_empty() || note.is_empty() {
            return Err(ApiError::BadInput(
                "final acceptance reject requires a stage name and a revision note".into(),
            ));
        }
        Ok(crate::review::reject_final(
            &self.db,
            &self.project_id,
            self.pack()?,
            stage_name,
            note,
        )?)
    }

    pub(crate) fn agent_by_role(&self, role: &str) -> Result<String, ApiError> {
        let started = std::time::Instant::now();
        let mut st = self.db.conn().prepare(
            "SELECT id FROM agents WHERE project_id=?1 AND role=?2 AND removed_at IS NULL ORDER BY created_at, id LIMIT 2",
        )?;
        let ids = st
            .query_map(rusqlite::params![self.project_id, role], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        // reliability 06 / D10: rejecting ambiguity costs a selection; silently
        // picking the first instance spends another agent's authority and budget.
        let (result, reason) = match ids.as_slice() {
            [id] => (Ok(id.clone()), "unique_role"),
            [] => (Err(ApiError::NoRole(role.into())), "role_missing"),
            _ => (Err(ApiError::AmbiguousRole(role.into())), "role_ambiguous"),
        };
        crate::diag::note(
            if result.is_ok() {
                crate::diag::CLASS_JUDGE
            } else {
                crate::diag::CLASS_REJECT
            },
            result.is_err(),
            Some(&self.project_id),
            result.as_ref().ok().map(String::as_str),
            None,
            None,
            "instance_resolution",
            reason,
            started,
        );
        result
    }

    fn instance_role(&self, agent_id: &str) -> Result<String, ApiError> {
        let started = std::time::Instant::now();
        let role = self.db.conn().query_row(
            "SELECT role FROM agents WHERE project_id=?1 AND id=?2",
            rusqlite::params![self.project_id, agent_id],
            |r| r.get::<_, String>(0),
        );
        match role {
            Ok(role) => Ok(role),
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                crate::diag::note(
                    crate::diag::CLASS_REJECT,
                    true,
                    Some(&self.project_id),
                    Some(agent_id),
                    None,
                    None,
                    "instance_resolution",
                    "instance_missing",
                    started,
                );
                Err(ApiError::NoAgent(agent_id.into()))
            }
            Err(e) => Err(e.into()),
        }
    }

    /// The actor recorded for a decision made through an owner facade.
    pub(crate) fn decider(&self) -> String {
        self.decider
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(|| "owner".into())
    }

    /// The scoped decider, or `default` when nobody is acting (host paths).
    pub(crate) fn acting_or(&self, default: &str) -> String {
        self.decider
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(|| default.into())
    }

    /// Scope `actor` as the decider until the guard drops.
    pub(crate) fn acting_as(&self, actor: &str) -> ActingAs {
        *self.decider.lock().unwrap_or_else(|e| e.into_inner()) = Some(actor.into());
        ActingAs(self.decider.clone())
    }

    pub(crate) fn ctx_for(&self, agent_id: &str, stage_run_id: Option<String>) -> ToolContext {
        ToolContext {
            project_id: self.project_id.clone(),
            agent_id: agent_id.into(),
            repo_root: self.repo_root.clone(),
            stage_run_id,
            owned_globs: crate::permissions::agent_globs(&self.db, agent_id).unwrap_or_default(),
            tiers: TierMap::new(),
            sessions: self.sessions.clone(),
            caps: {
                // 2026-09-30 retrieval k01: the old comment incorrectly said an
                // unbound slot has no capabilities. caps_for_slot resolves the
                // default fallback; a missing model entry uses infer_caps.
                // Lookup failures return an empty set; a resolved model may also
                // legitimately declare no capabilities.
                let slot: Option<String> = self
                    .db
                    .conn()
                    .query_row(
                        "SELECT model_slot FROM agents WHERE id=?1",
                        [agent_id],
                        |r| r.get(0),
                    )
                    .ok();
                crate::provider_config::caps_for_slot(slot.as_deref().unwrap_or("default"))
            },
            wait: self.wait_policy,
            deadline: self.call_deadline,
            mcp_timeout: self.mcp_timeout,
            action_key: None,
            action_timing: None,
            mcp_bindings: None,
            request_origin: None,
            write_lease: None,
            native_effect: None,
            tasks: self.tasks.clone(),
            subagent: None,
            websearch: self.websearch.clone(),
            search_route: None,
            search_access: Some(crate::websearch::SearchAccess::new(self.creds.clone())),
            websearch_override: match (&self.websearch, &self.managed_websearch) {
                (Some(cur), Some(managed)) => !Arc::ptr_eq(cur, managed),
                (Some(_), None) => true,
                _ => false,
            },
            // 票 28：画师写提示词的主对话模型 = 画师模型槽经 resolve_slot 解析（与回合同一回退链）。
            images: Some(
                crate::image_gen::ImageAccess::new(self.creds.clone()).with_prompt_model({
                    let slot = crate::artist::artist_chat_slot();
                    crate::provider_config::resolve_slot(&self.providers, slot).map(|p| {
                        crate::image_gen::PromptModel {
                            slot: slot.to_string(),
                            provider: p.clone(),
                            fell_back: crate::provider_config::fell_back_to_default(
                                &self.providers,
                                slot,
                            ),
                        }
                    })
                }),
            ),
            embedder: self.embedder.clone(),
            subagent_provider: None,
            reads: Default::default(),
            skill_hooks: self.skill_hooks.clone(),
            routed_owner_message: None,
            hook_session: None,
            hook_view: Vec::new(),
            manual_skill_invocations: Default::default(),
            resume_from_turn_id: None,
            activation_root_turn_id: None,
            source_review_phase: false,
            saved_permission_admission: None,
            trigger_turn_id: None,
            child_origin: None,
            exec_scratch: None,
            install_cache: None,
            browser_runtime: None,
            model_recovery: None,
        }
    }

    /// R01 / ADR 0095：工具审批恢复路径填充当前实时搜索路由与后端，
    /// 供 `resume_action` 核对冻结绑定是否漂移，绝不静默切换后端。
    pub(in crate::api) fn attach_live_search_route(&self, ctx: &mut ToolContext, agent_id: &str) {
        let slot: Option<String> = self
            .db
            .conn()
            .query_row(
                "SELECT model_slot FROM agents WHERE project_id=?1 AND id=?2",
                rusqlite::params![self.project_id, agent_id],
                |r| r.get(0),
            )
            .ok()
            .flatten();
        let slot_name = slot.as_deref().unwrap_or("default");
        let provider =
            crate::provider_config::resolve_slot(&self.providers, slot_name).map(|p| p.as_ref());
        let (route, local_backend) =
            crate::search_route::resolve_for_action_resume(&self.db, ctx, provider, slot_name);
        ctx.search_route = Some(route);
        if let Some(backend) = local_backend {
            ctx.websearch = Some(backend);
        }
    }

    /// 策略研发提案（票 10）：副本改旋钮 → 双保险 → 回放 → 携证据
    /// +机械判定进提案队列。产出物无任何特权——submit 全校验照常。
    /// 旋钮编辑走 JSON（壳层 Tauri 命令与测试同一入口）;sandbox 由
    /// 内部建在 `.hexagon/replay/` 下,回放不碰项目仓工作树。
    pub fn policydev_propose(
        &self,
        edits: &[serde_json::Value],
        scenario: &crate::scenario::Scenario,
        motive: &str,
    ) -> Result<String, ApiError> {
        let edits: Vec<crate::policydev::KnobEdit> = edits
            .iter()
            .map(crate::policydev::KnobEdit::from_value)
            .collect::<Result<_, _>>()?;
        let base = self
            .pack
            .clone()
            .ok_or_else(|| ApiError::NoRole("no pack pinned".into()))?;
        let aid = crate::policydev::policy_dev_agent(&self.db, &self.project_id)
            .map_err(|_| ApiError::NoRole(format!("{} agent 不在团队", crate::policydev::ROLE)))?;
        let ctx = self.ctx_for(&aid, None);
        // nanos 而非 secs：同秒两次 propose 会撞目录互相覆盖回放产物
        //（arch-review 附录 B5 核验证实）。nanos 冲突实际不可能。
        let sandbox = self.repo_root.join(format!(
            ".hexagon/replay/{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        Ok(crate::policydev::propose(
            &self.db, &ctx, &base, &edits, scenario, motive, &sandbox,
        )?)
    }

    // ---------- 命令 ----------

    /// 文本指令分发（wb 侧：壳层经 commands::send_via_control 落库 +
    /// 就地处理 Pause/Resume 后，余下指令到这里；票 05 前壳层自己路由）。
    pub fn dispatch_command(&self, cmd: &TextCommand) -> Result<(), ApiError> {
        // diagnostic-records 票 02：整句是指令 → 路由没派活，记是哪个指令
        // 接管。只记变体名——Override/Install 的参数是自由文本，不进记录。
        let started = std::time::Instant::now();
        crate::diag::note(
            crate::diag::CLASS_JUDGE,
            false,
            Some(&self.project_id),
            None,
            None,
            None,
            "route",
            &format!("command:{}", command_name(cmd)),
            started,
        );
        match cmd {
            TextCommand::Rewind(to) => {
                let to_seq = match to {
                    Some(s) => *s,
                    None => {
                        // 默认退回上一阶段
                        let seq: i64 = self.db.conn().query_row(
                            "SELECT seq FROM stage_runs WHERE project_id=?1 AND state='active'",
                            [&self.project_id],
                            |r| r.get(0),
                        )?;
                        (seq - 1).max(0) as usize
                    }
                };
                self.rewind(to_seq)?;
            }
            TextCommand::Skip => {
                self.skip()?;
            }
            TextCommand::Stamp => {
                self.stamp()?;
            }
            TextCommand::Pause => orchestra::pause(&self.db, &self.project_id)?,
            TextCommand::Resume => orchestra::resume(&self.db, &self.project_id)?,
            TextCommand::SleepAll => orchestra::sleep_all(&self.db, &self.project_id)?,
            TextCommand::Install(desc) => {
                self.request_install(desc)?;
            }
            TextCommand::Override(reason) => {
                self.override_checks(reason)?;
            }
        }
        Ok(())
    }

    /// Explicit owner acceptance creates one linked new business attempt. It
    /// passes current permissions and is durable across duplicate clicks.
    pub fn retry_tool_action(
        &self,
        action_id: &str,
        reason: &str,
        accepts_duplicate: bool,
    ) -> Result<crate::tools::CallOutcome, ApiError> {
        let original = crate::actions::get(&self.db, &self.project_id, action_id)?;
        self.instance_role(&original.agent_id)?;
        let ctx = self.ctx_for(&original.agent_id, original.stage_run_id.clone());
        let next = crate::actions::new_owner_attempt(
            &self.db,
            &ctx,
            action_id,
            reason,
            accepts_duplicate,
            &self.decider(),
            self.registry
                .get(&original.tool)
                .as_ref()
                .and_then(|t| t.mcp_generation()),
        )?;
        let result = self.registry.call_with_seq(
            &self.db,
            &ctx,
            &next.tool,
            next.input,
            Some(&format!("owner-new-attempt:{action_id}")),
        );
        if let Err(error) = &result {
            crate::actions::fail_unstarted_attempt(&self.db, &ctx, &next.id, error)?;
        }
        let current = crate::actions::get(&self.db, &self.project_id, &next.id)?;
        if current.state != "pending" || current.question_id.is_some() {
            crate::actions::close_resolved_card(&self.db, &ctx, action_id)?;
        }
        // Test3/13: a settled new attempt unblocks the original task; offer
        // the explicit continue entry (pending/unknown attempts do not).
        self.offer_continue_after_unknown(action_id)?;
        Ok(result?)
    }

    /// Resolve the blocking decision, without rewriting uncertain history.
    pub fn abandon_tool_action(&self, action_id: &str, reason: &str) -> Result<(), ApiError> {
        crate::actions::abandon(
            &self.db,
            &self.project_id,
            action_id,
            reason,
            &self.decider(),
        )?;
        self.offer_continue_after_unknown(action_id)?;
        // Test3/18: abandoning the one linked new attempt also resolves its
        // origin, whose task waited on that attempt. Before this, the origin
        // stayed "attempt pending" forever and its task never continued.
        if let Some(origin) = crate::actions::linked_origin(&self.db, action_id)? {
            self.offer_continue_after_unknown(&origin)?;
        }
        Ok(())
    }

    /// Owner-triggered read-only reconciliation of an uncertain action.
    pub fn reconcile_tool_action(
        &self,
        action_id: &str,
    ) -> Result<crate::tools::CallOutcome, ApiError> {
        let action = crate::actions::get(&self.db, &self.project_id, action_id)?;
        self.instance_role(&action.agent_id)?;
        let ctx = self.ctx_for(&action.agent_id, action.stage_run_id.clone());
        Ok(self.registry.reconcile_action(&self.db, &ctx, action_id)?)
    }

    /// Resume a durably authorized but provably not yet executed action.
    /// Unknown outcomes remain blocked for reconciliation (reliability 08).
    pub fn resume_tool_action(
        &self,
        action_id: &str,
    ) -> Result<crate::tools::CallOutcome, ApiError> {
        let action = crate::actions::get(&self.db, &self.project_id, action_id)?;
        self.instance_role(&action.agent_id)?;
        // Test3/04 review: the recovery button must use the saved permission's
        // admission and original-task continuation, including after disk reopen.
        if let Some(question) = action.question_id.as_deref() {
            let card = crate::cards::get(&self.db, question)?;
            let model_action: bool = self.db.conn().query_row(
                "SELECT request_id IS NOT NULL FROM tool_actions WHERE project_id=?1 AND id=?2",
                [&self.project_id, action_id],
                |row| row.get(0),
            )?;
            if card.kind == "permission"
                && card.state == crate::cards::CardState::Answered
                && (card.payload["continue_original"] == true || model_action)
            {
                self.continue_saved_permission(question)?;
                return crate::actions::replay(&crate::actions::get(
                    &self.db,
                    &self.project_id,
                    action_id,
                )?)?
                .ok_or_else(|| ApiError::BadInput("saved action has no result".into()));
            }
        }
        let mut ctx = self.ctx_for(&action.agent_id, action.stage_run_id.clone());
        self.attach_live_search_route(&mut ctx, &action.agent_id);
        Ok(self.registry.resume_action(&self.db, &ctx, action_id)?)
    }

    /// 必问裁决。
    pub fn answer_permission(
        &self,
        question_id: &str,
        allow: bool,
        remember_shape: Option<&str>,
        scope: &str,
    ) -> Result<(), ApiError> {
        self.answer_permission_inner(question_id, allow, remember_shape, scope, true)
    }

    fn answer_permission_inner(
        &self,
        question_id: &str,
        allow: bool,
        remember_shape: Option<&str>,
        scope: &str,
        _standalone: bool,
    ) -> Result<(), ApiError> {
        // 列里存的是 agent_id（变量曾误名 payload——arch-review 票 01 订正）
        let agent_id = crate::cards::get(&self.db, question_id)?
            .agent_id
            .ok_or_else(|| ApiError::BadInput(format!("question {question_id} has no agent")))?;
        let mut ctx = self.ctx_for(&agent_id, None);
        self.attach_live_search_route(&mut ctx, &agent_id);
        let resolution = self.registry.resolve(
            &self.db,
            &ctx,
            question_id,
            allow,
            remember_shape,
            scope,
            self.pack.as_ref(),
            "owner",
        );
        let is_deepseek_search =
            crate::cards::get(&self.db, question_id)
                .ok()
                .is_some_and(|card| {
                    card.payload["tool"] == "web_search"
                        && ctx
                            .websearch
                            .as_ref()
                            .is_some_and(|backend| backend.name() == "deepseek")
                });
        // The ordinary turn loop records DeepSeek search outcomes around its
        // tool dispatch, but an owner-approved card resumes directly through
        // this Workbench facade. Keep that path on the same local usage ledger:
        // a lost post-send response is unknown, while an explicit supplier
        // refusal is known non-chargeable. This does not create a model bill or
        // add a provider price table.
        match resolution {
            Ok(crate::tools::CallOutcome::Done(_result)) if is_deepseek_search => {}
            Ok(_) => {}
            Err(error) => {
                return Err(error.into());
            }
        }
        if let Some(session) = crate::session_host::current(&self.db, &self.project_id)? {
            if session.status == crate::session_host::SessionStatus::WaitingUser {
                let action = if allow {
                    crate::session_host::Transition::Approve
                } else {
                    // A denial is an observation fed back to the same model
                    // activation; only its continuation outcome can fail the
                    // task. Do not mint a new session for that continuation.
                    crate::session_host::Transition::Resume
                };
                crate::session_host::transition(&self.db, &session.session_id, action, 0)?;
            }
        }
        Ok(())
    }

    /// ADR 0079: derive the shared scope from the real card, never client text.
    pub fn allow_project_permission(&self, question_id: &str) -> Result<(), ApiError> {
        self.resolve_project_permission(question_id, false)?
            .1
            .map_or(Ok(()), Err)
    }

    fn resolve_project_permission(
        &self,
        question_id: &str,
        continue_work: bool,
    ) -> Result<(Vec<crate::cards::Card>, Option<ApiError>), ApiError> {
        let proposal = permission_shape_suggestion(&self.db, &self.project_id, question_id)?
            .ok_or_else(|| ApiError::BadInput("project permission unavailable".into()))?;
        let card = crate::cards::get(&self.db, question_id)?;
        if continue_work {
            self.permission_resume_admission(&card)?;
        }
        let mut first_error = self
            .answer_permission(question_id, true, Some(&proposal.shape), "project_shared")
            .err();
        if crate::cards::get(&self.db, question_id)?.state != crate::cards::CardState::Answered {
            return Err(
                first_error.unwrap_or_else(|| ApiError::BadInput("permission not answered".into()))
            );
        }
        // ADR 0079: execution may fail after the grant commits. Still sweep its
        // independent requests, and return the failure after restoring observations.
        let rule_id: String = self.db.conn().query_row(
            "SELECT json_extract(payload,'$.rule_id') FROM events WHERE project_id=?1 AND kind='permission_shape_remembered' AND json_extract(payload,'$.question_id')=?2 ORDER BY id DESC LIMIT 1",
            rusqlite::params![self.project_id, question_id], |r| r.get(0))?;
        let mut resolved = vec![card];
        for id in crate::cards::queued_ids(
            &self.db,
            &self.project_id,
            crate::cards::CardKind::Permission,
        )? {
            let card = crate::cards::get(&self.db, &id)?;
            let Some(aid) = card.agent_id.as_deref() else {
                continue;
            };
            let mut ctx = self.ctx_for(aid, None);
            self.attach_live_search_route(&mut ctx, aid);
            // I2 admission / ADR0079: a shared grant does not make a peer's
            // combined continuation enterable. Keep a matching unavailable
            // peer queued; independent/nonmatching cards retain their contract.
            if continue_work {
                if let Some(action_id) = card.payload["action_id"].as_str() {
                    let action = crate::actions::get(&self.db, &self.project_id, action_id)?;
                    if crate::permissions::matches_project_permission(
                        &self.db,
                        &ctx,
                        &action.tool,
                        &action.input,
                        &rule_id,
                    )? {
                        if let Err(error) = self.permission_resume_admission(&card) {
                            first_error.get_or_insert(error);
                            continue;
                        }
                    }
                }
            }
            let started = std::time::Instant::now();
            let outcome = self.registry.resolve(
                &self.db,
                &ctx,
                &id,
                true,
                None,
                "activation",
                None,
                &format!("project_permission:{rule_id}"),
            );
            crate::diag::note(
                if outcome.is_err() {
                    crate::diag::CLASS_REJECT
                } else {
                    crate::diag::CLASS_JUDGE
                },
                outcome.is_err(),
                Some(&self.project_id),
                Some(aid),
                None,
                None,
                "project_permission_queue",
                if outcome.is_ok() {
                    "released"
                } else {
                    "retained_or_failed"
                },
                started,
            );
            // Execution failures are already action facts; one failure must not
            // prevent checking independent cards, or replay an already-run effect.
            if crate::cards::get(&self.db, &id)?.state == crate::cards::CardState::Answered {
                resolved.push(card);
            }
        }
        Ok((resolved, first_error))
    }

    pub fn allow_project_permission_and_continue(&self, question_id: &str) -> Result<(), ApiError> {
        let (cards, mut first_error) = self.resolve_project_permission(question_id, true)?;
        let mut resumed = std::collections::HashSet::new();
        for card in cards {
            if resumed.insert(card.agent_id.clone()) {
                if let Err(error) = self.continue_permission_card(card) {
                    first_error.get_or_insert(error);
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Desktop owner decisions resume the waiting instance with recorded results.
    /// Evaluation drivers keep using answer_permission and own their next activation.
    pub fn answer_permission_and_continue(
        &self,
        question_id: &str,
        allow: bool,
        remember_shape: Option<&str>,
        scope: &str,
    ) -> Result<(), ApiError> {
        let card = crate::cards::get(&self.db, question_id)?;
        // Owner 2026-10-06 / I2: allow+continue is admitted before its effect;
        // denial is an independent decision and must take effect immediately.
        if allow {
            self.permission_resume_admission(&card)?;
        }
        self.answer_permission_inner(question_id, allow, remember_shape, scope, false)?;
        self.continue_permission_card(card)
    }

    fn permission_activation(
        &self,
        card: &crate::cards::Card,
    ) -> Result<Option<evaluation_resume::ActivationResume>, ApiError> {
        let aid = card
            .agent_id
            .as_deref()
            .ok_or_else(|| ApiError::BadInput("permission has no owner".into()))?;
        let Some(action_id) = card.payload["action_id"].as_str() else {
            return Ok(None);
        };
        self.action_activation(aid, action_id)
    }

    /// The validated original activation of a recorded action (permission
    /// continuation, test3/04; unknown-action continuation, test3/13).
    fn action_activation(
        &self,
        aid: &str,
        action_id: &str,
    ) -> Result<Option<evaluation_resume::ActivationResume>, ApiError> {
        use rusqlite::OptionalExtension;
        let action = crate::actions::get(&self.db, &self.project_id, action_id)?;
        let active = self.active_run()?.map(|r| r.id);
        let started = std::time::Instant::now();
        let parent: Option<i64> = self
            .db
            .conn()
            .query_row(
                "SELECT e.id FROM tool_actions a JOIN events r ON r.id=a.request_id
             JOIN events e ON e.id=COALESCE(json_extract(r.payload,'$.turn_id'),
               (SELECT MAX(t.id) FROM events t WHERE t.project_id=a.project_id
                AND t.agent_id=a.agent_id AND t.stage_run_id IS a.stage_run_id
                AND t.kind='turn_started' AND t.id<a.request_id))
             WHERE a.project_id=?1 AND a.id=?2 AND a.agent_id=?3
             AND r.project_id=a.project_id AND r.agent_id=a.agent_id
             AND r.stage_run_id IS a.stage_run_id
             AND json_extract(r.payload,'$.kind')='request_envelope'
             AND COALESCE(json_extract(r.payload,'$.subagent'),0)=0",
                rusqlite::params![self.project_id, action_id, aid],
                |r| r.get(0),
            )
            .optional()?;
        // I2 / V05, 2026-10-06: stage membership is not task identity. The
        // earliest turn/zero fallback imported an unrelated task. Missing proof
        // costs a manual follow-up; guessing can revive an obsolete side effect.
        if action.stage_run_id != active || parent.is_none() {
            crate::diag::note(
                crate::diag::CLASS_REJECT,
                true,
                Some(&self.project_id),
                Some(aid),
                action.stage_run_id.as_deref(),
                Some(action_id),
                "permission_resume",
                "parent_request_scope_missing",
                started,
            );
            return Ok(None);
        }
        let child_exists: bool = self.db.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE project_id=?1 AND agent_id=?2
             AND kind='turn_started' AND json_extract(payload,'$.resume_from_turn_id')=?3
             AND COALESCE(json_extract(payload,'$.subagent'),0)=0)",
            rusqlite::params![self.project_id, aid, parent],
            |row| row.get(0),
        )?;
        if child_exists {
            return Ok(None);
        }
        let resume = match self.activation_resume(aid, active.as_deref(), parent) {
            Ok(resume) => resume,
            Err(ApiError::BadInput(_)) => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(Some(resume))
    }

    fn continue_permission_card(&self, card: crate::cards::Card) -> Result<(), ApiError> {
        let aid = card
            .agent_id
            .as_deref()
            .ok_or_else(|| ApiError::BadInput("permission has no owner".into()))?;
        let Some(resume) = self.permission_activation(&card)? else {
            return Ok(());
        };
        let active = self.active_run()?.map(|run| run.id);
        // Test3/04: a stop can arrive during the approved tool itself. Keep
        // its settled observation and an exact continuation instead of dropping it.
        if orchestra::is_paused(&self.db, &self.project_id)?
            || self.db.conn().query_row(
                "SELECT status='sleeping' FROM agents WHERE project_id=?1 AND id=?2",
                rusqlite::params![self.project_id, aid],
                |row| row.get::<_, bool>(0),
            )?
        {
            self.queue_activation_resume(
                aid,
                active.as_deref(),
                &resume,
                "task_paused_or_sleeping",
            )?;
            return Err(crate::tools::ToolError::NotExecuted(
                "original task paused or sleeping".into(),
            )
            .into());
        }
        if let Err(error) = self.turn_provider(aid) {
            if matches!(error, ApiError::NoProvider(_)) {
                self.queue_activation_resume(
                    aid,
                    active.as_deref(),
                    &resume,
                    "resume_provider_unavailable",
                )?;
            }
            return Err(error);
        }
        self.run_activation_continuation(aid, active.as_deref(), &resume)
            .map(|_| ())
    }

    /// 跑某角色一回合（若激活）。有 interrupted run 未恢复时硬挡（票 37 恢复闸）。
    pub fn run_turn(&self, role: &str, input: &str) -> Result<TurnOutcome, ApiError> {
        self.run_turn_opts(role, input, &[], false)
    }

    /// Run exactly one instance. Sleeping/missing instances never fall back to peers.
    pub fn run_instance(&self, agent_id: &str, input: &str) -> Result<TurnOutcome, ApiError> {
        self.run_turn_agent(agent_id, input, &[], false)
    }

    /// plan_first=true 时回合先发不阻塞方案消息再进工具循环（US15 快速通道）。
    /// 票 03：`attachments` 是负责人随消息贴的图片引用（.hexagon/inbox/ 内），
    /// vision 槽注入 Image 块，否则降级为路径文本。
    fn run_turn_opts(
        &self,
        role: &str,
        input: &str,
        attachments: &[crate::trace::AttachRef],
        plan_first: bool,
    ) -> Result<TurnOutcome, ApiError> {
        let aid = self.agent_by_role(role)?;
        self.run_turn_agent(&aid, input, attachments, plan_first)
    }

    /// 按确切 agent id 跑回合（票 NR-03 重触发用——恢复卡记的是 agent_id，
    /// 同名角色的其他 Agent 不该替它复工）。角色从实例读取，仅用于提示模板。
    fn run_turn_agent(
        &self,
        aid: &str,
        input: &str,
        attachments: &[crate::trace::AttachRef],
        plan_first: bool,
    ) -> Result<TurnOutcome, ApiError> {
        self.run_turn_agent_with_history(aid, input, attachments, plan_first, &[], None, true, None)
    }

    fn permission_resume_admission(&self, card: &crate::cards::Card) -> Result<(), ApiError> {
        let aid = card
            .agent_id
            .as_deref()
            .ok_or_else(|| ApiError::BadInput("permission has no owner".into()))?;
        self.instance_role(aid)?;
        self.turn_provider(aid).map(|_| ())
    }

    /// I2 admission (2026-10-06): use the same resolver before owner effects and
    /// in the real dispatch. NoProvider is configuration failure, not a completed
    /// recovery or a network timeout; normal configured default remains legal.
    fn turn_provider(
        &self,
        aid: &str,
    ) -> Result<(Option<String>, Arc<dyn ModelProvider>), ApiError> {
        let started = std::time::Instant::now();
        let slot: Option<String> = self.db.conn().query_row(
            "SELECT model_slot FROM agents WHERE project_id=?1 AND id=?2",
            rusqlite::params![self.project_id, aid],
            |r| r.get(0),
        )?;
        let provider = crate::provider_config::resolve_slot(
            &self.providers,
            slot.as_deref().unwrap_or("default"),
        );
        match provider {
            Some(provider) => Ok((slot, provider.clone())),
            None => {
                crate::diag::note(
                    crate::diag::CLASS_REJECT,
                    true,
                    Some(&self.project_id),
                    Some(aid),
                    self.active_run()?.as_ref().map(|run| run.id.as_str()),
                    None,
                    "turn_admission",
                    "provider_unavailable",
                    started,
                );
                Err(ApiError::NoProvider(slot.unwrap_or_default()))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_turn_agent_with_history(
        &self,
        aid: &str,
        input: &str,
        attachments: &[crate::trace::AttachRef],
        plan_first: bool,
        history: &[crate::provider::Message],
        resume: Option<&evaluation_resume::ActivationResume>,
        followup: bool,
        recovery_id: Option<&str>,
    ) -> Result<TurnOutcome, ApiError> {
        // reliability 06: resumed work retains its stored instance ID. Re-read
        // its current role only for templates; stale/deleted IDs cannot retarget.
        let current_role = self.instance_role(aid)?;
        let role = current_role.as_str();
        // R2-P5a routing seam（spec §4.1 唯一侵入面）：additive 首行分流——
        // internal_kernel 项目的新 turn 默认走 kernel；判别序与 typed
        // rejection 见 kernel_seam 模块头。legacy 路径零改动原路继续。
        match kernel_seam::classify_route(
            &self.db,
            &self.project_id,
            role,
            resume.is_some(),
            attachments.len(),
            // followup 只是编排链控制（是否续派下一位）不是 continuation
            // 载体——recovery/history 才是 legacy 状态机语义携带者。
            recovery_id.is_some() || !history.is_empty(),
        ) {
            kernel_seam::KernelRoute::Kernel => {
                return self.run_turn_kernel_admission(aid, input);
            }
            kernel_seam::KernelRoute::Reject(code) => {
                return Err(ApiError::KernelAdmission(code.into()));
            }
            kernel_seam::KernelRoute::Legacy => {
                // spec §4.1 line 188「反之亦然」：被判别进 legacy 的
                // admission（PM/resume/continuation 类或 off 路由），kernel
                // 侧非终态 turn 持有同 agent 同样 typed 拒绝——per-agent
                // 串行双向同律。**mode guard 移除（R2-FLIP 实证捕获）**：
                // flip off 不杀在飞 kernel turn（turn ownership freeze
                // §4.1/§6.5）——off 不等于 kernel 侧无持有，guard 使
                // flip-back 窗口同 agent 双侧并发成真洞（owner dogfood
                // 保险丝面）。off 项目 kernel_turns 恒空检查自然 vacuous，
                // 无条件读成本即零。
                if kernel_seam::kernel_inflight_only(&self.db, &self.project_id, aid) {
                    return Err(ApiError::KernelAdmission(format!(
                        "inflight_turn_exists:{aid}"
                    )));
                }
            }
        }
        // MR-02/MR-03: request nature is fixed before dispatch. Owner-started
        // top-level turns and every manual recovery are interactive (1 min);
        // follow-ups, stall retriggers and background continuations are
        // background (5 min). Agent identity and emitted text never change it.
        let top_level = self.turn_depth.load(Ordering::SeqCst) == 0;
        let _in_flight = InFlight::enter(&self.turn_depth);
        // 失速监视（票 01）：重触发回合记的是原指令，不是包了提示的入参。
        let retriggered = self.watch().retrigger_original.take();
        let interactive =
            recovery_id.is_some() || (top_level && resume.is_none() && retriggered.is_none());
        let instruction = retriggered.unwrap_or_else(|| input.to_string());
        let mode_input = (turn::prompt::source_mode(&instruction)
            && !turn::prompt::source_mode(input))
        .then(|| format!("/source {input}"));
        let input = mode_input.as_deref().unwrap_or(input);
        // 握手还在进行时，这一回合等它结束再拿工具清单。打开项目本身不等。
        self.ensure_mcp_for_turn();
        if let Ok(rid) = self.db.conn().query_row(
            "SELECT id FROM stage_runs
             WHERE project_id=?1 AND state='interrupted' LIMIT 1",
            [&self.project_id],
            |r| r.get::<_, String>(0),
        ) {
            return Err(ApiError::Interrupted(rid));
        }
        let run = self.active_run()?;
        let ctx = self.ctx_for(aid, run.as_ref().map(|r| r.id.clone()));
        let (slot, provider) = self.turn_provider(aid)?;
        let admitted_session = self.ensure_session_running(resume.is_some())?;
        // diagnostic-records 票 03：槽未绑 → resolve_slot 落 default 是正常回退，
        // 记 Debug 并说清哪个槽回退了。只在解析成功后记（没绑到任何东西是
        // NoProvider，不是回退）。
        let slot_name = slot.as_deref().unwrap_or("default").to_string();
        let started = std::time::Instant::now();
        // 子代理线程派遣要移动 provider——父回合解析出的就是子代理的模型
        // （票 04：同主对话模型，不开新槽）。Arc 克隆后注入 ctx。
        let mut ctx = ctx;
        ctx.hook_session = Some(admitted_session.session_id);
        if top_level && resume.is_none() {
            ctx.routed_owner_message =
                *self.owner_message.lock().unwrap_or_else(|e| e.into_inner());
        }
        ctx.wait.budget = self.request_budget(interactive);
        ctx.resume_from_turn_id = resume.map(|resume| resume.turn_id);
        ctx.activation_root_turn_id = resume.map(|resume| resume.root_turn_id);
        ctx.source_review_phase = resume.is_some_and(|resume| resume.source_reviewed);
        if let Some(resume) = resume {
            // I2/I3: same validated stable root, no stage scan or model todo text.
            // The turn kernel's subsequent begin is idempotent for this root.
            let key = crate::subagent::activation_key(&ctx);
            ctx.tasks.begin_activation(&key);
            ctx.tasks.restore_snapshot(&key, &resume.task_snapshot)?;
            for receipt in &resume.edit_receipts {
                let started = std::time::Instant::now();
                let restored = receipt.restore_edit_read(&ctx);
                crate::diag::note(
                    if restored {
                        crate::diag::CLASS_JUDGE
                    } else {
                        crate::diag::CLASS_REJECT
                    },
                    !restored,
                    Some(&self.project_id),
                    Some(aid),
                    ctx.stage_run_id.as_deref(),
                    Some(&receipt.action_id),
                    "activation_edit_proof",
                    if restored {
                        "confirmed_current_bytes"
                    } else {
                        "receipt_stale_or_missing_file"
                    },
                    started,
                );
            }
        }
        ctx.subagent_provider = Some(provider.clone());
        // Managed-followups ticket 03: the per-item stop reaches this
        // request's network wait through its model-request item.
        ctx.model_recovery = Some(Arc::new(model_recovery::TurnWaitItem {
            project_id: self.project_id.clone(),
            root: self.repo_root.canonicalize()?,
            agent_id: aid.to_string(),
            role: role.to_string(),
            run_id: ctx.stage_run_id.clone(),
            input: instruction.clone(),
            attachments: attachments.to_vec(),
            plan_first,
            activation_root: resume.map(|resume| resume.root_turn_id),
            existing: recovery_id.map(str::to_string),
        }));
        if crate::provider_config::fell_back_to_default(&self.providers, &slot_name) {
            crate::diag::slot_fallback(
                Some(&self.project_id),
                Some(aid),
                run.as_ref().map(|r| r.id.as_str()),
                "turn_dispatch",
                &slot_name,
                started,
            );
        }
        // e2e_live 活测实证：主回合曾恒传 vec![]——agent 不知道自己的
        // 职责/归属 globs/已授技能/本阶段 due kind，模型只能猜，产物
        // kind 不声明（落成 misc 不计交付）、写盘出归属线触发权限打转。
        // RoleDef 层补齐身份面；格式细节仍走技能（load_skill 自助取）。
        let mut turn_layers = Vec::new();
        if let Ok(def) = crate::roles::role_def(&self.db, &self.project_id, role) {
            // 模板英文（prompt-engineering 票 07 / ADR 0071）；职责是负责人写的
            // 内容，保持原语言。角色名、阶段名、kind 逐字引用——kind 按字面
            // 比对计交付，模型把它译成英文就不计数。
            let stage = run.as_ref().and_then(|r| {
                self.pack
                    .as_ref()
                    .and_then(|p| p.stages.get(r.seq as usize))
            });
            let text = turn::prompt::role_layer_text(
                role,
                &def.duty,
                &ctx.owned_globs,
                &def.skills,
                stage.map(|s| (s.name.as_str(), s.due.as_slice())),
            );
            turn_layers.push(turn::PromptLayer::new(turn::LayerLevel::RoleDef, text));
        }
        // 票 09：本回合新落的消息才算「说完的内容」。水位取在模型调用之前。
        let watermark = self.message_high_water()?;
        let fp_before = crate::stallwatch::fingerprint(&self.db, &self.project_id).ok();
        // 票 03：delta hook 锁跨整个回合——hook 一旦挂上，所有走
        // run_turn_opts 的入口（run_turn/dispatch/撞限放行）自动流式。
        let mut guard = self.delta_hook.lock().unwrap();
        let sink = guard.as_mut().map(|h| &mut **h as &mut turn::DeltaSink<'_>);
        let run = turn::run_turn_streaming_with_history(
            &self.db,
            provider.as_ref(),
            &self.registry,
            &ctx,
            turn_layers,
            input,
            attachments,
            plan_first,
            sink,
            history,
            resume.and_then(|resume| resume.model_continuation.as_ref()),
        );
        // 票 08：回合扫尾——本轮若落了带回放证据的待盖章提案,
        // 按包旋钮跑判定层。判定失败不挡回合（judge 是建议不是闸）。
        drop(guard);
        if let Some(backend) = crate::judge::backend_for(
            crate::judge::JudgeFacet::ProposalStamp,
            self.pack.as_ref(),
            &self.providers,
            slot.as_deref().unwrap_or("default"),
            Some(crate::judge::JudgeObs {
                db: &self.db,
                project_id: &self.project_id,
                repo_root: &self.repo_root,
            }),
        ) {
            if let Err(e) = crate::judge::sweep(
                &self.db,
                &self.project_id,
                &self.repo_root,
                backend.as_ref(),
            ) {
                log::warn!("judge sweep failed: {e}");
            }
        }
        // 失败的回合也落地：没有可见回复就是无回复的起点。记在续派之前，
        // 续派出去的下一位会覆盖成它自己的动静。
        self.stall_note_turn(aid, role, instruction.clone(), watermark, fp_before);
        // Reliability 13/23 regression: admission refused by the budget is a
        // known stop, not an unexplained silent model. Re-triggering cannot
        // create funds and used to produce a false stall card. A new owner
        // instruction/activation or explicit turn reopens the existing watch.
        if matches!(
            &run,
            Err(turn::TurnError::Provider(
                crate::provider::ProviderError::BudgetUnavailable
            ))
        ) {
            self.watch().status = crate::stallwatch::Status::Closed;
            crate::diag::note(
                crate::diag::CLASS_REJECT,
                true,
                Some(&self.project_id),
                Some(aid),
                ctx.stage_run_id.as_deref(),
                None,
                "stall",
                "budget_blocked",
                std::time::Instant::now(),
            );
        }

        if let Err(turn::TurnError::Provider(error)) = &run {
            let packet = model_recovery::TurnRecoveryPacket {
                root: self.repo_root.canonicalize()?,
                agent_id: aid.to_string(),
                role: role.to_string(),
                run_id: ctx.stage_run_id.clone(),
                origin_turn_id: model_recovery::origin_turn_id(&self.db, &self.project_id, aid)?,
                input: instruction.clone(),
                attachments: attachments.to_vec(),
                plan_first,
                partial_text: None,
            };
            // Ticket 03: the item the first network wait opened, if any.
            let waited = match recovery_id {
                Some(_) => None,
                None => crate::cards::queued_by_key(
                    &self.db,
                    &self.project_id,
                    &model_recovery::turn_request_key(packet.origin_turn_id),
                )?,
            };
            self.note_turn_model_failure(
                &packet,
                recovery_id.or(waited.as_deref()),
                error,
                &slot_name,
                provider.billing_model(),
            )?;
        }
        // Ticket 03: a request stopped while its first network wait was
        // visible leaves that item `stopped` (a retry's own item is handled
        // by run_recovered_turn).
        if recovery_id.is_none() && matches!(run, Ok(TurnOutcome::Interrupted)) {
            let origin = model_recovery::origin_turn_id(&self.db, &self.project_id, aid)?;
            if let Some(item) = crate::cards::queued_by_key(
                &self.db,
                &self.project_id,
                &model_recovery::turn_request_key(origin),
            )? {
                self.stop_turn_item(&item, aid, ctx.stage_run_id.as_deref())?;
            }
        }
        let outcome = match run {
            Ok(outcome) => outcome,
            Err(error) => {
                self.session_note("session_turn_error", self.session_turn_error(&error));
                return Err(error.into());
            }
        };
        // 票 09：说完且没有点名下一位，再走与负责人没点名时相同的下一手。
        // 续派失败不推翻已经说完的这一回合——否则脚本耗尽会让成功的回复变成错误。
        // 2026-09-28 evaluation issue 23: the persisted evaluation cursor owns
        // its next role. Automatic handoff here re-dispatched the stage lead
        // after a reviewer, hiding nested permission waits from that cursor.
        if followup && matches!(outcome, TurnOutcome::Finished) {
            if let Err(e) = self.continue_after_turn(aid, role, watermark) {
                log::warn!("continue after {role}: {e}");
            }
        }
        self.session_note("session_turn_outcome", self.session_turn_outcome(&outcome));
        Ok(outcome)
    }

    /// 快速通道派发（票 26）：负责人直接把任务派给一个已勾选角色，
    /// 不走阶段——产物/事件落同一 .hexagon/，stage_runs 不产生行。
    /// 休眠角色被点名即唤醒（会诊唤醒同款语义）；未勾选角色 → NoRole。
    pub fn dispatch(
        &self,
        role: &str,
        input: &str,
        attachments: &[crate::trace::AttachRef],
    ) -> Result<TurnOutcome, ApiError> {
        let aid = self.agent_by_role(role)?;
        self.dispatch_instance(&aid, input, attachments)
    }

    /// Explicit dispatch wakes only the selected instance, preserving the stage pointer.
    pub fn dispatch_instance(
        &self,
        aid: &str,
        input: &str,
        attachments: &[crate::trace::AttachRef],
    ) -> Result<TurnOutcome, ApiError> {
        self.dispatch_instance_with_followup(aid, input, attachments, true)
    }

    fn dispatch_instance_with_followup(
        &self,
        aid: &str,
        input: &str,
        attachments: &[crate::trace::AttachRef],
        followup: bool,
    ) -> Result<TurnOutcome, ApiError> {
        let role = self.instance_role(aid)?;
        if let Some(qid) = self.hold_for_recovery_choice(aid, input, attachments)? {
            return Ok(TurnOutcome::HeldForChoice(qid));
        }
        // reliability 07: unavailable model used to wake a sleeping instance and
        // record dispatch before failing. Prove dispatchability before mutation.
        let slot: Option<String> = self.db.conn().query_row(
            "SELECT model_slot FROM agents WHERE project_id=?1 AND id=?2",
            rusqlite::params![self.project_id, aid],
            |r| r.get(0),
        )?;
        let started = std::time::Instant::now();
        if crate::provider_config::resolve_slot(
            &self.providers,
            slot.as_deref().unwrap_or("default"),
        )
        .is_none()
        {
            crate::diag::note(
                crate::diag::CLASS_REJECT,
                true,
                Some(&self.project_id),
                Some(aid),
                None,
                None,
                "instance_dispatch",
                "provider_unavailable",
                started,
            );
            return Err(ApiError::NoProvider(slot.unwrap_or_default()));
        }
        let _session = self.ensure_session_running(false)?;
        let status: String =
            self.db
                .conn()
                .query_row("SELECT status FROM agents WHERE id=?1", [aid], |r| r.get(0))?;
        if status == "sleeping" {
            orchestra::write_agent_status(&self.db, &self.project_id, aid, false)?;
            self.db.append_event(
                &self.project_id,
                EventKind::AgentActivated,
                json!({"by": "dispatch"}),
                Some(aid),
                None,
            )?;
        }
        let run_id = self.active_run()?.map(|run| run.id);
        self.db.append_event(
            &self.project_id,
            EventKind::FastpathDispatched,
            json!({"role": role}),
            Some(aid),
            run_id.as_deref(),
        )?;
        // US15：动手前先发不阻塞方案消息，负责人有打断窗口
        self.run_turn_agent_with_history(aid, input, attachments, true, &[], None, followup, None)
    }

    /// Dispatch a persisted owner message after the desktop workbench queue drains.
    pub fn route_queued_owner(&self, message_id: i64) -> Result<UnnamedRoute, ApiError> {
        // MR-04: mark this owner instruction for the duration of routing.
        *self.owner_message.lock().unwrap_or_else(|e| e.into_inner()) = Some(message_id);
        let routed = self.route_queued_owner_inner(message_id);
        *self.owner_message.lock().unwrap_or_else(|e| e.into_inner()) = None;
        routed
    }

    fn route_queued_owner_inner(&self, message_id: i64) -> Result<UnnamedRoute, ApiError> {
        let (body, attachments, elements): (String, String, String) = self.db.conn().query_row(
            "SELECT body,attachments,element_refs FROM messages WHERE id=?1 AND project_id=?2 AND author='owner'",
            rusqlite::params![message_id, self.project_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let elements: Vec<crate::browser_elements::ElementRef> = serde_json::from_str(&elements)?;
        let attachments: Vec<crate::trace::AttachRef> = serde_json::from_str(&attachments)?;
        // 2026-10-01 live acceptance #16: a message already injected into QA
        // was queued again after handoff, overwriting accepted-stage artifacts.
        // Prefer owner-visible retry over silently repeating work across stages.
        // Steering currently sends text only; attachments still need full routing.
        let mut query = self.db.conn().prepare(
            "SELECT DISTINCT agent_id FROM events WHERE project_id=?1 AND kind='system' AND json_extract(payload,'$.kind')='steering_injected' AND json_extract(payload,'$.msg_id')=?2 AND agent_id IS NOT NULL",
        )?;
        // Issue13: typed page context, like images, needs full routing even when
        // the owner text was already injected into a running turn.
        let consumed = if attachments.is_empty() && elements.is_empty() {
            query
                .query_map(rusqlite::params![self.project_id, message_id], |r| {
                    r.get::<_, String>(0)
                })?
                .collect::<Result<Vec<_>, _>>()?
        } else {
            Vec::new()
        };
        if !consumed.is_empty() {
            crate::diag::note(
                crate::diag::CLASS_JUDGE,
                false,
                Some(&self.project_id),
                None,
                None,
                None,
                "owner_queue",
                "steering_already_injected",
                std::time::Instant::now(),
            );
        }
        self.route_body(
            "owner",
            None,
            &body,
            &attachments,
            &consumed,
            model_recovery::ChoiceOrigin {
                from_owner: true,
                source_message: Some(message_id),
                kickoff_lead: None,
                stall_investigation: false,
            },
        )
    }

    /// 负责人发言的下一手（票 08 / 票 09 / ADR 0065）。
    ///
    /// 点名在任何档位都直接派给被点名者，不经过「先不派活」。没点名时，
    /// 项目经理做一次封闭选择；卸掉项目经理后，流程包交给当前阶段激活名单
    /// 的第一位，快速通道交给通道角色。没有这样的角色时，工作台自己写说明。
    ///
    /// 不拨阶段指针、不改流程包激活名单、不改写激活简报——那些写者
    /// 仍是 `open_stage` / 回合内核。选中的角色可以不在当前阶段名单里，
    /// 唤醒走既有 [`Self::dispatch`]（改的是 `agents.status`，不是名单）。
    ///
    /// 角色说完且没有点名下一位时，[`Self::continue_after_turn`] 再进这同一条路。
    /// 角色点名和负责人点名都派活（ADR 0069，不再看自治秩）。
    pub fn route_unnamed_owner(
        &self,
        body: &str,
        attachments: &[crate::trace::AttachRef],
    ) -> Result<UnnamedRoute, ApiError> {
        self.route_body(
            "owner",
            None,
            body,
            attachments,
            &[],
            model_recovery::ChoiceOrigin {
                from_owner: true,
                ..Default::default()
            },
        )
    }

    fn route_body(
        &self,
        speaker: &str,
        speaker_id: Option<&str>,
        body: &str,
        attachments: &[crate::trace::AttachRef],
        consumed: &[String],
        origin: model_recovery::ChoiceOrigin,
    ) -> Result<UnnamedRoute, ApiError> {
        let from_owner = origin.from_owner;
        let source_message = origin.source_message;
        if from_owner {
            if let Some(cmd) = crate::commands::parse_command(body) {
                // diagnostic-records 票 02：整句是指令 → 不进路由，也是一支「没派」。
                crate::diag::note(
                    "判定",
                    false,
                    Some(&self.project_id),
                    None,
                    None,
                    None,
                    "route",
                    &format!("command:{}", command_name(&cmd)),
                    std::time::Instant::now(),
                );
                return Ok(UnnamedRoute::Skipped);
            }
        }
        let roster = self.roster()?;
        // reliability 07: explicit instance tokens are authoritative even when
        // stale. Never ignore a deleted token and fall through to another agent.
        let explicit: Vec<(String, String)> = crate::commands::parse_tokens(body)
            .into_iter()
            .filter_map(|t| match t {
                crate::trace::MessageToken::Mention { agent_role } => agent_role
                    .strip_suffix(']')
                    .and_then(|t| t.rsplit_once('['))
                    .map(|(role, id)| (role.to_string(), id.to_string())),
                _ => None,
            })
            .collect();
        if !explicit.is_empty() {
            // Validate the entire selection before starting any side effect.
            for (role, id) in &explicit {
                let started = std::time::Instant::now();
                let valid = self.instance_role(id)? == *role;
                crate::diag::note(
                    if valid {
                        crate::diag::CLASS_JUDGE
                    } else {
                        crate::diag::CLASS_REJECT
                    },
                    !valid,
                    Some(&self.project_id),
                    Some(id),
                    None,
                    None,
                    "instance_mention",
                    if valid {
                        "exact_instance"
                    } else {
                        "role_changed"
                    },
                    started,
                );
                if !valid {
                    return Err(ApiError::BadInput("instance mention role changed".into()));
                }
            }
            let mut dispatched = std::collections::HashSet::new();
            for (_, id) in &explicit {
                if Some(id.as_str()) != speaker_id
                    && !consumed.contains(id)
                    && dispatched.insert(id.clone())
                {
                    self.dispatch_instance(id, body, attachments)?;
                }
            }
        }
        let mentions: Vec<_> = roster_mentions(body, &roster, speaker)
            .into_iter()
            .filter(|role| !explicit.iter().any(|(r, _)| r == role))
            .collect();
        if mentions.is_empty() && !explicit.is_empty() {
            return Ok(UnnamedRoute::Mentioned {
                roles: explicit.into_iter().map(|(r, _)| r).collect(),
            });
        }
        if !mentions.is_empty() {
            // 负责人的点名不进封闭选择，所以也没有「先不派活」这一项。
            let started = std::time::Instant::now();
            if !crate::pm_route::mention_wakes(from_owner) {
                // diagnostic-records 票 02：提到了但没派也要看得出点的是谁。
                crate::diag::note(
                    "判定",
                    false,
                    Some(&self.project_id),
                    None,
                    None,
                    None,
                    "mention",
                    &format!("held:{}", mentions.join(",")),
                    started,
                );
                return Ok(UnnamedRoute::KeptInChat { roles: mentions });
            }
            // diagnostic-records 票 02：原因码带派给谁（dispatch:角色），
            // 只写角色名不写正文。
            crate::diag::note(
                "判定",
                false,
                Some(&self.project_id),
                None,
                None,
                None,
                "mention",
                &format!("dispatch:{}", mentions.join(",")),
                started,
            );
            for role in &mentions {
                let candidates = self.role_instances(role)?;
                // Only this exact, unambiguous recipient consumed the message.
                // Mentions of another role/instance must remain dispatchable.
                if candidates.len() == 1 && consumed.contains(&candidates[0].0) {
                    continue;
                }
                if matches!(self.agent_by_role(role), Err(ApiError::AmbiguousRole(_))) {
                    if candidates.is_empty() {
                        return Err(ApiError::NoProvider(role.clone()));
                    }
                    if roster.iter().any(|r| r == crate::pm_route::PM_ROLE) {
                        let result = self.closed_choice(
                            speaker,
                            body,
                            attachments,
                            &roster,
                            Some(&candidates),
                            model_recovery::ChoiceOrigin {
                                from_owner,
                                source_message,
                                kickoff_lead: None,
                                stall_investigation: false,
                            },
                        )?;
                        if !matches!(result, UnnamedRoute::Dispatched { .. }) {
                            return Ok(result);
                        }
                    } else {
                        let names = candidates
                            .iter()
                            .map(|(id, r)| format!("@{r}[{id}]"))
                            .collect::<Vec<_>>()
                            .join(" ");
                        crate::diag::note(
                            crate::diag::CLASS_JUDGE,
                            false,
                            Some(&self.project_id),
                            None,
                            None,
                            None,
                            "instance_mention",
                            "owner_selection_required",
                            started,
                        );
                        let note = crate::owner_text::choose_instance(&names);
                        self.db.append_message(
                            &self.project_id,
                            crate::pm_route::WORKBENCH_AUTHOR,
                            &note,
                            &[],
                            &[],
                            None,
                            self.active_run()?.as_ref().map(|r| r.id.as_str()),
                        )?;
                        return Ok(UnnamedRoute::Noted);
                    }
                } else {
                    self.dispatch(role, body, attachments)?;
                }
            }
            return Ok(UnnamedRoute::Mentioned { roles: mentions });
        }
        if !consumed.is_empty() {
            return Ok(UnnamedRoute::Skipped);
        }
        // 建档后 stage_runs 为空（pending 只是读模型）。负责人没点名的开场白
        // 若直接做选择，局面是「没有进行中的阶段」，模型回先不派活，时间线上
        // 没有角色回复，接着失速收场（owner 2026-09-25：让我们开始吧）。
        // 先打开第一阶段，选择仍先不派活时交给该阶段激活名单的第一位。
        let kickoff = self.maybe_open_first_stage(from_owner)?;
        if roster.iter().any(|r| r == crate::pm_route::PM_ROLE) {
            let route = self.closed_choice(
                speaker,
                body,
                attachments,
                &roster,
                None,
                model_recovery::ChoiceOrigin {
                    from_owner,
                    source_message,
                    kickoff_lead: kickoff.then(|| self.kickoff_lead(&roster)).flatten(),
                    stall_investigation: false,
                },
            )?;
            // ADR 0074：正常派活时的「先不派活」仍是空转信号。调查里的先不派活
            // 不走这里（stall_investigate 直调 closed_choice 并就地收场）。
            if matches!(route, UnnamedRoute::Held { .. }) {
                self.stall_note_held(from_owner.then_some(body));
            }
            return Ok(route);
        }
        let handoff = std::time::Instant::now();
        match self.handoff_instance(&roster)? {
            Some((aid, role)) if Some(aid.as_str()) != speaker_id => {
                crate::diag::note(
                    crate::diag::CLASS_JUDGE,
                    false,
                    Some(&self.project_id),
                    None,
                    None,
                    None,
                    "route",
                    &format!("handoff:{role}"),
                    handoff,
                );
                self.dispatch_instance(&aid, body, attachments)?;
                Ok(UnnamedRoute::Dispatched {
                    role,
                    via: "fallback".into(),
                })
            }
            // 接话人就是刚说完的这位。再派一次不是下一位，是把同一回合再跑一遍。
            // 代价：再派 = 无人值守对着同一个人循环（false continue）；
            // 停 = 这一位已经接过话（false stop）。偏向停。出处：票 09。
            Some((_aid, role)) => {
                crate::diag::note(
                    crate::diag::CLASS_JUDGE,
                    false,
                    Some(&self.project_id),
                    None,
                    None,
                    None,
                    "route",
                    &format!("same_speaker:{role}"),
                    handoff,
                );
                Ok(UnnamedRoute::Skipped)
            }
            None => {
                crate::diag::note(
                    crate::diag::CLASS_JUDGE,
                    false,
                    Some(&self.project_id),
                    None,
                    None,
                    None,
                    "route",
                    "no_receiver",
                    handoff,
                );
                self.write_no_receiver_note()?;
                Ok(UnnamedRoute::Noted)
            }
        }
    }

    fn closed_choice(
        &self,
        speaker: &str,
        body: &str,
        attachments: &[crate::trace::AttachRef],
        roster: &[String],
        instances: Option<&[(String, String)]>,
        origin: model_recovery::ChoiceOrigin,
    ) -> Result<UnnamedRoute, ApiError> {
        let from_owner = origin.from_owner;
        let _in_flight = InFlight::enter(&self.turn_depth);
        let pm_id = self.agent_by_role(crate::pm_route::PM_ROLE)?;
        let decision_slot: Option<String> = self.db.conn().query_row(
            "SELECT decision_slot FROM agents WHERE id=?1",
            [&pm_id],
            |r| r.get(0),
        )?;
        let model_slot: Option<String> = self.db.conn().query_row(
            "SELECT model_slot FROM agents WHERE id=?1",
            [&pm_id],
            |r| r.get(0),
        )?;
        let decision_slot = decision_slot.filter(|s| !s.trim().is_empty());
        // 配了决策槽就精确取这个槽，不走 resolve_slot 的 default 回退——
        // 回退会让决策调用和主对话合成同一个供应商（CONTEXT「模型槽」Avoid）。
        // 槽名写了但没注册 → NoProvider，不假装没配。
        let (provider, slot_name, via) = if let Some(slot) = decision_slot {
            (self.providers.get(&slot).cloned(), slot, "decision")
        } else {
            let started = std::time::Instant::now();
            crate::diag::note(
                "槽位",
                false,
                Some(&self.project_id),
                Some(&pm_id),
                None,
                None,
                "pm_route",
                "fallback_chat",
                started,
            );
            let slot = model_slot.unwrap_or_else(|| "default".into());
            let started = std::time::Instant::now();
            let p = crate::provider_config::resolve_slot(&self.providers, &slot).cloned();
            // diagnostic-records 票 03：主对话槽也没绑，落到了 default。
            if crate::provider_config::fell_back_to_default(&self.providers, &slot) {
                crate::diag::slot_fallback(
                    Some(&self.project_id),
                    Some(&pm_id),
                    None,
                    "pm_route",
                    &slot,
                    started,
                );
            }
            (p, slot, "chat")
        };
        let run = self.active_run()?;
        let stage_name = run.as_ref().map(|r| r.stage_name.clone());
        let activation = run
            .as_ref()
            .and_then(|r| {
                self.pack
                    .as_ref()
                    .and_then(|p| p.stages.get(r.seq as usize).map(|s| s.roles.clone()))
            })
            .unwrap_or_default();
        let speaker_label = if from_owner { "The owner" } else { speaker };
        // 不能派给自己。2026-09-24：名单里有项目经理时，他选了自己并开出写盘回合。
        // 进度不靠他写文档，阶段、产物和待决卡已经看得见。
        let choosable: Vec<String> = match instances {
            Some(instances) => instances.iter().map(|(id, _)| id.clone()).collect(),
            None => roster
                .iter()
                .filter(|r| r.as_str() != crate::pm_route::PM_ROLE)
                .cloned()
                .collect(),
        };
        let prompt = crate::pm_route::choice_prompt(
            stage_name.as_deref(),
            &activation,
            &choosable,
            speaker_label,
            body,
        );
        let prompt = if let Some(instances) = instances {
            format!(
                "Select exactly one agent instance ID from this list: {instances:?}. Return only its ID, no tools or HOLD. The owner named this role: {body}"
            )
        } else {
            prompt
        };
        let req = crate::pm_route::choice_request(&slot_name, &prompt);
        let use_jev = provider.as_ref().is_some_and(|p| p.uses_decision_api());
        let run_id = run.as_ref().map(|r| r.id.as_str());
        // 选择也是一次模型派发：信封在调用前落，用量在成功后记到项目经理头上。
        // 不走 run_turn——那会把选择写成聊天回复。
        let trace_id = self.db.append_event(
            &self.project_id,
            EventKind::System,
            turn::request_envelope(0, &req, &req.messages, &[]),
            Some(&pm_id),
            run_id,
        )?;
        let packet = model_recovery::ChoicePacket {
            root: self.repo_root.canonicalize()?,
            pm_id,
            run_id: run.as_ref().map(|r| r.id.clone()),
            speaker: speaker.to_string(),
            body: body.to_string(),
            attachments: attachments.to_vec(),
            roster: roster.to_vec(),
            instances: instances.map(<[_]>::to_vec),
            request: req,
            stage_name,
            activation,
            choosable,
            use_jev,
            slot_name,
            via: via.to_string(),
            origin_trace_id: trace_id,
            origin,
        };
        if packet.origin.stall_investigation {
            let provider =
                provider.ok_or_else(|| ApiError::NoProvider(packet.slot_name.clone()))?;
            return self.execute_stall_choice(&packet, provider);
        }
        let Some(provider) = provider else {
            let error = crate::provider::ProviderError::Unsupported("provider unavailable".into());
            self.save_pm_failure(&packet, None, None, &error, None)?;
            return Err(ApiError::NoProvider(packet.slot_name));
        };
        self.execute_saved_pm_choice(&packet, provider, None)
    }

    /// 没有进行中的阶段时，负责人的下一句话打开流程的第一阶段。
    /// 已经开过、快速通道、或这一句来自角色续派，都不动指针。
    fn maybe_open_first_stage(&self, from_owner: bool) -> Result<bool, ApiError> {
        if !from_owner || self.active_run()?.is_some() {
            return Ok(false);
        }
        let Some(pack) = &self.pack else {
            return Ok(false);
        };
        if pack.stages.is_empty() {
            return Ok(false);
        }
        let opened = self.open_stage(0)?;
        Ok(!opened.skipped)
    }

    /// 刚打开的阶段里，花名册上的第一位。项目经理不接这手。
    fn kickoff_lead(&self, roster: &[String]) -> Option<String> {
        let stage = self.pack.as_ref()?.stages.first()?;
        stage
            .roles
            .iter()
            .find(|role| {
                role.as_str() != crate::pm_route::PM_ROLE && roster.iter().any(|r| r == *role)
            })
            .cloned()
    }

    /// 角色回合正常说完之后的下一手。链上限见 [`DISPATCH_CHAIN_CAP`]。
    fn continue_after_turn(
        &self,
        aid: &str,
        role: &str,
        watermark: i64,
    ) -> Result<UnnamedRoute, ApiError> {
        let Some(_guard) = ChainGuard::enter() else {
            log::warn!("dispatch chain stopped at {DISPATCH_CHAIN_CAP} after {role}");
            return Ok(UnnamedRoute::Skipped);
        };
        // Live acceptance 2026-10-01: routing alone kept redispatching finished
        // roles forever. Reuse the authoritative evidence/stamp gate before
        // choosing another role; a model saying "done" never grants approval.
        // Evaluation turns opt out of this handoff because their cursor owns it.
        let mut quality_failures = Vec::new();
        if self.pack.is_some() && self.active_run()?.is_some() {
            let started = std::time::Instant::now();
            let action = self.advance()?;
            let waiting = matches!(
                action,
                orchestra::StageAction::AwaitingStamp { .. }
                    | orchestra::StageAction::WaitingStamp { .. }
                    | orchestra::StageAction::PackFinished
            );
            crate::diag::note(
                crate::diag::CLASS_JUDGE,
                false,
                Some(&self.project_id),
                Some(aid),
                self.active_run()?.as_ref().map(|run| run.id.as_str()),
                None,
                "stage_handoff",
                if waiting {
                    "await_owner_or_finished"
                } else {
                    "continue"
                },
                started,
            );
            if waiting {
                return Ok(UnnamedRoute::Skipped);
            }
            if let Some(evidence) = self.stage_evidence()? {
                for check in evidence.checks {
                    if !evidence.missing.contains(&format!("check:{}", check.cmd)) {
                        continue;
                    }
                    if let Some(quality) = check.quality {
                        quality_failures.push(json!({"category":quality.category,"reason":quality.reason,
                            "event_id":check.event_id,"baseline_ms":quality.baseline_ms,"measured_ms":quality.measured_ms}));
                    }
                }
            }
        }
        let text = self.text_since(aid, watermark)?;
        let replied = !text.trim().is_empty();
        let mut body = if !replied {
            "（没有可见回复）".to_string()
        } else {
            text
        };
        // Ticket04: the coordinator receives host evidence, not an agent's
        // self-reported success. Missing runners need a declared check or an
        // explicit owner exception; regression needs repair and same-runner retest.
        if !quality_failures.is_empty() {
            body.push_str("\n[Host quality gate: delivery remains blocked. Diagnose and delegate repairs/retests; missing configuration requires an owner decision. Evidence: ");
            body.push_str(&serde_json::to_string(&quality_failures)?);
            body.push(']');
        }
        let route = self.route_body(
            role,
            Some(aid),
            &body,
            &[],
            &[],
            model_recovery::ChoiceOrigin::default(),
        )?;
        // QA 2026-10-01/06: a successful one-off observation + PM HOLD was
        // replayed after 60s both after completion and before kickoff.
        // Require positive completed/never-started evidence, not absence of an
        // active run; running/historical unfinished stages keep their rescue.
        let workflow_idle = self.pack.is_some()
            && crate::stallwatch::supplemental_workflow_idle(&self.db, &self.project_id)?;
        if workflow_idle && matches!(route, UnnamedRoute::Held { .. }) {
            let started = std::time::Instant::now();
            let new_owner: bool = self.db.conn().query_row(
                "SELECT EXISTS(SELECT 1 FROM messages WHERE project_id=?1 AND author='owner' AND id>?2)",
                rusqlite::params![self.project_id, watermark], |row| row.get(0),
            )?;
            let tool_failed: bool = self.db.conn().query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE project_id=?1 AND agent_id=?2
                 AND kind='tool_result' AND id>COALESCE((SELECT MAX(id) FROM events
                    WHERE project_id=?1 AND agent_id=?2 AND kind='turn_started'),0)
                 AND (json_extract(payload,'$.ok')=0 OR json_extract(payload,'$.state')='unknown'))",
                rusqlite::params![self.project_id, aid], |row| row.get(0),
            )?;
            let outstanding = crate::stallwatch::owner_waits(&self.db, &self.project_id)?
                || self.tasks.project_unfinished(&self.db, &self.project_id)?
                || new_owner
                || tool_failed;
            let settled =
                crate::stallwatch::supplemental_settled(workflow_idle, replied, true, outstanding);
            if settled {
                self.watch().status = crate::stallwatch::Status::Closed;
            }
            crate::diag::note(
                crate::diag::CLASS_JUDGE,
                false,
                Some(&self.project_id),
                Some(aid),
                None,
                None,
                "stall_supplemental",
                if settled {
                    if crate::stallwatch::pack_finished(&self.db, &self.project_id)? {
                        "completed_pack_reply_held"
                    } else {
                        "unstarted_pack_reply_held"
                    }
                } else {
                    "unfinished_or_silent"
                },
                started,
            );
        }
        Ok(route)
    }

    fn message_high_water(&self) -> Result<i64, ApiError> {
        Ok(self.db.conn().query_row(
            "SELECT COALESCE(MAX(id), 0) FROM messages WHERE project_id=?1",
            [&self.project_id],
            |r| r.get(0),
        )?)
    }

    fn text_since(&self, author: &str, after_id: i64) -> Result<String, ApiError> {
        let mut st = self.db.conn().prepare(
            "SELECT body FROM messages
             WHERE project_id=?1 AND author=?2 AND id>?3
             ORDER BY id",
        )?;
        let rows = st.query_map(rusqlite::params![self.project_id, author, after_id], |r| {
            r.get::<_, String>(0)
        })?;
        let mut parts = Vec::new();
        for row in rows {
            let body = row?;
            if !body.is_empty() {
                parts.push(body);
            }
        }
        Ok(parts.join("\n"))
    }

    fn role_instances(&self, role: &str) -> Result<Vec<(String, String)>, ApiError> {
        let mut st = self.db.conn().prepare("SELECT id, role, model_slot FROM agents WHERE project_id=?1 AND role=?2 AND removed_at IS NULL ORDER BY created_at,id")?;
        let rows = st
            .query_map(rusqlite::params![self.project_id, role], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .filter(|(_, _, slot)| {
                crate::provider_config::resolve_slot(
                    &self.providers,
                    slot.as_deref().unwrap_or("default"),
                )
                .is_some()
            })
            .map(|(id, role, _)| (id, role))
            .collect())
    }

    fn roster(&self) -> Result<Vec<String>, ApiError> {
        let mut st = self.db.conn().prepare(
            "SELECT role FROM agents WHERE project_id=?1 AND removed_at IS NULL ORDER BY id",
        )?;
        let rows = st.query_map([&self.project_id], |r| r.get(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// 卸掉项目经理之后的接话人。快速通道是通道角色；流程包是当前阶段
    /// 激活名单的第一位，而且这人必须还在花名册里。没有则 `None`。
    fn handoff_instance(&self, roster: &[String]) -> Result<Option<(String, String)>, ApiError> {
        let (mode, fast_id): (String, Option<String>) = self.db.conn().query_row(
            "SELECT mode, fastpath_agent_id FROM projects WHERE id=?1",
            [&self.project_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if mode == "fastpath" {
            let Some(id) = fast_id.filter(|s| !s.trim().is_empty()) else {
                return Ok(None);
            };
            let role: Option<String> = self
                .db
                .conn()
                .query_row(
                    "SELECT role FROM agents WHERE project_id=?1 AND id=?2",
                    rusqlite::params![self.project_id, id],
                    |r| r.get(0),
                )
                .ok();
            return Ok(role
                .filter(|r| roster.iter().any(|x| x == r))
                .map(|role| (id, role)));
        }
        let Some(run) = self.active_run()? else {
            return Ok(None);
        };
        let Some(pack) = self.pack.as_ref() else {
            return Ok(None);
        };
        let Some(stage) = pack.stages.get(run.seq as usize) else {
            return Ok(None);
        };
        let Some(first) = stage.roles.first() else {
            return Ok(None);
        };
        if roster.iter().any(|r| r == first) {
            Ok(Some((self.agent_by_role(first)?, first.clone())))
        } else {
            Ok(None)
        }
    }

    fn write_no_receiver_note(&self) -> Result<(), ApiError> {
        let run = self.active_run()?;
        self.db.append_message(
            &self.project_id,
            crate::pm_route::WORKBENCH_AUTHOR,
            crate::pm_route::no_receiver_note(),
            &[],
            &[],
            None,
            run.as_ref().map(|r| r.id.as_str()),
        )?;
        Ok(())
    }

    /// 升级为流程包（票 26）：不换目录——钉包副本 + mode='pack' + PackUpgraded 事件。
    /// 已在 pack 模式视为换包重钉，同样允许。
    pub fn upgrade_to_pack(&mut self, pack: PackDef) -> Result<(), ApiError> {
        pack.pin(&self.repo_root)?;
        self.db.conn().execute(
            "UPDATE projects SET mode='pack', pack_name=?1, pack_copy_version=?2 WHERE id=?3",
            rusqlite::params![pack.name, pack.version as i64, self.project_id],
        )?;
        self.db.append_event(
            &self.project_id,
            EventKind::PackUpgraded,
            json!({"pack": pack.name, "version": pack.version}),
            None,
            None,
        )?;
        self.pack = Some(pack);
        Ok(())
    }

    /// 当前激活阶段所有 active Agent 各跑一回合。
    pub fn run_all_active(&self, input: &str) -> Result<Vec<(String, TurnOutcome)>, ApiError> {
        let instances: Vec<(String, String)> = {
            let mut st = self.db.conn().prepare(
                "SELECT id, role FROM agents WHERE project_id=?1 AND status='active' AND removed_at IS NULL ORDER BY created_at, id")?;
            let rows = st
                .query_map([&self.project_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            rows
        };
        let mut out = Vec::new();
        for (aid, role) in instances {
            out.push((role.clone(), self.run_turn_agent(&aid, input, &[], false)?));
        }
        Ok(out)
    }

    pub fn open_stage(&self, seq: usize) -> Result<OpenStageOutcome, ApiError> {
        let pack = self.pack()?;
        let (rid, skipped) = orchestra::open_stage(&self.db, &self.project_id, pack, seq)?;
        Ok(OpenStageOutcome {
            run_id: rid,
            skipped,
        })
    }

    pub fn advance(&self) -> Result<orchestra::StageAction, ApiError> {
        orchestra::run_quality_checks(&self.db, &self.project_id, &self.repo_root, self.pack()?)?;
        Ok(orchestra::advance(
            &self.db,
            &self.project_id,
            self.pack()?,
        )?)
    }
    pub fn request_acceptance_exception(
        &self,
        expected: &str,
    ) -> Result<orchestra::ExceptionRequest, ApiError> {
        Ok(orchestra::request_acceptance_exception(
            &self.db,
            &self.project_id,
            self.pack()?,
            expected,
        )?)
    }
    pub fn confirm_performance_baseline(
        &self,
        measurement: i64,
        expected: &str,
        reason: &str,
    ) -> Result<orchestra::PerformanceBaselineConfirmation, ApiError> {
        Ok(orchestra::confirm_performance_baseline(
            &self.db,
            &self.project_id,
            self.pack()?,
            measurement,
            expected,
            reason,
        )?)
    }
    pub fn quality_configuration(&self) -> Result<orchestra::QualityConfiguration, ApiError> {
        Ok(orchestra::quality_configuration(
            &self.db,
            &self.project_id,
            self.pack()?,
        )?)
    }
    pub fn cancel_quality_revalidation(&self, question: &str) -> Result<(), ApiError> {
        Ok(orchestra::cancel_quality_revalidation(
            &self.db,
            &self.project_id,
            question,
        )?)
    }
    pub fn confirm_quality_revalidation(
        &self,
        question: &str,
        expected: &str,
    ) -> Result<orchestra::StageAction, ApiError> {
        Ok(orchestra::confirm_quality_revalidation(
            &self.db,
            &self.project_id,
            self.pack()?,
            question,
            expected,
        )?)
    }
    pub fn update_quality_commands(
        &self,
        seq: usize,
        expected: &str,
        commands: &std::collections::BTreeMap<orchestra::QualityCategory, String>,
    ) -> Result<orchestra::QualityConfiguration, ApiError> {
        Ok(orchestra::update_quality_commands(
            &self.db,
            &self.project_id,
            self.pack()?,
            seq,
            expected,
            commands,
        )?)
    }
    pub fn accept_delivery_exception(
        &self,
        question: &str,
        expected: &str,
        selected: &[orchestra::ExceptionRequirement],
        reason: &str,
    ) -> Result<orchestra::ExceptionAcceptance, ApiError> {
        Ok(orchestra::accept_delivery_exception(
            &self.db,
            &self.project_id,
            self.pack()?,
            question,
            expected,
            selected,
            reason,
        )?)
    }
    pub fn stage_evidence(&self) -> Result<Option<orchestra::StageEvidence>, ApiError> {
        Ok(orchestra::stage_evidence(
            &self.db,
            &self.project_id,
            self.pack()?,
        )?)
    }
    pub fn run_checks(&self) -> Result<orchestra::CheckOutcome, ApiError> {
        let r = orchestra::run_checks(&self.db, &self.project_id, &self.repo_root, self.pack()?)?;
        Ok(orchestra::CheckOutcome { results: r })
    }
    pub fn stamp(&self) -> Result<orchestra::StageAction, ApiError> {
        Ok(orchestra::stamp(&self.db, &self.project_id, self.pack()?)?)
    }

    /// Reliability 19: legacy kind-only decisions cannot authorize delivery.
    pub fn skip_review(&self, _artifact_kind: &str) -> Result<(), ApiError> {
        Err(orchestra::OrchError::InvalidAcceptanceException.into())
    }

    pub fn cancel_acceptance_exception(&self, question: &str) -> Result<(), ApiError> {
        Ok(orchestra::cancel_acceptance_exception(
            &self.db,
            &self.project_id,
            question,
        )?)
    }

    pub fn rewind(&self, to_seq: usize) -> Result<orchestra::StageAction, ApiError> {
        Ok(orchestra::rewind(
            &self.db,
            &self.project_id,
            self.pack()?,
            to_seq,
        )?)
    }
    pub fn skip(&self) -> Result<orchestra::StageAction, ApiError> {
        Ok(orchestra::skip(&self.db, &self.project_id, self.pack()?)?)
    }

    /// Resume the exact interrupted activation. Preflight its observations before
    /// unlocking: an unknown effect must keep its recovery/reconciliation boundary.
    pub fn recover_run(&self, run_id: &str) -> Result<TurnOutcome, ApiError> {
        let agent = orchestra::recovery_agent(&self.db, &self.project_id, run_id)?;
        let resume = agent
            .as_deref()
            .map(|aid| {
                self.instance_role(aid)?;
                let resume = self.activation_resume(aid, Some(run_id), None)?;
                self.turn_provider(aid)?;
                Ok::<_, ApiError>(resume)
            })
            .transpose()?;
        orchestra::recover_run_by(&self.db, &self.project_id, run_id, &self.decider())?;
        if let (Some(aid), Some(resume)) = (agent, resume) {
            let outcome = self.run_turn_agent_with_history(
                &aid,
                &resume.instruction,
                &[],
                false,
                &resume.history,
                Some(&resume),
                true,
                None,
            )?;
            // Preserve the recovery caller's failure contract. The turn seam
            // already persisted the SessionHost transition; returning success
            // here would hide a failed continuation from Tauri/tests.
            if matches!(
                outcome,
                TurnOutcome::Failed(_) | TurnOutcome::Truncated | TurnOutcome::Suspended
            ) {
                return Err(ApiError::BadInput(format!(
                    "recovery continuation did not complete: {outcome:?}"
                )));
            }
            return Ok(outcome);
        }
        Ok(TurnOutcome::SkippedSleeping)
    }

    /// Continue the exact activation identified by the SessionHost's current
    /// turn event. The event carries the original agent/run identity; no new
    /// instruction or session is manufactured from trigger metadata.
    pub fn continue_session_trigger(&self) -> Result<TurnOutcome, ApiError> {
        self.validate_session_worktree()?;
        let session = crate::session_host::current(&self.db, &self.project_id)?
            .ok_or_else(|| crate::session_host::SessionError::NotFound(self.project_id.clone()))?;
        let turn_id = session
            .current_turn_id
            .as_deref()
            .ok_or_else(|| ApiError::BadInput("session has no recoverable turn".into()))?
            .parse::<i64>()
            .map_err(|_| ApiError::BadInput("session turn identity is not recoverable".into()))?;
        let row: Option<(String, Option<String>)> = self
            .db
            .conn()
            .query_row(
                "SELECT agent_id,stage_run_id FROM events WHERE project_id=?1 AND id=?2 AND kind='turn_started'",
                rusqlite::params![self.project_id, turn_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let (aid, run_id) =
            row.ok_or_else(|| ApiError::BadInput("recoverable turn event missing".into()))?;
        let resume = self.activation_resume(&aid, run_id.as_deref(), Some(turn_id))?;
        self.run_activation_continuation(&aid, run_id.as_deref(), &resume)
    }

    /// Consume and continue one trigger through the core owner seam. The shell
    /// only supplies the trigger id; binding, permission recheck, pause
    /// admission and activation identity stay in this facade.
    pub fn continue_session_trigger_once(
        &self,
        trigger_id: &str,
    ) -> Result<crate::session_host::OneTimeTrigger, ApiError> {
        self.validate_session_worktree()?;
        let session = crate::session_host::current(&self.db, &self.project_id)?
            .ok_or_else(|| crate::session_host::SessionError::NotFound(self.project_id.clone()))?;
        let trigger = crate::session_host::list_triggers(&self.db, &session.session_id)?
            .into_iter()
            .find(|trigger| trigger.trigger_id == trigger_id)
            .ok_or_else(|| crate::session_host::SessionError::NotFound(trigger_id.to_owned()))?;
        if trigger.state == crate::session_host::OneTimeTriggerState::Consumed {
            return Ok(trigger);
        }
        if matches!(
            session.status,
            crate::session_host::SessionStatus::Completed
                | crate::session_host::SessionStatus::Failed
        ) {
            return Err(crate::session_host::SessionError::InvalidTransition {
                from: session.status,
                action: "trigger_continue",
                code: "terminal_session",
            }
            .into());
        }
        let proof = self.recheck_session_permissions_for("trigger_consume")?;
        let consumed = crate::session_host::consume_once(
            &self.db,
            &session.session_id,
            &session.project_root,
            &session.baseline,
            trigger_id,
            proof,
        )?;
        if session.status == crate::session_host::SessionStatus::Paused {
            let resume_proof = self.recheck_session_permissions_for("resume")?;
            crate::session_host::resume(
                &self.db,
                &session.session_id,
                &session.project_root,
                &session.baseline,
                0,
                resume_proof,
            )?;
            // A paused host was stopped by the owner or the window-close
            // boundary, which also paused orchestration. The trigger is the
            // owner's earlier explicit "continue later", so lift that pause
            // here; otherwise the turn stops at its first pause check and the
            // trigger is consumed without continuing (Wayfinder-07 A).
            if orchestra::is_paused(&self.db, &self.project_id)? {
                orchestra::resume(&self.db, &self.project_id)?;
            }
        }
        let admitted_status =
            crate::session_host::current(&self.db, &self.project_id)?.map(|current| current.status);
        match self.continue_session_trigger() {
            Ok(TurnOutcome::Failed(_) | TurnOutcome::Truncated | TurnOutcome::Suspended) => Err(
                ApiError::BadInput("trigger continuation did not complete".into()),
            ),
            Ok(_) => Ok(consumed),
            Err(error) => {
                // The turn seam already records provider/runtime failures. If
                // activation validation failed before a turn was admitted,
                // make that failure visible once here.
                if let Some(current) = crate::session_host::current(&self.db, &self.project_id)? {
                    if matches!(
                        current.status,
                        crate::session_host::SessionStatus::Running
                            | crate::session_host::SessionStatus::Reconnecting
                    ) && Some(current.status) == admitted_status
                    {
                        self.session_runtime_failed()?;
                    }
                }
                Err(error)
            }
        }
    }

    /// Existing managed/stall beat hook for live-host due triggers. Reopening
    /// only marks scheduled rows expired, so this consumes only rows that this
    /// live beat just expired; an exited app therefore still requires Continue.
    /// `Paused` is included: on macOS a window close pauses while the process
    /// lives on, and the owner's trigger is what should wake it (Wayfinder-07
    /// Addendum A, 2026-10-12). Rejected: skipping paused hosts, which made a
    /// close-then-wait trigger expire silently on the next reopen.
    pub fn session_trigger_beat(&self) -> Result<(), ApiError> {
        let Some(session) = crate::session_host::current(&self.db, &self.project_id)? else {
            return Ok(());
        };
        if !matches!(
            session.status,
            crate::session_host::SessionStatus::Running
                | crate::session_host::SessionStatus::WaitingUser
                | crate::session_host::SessionStatus::Paused
        ) {
            return Ok(());
        }
        let expired = crate::session_host::expire_due_now(&self.db, &self.project_id)?;
        for trigger in expired {
            if self
                .recheck_session_permissions_for("trigger_consume")
                .is_err()
            {
                continue;
            }
            if let Err(error) = self.continue_session_trigger_once(&trigger.trigger_id) {
                crate::diag::note(
                    crate::diag::CLASS_REJECT,
                    true,
                    Some(&self.project_id),
                    Some(&trigger.trigger_id),
                    Some(&trigger.trace_id),
                    Some(&session.session_id),
                    "trigger_continue",
                    "continuation_failed",
                    std::time::Instant::now(),
                );
                log::warn!("session trigger continuation failed: {error}");
            }
        }
        Ok(())
    }

    /// 角色设定起草。ADR 0069：用角色起草槽；没绑则落到默认槽。
    /// 不再用这个 Agent 自己的模型槽。人确认才写回。
    ///
    /// 回退只发生在 `resolve_slot`。请求上的槽名仍是角色起草槽，不再在这里
    /// 改写成 `default`。正常回退记 Debug。
    pub fn draft_role_def(&self, agent_id: &str, hint: &str) -> Result<String, ApiError> {
        let slot = crate::provider_config::ROLE_DRAFT_SLOT.to_string();
        let started = std::time::Instant::now();
        if crate::provider_config::fell_back_to_default(&self.providers, &slot) {
            crate::diag::slot_fallback(
                Some(&self.project_id),
                Some(agent_id),
                None,
                "role_draft",
                &slot,
                started,
            );
        }
        let provider = crate::provider_config::resolve_slot(&self.providers, &slot)
            .ok_or_else(|| ApiError::NoProvider(slot.clone()))?;
        let role: String =
            self.db
                .conn()
                .query_row("SELECT role FROM agents WHERE id=?1", [agent_id], |r| {
                    r.get(0)
                })?;
        let req = crate::provider::ChatRequest {
            model_slot: slot,
            messages: vec![crate::provider::Message {
                role: crate::provider::Role::User,
                content: vec![crate::provider::ContentBlock::Text {
                    citations: None, text: format!(
                        "为虚拟团队角色「{role}」起草一段中文职责描述（≤80字，只输出职责正文）。补充要求：{hint}"
                    ),
                }],
            }],
            tools: vec![],
            search_route: None,
        };
        let ctx = self.ctx_for(agent_id, None);
        // MR-08: owner-started auxiliary draft — bounded transient retry only.
        // The error keeps its provider type (errcode recurses to e.g.
        // `missing_credential`), which also proves which supplier resolved;
        // nothing is written until the owner confirms the draft.
        let resp = crate::usage::bounded_request(
            &self.db,
            &ctx,
            &req.model_slot,
            "role_draft",
            provider.as_ref(),
            Some(&req),
            || provider.complete(&req),
        )
        .map_err(turn::TurnError::from)?;
        let text = resp
            .content
            .iter()
            .filter_map(|b| match b {
                crate::provider::ContentBlock::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        Ok(text)
    }

    /// 现成仓库第一次进入工作台后的只读开场分析（票 17 / ADR 0067）。
    ///
    /// 空目录、已经跑过、上次崩溃留在 running，都直接跳过，不叫模型。
    /// 有项目经理就由项目经理写；卸掉时用票 09 的接话人。没有接话人时
    /// 工作台自己说明，不伪造角色发言，也不叫模型。
    ///
    /// 不拨阶段指针，不改 `agents.status`，不给工具，所以不能改业务文件，
    /// 也不能远程发布。草案只进 `intake_draft`，不写 `AGENTS.md`。
    /// L4 不在这条路上自动确认——确认是 [`Self::confirm_intake_brief`]。
    pub fn run_opening_intake(&self) -> Result<IntakeRun, ApiError> {
        match self.prepare_opening_intake()? {
            IntakePrepared::Finished(run) => Ok(run),
            IntakePrepared::Call {
                request,
                provider,
                context,
            } => {
                let resp = match crate::usage::bounded_request(
                    &self.db,
                    &context,
                    &request.model_slot,
                    "opening_intake",
                    provider.as_ref(),
                    Some(&request),
                    || provider.complete(&request),
                ) {
                    Ok(resp) => resp,
                    Err(e) => {
                        // MR-08: a persistent item, not a silent reset.
                        self.note_opening_intake_failure(&e)?;
                        return Err(ApiError::Turn(e.into()));
                    }
                };
                match self.commit_opening_intake(&crate::intake::response_text(&resp)) {
                    Ok(run) => {
                        self.finish_opening_intake_recovery()?;
                        Ok(run)
                    }
                    Err(e) => {
                        let _ = self.abort_opening_intake();
                        Err(e)
                    }
                }
            }
        }
    }

    /// 领走一次 pending 分析。模型调用由调用方在锁外完成，再 [`Self::commit_opening_intake`]。
    pub fn prepare_opening_intake(&self) -> Result<IntakePrepared, ApiError> {
        let status = self.intake_status()?;
        if status != crate::intake::STATUS_PENDING {
            return Ok(IntakePrepared::Finished(IntakeRun::Skipped));
        }
        let roster = self.roster()?;
        let speaker = if roster.iter().any(|r| r == crate::pm_route::PM_ROLE) {
            Some((
                self.agent_by_role(crate::pm_route::PM_ROLE)?,
                crate::pm_route::PM_ROLE.to_string(),
            ))
        } else {
            // 票 09 的接话人。没有进行中的阶段就没有「当前阶段第一位」，
            // 这里不改用流程包第 0 阶段顶上——那会跟票 09 分叉，说出一个
            // 当时并不会接话的角色。
            self.handoff_instance(&roster)?
        };
        let Some((agent_id, role)) = speaker else {
            let claimed = self.claim_intake(crate::intake::STATUS_DONE)?;
            if !claimed {
                return Ok(IntakePrepared::Finished(IntakeRun::Skipped));
            }
            if let Err(e) = self.write_intake_note() {
                // 说明没写上就不要记成做完，否则这次开场分析再也补不回来。
                let _ = self.db.conn().execute(
                    "UPDATE projects SET opening_intake=?1 WHERE id=?2 AND opening_intake=?3",
                    rusqlite::params![
                        crate::intake::STATUS_PENDING,
                        self.project_id,
                        crate::intake::STATUS_DONE,
                    ],
                );
                return Err(e);
            }
            return Ok(IntakePrepared::Finished(IntakeRun::Noted));
        };
        let slot = self.speaker_chat_slot(&agent_id)?;
        let started = std::time::Instant::now();
        let Some(provider) = crate::provider_config::resolve_slot(&self.providers, &slot).cloned()
        else {
            return Err(ApiError::NoProvider(slot));
        };
        // diagnostic-records 票 03：接话人的主对话槽没绑，落到了 default。
        if crate::provider_config::fell_back_to_default(&self.providers, &slot) {
            crate::diag::slot_fallback(
                Some(&self.project_id),
                Some(&agent_id),
                None,
                "intake",
                &slot,
                started,
            );
        }
        // 决策槽只做封闭选择（票 08）。开场分析是读仓库后的说明，走主对话槽。
        // 被否决：没配主对话槽就改用 decision_slot——那会把「派给谁」的模型
        // 拿来写项目说明。
        let resolved = if crate::provider_config::fell_back_to_default(&self.providers, &slot) {
            "default".to_string()
        } else {
            slot.clone()
        };
        let name = self.project_name()?;
        let cmds = crate::intake::read_commands(&self.repo_root);
        let req = crate::provider::ChatRequest {
            model_slot: resolved,
            messages: vec![
                crate::provider::Message {
                    role: crate::provider::Role::System,
                    content: vec![crate::provider::ContentBlock::Text {
                        citations: None,
                        text: crate::intake::intake_prompt(),
                    }],
                },
                crate::provider::Message {
                    role: crate::provider::Role::User,
                    content: vec![crate::provider::ContentBlock::Text {
                        citations: None,
                        text: crate::intake::user_prompt(&self.repo_root, &name, &cmds),
                    }],
                },
            ],
            tools: vec![],
            search_route: None,
        };
        if !self.claim_intake(crate::intake::STATUS_RUNNING)? {
            return Ok(IntakePrepared::Finished(IntakeRun::Skipped));
        }
        let context = Box::new(self.ctx_for(&agent_id, None));
        *self.intake_speaker.lock().unwrap() = Some((role, agent_id));
        Ok(IntakePrepared::Call {
            request: req,
            provider,
            context,
        })
    }

    /// 把模型回复写成时间线上的分析。命令段以文件为准，不采用模型编的命令。
    /// 没有项目说明时把草案存进库，不写磁盘。
    pub fn commit_opening_intake(&self, model_text: &str) -> Result<IntakeRun, ApiError> {
        if self.intake_status()? != crate::intake::STATUS_RUNNING {
            *self.intake_speaker.lock().unwrap() = None;
            return Ok(IntakeRun::Skipped);
        }
        // 先放下锁再 abort。let-else 会把锁的临时守卫留到整句结束，
        // abort 再锁同一把就是自死锁。
        let speaker = self.intake_speaker.lock().unwrap().clone();
        let Some((role, agent_id)) = speaker else {
            let _ = self.abort_opening_intake();
            return Err(ApiError::BadInput("opening intake has no speaker".into()));
        };
        let cmds = crate::intake::read_commands(&self.repo_root);
        let scrubbed = crate::intake::scrub_model_text(model_text, &cmds.allowed());
        let cited = crate::intake::instruction_file(&self.repo_root).map(str::to_string);
        let draft = if cited.is_none() {
            Some(crate::intake::draft_body(
                &self.project_name()?,
                &crate::intake::about_line(&scrubbed),
                &cmds,
                &crate::intake::layout_entries(&self.repo_root),
            ))
        } else {
            None
        };
        let body =
            crate::intake::compose_timeline(&scrubbed, &cmds, cited.as_deref(), draft.as_deref());
        let run = self.active_run()?;
        self.db.append_message(
            &self.project_id,
            &agent_id,
            &body,
            &[],
            &[],
            Some(&agent_id),
            run.as_ref().map(|r| r.id.as_str()),
        )?;
        self.db.conn().execute(
            "UPDATE projects SET opening_intake=?1, intake_draft=?2 WHERE id=?3",
            rusqlite::params![
                crate::intake::STATUS_DONE,
                draft.as_deref(),
                self.project_id,
            ],
        )?;
        *self.intake_speaker.lock().unwrap() = None;
        Ok(IntakeRun::Posted {
            role,
            draft: draft.is_some(),
        })
    }

    /// 模型调用失败时把 running 收回 pending，同一次打开还可以再试。
    /// 进程崩溃来不及收回的，留在 running，再次打开不重跑。
    pub fn abort_opening_intake(&self) -> Result<(), ApiError> {
        self.db.conn().execute(
            "UPDATE projects SET opening_intake=?1 WHERE id=?2 AND opening_intake=?3",
            rusqlite::params![
                crate::intake::STATUS_PENDING,
                self.project_id,
                crate::intake::STATUS_RUNNING,
            ],
        )?;
        *self.intake_speaker.lock().unwrap() = None;
        Ok(())
    }

    /// 负责人点头：把草案写成 `AGENTS.md`。
    ///
    /// 不读自治档来决定写不写。L4 自动通过的是提案盖章和项目内安装（票 04），
    /// 不是这份草案。`run_opening_intake` 不调用这里。
    pub fn confirm_intake_brief(&self) -> Result<(), ApiError> {
        let Some(draft) = crate::intake::stored_draft(self.db.conn(), &self.project_id)? else {
            return Err(ApiError::NoIntakeDraft);
        };
        if crate::intake::instruction_file(&self.repo_root).is_some() {
            return Err(ApiError::IntakeBriefExists);
        }
        match crate::setup::write_agents_md(&self.repo_root, &draft) {
            Ok(()) => {}
            Err(crate::setup::SetupError::AgentsMdExists(_)) => {
                return Err(ApiError::IntakeBriefExists);
            }
            Err(e) => return Err(ApiError::BadInput(e.to_string())),
        }
        self.db.conn().execute(
            "UPDATE projects SET intake_draft=NULL, intake_draft_discarded=NULL WHERE id=?1",
            [&self.project_id],
        )?;
        Ok(())
    }

    /// 还有没有等人点头的草案。读侧用，不跑分析。
    pub fn intake_draft_pending(&self) -> Result<bool, ApiError> {
        Ok(crate::intake::stored_draft(self.db.conn(), &self.project_id)?.is_some())
    }

    /// 草案正文（gap B1：卡内 inset 预览与「编辑」的起点）。没有草案时为 `None`。
    pub fn intake_draft(&self) -> Result<Option<String>, ApiError> {
        Ok(crate::intake::stored_draft(
            self.db.conn(),
            &self.project_id,
        )?)
    }

    /// 负责人在草案卡里改过正文后整份写回（gap B1「编辑」）。只改库里的草案，
    /// 不落盘——落盘仍只走 [`Self::confirm_intake_brief`]，点头这一步不因编辑省掉。
    /// 没有草案时拒绝：草案已写入或已丢弃，编辑不能把它复活。
    pub fn update_intake_draft(&self, body: &str) -> Result<(), ApiError> {
        if body.trim().is_empty() {
            return Err(ApiError::BadInput("intake draft is empty".into()));
        }
        if body.len() > crate::intake::DRAFT_MAX_BYTES {
            return Err(ApiError::BadInput("intake draft is too long".into()));
        }
        let n = self.db.conn().execute(
            "UPDATE projects SET intake_draft=?1 WHERE id=?2 \
             AND intake_draft IS NOT NULL AND TRIM(intake_draft) <> ''",
            rusqlite::params![body, self.project_id],
        )?;
        if n == 0 {
            return Err(ApiError::NoIntakeDraft);
        }
        Ok(())
    }

    /// 「先不写」（gap B1）：持久丢弃草案。之前只在本次打开里收起卡片，
    /// 重开项目还会再出现——负责人已经说过不要，再问一次是打扰。
    /// 开场分析状态不回退，不会因此重跑；分析消息留在时间线上，想写时照它手写。
    /// 幂等：没有草案时什么也不做（也不覆盖上一份已丢弃的正文）。
    ///
    /// gap B10（2026-10-15）：改为软删——正文挪进 `intake_draft_discarded`，供「已丢弃 · 撤销」
    /// toast 经 [`Self::restore_intake_draft`] 挪回。B1 时直接置 NULL，点错就找不回来。
    pub fn discard_intake_draft(&self) -> Result<(), ApiError> {
        self.db.conn().execute(
            "UPDATE projects SET intake_draft_discarded=intake_draft, intake_draft=NULL \
             WHERE id=?1 AND intake_draft IS NOT NULL",
            [&self.project_id],
        )?;
        Ok(())
    }

    /// 撤销「先不写」（gap B10）：把最近丢弃的草案原样挪回待点头。只在当前没有草案时恢复——
    /// 开场分析又起草了一份新的，旧的就不再复活；没有可恢复的正文时 `NoIntakeDraft`。
    /// 不落盘：恢复后仍要负责人点「写入 AGENTS.md」。
    pub fn restore_intake_draft(&self) -> Result<(), ApiError> {
        let n = self.db.conn().execute(
            "UPDATE projects SET intake_draft=intake_draft_discarded, intake_draft_discarded=NULL \
             WHERE id=?1 AND intake_draft IS NULL AND intake_draft_discarded IS NOT NULL",
            [&self.project_id],
        )?;
        if n == 0 {
            return Err(ApiError::NoIntakeDraft);
        }
        Ok(())
    }

    fn intake_status(&self) -> Result<String, ApiError> {
        Ok(self.db.conn().query_row(
            "SELECT opening_intake FROM projects WHERE id=?1",
            [&self.project_id],
            |r| r.get(0),
        )?)
    }

    /// pending → `to`。返回是否领到。并发的第二次领不到。
    fn claim_intake(&self, to: &str) -> Result<bool, ApiError> {
        let n = self.db.conn().execute(
            "UPDATE projects SET opening_intake=?1 WHERE id=?2 AND opening_intake=?3",
            rusqlite::params![to, self.project_id, crate::intake::STATUS_PENDING],
        )?;
        Ok(n == 1)
    }

    fn write_intake_note(&self) -> Result<(), ApiError> {
        let run = self.active_run()?;
        self.db.append_message(
            &self.project_id,
            crate::pm_route::WORKBENCH_AUTHOR,
            crate::intake::no_intake_speaker_note(),
            &[],
            &[],
            None,
            run.as_ref().map(|r| r.id.as_str()),
        )?;
        Ok(())
    }

    fn project_name(&self) -> Result<String, ApiError> {
        Ok(self.db.conn().query_row(
            "SELECT name FROM projects WHERE id=?1",
            [&self.project_id],
            |r| r.get(0),
        )?)
    }

    fn speaker_chat_slot(&self, agent_id: &str) -> Result<String, ApiError> {
        let slot: Option<String> = self.db.conn().query_row(
            "SELECT model_slot FROM agents WHERE id=?1",
            [agent_id],
            |r| r.get(0),
        )?;
        Ok(slot
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "default".into()))
    }

    /// 显式覆盖检验失败（票 40）：留痕 check_overridden（谁/哪些命令/理由）。
    pub fn override_checks(&self, reason: &str) -> Result<orchestra::OverrideOutcome, ApiError> {
        Ok(orchestra::override_checks(
            &self.db,
            &self.project_id,
            self.pack()?,
            reason,
        )?)
    }

    // ---------- 失速监视（stall-watch 票 01–04 / ADR 0074） ----------
    //
    // 监视挂在工作台而不是角色上：没有任何 Agent 发言时它也得跑（ADR 0074）。
    // 壳层后台线程定时调 stall_tick；工作台锁被回合占着时那一拍直接跳过，
    // 核内再用 turn_depth 兜一层——两层都是「回合在飞不计时」。

    fn watch(&self) -> std::sync::MutexGuard<'_, crate::stallwatch::Watch> {
        self.stall.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 测试接缝：假装有回合在飞。
    #[cfg(test)]
    pub(crate) fn hold_in_flight(&self) -> impl Drop + '_ {
        InFlight::enter(&self.turn_depth)
    }

    fn stall_note_turn(
        &self,
        aid: &str,
        role: &str,
        instruction: String,
        watermark: i64,
        fp_before: Option<crate::stallwatch::Fingerprint>,
    ) {
        use crate::stallwatch::{Last, Seen, Segment};
        let replied = self
            .text_since(aid, watermark)
            .map(|t| !t.trim().is_empty())
            .unwrap_or(false);
        let snap = crate::stallwatch::fingerprint(&self.db, &self.project_id).unwrap_or_default();
        let progressed = fp_before.as_ref().is_some_and(|b| *b != snap);
        // 交了产物、盖了章、起了卡都是看得见的动静——不按「无回复」重触发。
        let last = if replied || progressed {
            Last::Replied { progressed }
        } else {
            Last::Silent {
                agent_id: aid.to_string(),
                role: role.to_string(),
                instruction: instruction.clone(),
            }
        };
        let at = self.stall_clock.now();
        let marker = crate::stallwatch::marker(&self.db, &self.project_id).ok();
        let mut w = self.watch();
        // 收场后的新回合把监视重新打开；并把 marker 钉到当下，免得
        // 下一拍 stall_tick 把刚记下的动静当成「新一轮边界」清掉。
        if w.status == crate::stallwatch::Status::Closed {
            w.reset_episode();
        }
        if progressed {
            w.seg = Segment::default();
        }
        w.instruction = instruction;
        w.last = Some(Seen { last, at, snap });
        if let Some(m) = marker {
            w.marker = Some(m);
        }
    }

    fn stall_note_held(&self, owner_body: Option<&str>) {
        use crate::stallwatch::{Last, Seen};
        let snap = crate::stallwatch::fingerprint(&self.db, &self.project_id).unwrap_or_default();
        let at = self.stall_clock.now();
        let marker = crate::stallwatch::marker(&self.db, &self.project_id).ok();
        let mut w = self.watch();
        if w.status == crate::stallwatch::Status::Closed {
            w.reset_episode();
        }
        if let Some(b) = owner_body {
            w.instruction = b.to_string();
        }
        w.last = Some(Seen {
            last: Last::Held,
            at,
            snap,
        });
        if let Some(m) = marker {
            w.marker = Some(m);
        }
    }

    /// 失速监视一拍。壳层定时调；测试配假钟直接调。
    /// 三支都不拨阶段指针、不盖章、不远程发布——动作只有重触发、
    /// 唤醒项目经理做封闭选择、入失速卡、写工作台注记。
    pub fn stall_tick(&self) -> Result<StallTick, ApiError> {
        use crate::stallwatch::{self as sw, Last, LastKind, Obs, Segment, Status, Verdict};
        if self.turn_depth.load(Ordering::SeqCst) > 0 {
            return Ok(StallTick::Wait("in_flight"));
        }
        let started = std::time::Instant::now();
        let now = self.stall_clock.now();
        let marker = sw::marker(&self.db, &self.project_id)?;
        let frozen = sw::frozen(&self.db, &self.project_id)?;
        let fp = sw::fingerprint(&self.db, &self.project_id)?;
        let owner_waits = sw::owner_waits(&self.db, &self.project_id)?;
        let review_rework = sw::review_rework(&self.db, &self.project_id)?;
        let has_pm = self.roster()?.iter().any(|r| r == crate::pm_route::PM_ROLE);
        let mut w = self.watch();
        if w.marker.as_ref() != Some(&marker) {
            // 第一拍只记边界，不当作「新一轮」。
            // 回合记账会把 marker 钉到当下，所以刚记下的动静不会被这里清掉。
            if w.marker.is_some() {
                w.reset_episode();
            }
            w.marker = Some(marker);
        }
        if frozen {
            w.frozen_seen = true;
        } else if w.frozen_seen {
            // 暂停期间时钟不走：恢复那一拍重新起算。
            w.frozen_seen = false;
            if let Some(s) = w.last.as_mut() {
                s.at = now;
            }
            if let Some(t) = w.investigation_pending_since.as_mut() {
                *t = now;
            }
        }
        if w.status == Status::Open {
            let moved = w.last.as_ref().is_some_and(|s| s.snap != fp);
            if moved {
                // 上次动静之后有进度（例如负责人从控制通道盖了章）：新的一段。
                if let Some(s) = w.last.as_mut() {
                    s.snap = fp.clone();
                    s.at = now;
                    s.last = Last::Replied { progressed: true };
                }
                w.seg = Segment::default();
                w.investigation_pending_since = None;
            }
        }
        let (last_kind, silent) = match w.last.as_ref() {
            None => (LastKind::None, None),
            Some(s) => (
                s.last.kind(),
                match &s.last {
                    Last::Silent {
                        agent_id,
                        role,
                        instruction,
                    } => Some((agent_id.clone(), role.clone(), instruction.clone())),
                    _ => None,
                },
            ),
        };
        let speaker_active = match &silent {
            Some((aid, _, _)) => {
                self.db
                    .conn()
                    .query_row("SELECT status FROM agents WHERE id=?1", [aid], |r| {
                        r.get::<_, String>(0)
                    })
                    .ok()
                    .as_deref()
                    == Some("active")
            }
            None => false,
        };
        let obs = Obs {
            in_flight: false,
            frozen,
            owner_waits,
            review_rework,
            subagent_pending: self.tasks.any_running_subagent(),
            speaker_active,
            has_pm,
            elapsed: w
                .last
                .as_ref()
                .map(|s| now.saturating_duration_since(s.at))
                .unwrap_or_default(),
            investigation_pending: w
                .investigation_pending_since
                .map(|t| now.saturating_duration_since(t)),
            budget: self.stall_policy.budget,
        };
        match sw::judge(&obs, last_kind, w.seg, w.status) {
            Verdict::Wait(reason) => Ok(StallTick::Wait(reason)),
            Verdict::Retrigger => {
                let Some((aid, role, instruction)) = silent else {
                    return Ok(StallTick::Wait("no_speaker"));
                };
                w.seg.retriggered = true;
                drop(w);
                self.stall_retrigger(&aid, &role, &instruction, "watch", started)
            }
            Verdict::Investigate => {
                w.seg.investigated = true;
                drop(w);
                self.stall_investigate("watch", started)
            }
            Verdict::Card { branch, retry } => {
                let speaker = silent.map(|(aid, role, _)| (aid, role));
                let instruction = w.instruction.clone();
                drop(w);
                self.stall_card(branch, retry, speaker, &instruction, has_pm, started)
            }
        }
    }

    /// 无回复：对同一个 Agent 新开一回合，和恢复卡「继续」同一条路
    /// （`run_turn_agent`，按确切 id）。不新落负责人消息——原指令只进简报。
    fn stall_retrigger(
        &self,
        aid: &str,
        _role: &str,
        instruction: &str,
        by: &str,
        started: std::time::Instant,
    ) -> Result<StallTick, ApiError> {
        let run = self.active_run()?;
        let run_id = run.as_ref().map(|r| r.id.as_str());
        self.db.append_event(
            &self.project_id,
            EventKind::System,
            json!({"kind": "stall_retrigger", "branch": "no_reply", "by": by}),
            Some(aid),
            run_id,
        )?;
        crate::diag::note(
            crate::diag::CLASS_JUDGE,
            false,
            Some(&self.project_id),
            Some(aid),
            run_id,
            None,
            "stall",
            &format!("retrigger:no_reply:{by}"),
            started,
        );
        self.watch().retrigger_original = Some(instruction.to_string());
        if let Err(e) = self.run_turn_agent(
            aid,
            &crate::stallwatch::retrigger_input(instruction),
            &[],
            false,
        ) {
            // 回合没跑起来也不回滚记账：下一拍仍无回复就入卡，不第三次自动重试。
            log::warn!("stall retrigger failed: agent={aid}: {e}");
        }
        Ok(StallTick::Retriggered {
            agent_id: aid.to_string(),
        })
    }

    /// 空转：唤醒项目经理做封闭选择（派给花名册里的一个角色，或先不派活）。
    /// 派活沿用项目经理既有路由 `closed_choice`；这里只收三种结局。
    fn stall_investigate(
        &self,
        by: &str,
        started: std::time::Instant,
    ) -> Result<StallTick, ApiError> {
        let run = self.active_run()?;
        let run_id = run.as_ref().map(|r| r.id.clone());
        let pm_id = self.agent_by_role(crate::pm_route::PM_ROLE).ok();
        let high_water: i64 = self.db.conn().query_row(
            "SELECT COALESCE(MAX(id),0) FROM events WHERE project_id=?1",
            [&self.project_id],
            |r| r.get(0),
        )?;
        self.db.append_event(
            &self.project_id,
            EventKind::System,
            json!({"kind": "stall_investigation", "branch": "idle_spin", "by": by}),
            pm_id.as_deref(),
            run_id.as_deref(),
        )?;
        crate::diag::note(
            crate::diag::CLASS_JUDGE,
            false,
            Some(&self.project_id),
            pm_id.as_deref(),
            run_id.as_deref(),
            None,
            "stall",
            &format!("investigate:idle_spin:{by}"),
            started,
        );
        let roster = self.roster()?;
        let instruction = self.watch().instruction.clone();
        let body = crate::stallwatch::investigation_body(self.stall_policy.budget, &instruction);
        let res = self.closed_choice(
            crate::stallwatch::INVESTIGATION_SPEAKER,
            &body,
            &[],
            &roster,
            None,
            model_recovery::ChoiceOrigin {
                stall_investigation: true,
                ..Default::default()
            },
        );
        let retry = !self.watch().seg.retry_used;
        match res {
            Ok(UnnamedRoute::Dispatched { role, .. }) => Ok(StallTick::Investigated { role }),
            Ok(UnnamedRoute::Held { .. }) => {
                self.stall_close("hold", crate::owner_text::stall_hold_closed())?;
                Ok(StallTick::Closed)
            }
            // 回合结束却没有封闭选择：立刻入卡，不另等预算（票 04）。
            Ok(_) => self.stall_card(
                crate::stallwatch::Branch::InvestigationTimeout,
                retry,
                None,
                &instruction,
                true,
                started,
            ),
            Err(e) => {
                // 三种可能：选了但被派的回合出错（调查本身已有结论）；
                // 开了回合但没有结论（立刻入卡）；根本没开回合（等满预算再入卡）。
                let chose: Option<String> = self
                    .db
                    .conn()
                    .query_row(
                        "SELECT json_extract(payload,'$.role') FROM events
                         WHERE project_id=?1 AND id>?2 AND kind='pm_routed'
                           AND json_extract(payload,'$.choice') IS NOT NULL
                         ORDER BY id LIMIT 1",
                        rusqlite::params![self.project_id, high_water],
                        |r| r.get(0),
                    )
                    .ok()
                    .flatten();
                if let Some(role) = chose {
                    log::warn!("stall investigation dispatched {role} but the turn failed: {e}");
                    return Ok(StallTick::Investigated { role });
                }
                let opened: i64 = self.db.conn().query_row(
                    "SELECT COUNT(*) FROM events
                     WHERE project_id=?1 AND id>?2 AND kind='system'
                       AND json_extract(payload,'$.kind')='request_envelope'",
                    rusqlite::params![self.project_id, high_water],
                    |r| r.get(0),
                )?;
                if opened > 0 {
                    log::warn!("stall investigation ended without a choice: {e}");
                    return self.stall_card(
                        crate::stallwatch::Branch::InvestigationTimeout,
                        retry,
                        None,
                        &instruction,
                        true,
                        started,
                    );
                }
                log::warn!("stall investigation did not open: {e}");
                self.watch().investigation_pending_since = Some(self.stall_clock.now());
                Ok(StallTick::InvestigationPending)
            }
        }
    }

    /// 入失速卡 + 工作台注记。自治不代点：卡种 stall 不在任何放行面上。
    fn stall_card(
        &self,
        branch: crate::stallwatch::Branch,
        retry: bool,
        speaker: Option<(String, String)>,
        instruction: &str,
        has_pm: bool,
        started: std::time::Instant,
    ) -> Result<StallTick, ApiError> {
        use crate::stallwatch::Branch;
        let run = self.active_run()?;
        let run_id = run.as_ref().map(|r| r.id.clone());
        let pm = self
            .agent_by_role(crate::pm_route::PM_ROLE)
            .ok()
            .map(|id| (id, crate::pm_route::PM_ROLE.to_string()));
        // 无回复卡归那位没回复的 Agent（再试一次重触发它）；另两支归项目经理。
        let (agent, role) = match branch {
            Branch::NoReply => speaker.clone().unzip(),
            _ => pm.clone().unzip(),
        };
        let note = match branch {
            Branch::NoReply => {
                crate::owner_text::stall_no_reply_card(role.as_deref().unwrap_or_default())
            }
            Branch::IdleSpin if !has_pm => crate::owner_text::stall_idle_no_pm().to_string(),
            Branch::IdleSpin => crate::owner_text::stall_idle_after_investigation().to_string(),
            Branch::InvestigationTimeout => {
                crate::owner_text::stall_investigation_timeout().to_string()
            }
        };
        let qid = crate::cards::enqueue(
            &self.db,
            &self.project_id,
            agent.as_deref(),
            crate::cards::CardKind::Stall,
            json!({
                "branch": branch.as_str(),
                "retry": retry,
                "role": role,
                "instruction": instruction,
                "run_id": run_id,
            }),
            None,
        )?;
        self.db.append_message(
            &self.project_id,
            crate::pm_route::WORKBENCH_AUTHOR,
            &note,
            &[],
            &[],
            None,
            run_id.as_deref(),
        )?;
        self.db.append_event(
            &self.project_id,
            EventKind::System,
            json!({"kind": "stall_carded", "branch": branch.as_str(),
                   "question_id": qid, "retry": retry}),
            agent.as_deref(),
            run_id.as_deref(),
        )?;
        crate::diag::note(
            crate::diag::CLASS_JUDGE,
            true,
            Some(&self.project_id),
            agent.as_deref(),
            run_id.as_deref(),
            None,
            "stall",
            &format!("card:{}", branch.as_str()),
            started,
        );
        let mut w = self.watch();
        w.status = crate::stallwatch::Status::Carded;
        w.investigation_pending_since = None;
        Ok(StallTick::Carded {
            question_id: qid,
            branch,
            retry,
        })
    }

    /// 失速收场：写工作台注记，不入卡、不再叫醒，直到新的负责人消息或新的激活。
    fn stall_close(&self, reason: &str, note: &str) -> Result<(), ApiError> {
        let run = self.active_run()?;
        let run_id = run.as_ref().map(|r| r.id.as_str());
        self.db.append_message(
            &self.project_id,
            crate::pm_route::WORKBENCH_AUTHOR,
            note,
            &[],
            &[],
            None,
            run_id,
        )?;
        self.db.append_event(
            &self.project_id,
            EventKind::System,
            json!({"kind": "stall_closed", "reason": reason}),
            None,
            run_id,
        )?;
        let mut w = self.watch();
        w.status = crate::stallwatch::Status::Closed;
        w.seg = Default::default();
        w.investigation_pending_since = None;
        Ok(())
    }

    /// 失速卡「再试一次」：只重复刚失败的那一动——无回复重触发同一个 Agent，
    /// 空转/调查超时再唤醒项目经理一轮。同一段失速只给一轮，卡上不改派。
    pub fn stall_retry(&self, qid: &str) -> Result<StallTick, ApiError> {
        use crate::stallwatch::Branch;
        let card = crate::cards::get_queued(&self.db, qid, crate::cards::CardKind::Stall)?;
        // I2 corruption regression: a host packet with a damaged source marker
        // once fell through to generic history-free retrigger. Rejection costs
        // owner correction; guessing loses confirmed facts/authority boundaries.
        if card.payload.get("source").is_some()
            || card.payload.get("trigger_turn_id").is_some()
            || card.payload.get("activation_root_turn_id").is_some()
        {
            return self.retry_activation_resume(&card);
        }
        let p = &card.payload;
        if p["retry"] != json!(true) {
            return Err(ApiError::BadInput("this stall card offers no retry".into()));
        }
        let branch = p["branch"]
            .as_str()
            .and_then(Branch::from_name)
            .ok_or_else(|| ApiError::BadInput("stall card without a branch".into()))?;
        let instruction = p["instruction"].as_str().unwrap_or_default().to_string();
        crate::cards::answer(&self.db, qid, &self.decider())?;
        let started = std::time::Instant::now();
        let fp = crate::stallwatch::fingerprint(&self.db, &self.project_id)?;
        {
            let mut w = self.watch();
            // 销掉的这张卡不算进度，否则下一拍会把「再试一次已用」清零。
            if let Some(s) = w.last.as_mut() {
                s.snap = fp;
            }
            w.status = crate::stallwatch::Status::Open;
            w.seg.retry_used = true;
            w.investigation_pending_since = None;
            if !instruction.is_empty() {
                w.instruction = instruction.clone();
            }
            match branch {
                Branch::NoReply => w.seg.retriggered = true,
                _ => w.seg.investigated = true,
            }
        }
        match branch {
            Branch::NoReply => {
                let aid = card
                    .agent_id
                    .clone()
                    .ok_or_else(|| ApiError::BadInput("no-reply card without an agent".into()))?;
                let role: String = self.db.conn().query_row(
                    "SELECT role FROM agents WHERE id=?1",
                    [&aid],
                    |r| r.get(0),
                )?;
                self.stall_retrigger(&aid, &role, &instruction, &self.decider(), started)
            }
            _ => self.stall_investigate(&self.decider(), started),
        }
    }

    /// 失速卡「知道了」：这一次失速收场。
    pub fn stall_ack(&self, qid: &str) -> Result<(), ApiError> {
        crate::cards::get_queued(&self.db, qid, crate::cards::CardKind::Stall)?;
        crate::cards::answer(&self.db, qid, &self.decider())?;
        self.stall_close("ack", crate::owner_text::stall_ack_closed())
    }

    fn pack(&self) -> Result<&PackDef, ApiError> {
        self.pack.as_ref().ok_or(ApiError::NoStage)
    }

    pub(crate) fn active_run(&self) -> Result<Option<orchestra::StageRun>, ApiError> {
        Ok(self.db.active_stage_run(&self.project_id)?)
    }
}

// 文本指令与 token 解析已迁往 `commands.rs`（中立模块，arch-review 票 01）：
// turn.rs 曾为此反向依赖本门面（诊断卡 D08）。

/// Reliability 22: disclosure is available without a project and never returns
/// credential values, raw transport configuration or authentication URLs.
pub fn data_boundary(
    root: Option<&std::path::Path>,
    store: &dyn crate::credentials::CredentialStore,
) -> Result<crate::data_boundary::DataBoundary, ApiError> {
    let doc = crate::provider_config::load().map_err(|_| ApiError::DataBoundaryUnavailable)?;
    Ok(crate::data_boundary::read(root, store, &doc))
}

#[cfg(test)]
mod artist_image_tests;
#[cfg(test)]
mod artist_tests;
#[cfg(test)]
mod model_recovery_tests;
#[cfg(test)]
mod session_runtime_tests;
#[cfg(test)]
mod session_trigger_tests;
#[cfg(test)]
mod session_worktree_tests;
#[cfg(test)]
mod stall_tests;
#[cfg(test)]
mod task_progress_tests;
#[cfg(test)]
mod taskboard_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod evaluation_config_tests;
mod evaluation_isolation;
#[cfg(test)]
mod evaluation_isolation_tests;
#[cfg(test)]
mod evaluation_plan_tests;
mod evaluation_resume;
mod evaluation_runner;
#[cfg(test)]
mod evaluation_tests;

impl Workbench {
    /// Open a local evaluation host without inherited MCP or credentials.
    pub fn open_evaluation_host(dir: &Path) -> Result<Self, ApiError> {
        Self::open_scoped(dir, "Task evaluation", &[], None, false)
    }

    /// Freeze a host-owned batch without executing a model preflight.
    pub fn freeze_evaluation(
        &self,
        request: &crate::evaluation::FreezeRequest,
        parent: Option<&str>,
    ) -> Result<crate::evaluation::EvaluationBatch, ApiError> {
        Ok(crate::evaluation::config::freeze(
            &self.db,
            &self.project_id,
            request,
            parent,
        )?)
    }

    pub fn evaluation_batch(
        &self,
        id: &str,
    ) -> Result<crate::evaluation::EvaluationBatch, ApiError> {
        Ok(crate::evaluation::config::read(&self.db, id)?)
    }

    pub fn check_evaluation_configuration(
        &self,
        id: &str,
        request: &crate::evaluation::FreezeRequest,
    ) -> Result<crate::evaluation::EvaluationBatch, ApiError> {
        Ok(crate::evaluation::config::check(
            &self.db,
            &self.project_id,
            id,
            request,
        )?)
    }

    pub fn record_evaluation_verification(
        &self,
        id: &str,
        observation: &crate::evaluation::VerificationObservation,
    ) -> Result<crate::evaluation::EvaluationBatch, ApiError> {
        Ok(crate::evaluation::config::observe(
            &self.db,
            &self.project_id,
            id,
            observation,
        )?)
    }

    /// Host-only fixture checks, never model-benefit evidence.
    pub fn check_evaluation_category(
        &self,
        corpus: &crate::evaluation::EvaluationCorpus,
    ) -> Result<crate::evaluation::CategoryReport, ApiError> {
        Ok(crate::evaluation::check_category(corpus)?)
    }

    /// Host-only debug runner; no arbitrary provider or real-model mode is accepted.
    /// Task-benefit-evaluation 01: paid admission stays closed until 08/11/12.
    pub fn evaluate_debug(
        &self,
        task: &crate::evaluation::EvaluationTask,
        writes: &std::collections::BTreeMap<String, String>,
    ) -> Result<crate::evaluation::EvaluationResult, ApiError> {
        use crate::evaluation as eval;
        eval::self_check(task)?;
        if writes
            .keys()
            .any(|p| !eval::safe_path(p) || !task.allowed_paths.contains(p))
        {
            crate::diag::note(
                crate::diag::CLASS_REJECT,
                true,
                Some(&self.project_id),
                None,
                None,
                None,
                "evaluation_debug",
                "write_outside_task",
                std::time::Instant::now(),
            );
            return Err(ApiError::BadInput(
                "debug write outside declared task scope".into(),
            ));
        }
        let id = format!("eval-{}", self.db.next_id("evaluation")?);
        self.run_scripted_evaluation(
            task,
            &id,
            None,
            &[eval::DebugActivation {
                request_baseline_merge: false,
                role: "后端".into(),
                writes: writes.clone(),
            }],
        )
    }

    pub fn evaluation_result(
        &self,
        id: &str,
    ) -> Result<crate::evaluation::EvaluationResult, ApiError> {
        Ok(crate::evaluation::read(&self.db, id)?)
    }
}

#[cfg(test)]
mod evaluation_human_tests;

mod evaluation_human;

#[cfg(test)]
mod evaluation_outcome_tests;

mod evaluation_outcome;

mod evaluation_budget;
#[cfg(test)]
mod evaluation_budget_tests;

mod evaluation_control;
#[cfg(test)]
mod evaluation_control_tests;
mod evaluation_recovery;
#[cfg(test)]
mod evaluation_recovery_tests;

#[cfg(test)]
mod evaluation_supplement_tests;

#[cfg(test)]
mod evaluation_report_tests;

mod evaluation_candidate;

mod evaluation_live;
#[cfg(test)]
mod evaluation_live_tests;

#[cfg(test)]
mod evaluation_billing_tests;

#[cfg(test)]
mod evaluation_review_tests;

/// Read-only platform readiness; project approval is a separate gate.
pub fn desktop_permissions(library: &std::path::Path) -> crate::desktop::DesktopPermissions {
    crate::desktop::permissions(library)
}

pub fn desktop_settings_url(permission: crate::desktop::DesktopPermission) -> &'static str {
    crate::desktop::settings_url(permission)
}

/// Desktop read lane; never takes the long-running turn lock.
pub fn desktop_status(db: &Db, root: &Path) -> Result<crate::desktop::DesktopStatus, String> {
    crate::desktop::actions::status(db, root)
}

/// Host-owned read context, never an IPC argument. Copy under the short read
/// lock before provider/keychain I/O so owner pause cannot queue behind it.
pub struct ComputerModelContext {
    root: std::path::PathBuf,
    team: Vec<crate::orchestra::TeamRow>,
}

pub fn computer_model_context(db: &Db, root: &Path) -> Result<ComputerModelContext, String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let team = crate::orchestra::team(db, crate::PROJECT_ID, &root).map_err(|e| e.to_string())?;
    Ok(ComputerModelContext { root, team })
}

pub fn computer_models(
    context: ComputerModelContext,
) -> Result<crate::provider_admin::ComputerModels, String> {
    crate::provider_admin::computer_models(
        crate::credentials::active().as_ref(),
        &context.team,
        &context.root,
    )
    .map_err(|e| e.to_string())
}

pub fn desktop_initialize(library: &Path) -> Result<(), String> {
    crate::desktop::actions::initialize(library)
}

pub fn desktop_screenshot(
    _db: &Db,
    root: &Path,
    name: &str,
    expected_project_root: &str,
) -> Result<crate::desktop::DesktopScreenshot, String> {
    // Issue 11: p1 is not a workspace identity; check the persisted evidence root
    // under the shell connection lock before resolving the restricted basename.
    desktop_check_project(root, expected_project_root)?;
    crate::desktop::actions::screenshot(root, name)
}

/// Owner-only control lane. Enable explicitly consents to screen transmission
/// to the selected model; it does not authorize any subsequent GUI mutation.
pub fn desktop_control(
    db: &Db,
    root: &Path,
    action: crate::desktop::DesktopControl,
) -> Result<crate::desktop::DesktopStatus, String> {
    crate::desktop::actions::control(db, root, action)
}

#[cfg(test)]
pub(crate) fn desktop_permissions_for_test(
    bits: Result<u32, String>,
    supported: bool,
) -> crate::desktop::DesktopPermissions {
    crate::desktop::decode(bits, supported)
}

#[cfg(test)]
mod approval_mode_tests;
#[cfg(test)]
mod browser_verify_tests;
#[cfg(test)]
mod dependency_fetch_tests;
#[cfg(test)]
mod fenced_exec_tests;

#[cfg(test)]
mod skill_discovery_tests;

pub fn desktop_request_permission(
    path: &std::path::Path,
    permission: crate::desktop::DesktopPermission,
) -> Result<(), String> {
    crate::desktop::request_permission(path, permission)
}

/// Read-only facade for the desktop read lane; never acquires the turn lock.
pub fn approval_mode(
    db: &Db,
    project_id: &str,
) -> Result<crate::approval_mode::ApprovalModeStatus, ApiError> {
    Ok(crate::approval_mode::read(db, project_id)?)
}

/// Owner control lane: switching access must not wait for a running turn.
pub fn set_approval_mode(
    db: &Db,
    project_id: &str,
    mode: crate::approval_mode::ApprovalMode,
) -> Result<crate::approval_mode::ApprovalModeStatus, ApiError> {
    let tx = db.conn().unchecked_transaction()?;
    let status = crate::approval_mode::set(db, project_id, mode)?;
    db.append_event(
        project_id,
        crate::trace::EventKind::System,
        serde_json::json!({ "kind": "approval_mode_changed", "mode": status.mode }),
        None,
        None,
    )?;
    tx.commit()?;
    Ok(status)
}

/// Test3/17: delegation read for the shell's read connection.
pub fn project_delegation(db: &Db, project_id: &str) -> crate::delegation::DelegationStatus {
    crate::delegation::status(db, project_id)
}

/// Test3/17: the owner's switch. Same project-identity check as the access
/// mode (a queued click must not flip another project after a switch). Only
/// this shell entry writes the grant; no model or tool path reaches it.
pub fn set_project_delegation(
    db: &Db,
    project_id: &str,
    root: &Path,
    expected_root: &str,
    enabled: bool,
) -> Result<crate::delegation::DelegationStatus, ApiError> {
    if crate::desktop::actions::verify_project(root, expected_root).is_err() {
        crate::diag::note(
            crate::diag::CLASS_REJECT,
            true,
            Some(project_id),
            None,
            None,
            None,
            "delegation",
            "project_mismatch",
            std::time::Instant::now(),
        );
        return Err(ApiError::BadInput("delegation project mismatch".into()));
    }
    let status = if enabled {
        crate::delegation::enable(db, project_id)?
    } else {
        crate::delegation::disable(db, project_id)?
    };
    Ok(status)
}

/// 2026-10-11 UI alignment: the owner pauses or resumes delegation (same
/// project-identity check as the switch). Paused cards return to the owner.
pub fn set_project_delegation_paused(
    db: &Db,
    project_id: &str,
    root: &Path,
    expected_root: &str,
    paused: bool,
) -> Result<crate::delegation::DelegationStatus, ApiError> {
    if crate::desktop::actions::verify_project(root, expected_root).is_err() {
        return Err(ApiError::BadInput("delegation project mismatch".into()));
    }
    Ok(crate::delegation::set_paused(db, project_id, paused)?)
}

/// Test3/06 + 2026-10-11 UI alignment: stop the automatic retries of one
/// model-request item. A durable flag the retry wait reads (control lane, no
/// workbench lock); the item stays for an explicit manual retry, and neither
/// the retry loop, stall rescue nor autonomy may clear it.
pub fn stop_model_request(db: &Db, project_id: &str, qid: &str) -> Result<(), ApiError> {
    let card = crate::cards::get_queued(db, qid, crate::cards::CardKind::Recovery)?;
    if card.project_id != project_id || card.payload["sub"] != "model_request" {
        return Err(ApiError::BadInput("model recovery scope invalid".into()));
    }
    crate::cards::annotate(db, qid, &[("stop_requested", serde_json::json!(true))])?;
    Ok(())
}

/// Shell keeps its project lock across identity validation and mode persistence.
/// Review 2026-10-01: all local DBs share PROJECT_ID, so that ID cannot prevent
/// a queued broad-access click from project A modifying project B after switch.
pub fn set_project_approval_mode(
    db: &Db,
    project_id: &str,
    root: &Path,
    expected_root: &str,
    mode: crate::approval_mode::ApprovalMode,
) -> Result<crate::approval_mode::ApprovalModeStatus, ApiError> {
    let started = std::time::Instant::now();
    if crate::desktop::actions::verify_project(root, expected_root).is_err() {
        crate::diag::note(
            crate::diag::CLASS_REJECT,
            true,
            Some(project_id),
            None,
            None,
            None,
            "approval_mode",
            "workspace_changed",
            started,
        );
        return Err(ApiError::BadInput("approval mode workspace changed".into()));
    }
    let mut status = set_approval_mode(db, project_id, mode)?;
    status.project_root = Some(expected_root.to_string());
    Ok(status)
}

/// Read-only suggested rule from the actual queued action; never persists it.
pub fn permission_shape_suggestion(
    db: &Db,
    project_id: &str,
    question_id: &str,
) -> Result<Option<crate::permission_suggestion::PermissionShapeSuggestion>, ApiError> {
    let started = std::time::Instant::now();
    let card = crate::cards::get_queued(db, question_id, crate::cards::CardKind::Permission)?;
    if card.project_id != project_id {
        return Err(ApiError::BadInput(
            "permission card project mismatch".into(),
        ));
    }
    let Some(agent_id) = card.agent_id else {
        return Ok(None);
    };
    let Some(tool) = card.payload["tool"].as_str() else {
        return Ok(None);
    };
    let input = if card.payload["raw_input"].is_null() {
        &card.payload["input"]
    } else {
        &card.payload["raw_input"]
    };
    // A redacted display must not be expanded back into a secret-bearing rule.
    // ADR 0079: write content is intentionally scrubbed; the remembered target
    // is only the path. Never reconstruct a redacted command, URL or path.
    let target_key = match tool {
        "bash" => "cmd",
        "web_fetch" => "url",
        _ => "path",
    };
    if !card.payload["input"].is_null() && card.payload["input"][target_key] != input[target_key] {
        return Ok(None);
    }
    // Ticket 33 P1: no repo here; a resolved implicit-target push takes the target the
    // host recorded at ask time (push_class::from_card), everything else re-reads the bytes.
    let push = if tool == "bash" {
        crate::push_class::from_card(input["cmd"].as_str().unwrap_or(""), &card.payload["push"])
    } else {
        crate::push_class::PushClass::NotPush
    };
    let proposal = if card.payload["safety_net"] == true {
        None
    } else {
        crate::permission_suggestion::suggest_with(tool, input, &push)
    };
    crate::diag::note(
        crate::diag::CLASS_JUDGE,
        false,
        Some(project_id),
        Some(&agent_id),
        None,
        None,
        "permission_shape_suggestion",
        if proposal.is_some() {
            "suggested"
        } else {
            "unavailable"
        },
        started,
    );
    Ok(proposal.map(|(shape, generalized)| {
        crate::permission_suggestion::PermissionShapeSuggestion {
            shape,
            generalized,
            tool: tool.into(),
            project_id: project_id.into(),
            agent_id,
        }
    }))
}
#[cfg(test)]
mod permission_suggestion_tests;
#[cfg(test)]
mod push_card_tests;

#[cfg(test)]
mod quality_tests;

/// Immutable visual options and the owner's current project direction.
pub fn design_direction(
    db: &Db,
    project_id: &str,
) -> Result<crate::design::DesignDirection, ApiError> {
    Ok(crate::design::read(db, project_id)?)
}

/// Owner control lane only. No agent tool exposes this operation.
pub fn choose_design_direction(
    db: &Db,
    project_id: &str,
    question_id: &str,
    revision: i64,
    option_id: Option<&str>,
    existing_guidance: Option<&str>,
) -> Result<crate::design::DesignDirection, ApiError> {
    Ok(crate::design::choose(
        db,
        project_id,
        question_id,
        revision,
        option_id,
        existing_guidance,
    )?)
}

impl Workbench {
    /// Fullstack QA #04 (2026-10-03): a control-lane selection woke the proposer
    /// but never scheduled its next turn. The shell queues this after persistence,
    /// keeping the owner's decision responsive while a prior turn drains.
    pub fn continue_design_direction(&self, revision: i64) -> Result<(), ApiError> {
        let started = std::time::Instant::now();
        let direction = design_direction(&self.db, &self.project_id)?;
        // Fail closed: a false negative costs a retry; a false positive starts
        // work for a superseded choice. Resume only the exact confirmed revision.
        if direction.revision != revision
            || !matches!(direction.state.as_str(), "selected" | "existing")
        {
            crate::diag::note(
                crate::diag::CLASS_REJECT,
                true,
                Some(&self.project_id),
                None,
                None,
                None,
                "design_resume",
                "stale_selection",
                started,
            );
            return Err(ApiError::BadInput(
                "design selection changed before continuation".into(),
            ));
        }
        // Review #04: require(implementer) -> propose(designer) has two waiting
        // tasks. Resume the latest proposer first, then earlier requesters, and
        // let only the final turn route/advance so it cannot skip a waiting task.
        let waiting = {
            let mut query = self.db.conn().prepare(
                "SELECT submitted_by FROM design_directions WHERE project_id=?1 AND revision<=?2 AND submitted_by IS NOT NULL
                 GROUP BY submitted_by ORDER BY MAX(revision) DESC",
            )?;
            let agents = query
                .query_map(rusqlite::params![self.project_id, revision], |row| {
                    row.get::<_, String>(0)
                })?
                .collect::<Result<Vec<_>, _>>()?;
            agents
        };
        let mut predecessors_finished = true;
        for (index, agent) in waiting.iter().enumerate() {
            crate::diag::note(
                crate::diag::CLASS_JUDGE,
                false,
                Some(&self.project_id),
                Some(agent),
                None,
                None,
                "design_resume",
                "confirmed_selection",
                started,
            );
            // Review #04: another independent waiter can work while this one
            // awaits permission, but its completion must not advance that wait.
            let outcome = self.dispatch_instance_with_followup(agent, "The owner confirmed the visual direction. Read the confirmed direction with read_design_direction and continue your original task.", &[], predecessors_finished && index + 1 == waiting.len())?;
            predecessors_finished &= matches!(outcome, TurnOutcome::Finished);
        }
        Ok(())
    }
}

#[cfg(test)]
mod design_tests;

#[cfg(test)]
pub(crate) fn desktop_request_allowed_for_test(
    db: &Db,
    request: &crate::provider::ChatRequest,
) -> bool {
    crate::turn::desktop_request_allowed(db, request)
}
#[cfg(test)]
mod desktop_transmission_tests;

#[cfg(test)]
mod desktop_actions_tests;

#[cfg(test)]
mod host_scope_tests;

#[cfg(test)]
mod host_trash_tests;

#[cfg(test)]
mod model_recovery_stop_tests;

/// Validate the UI workspace identity while the shell retains its project lock.
pub fn desktop_check_project(root: &Path, expected: &str) -> Result<(), String> {
    crate::desktop::actions::verify_project(root, expected)
}

/// Live acceptance 2026-10-01: abandoning uncertainty is a DB-only owner
/// decision, not tool execution; waiting for a whole model turn delayed it minutes.
/// The shell holds its control connection lock across identity check and write.
/// Fail closed: a false negative costs a retry; a false positive resolves another
/// project's card without its owner's intent. Project IDs alone are not unique.
pub fn abandon_tool_action_control(
    db: &Db,
    project_id: &str,
    root: &Path,
    expected_root: &str,
    action_id: &str,
    reason: &str,
) -> Result<(), ApiError> {
    let started = std::time::Instant::now();
    if crate::desktop::actions::verify_project(root, expected_root).is_err() {
        crate::diag::note(
            crate::diag::CLASS_REJECT,
            true,
            Some(project_id),
            None,
            None,
            None,
            "action_resolution",
            "workspace_changed",
            started,
        );
        return Err(ApiError::BadInput(
            "action resolution workspace changed".into(),
        ));
    }
    Ok(crate::actions::abandon(
        db, project_id, action_id, reason, "owner",
    )?)
}

/// Owner Agent Screen preview: current-project read, independent of model turns.
pub fn desktop_preview_target(
    db: &Db,
    root: &Path,
    expected_root: &str,
) -> Result<Option<crate::desktop::preview::NativePreviewTarget>, String> {
    desktop_check_project(root, expected_root)?;
    crate::desktop::preview::target(db, root)
}
pub fn desktop_preview_validate(
    db: &Db,
    root: &Path,
    expected_root: &str,
    window: u32,
    process: i32,
) -> Result<crate::desktop::preview::NativePreviewTarget, String> {
    crate::desktop::preview::require_target(db, root, expected_root, window, process)
}
pub fn desktop_preview(
    target: &crate::desktop::preview::NativePreviewTarget,
) -> Result<crate::desktop::preview::NativePreviewFrame, String> {
    crate::desktop::preview::frame(target)
}
pub fn desktop_preview_stop() -> Result<(), String> {
    crate::desktop::preview::stop()
}
/// Project leave stops the executor which owns the old project's operation.
pub fn desktop_close_project(db: &Db, root: &Path) -> Result<(), String> {
    crate::desktop::actions::close_project(db, root)
}
/// Gap C1: owner is switching away — pause this project's computer lane now
/// and leave a checkpoint to continue from on return.
pub fn desktop_leave_project(
    db: &Db,
    root: &Path,
) -> Result<crate::desktop::DesktopStatus, String> {
    crate::desktop::actions::checkpoint::leave_project(db, root)
}
pub fn desktop_preview_focus(
    target: &crate::desktop::preview::NativePreviewTarget,
) -> Result<(), String> {
    crate::desktop::preview::focus(target)
}

pub fn browser_initialize(node: &Path, worker: &Path) -> Result<(), String> {
    crate::browser::initialize(node, worker)
}
pub fn browser_status(root: &Path) -> Result<Option<crate::browser::BrowserSession>, String> {
    crate::browser::refresh_status(root)
}
pub fn browser_open(
    root: &Path,
    mode: crate::browser::BrowserMode,
    labels: crate::browser::BrowserLabels,
) -> Result<crate::browser::BrowserSession, String> {
    crate::browser::open(root, mode, labels)
}
pub fn browser_detach(root: &Path, session_id: &str) -> Result<(), String> {
    crate::browser::detach(root, session_id)
}
pub fn browser_focus(root: &Path, session_id: &str) -> Result<(), String> {
    crate::browser::focus(root, session_id)
}
pub fn browser_preview(
    root: &Path,
    session_id: &str,
) -> Result<crate::browser::BrowserPreview, String> {
    crate::browser::preview(root, session_id)
}
pub fn browser_close_project(root: &Path) {
    crate::browser::close_project(root)
}

// I03: both commands use the project control connection; only the explicit
// maintenance command may advance the historical projection.
pub use crate::trace::execution::attempts::list as request_attempts;
pub use crate::trace::execution::evidence::{
    detached_action_timing, detail as execution_node, graph as execution_graph,
};
pub use crate::trace::execution::{advance as advance_execution_index, list as execution_list};

// Issue 15, owner Q1–Q6 (2026-10-02): all workspaces use p1. The root must
// be checked under the read connection lock before labeling any history response.
fn check_timeline_project(root: &Path, expected: &str) -> Result<(), String> {
    let started = std::time::Instant::now();
    // R10 canonicalization: the shell may retain the path spelling it opened
    // (notably macOS /var for /private/var). Identity is the canonical project
    // root; an unresolvable spelling keeps its original bytes and mismatches.
    let canonical = Path::new(expected)
        .canonicalize()
        .ok()
        .map(|p| p.display().to_string());
    let expected = canonical.as_deref().unwrap_or(expected);
    if let Err(error) = crate::desktop::actions::verify_project(root, expected) {
        crate::diag::note(
            crate::diag::CLASS_REJECT,
            true,
            Some(crate::PROJECT_ID),
            None,
            None,
            None,
            "timeline_read",
            "workspace_changed",
            started,
        );
        return Err(error);
    }
    Ok(())
}
pub fn task_progress(
    db: &Db,
    root: &Path,
    request: &crate::subagent::progress::TaskProgressRequest,
) -> Result<crate::subagent::progress::TaskProgressSnapshot, String> {
    check_timeline_project(root, &request.expected_project_root)?;
    crate::subagent::progress::read(db, crate::PROJECT_ID, request, None)
        .map_err(|error| error.to_string())
}

pub fn timeline_window(
    db: &Db,
    root: &Path,
    request: &crate::trace::window::TimelineWindowRequest,
) -> Result<crate::trace::window::TimelineWindowPage, String> {
    check_timeline_project(root, &request.expected_project_root)?;
    crate::trace::window::window(db, crate::PROJECT_ID, request)
}
pub fn timeline_facts(
    db: &Db,
    root: &Path,
    request: &crate::trace::window::TimelineFactsRequest,
) -> Result<crate::trace::window::TimelineFacts, String> {
    check_timeline_project(root, &request.expected_project_root)?;
    crate::trace::window::facts(db, crate::PROJECT_ID, request)
}
pub fn timeline_nodes(
    db: &Db,
    root: &Path,
    request: &crate::trace::window::TimelineNodesRequest,
) -> Result<crate::trace::window::TimelineNodesPage, String> {
    check_timeline_project(root, &request.expected_project_root)?;
    crate::trace::window::nodes(db, crate::PROJECT_ID, request)
}

#[cfg(test)]
#[path = "api/search_route_tests.rs"]
mod search_route_tests;
#[cfg(test)]
#[path = "api/timeline_nodes_tests.rs"]
mod timeline_nodes_tests;
#[cfg(test)]
#[path = "api/timeline_window_tests.rs"]
mod timeline_window_tests;

pub fn timeline_window_metadata(
    db: &Db,
    root: &Path,
    request: &crate::trace::window::TimelineWindowMetadataRequest,
) -> Result<crate::trace::window::TimelineWindowMetadata, String> {
    check_timeline_project(root, &request.expected_project_root)?;
    crate::trace::window::metadata(db, crate::PROJECT_ID, request)
}

mod action_recovery;
mod managed;
pub use managed::{
    classify_managed, export_managed_report, managed_decide, managed_external_ops, managed_history,
    managed_processing, managed_summary, owner_pending, ExternalOperation, ManagedCandidate,
    ManagedDecision, ManagedEvidence, ManagedNext, ManagedNextKind, ManagedRecord, ManagedRoute,
    ManagedScope, ManagedSummary,
};
mod model_recovery;
pub use action_recovery::{ReconcileReport, ReconcileVerdict};

pub use model_recovery::{
    model_request_recovery, ModelRequestFailure, ModelRequestRecovery, RejudgeOutcome,
};
