//! 工具层：一切 Agent 动作的单一管线。
//!
//! 注册表 → 内置 deny（最高优先，不可覆盖）→ 权限求值（本票为占位：
//! 默认 ask，完整五层在票 11）→ 执行。调用与结果全部落轨迹事件。
//! MCP 工具在票 13 汇入同一管线。

use crate::action_timing::{self, Boundary, Invocation, Stamp};
use crate::db::Db;
use crate::trace::{EventKind, TraceError};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

pub const BASH_OUTPUT_CAP: usize = 64 * 1024;
pub const FS_READ_CAP: usize = 256 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error(
        "write conflict for action {action_id}: {path}; reread targets and create a new action"
    )]
    WriteConflict { action_id: String, path: String },
    #[error("path escapes repo root: {0}")]
    PathEscape(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("bad input: {0}")]
    BadInput(String),
    // test3/02 Q4: only a host-owned pre-effect check may emit this proof;
    // opaque BadInput/IO from executed tools must retain their old guards.
    #[error("bad input: {message}")]
    RepairableInput { code: &'static str, message: String },
    #[error("exec: {0}")]
    Exec(String),
    /// A supplier answered with a definitive HTTP refusal. This is a known
    /// failed request, unlike a transport/deadline error after dispatch.
    #[error("supplier rejected HTTP {status}: {message}")]
    SupplierRejected { status: u16, message: String },
    #[error(transparent)]
    Trace(#[from] TraceError),
    #[error(transparent)]
    Db(#[from] crate::db::DbError),
    #[error(transparent)]
    Cards(#[from] crate::cards::CardsError),
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("artifact: {0}")]
    Artifact(#[from] Box<crate::artifacts::ArtifactError>),
    #[error("unknown question: {0}")]
    UnknownQuestion(String),
    #[error("tool outcome unknown; reconcile before continuing: {0}")]
    OutcomeUnknown(String),
    #[error("tool action already executing: {0}")]
    ActionInProgress(String),
    #[error("authorized action must be resumed before new work: {0}")]
    ActionReady(String),
    #[error("tool was not executed: {0}")]
    NotExecuted(String),
}

#[derive(Clone)]
pub(crate) struct SavedPermissionAdmission {
    pub root_turn_id: i64,
    pub slots: Arc<std::sync::RwLock<std::collections::HashMap<String, ()>>>,
}

#[derive(Clone)]
pub struct ToolContext {
    pub project_id: String,
    pub agent_id: String,
    pub repo_root: PathBuf,
    pub stage_run_id: Option<String>,
    /// 路径归属 glob：非空时写入必须命中其一，否则拒绝。
    /// 空 = 不增加归属限制；宿主保护和其他硬拒绝仍生效。
    pub owned_globs: Vec<String>,
    /// 产物档位注册表（自定义类型挂档用；内置映射不可降级）。
    pub tiers: crate::artifacts::TierMap,
    /// 终端会话表（agent-senses 票 05）：Workbench 注入共享表，
    /// 临时构造的 ctx 拿独立空表（一次性路径无会话复用需求）。
    pub sessions: crate::sessions::SessionTable,
    /// 模型槽能力集（agent-senses 票 02）：`vision` 缺位时 fs_read
    /// 读图降级为路径文本——字节不进上下文（fail-closed 默认空集，
    /// 临时构造的 ctx 自然无图能力）。
    pub caps: std::collections::HashSet<String>,
    /// 断网等待策略（network-resilience 票 01）：Transport 快重试耗尽后
    /// 的等网参数——生产常量，测试注入毫秒级。`Default` = 生产值。
    pub wait: crate::turn::WaitPolicy,
    /// reliability 10: caller deadline can only shorten the MCP tool budget.
    pub deadline: Option<std::time::Instant>,
    pub mcp_timeout: std::time::Duration,
    /// Host-supplied durable key; only tools declaring a real idempotency
    /// contract may rely on it. Never supplied by the model or provider call ID.
    pub action_key: Option<String>,
    pub(crate) action_timing: Option<Arc<Invocation>>,
    /// I10: a provider reply and every queued use in it belong to the advertised instances.
    pub(crate) mcp_bindings: Option<Arc<HashMap<String, String>>>,
    /// I05: only the dispatch caller supplies the cause. Never serialized in model input.
    pub(crate) request_origin: Option<crate::usage::RequestOrigin>,
    /// Host-owned execution lease, reused by nested local materialization.
    pub(crate) write_lease: Option<Arc<std::fs::File>>,
    /// Fresh for each execution; remote tools cannot populate this host channel.
    pub(crate) native_effect: Option<Arc<std::sync::Mutex<Option<effects::NativeEffect>>>>,
    /// 激活任务清单（code-search 票 07）：Workbench 注入共享板；
    /// 临时构造的 ctx 拿独立空板（一次性路径无跨回合任务）。
    pub tasks: crate::subagent::TaskBoard,
    /// 非空 = 本 ctx 是一次子代理派遣（票 04/06）：halt 旗、回执格、
    /// 本次勾选的 mcp 集、实读路径格。父级 ctx 恒为 None。
    pub subagent: Option<crate::subagent::Scope>,
    /// web 搜索摘要槽（票 03）：None = 未配置（工具回报「槽未配置」）。
    pub websearch: Option<Arc<dyn crate::websearch::SearchBackend>>,
    /// R01 / ADR 0095：本轮冻结的搜索路由（展示/注入/执行/恢复共用）。
    pub search_route: Option<crate::search_route::SearchRoute>,
    /// R01 / ADR 0095：窄搜索凭据句柄（仅读 `search/<backend>`），用于实时探测/复核本地搜索槽。
    pub(crate) search_access: Option<crate::websearch::SearchAccess>,
    /// 仅用于识别测试显式覆盖的 `wb.websearch` 替身（与 `reload_providers` 管理的后端区分）。
    pub(crate) websearch_override: bool,
    /// 出图通道（owner-followups-1015 票 20）：Workbench 注入（封装钥匙仓，工具拿不到钥匙）；
    /// None = 本 ctx 不能出图（临时构造的 ctx、子代理）。
    pub images: Option<crate::image_gen::ImageAccess>,
    /// 语义索引嵌入器（票 02）：None = 默认本地哈希嵌入器。
    /// 测试注入替身——嵌入向量本身是实现细节，替身只要确定性。
    pub embedder: Option<Arc<dyn crate::semsearch::Embedder>>,
    /// 子代理线程派遣要移动的 provider Arc（run_turn_opts 注入；
    /// 直测/内存库路径为 None → 派遣退化为同连接内联执行）。
    pub subagent_provider: Option<Arc<dyn crate::provider::ModelProvider>>,
    /// 激活级已读账本（prompt-engineering 票 02）：先读后改判定的依据。
    /// ctx 每回合新建，账本随激活清空。
    pub reads: readstate::ReadLedger,
    pub(crate) skill_hooks: crate::hooks::SkillHooks,
    pub(crate) routed_owner_message: Option<i64>,
    pub(crate) hook_session: Option<String>,
    pub(crate) hook_view: Vec<crate::hooks::activation::Selection>,
    /// Host-authenticated owner $skill grants for this activation. Cloning a
    /// subagent context copies this set; a child cannot expand its parent grant.
    pub(crate) manual_skill_invocations: std::collections::HashSet<String>,
    /// Host-validated same-instance/same-stage parent of a resumed turn.
    pub(crate) resume_from_turn_id: Option<i64>,
    /// Stable root of the host-validated activation chain; never model supplied.
    pub(crate) activation_root_turn_id: Option<i64>,
    /// A durable host source-review transition, never inferred from model text.
    pub(crate) source_review_phase: bool,
    /// Test3/04: revalidate the exact task and current control state after
    /// waiting for write targets, atomically with claiming its saved action.
    pub(crate) saved_permission_admission: Option<SavedPermissionAdmission>,
    /// MR-03: this activation step's TurnStarted id, bound into a model
    /// failure checkpoint so recovery resumes the exact chain position.
    pub(crate) trigger_turn_id: Option<i64>,
    /// I06: immutable reservation event written by the dispatching host.
    pub(crate) child_origin: Option<crate::subagent::ChildOrigin>,
    /// Test3/14: host scratch for a broad-access fenced execution. Its
    /// presence selects the deletion-fenced profile and sets TMPDIR.
    pub(crate) exec_scratch: Option<std::path::PathBuf>,
    /// Test3/15: the public dependency cache an offline project install may
    /// read; also lets the install remove only `node_modules`.
    pub(crate) install_cache: Option<std::path::PathBuf>,
    /// Test3/16: the verified browser runtime (read-only) for a fenced
    /// verification run, and whether the entry is a loopback URL.
    pub(crate) browser_runtime: Option<(std::path::PathBuf, bool)>,
    /// Managed-followups ticket 03: the model-request item of a top-level
    /// role turn (None for subagents and direct tool contexts).
    pub(crate) model_recovery: Option<Arc<dyn crate::turn::RecoveryItem>>,
}

impl Default for ToolContext {
    /// 字面量构造点的填充底（`..Default::default()`）：project_id 取
    /// 项目常量，其余零值——各构造点照旧显式写它在乎的字段。
    fn default() -> Self {
        Self {
            project_id: crate::PROJECT_ID.into(),
            agent_id: String::new(),
            repo_root: PathBuf::new(),
            stage_run_id: None,
            owned_globs: vec![],
            tiers: crate::artifacts::TierMap::new(),
            sessions: Default::default(),
            caps: Default::default(),
            wait: Default::default(),
            deadline: None,
            mcp_timeout: std::time::Duration::from_secs(120),
            action_key: None,
            action_timing: None,
            mcp_bindings: None,
            request_origin: None,
            write_lease: None,
            native_effect: None,
            tasks: Default::default(),
            subagent: None,
            websearch: None,
            search_route: None,
            search_access: None,
            websearch_override: false,
            images: None,
            embedder: None,
            subagent_provider: None,
            reads: Default::default(),
            skill_hooks: Default::default(),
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
}

impl ToolContext {
    pub(crate) fn begin_tool_execution(&self) {
        if let Some(timing) = &self.action_timing {
            timing.enter();
        }
    }
    /// 负责人上下文（ADR 0052 控制通道）：壳层裁决类命令经第二连接
    /// 操作时构造——与 `Workbench::ctx_for("owner", None)` 同一配方。
    pub fn owner(db: &Db, repo_root: &Path) -> Self {
        Self::for_agent(db, repo_root, "owner")
    }

    /// 指定 agent 的无阶段上下文——同 `Workbench::ctx_for(agent, None)`。
    /// 复审者裁决（review_proposal 的 reviewer_agent）走这个。
    pub fn for_agent(db: &Db, repo_root: &Path, agent_id: &str) -> Self {
        Self {
            project_id: crate::PROJECT_ID.into(),
            agent_id: agent_id.into(),
            repo_root: repo_root.to_path_buf(),
            stage_run_id: None,
            owned_globs: crate::permissions::agent_globs(db, agent_id).unwrap_or_default(),
            tiers: crate::artifacts::TierMap::new(),
            sessions: Default::default(),
            caps: Default::default(),
            ..Default::default()
        }
    }
}

/// 一次工具调用的结局。
#[derive(Debug)]
pub enum CallOutcome {
    /// 已执行，结果已落 ToolResult 事件
    Done(Value),
    /// 被内置 deny 拦下（事件已落，带原因）
    Denied(String),
    /// 转必问：pending_questions 已入队，返回问题 id
    Asked(String),
}

/// 工具风险类（openworker-borrow 票 08）：权限求值的单一声明轴，取代
/// `needs_ask` 零散布尔——加新工具只声明类，不碰 evaluate 管线。
/// `builtin_deny` 保留不动：它是带理由的「输入级」硬拒（凭据路径、权限
/// 规则文件），与类级声明不同轴。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskClass {
    /// 仓内纯读：默认放行（L1 deny/安全网/项目规则照常先跑）。
    Read,
    /// 出网/外发：域名绑定规则可记忆放行，其余必问。
    Egress,
    /// 本地写入：ownership globs 圈内默认放行。
    WriteLocal,
    /// 任意命令执行：形状记忆可放行，其余必问。
    Exec,
    /// 外部服务调用（mcp:*）：语义由第三方服务器自定。记忆 allow 和规则写入
    /// 永不生效。2026-10-01 owner Q3/Q6: 协作自治等级不再替外部动作授权；
    /// 仅宿主可验证的低风险能力能按项目访问模式放行，未知语义逐次询问。
    External,
}

/// Reliability 11: only host-installed contracts may assert an observed outcome.
/// Tool descriptions, model text and MCP annotations cannot implement this hook.
#[derive(Debug)]
pub enum Reconciliation {
    Unresolved { evidence: String },
    Succeeded { output: Value, evidence: String },
    NotExecuted { evidence: String },
}

pub struct IdempotencyContract {
    pub version: String,
    pub validity: std::time::Duration,
}

pub trait Tool: Send + Sync + std::any::Any {
    /// Host-owned complete file target manifest. Opaque external tools do not
    /// claim this guarantee. Paths are repository-relative, never model grants.
    fn write_targets(&self, _input: &Value) -> Result<Vec<String>, ToolError> {
        Ok(vec![])
    }

    /// Trusted host adapter guarantee, not a remote annotation. exec must pass
    /// ctx.action_key to the actual provider's deduplication mechanism.
    fn idempotency_contract(&self) -> Option<IdempotencyContract> {
        None
    }

    /// Native adapters with an internal admission queue stamp their own dispatch.
    fn measures_dispatch(&self) -> bool {
        false
    }
    /// I10: only host-owned MCP registrations carry a process generation.
    fn mcp_generation(&self) -> Option<&str> {
        None
    }
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    /// 参数命名约定（票 14 备忘）：参数名别撞宿主模板/语言方法名——
    /// OpenWorker 真实事故：todo 工具参数叫 `items`，minijinja 把它
    /// 解析成 dict.items() 方法调用，直接 400。`items`/`keys`/`values`/
    /// `get`/`update` 这类名字禁用；宁可 `entries`/`todo_list`。
    fn input_schema(&self) -> Value;
    fn exec(&self, db: &Db, input: &Value, ctx: &ToolContext) -> Result<Value, ToolError>;
    /// Test3/13: whether `reconcile` is a real read-only check. The unknown
    /// card says so up front instead of offering a check that can only
    /// repeat "no contract" (a false "supported" wastes an owner action).
    fn supports_reconcile(&self) -> bool {
        false
    }
    /// Must only read a receipt/postcondition; never execute the original action.
    fn reconcile(
        &self,
        _db: &Db,
        _input: &Value,
        _ctx: &ToolContext,
        _action_id: &str,
    ) -> Result<Reconciliation, ToolError> {
        Ok(Reconciliation::Unresolved {
            evidence: "tool has no read-only reconciliation contract".into(),
        })
    }
    /// reliability 05: metadata and a parent's grant cannot attest read-only
    /// behavior. Only a host implementation creating a separately confined
    /// capability may override this; never return a parent's writable session.
    fn for_subagent(&self, _ctx: &ToolContext) -> Result<Arc<dyn Tool>, ToolError> {
        Err(ToolError::Exec(
            "host-enforced read-only capability unavailable".into(),
        ))
    }
    /// 风险类声明（票 08）。默认 Exec——最保守的「默认必问」档，
    /// 新工具忘了声明也不会意外变成免问。
    fn risk(&self) -> RiskClass {
        RiskClass::Exec
    }
    /// 内置 deny 检查：Some(reason) = 拦下。最高优先，不可覆盖。
    fn builtin_deny(&self, _input: &Value, _ctx: &ToolContext) -> Option<String> {
        None
    }
    /// 执行前提（票 02）：只在 `call_with_seq` 里、权限判定之前检查——注定
    /// 失败的调用不弹卡。批准后的执行由 writeguard 核对持久目标前提。
    fn precondition(&self, _input: &Value, _ctx: &ToolContext) -> Result<(), ToolError> {
        Ok(())
    }
}

/// 拒绝来源标签（prompt-engineering 票 04）：进模型可见的拒绝结果，让模型
/// 分得清「换个做法能过」（rule）与「这条路结构性不通」（builtin）。
fn deny_source(layer: &str) -> &'static str {
    match layer {
        "builtin_deny" => "builtin",
        _ => "rule",
    }
}

#[derive(Clone)]
pub struct Registry {
    /// Arc 共享：只读视图（研究助手嵌套回合）按名拷 mcp:* 而不起新进程。
    /// Mutex：MCP 握手在后台完成后再注册，回合进行中也能加工具（2026-09-22）。
    tools: Arc<std::sync::Mutex<HashMap<String, Arc<dyn Tool>>>>,
    schemas: Arc<schema::SchemaCache>,
}

impl Default for Registry {
    fn default() -> Self {
        Self::builtin()
    }
}

impl Registry {
    pub fn builtin() -> Self {
        let r = Self {
            tools: Default::default(),
            schemas: Default::default(),
        };
        r.register(host::HostRead);
        r.register(host::HostWrite);
        r.register(host::HostTrash);
        r.register(host::HostBash);
        r.register(FsRead);
        r.register(FsFind);
        r.register(FsGrep);
        r.register(crate::subagent::SemSearch);
        r.register(crate::websearch::WebSearch);
        r.register(crate::subagent::Subagent);
        r.register(crate::subagent::Tasks);
        r.register(FsWrite);
        r.register(FsPatch);
        r.register(Bash);
        r.register(BashOutput);
        r.register(BashKill);
        r.register(ArtifactWrite);
        r.register(ArtifactRead);
        r.register(LoadSkill);
        r.register(SearchSkills);
        r.register(crate::design::ReadDesignDirection);
        r.register(crate::design::ProposeDesign);
        r.register(ProposeExperience);
        // owner-followups-1015 票 19：调度方召唤画师（exec 内限项目经理）。
        r.register(crate::artist::SummonArtist);
        // owner-followups-1015 票 16：聊天里拟登记发布目标 / 发起发布——只产卡，负责人批准才生效。
        r.register(crate::release_chat::ProposeReleaseTarget);
        r.register(crate::release_chat::RequestRelease);
        r.register(WebFetch);
        r.register(deps::DependencyFetch);
        r.register(verify_browser::BrowserVerify);
        r.register(crate::git::GitBaselineMerge);
        r.register(desktop::ComputerSession);
        r.register(desktop::ComputerObserve);
        r.register(desktop::ComputerAction);
        r.register(desktop::ComputerNavigate);
        r.register(browser::BrowserSession);
        r.register(browser::BrowserObserve);
        r.register(browser::BrowserAction);
        r
    }

    pub fn register(&self, tool: impl Tool + 'static) {
        self.schemas.invalidate(tool.name());
        self.tools
            .lock()
            .unwrap()
            .insert(tool.name().to_string(), Arc::new(tool));
    }

    pub(crate) fn register_mcp(&self, tools: Vec<crate::mcp::McpTool>) -> Result<(), ToolError> {
        let mut map = self.tools.lock().unwrap();
        if tools.iter().any(|tool| map.contains_key(tool.name())) {
            return Err(ToolError::NotExecuted("mcp: registration conflict".into()));
        }
        for tool in tools {
            map.insert(tool.name().to_owned(), Arc::new(tool));
        }
        Ok(())
    }

    pub(crate) fn retire_mcp(&self, generation: &str) {
        self.tools.lock().unwrap().retain(|name, tool| {
            if tool.mcp_generation() == Some(generation) {
                self.schemas.invalidate(name);
                false
            } else {
                true
            }
        });
    }

    /// 工具是否在场（子代理勾选的合法性闸看注册表不看权限——
    /// 不在场的名字连「这次勾选」都谈不上）。
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.lock().unwrap().get(name).cloned()
    }

    /// R1-SPEC §5.1：test-only narrow registry seam——exactly `fs_read` +
    /// `fixture_write_file`，为 golden parity harness 的 legacy 侧服务。
    /// 全量 builtin definitions 若混入 ingress snapshot，窄表面证明即失效
    /// （spec 原文：不得用「脚本不会调用其它工具」冒充窄表面）。cfg(test)
    /// 编译闸：生产二进制没有这条构造路径；crash harness 子进程即测试
    /// binary 本身，同样覆盖。
    #[cfg(test)]
    pub(crate) fn r1_fixture_narrow(exec_log_path: std::path::PathBuf) -> Self {
        let r = Self {
            tools: Default::default(),
            schemas: Default::default(),
        };
        r.register(FsRead);
        r.register(crate::kernel::fixture_write::FixtureWriteFile::new(
            exec_log_path,
        ));
        r
    }

    /// 子代理注册表（code-search-and-subagent 票 04/06）：只读工具 +
    /// 仓内搜索 + web 摘要 + 测试执行（自带 OS 隔离）+ 宿主新建的只读 MCP 能力。
    /// 没有写/bash/git/web_fetch/子代理入口 → 结构性不可写、不可再派生、
    /// 不可外带。未通过授权/勾选/隔离的 MCP 连名字都不可见（defs 不列出）——
    /// 授权闸门是第二道，第一道是注册表本身。
    pub fn subagent_scope(&self, isolated: &[Arc<dyn Tool>]) -> Self {
        let r = Self {
            tools: Default::default(),
            schemas: Default::default(),
        };
        r.register(FsRead);
        r.register(FsFind);
        r.register(FsGrep);
        r.register(crate::subagent::SemSearch);
        r.register(crate::subagent::RunTest);
        r.register(ArtifactRead);
        r.register(LoadSkill);
        r.register(SearchSkills);
        r.register(crate::design::ReadDesignDirection);
        r.register(crate::websearch::WebSearch);
        for tool in isolated {
            r.tools
                .lock()
                .unwrap()
                .insert(tool.name().to_string(), tool.clone());
        }
        r
    }

    /// 供供应商请求用的工具清单（名字 + 描述 + schema）。
    pub fn defs(&self) -> Vec<crate::provider::ToolDef> {
        self.defs_for_ctx(None)
    }

    /// ctx 相关的工具清单（R01 / ADR 0095）：消费冻结的 `ctx.search_route`——
    /// 仅 Local 路由列出本地 `web_search`，Native 与 Unavailable 均不列出；
    /// 未绑定路由的直测 ctx 仅在注入了 `ctx.websearch` 时列出，`defs()`（None）列全量注册表。
    pub fn defs_for_ctx(&self, ctx: Option<&ToolContext>) -> Vec<crate::provider::ToolDef> {
        self.request_definitions(ctx).0
    }

    pub(crate) fn request_definitions(
        &self,
        ctx: Option<&ToolContext>,
    ) -> (Vec<crate::provider::ToolDef>, HashMap<String, String>) {
        let guard = self.tools.lock().unwrap();
        let generations = guard
            .values()
            .filter_map(|t| {
                t.mcp_generation()
                    .map(|id| (t.name().to_owned(), id.to_owned()))
            })
            .collect();
        let allow_local_web = match ctx {
            None => true,
            Some(c) => match &c.search_route {
                Some(route) => route.exposes_local_tool(),
                None => c.websearch.is_some(),
            },
        };
        let mut v: Vec<_> = guard
            .values()
            .filter(|t| allow_local_web || !Self::route_dependent(t.name()))
            .map(|t| crate::provider::ToolDef {
                name: t.name().into(),
                description: t.description().into(),
                input_schema: t.input_schema(),
            })
            .collect();
        // R02 / ADR 0095: the model-facing query contract follows the frozen
        // Local backend.  The static tool schema remains the legacy 300-char
        // default for Brave/custom, but advertising that bound for DeepSeek
        // causes a model to repeatedly propose a request the precondition must
        // reject.  Keep this adjustment at the Registry seam so execution and
        // the presented schema cannot drift.
        if ctx
            .and_then(|c| c.websearch.as_ref())
            .is_some_and(|backend| backend.name() == "deepseek")
        {
            if let Some(web_search) = v.iter_mut().find(|tool| tool.name == "web_search") {
                if let Some(query) = web_search
                    .input_schema
                    .get_mut("properties")
                    .and_then(|properties| properties.get_mut("query"))
                {
                    query["maxLength"] = serde_json::json!(128);
                    query["description"] =
                        serde_json::json!("search query (1–128 Unicode characters after trimming)");
                }
            }
        }
        v.sort_by(|a, b| a.name.cmp(&b.name));
        (v, generations)
    }

    /// I07: the only activation-dependent membership filter in defs_for_ctx
    /// is the local search route. Share the registry projection, sending only
    /// names, never schemas or MCP descriptions, across the read boundary.
    pub(crate) fn inspection_names(&self) -> (Vec<String>, Vec<String>) {
        let mut names: Vec<_> = self.tools.lock().unwrap().keys().cloned().collect();
        names.sort();
        names
            .into_iter()
            .partition(|name| !Self::route_dependent(name))
    }

    fn route_dependent(name: &str) -> bool {
        name == "web_search"
    }

    /// 入参按工具 schema 校验（票 03）。`call_with_seq` 与回合层截获的
    /// `subagent` 共用——截获路径不经主管线，不单独调用就漏校验。
    pub fn validate_input(
        &self,
        ctx: &ToolContext,
        tool: &dyn Tool,
        input: &Value,
    ) -> Result<(), ToolError> {
        let started = std::time::Instant::now();
        let name = tool.name();
        self.schemas
            .validate(name, &tool.input_schema(), input)
            .map_err(|why| {
                crate::diag::note(
                    crate::diag::CLASS_REJECT,
                    true,
                    Some(&ctx.project_id),
                    Some(&ctx.agent_id),
                    ctx.stage_run_id.as_deref(),
                    None,
                    "tool_input",
                    &format!("schema_invalid:{name}"),
                    started,
                );
                ToolError::RepairableInput { code: "schema_invalid", message: format!(
                    "invalid arguments for {name}: {why}. Fix the arguments to match the tool's input schema and call again."
                ) }
            })
    }

    /// 主管线：deny → ask → exec，全程落事件。
    pub fn call(
        &self,
        db: &Db,
        ctx: &ToolContext,
        name: &str,
        input: Value,
    ) -> Result<CallOutcome, ToolError> {
        self.call_with_seq(db, ctx, name, input, None)
    }

    /// 带幂等序号的调用（票 11）。`call_seq` 形如 "r{round}:i{index}"——
    /// 回合内位置在重放中稳定；只有模型回合的工具循环传它，
    /// 其余调用点（owner resolve/git/mcp 测试）不经重放，传 None。
    pub fn call_with_seq(
        &self,
        db: &Db,
        ctx: &ToolContext,
        name: &str,
        input: Value,
        call_seq: Option<&str>,
    ) -> Result<CallOutcome, ToolError> {
        crate::evaluation::control::checkpoint(&ctx.repo_root)
            .map_err(|e| ToolError::NotExecuted(e.to_string()))?;
        let registered = self.get(name);
        if registered.is_none() && !name.starts_with("mcp:") {
            return Err(ToolError::BadInput(format!("unknown tool: {name}")));
        }
        // I10: replay a settled/unknown old invocation even after its service
        // has disappeared. The action ledger owns outcomes independently of registration.
        let generation = match &ctx.mcp_bindings {
            Some(advertised) => advertised.get(name).map(String::as_str),
            None => registered.as_ref().and_then(|tool| tool.mcp_generation()),
        };
        let action = crate::actions::prepare_bound(db, ctx, name, &input, call_seq, generation)?;
        if let Err(error) = crate::actions::ensure_clear_except(db, ctx, &action.id) {
            // Evaluation 27: a different unresolved action can reject this fresh
            // call before validation. Close only its still-unstarted CAS row;
            // the original unknown/authorized action and its card stay intact.
            crate::actions::fail_unstarted_attempt(
                db,
                ctx,
                &action.id,
                &ToolError::NotExecuted(error.to_string()),
            )?;
            return Err(error);
        }
        if let Some(outcome) = crate::actions::replay(&action)? {
            if let CallOutcome::Asked(qid) = &outcome {
                db.append_event(
                    &ctx.project_id,
                    EventKind::PermissionAsked,
                    json!({"question_id":qid,"action_id":action.id,"deduped":true}),
                    Some(&ctx.agent_id),
                    ctx.stage_run_id.as_deref(),
                )?;
            }
            return Ok(outcome);
        }
        if action.state == "authorized" {
            return self.resume_action(db, ctx, &action.id);
        }

        // Evaluation 27 (eval-6/action17): ordinary preflight failures used to
        // strand pending actions; recovery-only cleanup missed this common path.
        // Reuse the CAS finalizer: authorized/dispatched/queued actions must keep
        // their evidence, never turn an uncertain effect into "not executed".
        let result = (|| {
            let tool = registered
                .ok_or_else(|| ToolError::NotExecuted("mcp: service is not running".into()))?;
            // 调用事件：敏感入参（fs_write 的 content 等）只记元信息。
            // seq 入载荷（票 11）：中断重放时同一调用可被指认。
            db.append_event(
            &ctx.project_id,
            EventKind::ToolCalled,
            json!({ "tool": name, "input": scrub_input(name, &input), "seq": call_seq, "action_id":action.id }),
            Some(&ctx.agent_id),
            ctx.stage_run_id.as_deref(),
        )?;

            log::debug!(
                "tool call: {} agent={} input={}",
                name,
                ctx.agent_id,
                scrub_input(name, &input)
            );
            // 票 03（prompt-engineering）：入参校验早于权限——坏参数不弹卡、
            // 不落权限事件，以 BadInput 回喂模型并计入同错熔断。
            if action.mcp_generation.as_deref() != tool.mcp_generation() {
                return Err(ToolError::NotExecuted(
                    "mcp: configuration changed; request a fresh action".into(),
                ));
            }
            self.validate_input(ctx, tool.as_ref(), &input)?;
            tool.precondition(&input, ctx)?;
            match crate::permissions::evaluate_logged(db, ctx, tool.as_ref(), name, &input)? {
                crate::permissions::Decision::Deny { reason, layer } => {
                    crate::actions::denied(
                        db,
                        ctx,
                        &action.id,
                        &format!("({}): {reason}", deny_source(layer)),
                    )?;
                    db.append_event(
                        &ctx.project_id,
                        EventKind::PermissionDenied,
                        json!({ "tool": name, "action_id":action.id, "layer": layer, "reason": reason }),
                        Some(&ctx.agent_id),
                        ctx.stage_run_id.as_deref(),
                    )?;
                    Ok(CallOutcome::Denied(format!(
                        "({}): {reason}",
                        deny_source(layer)
                    )))
                }
                crate::permissions::Decision::Ask { reason, safety_net } => {
                    writeguard::capture(db, ctx, tool.as_ref(), &input, &action.id)?;
                    let idem_key = Some(action.id.clone());
                    // 票 03：必问卡附溯源注记 + 激活冻结的 known world——
                    // 负责人能看到「这文件是 agent N 步前写的」「这 remote 不在初始列表」
                    let prov = crate::provenance::note(db, ctx, name, &input);
                    let world = crate::provenance::known_world(
                        db,
                        &ctx.project_id,
                        ctx.stage_run_id.as_deref(),
                    );
                    let delta = crate::provenance::remote_delta(name, &input, world.as_ref());
                    // gap D6：电脑动作卡的截图缩略——只带证据引用，查不到即 null，不挡卡
                    let screenshot =
                        crate::desktop::actions::card_screenshot(db, ctx, name, &input);
                    // gap D8：应用行显示名（本地化应用名 + 窗口标题），同样只读证据、查不到即 null
                    let app = crate::desktop::actions::card_app(db, ctx, name, &input);
                    // 卡表写口归 cards.rs（arch-review 票 04）
                    let tx = db.conn().unchecked_transaction()?;
                    let qid = crate::cards::enqueue(
                        db,
                        &ctx.project_id,
                        Some(&ctx.agent_id),
                        crate::cards::CardKind::Permission,
                        json!({ "tool": name, "input": scrub_input(name, &input),
                            "raw_input": input, "reason": reason, "safety_net": safety_net, "action_id":action.id,
                            "write_targets": tool.write_targets(&input)?,
                            "provenance": prov, "known_world": world,
                            "remote_delta": delta, "screenshot": screenshot, "app": app,
                            // R01 / ADR 0095：冻结 web_search 发起时的搜索路由，审批恢复时校验未漂移
                            "search_route": if name == "web_search" { serde_json::to_value(&ctx.search_route).ok() } else { None },
                            // owner-followups-1015 #13：推送卡形的展示事实（判定不读它）
                            "push": crate::push_class::card_facts(name, &input, Some(&ctx.repo_root)) }),
                        idem_key.as_deref(),
                    )?;
                    crate::actions::set_question(db, ctx, &action.id, &qid)?;
                    db.append_event(
                    &ctx.project_id,
                    EventKind::PermissionAsked,
                    json!({ "tool": name, "question_id": qid, "reason": reason, "safety_net": safety_net }),
                    Some(&ctx.agent_id),
                    ctx.stage_run_id.as_deref(),
                )?;
                    action_timing::boundary(db, ctx, &action.id, Boundary::Asked);
                    tx.commit()?;
                    Ok(CallOutcome::Asked(qid))
                }
                crate::permissions::Decision::Allow { via } => {
                    writeguard::capture(db, ctx, tool.as_ref(), &input, &action.id)?;
                    match &via {
                        crate::permissions::AllowVia::Remembered { shape, scope } => {
                            db.append_event(
                            &ctx.project_id,
                            EventKind::PermissionAllowed,
                            json!({ "tool": name, "layer": "remembered", "shape": shape, "scope": scope }),
                            Some(&ctx.agent_id),
                            ctx.stage_run_id.as_deref(),
                        )?;
                        }
                        crate::permissions::AllowVia::ApprovalMode { mode } => {
                            db.append_event(
                                &ctx.project_id,
                                EventKind::PermissionAllowed,
                                json!({ "tool": name, "via": "approval_mode", "mode": mode }),
                                Some(&ctx.agent_id),
                                ctx.stage_run_id.as_deref(),
                            )?;
                        }
                        crate::permissions::AllowVia::FencedExec => {
                            db.append_event(
                                &ctx.project_id,
                                EventKind::PermissionAllowed,
                                json!({ "tool": name, "via": "fenced_exec", "mode": "broad" }),
                                Some(&ctx.agent_id),
                                ctx.stage_run_id.as_deref(),
                            )?;
                        }
                        crate::permissions::AllowVia::Default => {}
                    }
                    crate::actions::authorize(db, ctx, &action.id)?;
                    if matches!(via, crate::permissions::AllowVia::FencedExec) {
                        return self
                            .exec_fenced(db, ctx, name, input, call_seq, &action.id)
                            .map(CallOutcome::Done);
                    }
                    self.exec_and_log(db, ctx, name, input, call_seq, &action.id, true)
                        .map(CallOutcome::Done)
                }
            }
        })();
        if let Err(error) = &result {
            crate::actions::fail_unstarted_attempt(db, ctx, &action.id, error)?;
        }
        result
    }

    /// 必问裁决：批准则执行并落结果，拒绝则落 PermissionDenied。
    /// `remember_shape` 形如 "npm install *"，写入 permission_rules（票 11 消费）。
    /// `origin` 是裁决人（"owner"/"reviewer"），落进事件载荷——回放
    /// 「为什么这么放行」的唯一凭据（票 12 裁决人落账的前置）。
    #[allow(clippy::too_many_arguments)]
    pub fn resolve(
        &self,
        db: &Db,
        ctx: &ToolContext,
        question_id: &str,
        allow: bool,
        remember_shape: Option<&str>,
        scope: &str,
        pack: Option<&crate::orchestra::PackDef>,
        origin: &str,
    ) -> Result<CallOutcome, ToolError> {
        let action_id = self.decide_permission(
            db,
            ctx,
            question_id,
            allow,
            remember_shape,
            scope,
            pack,
            origin,
            false,
            None,
        )?;
        self.resume_action(db, ctx, &action_id)
    }

    /// test3/04: commit a decision without running a tool or model. Taking the
    /// writer transaction before reading queued state gives competing clicks
    /// one winner across the execution and short control connections.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn decide_permission(
        &self,
        db: &Db,
        ctx: &ToolContext,
        question_id: &str,
        allow: bool,
        remember_shape: Option<&str>,
        scope: &str,
        pack: Option<&crate::orchestra::PackDef>,
        origin: &str,
        continue_original: bool,
        computer_choice: Option<computer_use_runtime::approval::Decision>,
    ) -> Result<String, ToolError> {
        let tx = rusqlite::Transaction::new_unchecked(
            db.conn(),
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let card = crate::cards::get_queued(db, question_id, crate::cards::CardKind::Permission)
            .map_err(|e| match e {
                crate::cards::CardsError::NotQueued { state, .. } => {
                    ToolError::BadInput(format!("question {question_id} already {state}"))
                }
                _ => ToolError::UnknownQuestion(question_id.into()),
            })?;
        if card.project_id != ctx.project_id
            || card.agent_id.as_deref() != Some(ctx.agent_id.as_str())
        {
            return Err(ToolError::BadInput("permission owner mismatch".into()));
        }
        let payload = card.payload;
        let tool_name = payload["tool"].as_str().unwrap_or("").to_string();
        let raw_input = payload["raw_input"].clone();

        let action_id = match payload["action_id"].as_str() {
            Some(id) => id.to_string(),
            None => {
                // A still-queued legacy card proves authorization has not occurred.
                let action = crate::actions::prepare(
                    db,
                    ctx,
                    &tool_name,
                    &raw_input,
                    Some(&format!("legacy:{question_id}")),
                )?;
                crate::cards::annotate(db, question_id, &[("action_id", json!(action.id))])?;
                crate::actions::set_question(db, ctx, &action.id, question_id)?;
                action.id
            }
        };
        let receipt = tool_name == crate::computer_approval::RECEIPT;
        if (computer_choice.is_some() && (!receipt || origin != "owner"))
            || (receipt
                && (remember_shape.is_some()
                    || (raw_input["kind"] == "Sensitive"
                        && computer_choice.is_some_and(|c| {
                            !matches!(
                                c,
                                computer_use_runtime::approval::Decision::Deny
                                    | computer_use_runtime::approval::Decision::AllowOnce
                            )
                        }))))
        {
            return Err(ToolError::BadInput(
                "computer approval scope mismatch".into(),
            ));
        }
        let action = crate::actions::get(db, &ctx.project_id, &action_id)?;
        if action.agent_id != ctx.agent_id || action.tool != tool_name || action.input != raw_input
        {
            return Err(ToolError::BadInput("permission action mismatch".into()));
        }
        if action.state != "pending" {
            return Err(ToolError::BadInput(
                "permission action is not pending".into(),
            ));
        }
        let mut origin_ctx = ctx.clone();
        origin_ctx.stage_run_id = action.stage_run_id;
        let ctx = &origin_ctx;
        // reliability 08: existing permission cards must not bypass another
        // unknown effect. Rejecting a card is harmless; approving is not.
        if allow {
            crate::actions::ensure_clear_except(db, ctx, &action_id)?;
        }
        // ADR 0079: a shared grant is not an owner click on every queued card.
        // Fail closed before answering: false negative costs another decision,
        // false positive executes an effect the owner never reviewed.
        if let Some(rule_id) = origin.strip_prefix("project_permission:") {
            let tool = self
                .get(&tool_name)
                .ok_or_else(|| ToolError::NotExecuted("tool unavailable".into()))?;
            if !crate::permissions::matches_project_permission(
                db, ctx, &tool_name, &raw_input, rule_id,
            )? || !matches!(
                crate::permissions::evaluate_logged(
                    db,
                    ctx,
                    tool.as_ref(),
                    &tool_name,
                    &raw_input
                )?,
                crate::permissions::Decision::Allow { .. }
            ) {
                return Err(ToolError::NotExecuted(
                    "project permission does not cover request".into(),
                ));
            }
            crate::evaluation::control::checkpoint(&ctx.repo_root)
                .map_err(|e| ToolError::NotExecuted(e.to_string()))?;
            // Execution verifies again under its write lease; a changed manifest
            // here leaves the pending card intact instead of silently consuming it.
            drop(writeguard::verify(
                db,
                ctx,
                tool.as_ref(),
                &raw_input,
                &action_id,
            )?);
        }
        let origin = if origin.starts_with("project_permission:") {
            "project_permission"
        } else {
            origin
        };
        crate::cards::answer(db, question_id, origin)?;
        if continue_original {
            crate::cards::annotate(db, question_id, &[("continue_original", json!(true))])?;
        }

        if !allow {
            db.append_event(
                &ctx.project_id,
                EventKind::PermissionDenied,
                json!({ "tool": tool_name, "layer": origin, "question_id": question_id }),
                Some(&ctx.agent_id),
                ctx.stage_run_id.as_deref(),
            )?;
            // 票 05：reviewer 判过 deny 的卡被负责人确认拒绝时，agent 只收到
            // 无信息量回执——reviewer 的具体理由永不进 agent 上下文，防
            // oracle-retry 试探（理由已进负责人卡 + trace）。
            let msg = if payload["reviewer_denied"].is_string() {
                crate::reviewer::AGENT_DENY_MESSAGE
            } else {
                "owner denied"
            };
            let reason = format!("(owner): {msg}");
            crate::actions::denied(db, ctx, &action_id, &reason)?;
            tx.commit()?;
            return Ok(action_id);
        }

        if receipt {
            // C04: the ordinary owner button says Allow once. A persistent
            // scope comes only from the explicit trusted owner choice API.
            // The whole effect of this ledger action is saving this decision:
            // there is no model activation or native command to resume.
            let choice =
                computer_choice.unwrap_or(computer_use_runtime::approval::Decision::AllowOnce);
            db.append_event(&ctx.project_id,EventKind::PermissionAllowed,
                json!({"tool":tool_name,"via":origin,"action_id":action_id,"question_id":question_id,"computer_approval_scope":choice,"execution":"recorded"}),
                Some(&ctx.agent_id),ctx.stage_run_id.as_deref())?;
            crate::actions::finish_computer_approval(db, ctx, &action_id)?;
            tx.commit()?;
            return Ok(action_id);
        }

        db.append_event(
            &ctx.project_id,
            EventKind::PermissionAllowed,
            json!({ "tool": tool_name, "question_id": question_id, "via": origin, "action_id":action_id, "execution":"queued" }),
            Some(&ctx.agent_id),
            ctx.stage_run_id.as_deref(),
        )?;
        // ADR 0079: persist only explicitly chosen scopes, never infer consent from checks.
        if let Some(rule_id) = crate::permissions::persist_rule(
            db,
            ctx,
            &tool_name,
            &raw_input,
            remember_shape,
            scope,
            pack,
        )? {
            db.append_event(
                &ctx.project_id,
                EventKind::PermissionShapeRemembered,
                json!({ "tool": tool_name,
                        "shape": remember_shape.or(raw_input["cmd"].as_str()),
                        "scope": if scope == "project_shared" { "project" } else { scope },
                        "project_shared": scope == "project_shared", "rule_id": rule_id, "question_id": question_id }),
                Some(&ctx.agent_id),
                ctx.stage_run_id.as_deref(),
            )?;
        }

        crate::actions::authorize(db, ctx, &action_id)?;
        tx.commit()?;
        Ok(action_id)
    }

    pub(crate) fn resume_action(
        &self,
        db: &Db,
        ctx: &ToolContext,
        id: &str,
    ) -> Result<CallOutcome, ToolError> {
        let action = crate::actions::get(db, &ctx.project_id, id)?;
        if action.agent_id != ctx.agent_id {
            return Err(ToolError::BadInput("action owner mismatch".into()));
        }
        let mut origin_ctx = ctx.clone();
        origin_ctx.stage_run_id = action.stage_run_id.clone();
        let ctx = &origin_ctx;
        if let Some(result) = crate::actions::replay(&action)? {
            return Ok(result);
        }
        crate::actions::ensure_clear_except(db, ctx, id)?;
        if action.state != "authorized" {
            return Err(ToolError::BadInput("action is not authorized".into()));
        }
        // R01 / ADR 0095：未完成的 web_search 恢复必须核对原冻结路由与当前实时配置，
        // 避免审批等待期间切换搜索后端或模型协议后静默换后端执行；旧数据缺绑定时拒绝猜测。
        // 已完成的 succeeded 动作已在上方 `actions::replay` 直接回放，不会走到这里也不联网。
        if action.tool == "web_search" {
            let started = std::time::Instant::now();
            if let Some(tool) = self.get(&action.tool) {
                if let crate::permissions::Decision::Deny { reason, .. } =
                    crate::permissions::evaluate(
                        db,
                        &origin_ctx,
                        tool.as_ref(),
                        &action.tool,
                        &action.input,
                    )?
                {
                    crate::diag::note(
                        crate::diag::CLASS_REJECT,
                        true,
                        Some(&origin_ctx.project_id),
                        Some(&origin_ctx.agent_id),
                        origin_ctx.stage_run_id.as_deref(),
                        Some(id),
                        "search_route",
                        "search_route_revoked",
                        started,
                    );
                    return Err(ToolError::NotExecuted(format!(
                        "search_route_revoked: {reason}"
                    )));
                }
            }
            let frozen_from_card: Option<crate::search_route::SearchRoute> = action
                .question_id
                .as_deref()
                .and_then(|qid| crate::cards::get(db, qid).ok())
                .and_then(|card| serde_json::from_value(card.payload["search_route"].clone()).ok());
            let frozen_from_envelope: Option<crate::search_route::SearchRoute> = action
                .request_id
                .and_then(|eid| {
                    db.conn()
                        .query_row(
                            "SELECT payload FROM events WHERE id=?1 AND project_id=?2 AND kind='system' AND json_extract(payload,'$.kind')='request_envelope'",
                            rusqlite::params![eid, &ctx.project_id],
                            |r| r.get::<_, String>(0),
                        )
                        .ok()
                })
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                .and_then(|payload| {
                    serde_json::from_value(payload["params"]["search_route"].clone()).ok()
                });
            let frozen = frozen_from_card.or(frozen_from_envelope);
            match frozen {
                Some(frozen_route) => {
                    if let Some(current_route) = &origin_ctx.search_route {
                        if matches!(
                            current_route,
                            crate::search_route::SearchRoute::Unavailable(u)
                                if u.reason
                                    == crate::search_route::SearchUnavailableReason::AdmissionDenied
                        ) {
                            crate::diag::note(
                                crate::diag::CLASS_REJECT,
                                true,
                                Some(&origin_ctx.project_id),
                                Some(&origin_ctx.agent_id),
                                origin_ctx.stage_run_id.as_deref(),
                                Some(id),
                                "search_route",
                                "search_route_revoked",
                                started,
                            );
                            return Err(ToolError::NotExecuted(
                                "search_route_revoked: web_search denied by active project deny rule"
                                    .into(),
                            ));
                        }
                        if !frozen_route.matches_current(current_route) {
                            crate::diag::note(
                                crate::diag::CLASS_REJECT,
                                true,
                                Some(&origin_ctx.project_id),
                                Some(&origin_ctx.agent_id),
                                origin_ctx.stage_run_id.as_deref(),
                                Some(id),
                                "search_route",
                                "search_route_stale",
                                started,
                            );
                            return Err(ToolError::NotExecuted(
                                "stale search route binding: search backend or provider changed; prepare a fresh request"
                                    .into(),
                            ));
                        }
                    }
                    origin_ctx.search_route = Some(frozen_route);
                }
                None if action.request_id.is_some() => {
                    crate::diag::note(
                        crate::diag::CLASS_REJECT,
                        true,
                        Some(&origin_ctx.project_id),
                        Some(&origin_ctx.agent_id),
                        origin_ctx.stage_run_id.as_deref(),
                        Some(id),
                        "search_route",
                        "search_route_binding_missing",
                        started,
                    );
                    return Err(ToolError::NotExecuted(
                        "search_route_binding_missing: legacy pending web_search has no frozen route; prepare a fresh request"
                            .into(),
                    ));
                }
                None => {}
            }
        }
        let ctx = &origin_ctx;
        self.exec_and_log(db, ctx, &action.tool, action.input, None, id, true)
            .map(CallOutcome::Done)
    }

    pub(crate) fn tracked_nested(
        &self,
        db: &Db,
        ctx: &ToolContext,
        input: &Value,
        seq: Option<&str>,
        execute: impl FnOnce(&str, i64, &ToolContext) -> Result<CallOutcome, ToolError>,
    ) -> Result<CallOutcome, ToolError> {
        // D09: nested dispatch bypasses exec_and_log; gate both its intent
        // and the actual dispatch after authorization/lease waits.
        crate::evaluation::control::checkpoint(&ctx.repo_root)
            .map_err(|e| ToolError::NotExecuted(e.to_string()))?;
        let action = crate::actions::prepare(db, ctx, "subagent", input, seq)?;
        crate::actions::ensure_clear_except(db, ctx, &action.id)?;
        if let Some(outcome) = crate::actions::replay(&action)? {
            return Ok(outcome);
        }
        let call = db.append_event(&ctx.project_id,EventKind::ToolCalled,
            json!({"tool":"subagent","input":scrub_input("subagent",input),"seq":seq,"action_id":action.id}),
            Some(&ctx.agent_id),ctx.stage_run_id.as_deref())?;
        crate::actions::authorize(db, ctx, &action.id)?;
        #[cfg(test)]
        crate::actions::checkpoint(crate::actions::CrashPoint::Authorization);
        let timing = Invocation::prepare(db, ctx, &action.id);
        let mut nested = ctx.clone();
        nested.action_timing = Some(timing.clone());
        crate::actions::start(db, ctx, &action.id)?;
        let outcome = execute(&action.id, call, &nested);
        let returned = Stamp::now(db);
        let result = match outcome {
            Ok(CallOutcome::Done(value)) => Ok(value),
            Ok(_) => Err(ToolError::Exec(
                "nested dispatch returned an unexpected permission state".into(),
            )),
            Err(e) => Err(e),
        };
        let uncertain = result
            .as_ref()
            .err()
            .is_some_and(|e| effect_uncertain(RiskClass::Exec, e));
        let mark = timing.returned(returned, return_boundary(&result, uncertain));
        crate::actions::finish(
            db,
            ctx,
            &action.id,
            &result,
            uncertain,
            &mark,
            Some("native_subagent"),
        )?;
        timing.settled(db, ctx, &mark);
        if uncertain {
            self.note_unknown_capability(db, ctx, &action.id)?;
            return Err(ToolError::OutcomeUnknown(action.id));
        }
        result.map(CallOutcome::Done)
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_and_log(
        &self,
        db: &Db,
        ctx: &ToolContext,
        name: &str,
        input: Value,
        call_seq: Option<&str>,
        action_id: &str,
        allow_recovery: bool,
    ) -> Result<Value, ToolError> {
        // D09: recheck at the final side-effect boundary, including owner
        // permission resumes; a late model response cannot authorize new work.
        let _evaluation_work = crate::evaluation::control::work_lease(&ctx.repo_root)
            .map_err(|e| ToolError::NotExecuted(e.to_string()))?;
        let tool = self.get(name);
        if name.starts_with("mcp:") {
            let frozen = crate::actions::get(db, &ctx.project_id, action_id)?.mcp_generation;
            if tool
                .as_ref()
                .is_none_or(|t| t.mcp_generation() != frozen.as_deref())
            {
                let error = ToolError::NotExecuted(
                    "mcp: configuration changed; request a fresh action".into(),
                );
                crate::actions::fail_authorized(db, ctx, action_id, &error.to_string())?;
                return Err(error);
            }
        }
        let tool = tool.ok_or_else(|| ToolError::BadInput(format!("unknown tool: {name}")))?;
        let retry = crate::actions::is_retry(db, action_id)?;
        let allow_recovery = allow_recovery && !retry;
        let permission = crate::permissions::evaluate_logged(db, ctx, tool.as_ref(), name, &input)?;
        if !retry {
            if let crate::permissions::Decision::Deny { reason, .. } = permission {
                crate::actions::denied(db, ctx, action_id, &reason)?;
                return Err(ToolError::Exec(reason));
            }
        }
        #[cfg(test)]
        crate::actions::checkpoint(crate::actions::CrashPoint::Authorization);
        if !retry {
            crate::actions::capture_retry_contract(db, action_id, tool.idempotency_contract())?;
        }
        // Test3/04 review: target verification can wait while owner control
        // saves a stop. Claim execution only after that wait has finished.
        let verified = writeguard::verify(db, ctx, tool.as_ref(), &input, action_id);
        if ctx.saved_permission_admission.is_some() {
            if let crate::permissions::Decision::Deny { reason, .. } =
                crate::permissions::evaluate_logged(db, ctx, tool.as_ref(), name, &input)?
            {
                crate::actions::denied(db, ctx, action_id, &reason)?;
                return Err(ToolError::Exec(reason));
            }
        }
        let mut execution_ctx = ctx.clone();
        let native_board =
            (tool.as_ref() as &dyn std::any::Any).downcast_ref::<crate::subagent::Tasks>();
        if native_board.is_some() {
            if let Err(error) =
                crate::subagent::receipts::bind_control(db, &mut execution_ctx, action_id)
            {
                crate::actions::fail_authorized(db, ctx, action_id, &error.to_string())?;
                return Err(error);
            }
        }
        let timing = Invocation::prepare(db, ctx, action_id);
        if retry {
            if !crate::actions::start_retry(
                db,
                ctx,
                action_id,
                tool.idempotency_contract(),
                matches!(permission, crate::permissions::Decision::Allow { .. }),
            )? {
                return Err(ToolError::OutcomeUnknown(action_id.into()));
            }
        } else {
            crate::actions::start(db, ctx, action_id)?;
        }
        // Benchmark I3 / 2026-10-06: shared set/clear attributed concurrent
        // terminal output to another parent. Freeze this call's metadata while
        // retaining the existing shared process owner and output tap.
        execution_ctx.sessions = ctx.sessions.for_action(db, ctx, action_id, call_seq);
        execution_ctx.action_key = Some(action_id.into());
        // Test3/03: ordinary native file calls also need successful host
        // receipts. Do not turn receipt recording into a host-worker grant.
        let record_native = ctx.repo_root.join(".hexagon/evaluation-worker").is_file()
            || matches!(name, "fs_read" | "fs_write" | "fs_patch");
        execution_ctx.native_effect = record_native.then(|| Arc::new(std::sync::Mutex::new(None)));
        // Reliability 15: approval is bound to the original target snapshot.
        // Keep the host locks until execution returns; an empty fresh read ledger
        // on the control connection cannot waive the persisted precondition.
        execution_ctx.action_timing = Some(timing.clone());
        let adapter_measures = tool.measures_dispatch();
        let ready = verified.and_then(|mut locks| {
            execution_ctx.write_lease = locks.pop().map(Arc::new);
            crate::evaluation::control::checkpoint(&ctx.repo_root)
                .map_err(|e| ToolError::NotExecuted(e.to_string()))
        });
        // R09: only the native board stages a mutation through the host receipt
        // transaction. A replacement tool with the same name runs normally.
        let source = match name {
            "tasks" if native_board.is_some() => Some("native_tasks"),
            "tasks" | "subagent" => Some("other"),
            _ => None,
        };
        let mut uncertain = false;
        let mut commit = |execution_ctx: &ToolContext, result: &Result<Value, ToolError>| {
            uncertain = result
                .as_ref()
                .err()
                .is_some_and(|e| effect_uncertain(tool.risk(), e))
                || (tool.risk() != RiskClass::Read
                    && result
                        .as_ref()
                        .is_ok_and(|v| v["timed_out"] == true || v["isError"] == true))
                || (!allow_recovery && result.is_err());
            let mark = timing.returned(Stamp::now(db), return_boundary(result, uncertain));
            let event = crate::actions::finish(
                db,
                execution_ctx,
                action_id,
                result,
                uncertain,
                &mark,
                source,
            )?;
            timing.settled(db, execution_ctx, &mark);
            Ok(event)
        };
        if ready.is_ok() && !adapter_measures {
            timing.enter();
        }
        let result = match (ready, native_board) {
            (Ok(()), Some(board)) => board.execute(db, &input, &execution_ctx, |result| {
                commit(&execution_ctx, result)
            })?,
            (ready, _) => {
                let result = ready.and_then(|()| tool.exec(db, &input, &execution_ctx));
                execution_ctx.write_lease.take();
                commit(&execution_ctx, &result)?;
                result
            }
        };
        if uncertain {
            self.note_unknown_capability(db, &execution_ctx, action_id)?;
        }
        if uncertain && !allow_recovery {
            return Err(ToolError::OutcomeUnknown(action_id.into()));
        }
        if uncertain {
            return self
                .reconcile_action(db, ctx, action_id)
                .and_then(|outcome| match outcome {
                    CallOutcome::Done(output) => Ok(output),
                    _ => Err(ToolError::OutcomeUnknown(action_id.into())),
                });
        }
        result
    }

    /// Recovery keeps the original identity; neither this API nor its default
    /// contract executes the uncertain operation again (D05 / ticket 11).
    /// Test3/14: run a broad-access command under the deletion fence with a
    /// host scratch as TMPDIR, then remove that scratch. The scratch has a
    /// host identity (this action), so cleaning it needs no owner question;
    /// project files are never deleted here.
    fn exec_fenced(
        &self,
        db: &Db,
        ctx: &ToolContext,
        name: &str,
        input: Value,
        call_seq: Option<&str>,
        action_id: &str,
    ) -> Result<Value, ToolError> {
        let scratch = std::env::temp_dir()
            .join("hexagon-exec")
            .join(format!("{}-{action_id}", ctx.project_id));
        std::fs::create_dir_all(&scratch)
            .map_err(|e| ToolError::NotExecuted(format!("scratch unavailable: {e}")))?;
        let scratch = scratch
            .canonicalize()
            .map_err(|e| ToolError::NotExecuted(format!("scratch unavailable: {e}")))?;
        let mut fenced = ctx.clone();
        fenced.exec_scratch = Some(scratch.clone());
        let result = self.exec_and_log(db, &fenced, name, input, call_seq, action_id, true);
        let cleaned = std::fs::remove_dir_all(&scratch).is_ok();
        db.append_event(
            &ctx.project_id,
            EventKind::System,
            json!({"kind":"fenced_exec","action_id":action_id,"scratch_cleaned":cleaned,
                "ok":result.is_ok()}),
            Some(&ctx.agent_id),
            ctx.stage_run_id.as_deref(),
        )?;
        result.map(|mut value| {
            value["broad_access"] = json!({
                "deletions": "project files cannot be deleted, renamed over or removed in automatic runs; ask the owner for a deletion",
                "scratch": "TMPDIR is a host scratch removed after the command",
                "scratch_cleaned": cleaned,
            });
            value
        })
    }

    /// Test3/13: host facts for the unknown card — the real tool, its
    /// target and whether a read-only check exists. Never model supplied.
    pub(crate) fn note_unknown_capability(
        &self,
        db: &Db,
        ctx: &ToolContext,
        action_id: &str,
    ) -> Result<(), ToolError> {
        let action = crate::actions::get(db, &ctx.project_id, action_id)?;
        let Some(card) =
            crate::cards::find_by_idem(db, &ctx.agent_id, &format!("unknown:{action_id}"))?
        else {
            return Ok(());
        };
        let tool = self
            .get(&action.tool)
            .filter(|t| t.mcp_generation() == action.mcp_generation.as_deref());
        let targets = tool
            .as_ref()
            .and_then(|tool| tool.write_targets(&action.input).ok())
            .unwrap_or_default();
        let target = if targets.is_empty() {
            unknown_target_summary(&action.input)
        } else {
            targets.join(", ")
        };
        crate::cards::annotate(
            db,
            &card.id,
            &[
                ("tool", serde_json::json!(action.tool)),
                ("target", serde_json::json!(target)),
                (
                    "reconcile_supported",
                    serde_json::json!(tool.is_some_and(|tool| tool.supports_reconcile())),
                ),
            ],
        )?;
        Ok(())
    }

    pub fn reconcile_action(
        &self,
        db: &Db,
        ctx: &ToolContext,
        action_id: &str,
    ) -> Result<CallOutcome, ToolError> {
        let action = crate::actions::get(db, &ctx.project_id, action_id)?;
        if action.agent_id != ctx.agent_id {
            return Err(ToolError::BadInput("reconciliation owner mismatch".into()));
        }
        if crate::actions::has_resolution(db, action_id)? {
            return Err(ToolError::BadInput(
                "action already resolved by owner".into(),
            ));
        }
        if action.state != "unknown" {
            return crate::actions::replay(&action)?
                .ok_or_else(|| ToolError::BadInput("action is not unknown".into()));
        }
        let tool = self.get(&action.tool);
        if action.tool.starts_with("mcp:")
            && tool
                .as_ref()
                .is_none_or(|t| t.mcp_generation() != action.mcp_generation.as_deref())
        {
            return Err(ToolError::OutcomeUnknown(action_id.into()));
        }
        let tool =
            tool.ok_or_else(|| ToolError::BadInput("reconciliation tool unavailable".into()))?;
        // Revocation also prevents querying an external service through an old
        // grant. False refusal costs owner intervention, not unauthorized IO.
        if !matches!(
            crate::permissions::evaluate_logged(
                db,
                ctx,
                tool.as_ref(),
                &action.tool,
                &action.input
            )?,
            crate::permissions::Decision::Allow { .. }
        ) {
            return Err(ToolError::OutcomeUnknown(action_id.into()));
        }
        let observed = tool
            .reconcile(db, &action.input, ctx, action_id)
            .unwrap_or_else(|_| Reconciliation::Unresolved {
                evidence: "read-only reconciliation failed".into(),
            });
        let result = crate::actions::record_reconciliation(db, ctx, action_id, observed);
        if matches!(result, Err(ToolError::OutcomeUnknown(_)))
            && crate::actions::authorize_idempotent_retry(
                db,
                ctx,
                action_id,
                tool.idempotency_contract(),
            )?
        {
            return self
                .exec_and_log(db, ctx, &action.tool, action.input, None, action_id, false)
                .map(CallOutcome::Done);
        }
        result
    }
}

// reliability 08: only structured validation errors prove no side effect;
// transport/IO/opaque execution failures after intent are conservatively unknown.
fn return_boundary(result: &Result<Value, ToolError>, uncertain: bool) -> Boundary {
    if matches!(
        result,
        Err(ToolError::NotExecuted(_)
            | ToolError::BadInput(_)
            | ToolError::RepairableInput { .. }
            | ToolError::PathEscape(_)
            | ToolError::WriteConflict { .. })
    ) {
        Boundary::Skipped
    } else if matches!(result, Err(ToolError::OutcomeUnknown(_)))
        || result.as_ref().is_ok_and(|v| v["timed_out"] == true)
        || (uncertain && result.is_err())
    {
        Boundary::Uncertain
    } else {
        Boundary::Returned
    }
}

pub(crate) fn effect_uncertain(risk: RiskClass, error: &ToolError) -> bool {
    if risk == RiskClass::Read {
        return false;
    }
    match error {
        ToolError::BadInput(_)
        | ToolError::RepairableInput { .. }
        | ToolError::PathEscape(_)
        | ToolError::NotExecuted(_)
        | ToolError::SupplierRejected { .. }
        | ToolError::WriteConflict { .. } => false,
        ToolError::Artifact(e) => !matches!(
            e.as_ref(),
            crate::artifacts::ArtifactError::MissingHeader
                | crate::artifacts::ArtifactError::MetadataConflict
                | crate::artifacts::ArtifactError::StaleReview
                | crate::artifacts::ArtifactError::MissingField(_)
                | crate::artifacts::ArtifactError::MissingSection { .. }
        ),
        _ => true,
    }
}

// ---------- 子模块（arch-review 票 11 / D14 拆分）----------
// 护栏层与内建实现各成文件；`pub use` 再导出保 `crate::tools::X` 路径不变。
pub(crate) mod browser;
mod builtin;
pub mod deps;
pub(crate) mod desktop;
pub(crate) mod effects;
pub(crate) mod path_io;
pub mod readstate;
mod safety;
pub(crate) mod schema;
pub mod verify_browser;
pub(crate) mod writeguard;
pub use builtin::*;
pub use safety::*;

#[cfg(test)]
mod tests;

pub(crate) mod host;

/// Test3/15/16: a per-run scratch identity. Process id alone collided when
/// two runs of one project overlapped (one run's cleanup killed the other).
pub(crate) fn run_nonce() -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "{}-{nanos:x}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

/// A short, display-only target for tools without a host write manifest.
fn unknown_target_summary(input: &Value) -> String {
    let raw = ["path", "url", "cmd", "command", "target"]
        .iter()
        .find_map(|key| input[*key].as_str())
        .unwrap_or_default();
    raw.chars().take(160).collect()
}

#[cfg(test)]
mod r1_seam_tests {
    /// R1-SPEC §5.1：narrow registry 必须 exactly fs_read + fixture_write_file——
    /// 多一个 builtin 混入 ingress snapshot 即窄表面证明失效。
    #[test]
    fn r1_fixture_narrow_is_exactly_two_tools() {
        let dir = tempfile::tempdir().unwrap();
        let r = super::Registry::r1_fixture_narrow(dir.path().join("exec.log"));
        assert!(r.get("fs_read").is_some());
        assert!(r.get("fixture_write_file").is_some());
        for absent in [
            "fs_write",
            "fs_patch",
            "bash",
            "fs_find",
            "fs_grep",
            "web_fetch",
        ] {
            assert!(
                r.get(absent).is_none(),
                "{absent} must not enter the narrow surface"
            );
        }
        assert_eq!(
            r.get("fixture_write_file").unwrap().risk(),
            super::RiskClass::Exec
        );
    }
}
