//! kernel runtime 组装（R1-SPEC §3.1/§3.6）：dispatcher + effect worker。
//!
//! 纪律（spec 原文）：
//! - dispatcher commit 后扫 outbox、发 lease command、派 worker；不得直接
//!   改 effect 状态（一切状态变更走 command）；
//! - worker 在收到 start ack 前不得产生外部副作用——对 scripted provider，
//!   调用 stream/complete 就算 I/O；
//! - worker completion 只报告观察事实；decider 决定分类；
//! - 模型/工具副作用只发生在 start ack 后；
//! - R1 crash/golden harness 串行控制 runtime 生命周期：同一 fixture
//!   project 任一时刻只启动一个 kernel runtime；跨进程互斥/fencing 不是
//!   R1 已解决能力（不得冒充）。

use super::clock::Clock;
use super::cmd::CommandEnvelope;
use super::writer::{KernelWriter, PostCommitNotice, WriterHandle};
use crate::provider::{ChatRequest, Message, ModelProvider, Role};
use rusqlite::Connection;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

/// runtime 构造参数。provider 按 model slot 注入——shadow_fixture 下只有
/// scripted provider（spec §2.2：不引入真实网络不确定性）。
pub struct RuntimeConfig {
    pub project_id: String,
    pub db_path: std::path::PathBuf,
    pub providers: HashMap<String, Arc<dyn ModelProvider>>,
    pub lease_duration_ms: i64,
    /// 测试可注入 deterministic nonce；生产由调用方生成唯一值。command
    /// caller 不得伪造为已有 incarnation（spec §3.6）。
    pub process_incarnation: String,
    /// tool effect 执行面（spec §2.2 窄文法）：P1 text-only 路径为 None——
    /// 无 tool effect 可调度；shadow_fixture 批路径必须提供。
    pub tool_exec: Option<ToolExecConfig>,
    /// test-only instrumentation：lease 接受后把 generation token 追加到
    /// jsonl——R1C-STALE-COMPLETION 需要以正确 generation 伪造迟到
    /// completion 证明 loser 路径。生产路径为 None；token 不落业务表。
    pub token_log_path: Option<std::path::PathBuf>,
    /// runtime 时钟（R2 spec §5.3）：生产 Realtime，测试 FakeClock——
    /// expiry/cancel 矩阵靠它消除真实等待。缺省 Realtime。
    pub clock: Option<Clock>,
    /// heartbeat 节奏覆盖（test-only）：生产 None=2000ms 缺省。cancel
    /// 反压矩阵的信号往返延迟上界=本节奏——测试调小到毫秒级使
    /// notice→停流 在 drip 流内确定性闭合。语义零变更：节奏本来就
    /// 是「约」量级（lease 延展按 max 纪律与节奏无关）。
    pub heartbeat_interval_ms: Option<u64>,
}

/// tool worker 的执行上下文冻结输入。repo_root 是 fixture project root
/// （已 canonicalize，spec §5.3）；exec_log 在 root 之外（instrumentation
/// 不得改变模型可见文件面）。
#[derive(Clone)]
pub struct ToolExecConfig {
    pub repo_root: std::path::PathBuf,
    pub exec_log_path: std::path::PathBuf,
    pub agent_id: String,
}

pub struct KernelRuntime {
    pub writer: WriterHandle,
    pub project_id: String,
    pub process_incarnation: String,
    /// runtime 边界时钟（spec §5.3）：envelope 盖章唯一来源。
    pub clock: Clock,
    dispatcher_join: Mutex<Option<std::thread::JoinHandle<()>>>,
    dispatcher_stop: Sender<()>,
    exporter_join: Mutex<Option<std::thread::JoinHandle<()>>>,
    exporter_stop: Sender<()>,
    /// 启动时刻（时钟在 runtime 边界，不进 decider）。
    started: std::time::Instant,
}

impl KernelRuntime {
    /// 启动 writer+dispatcher。调用方负责 harness 串行纪律（spec §3.6）。
    pub fn start(config: RuntimeConfig) -> Result<Self, crate::db::DbError> {
        let writer_conn = Connection::open(&config.db_path)?;
        writer_conn.pragma_update(None, "journal_mode", "WAL")?;
        writer_conn.pragma_update(None, "foreign_keys", "ON")?;
        writer_conn.pragma_update(None, "busy_timeout", 5000_i64)?;
        let read_conn = Connection::open(&config.db_path)?;
        read_conn.pragma_update(None, "busy_timeout", 5000_i64)?;
        let (notice_tx, notice_rx) = channel::<PostCommitNotice>();
        let writer = KernelWriter::spawn(writer_conn, config.project_id.clone(), notice_tx);
        // tool 执行 shim：shared-cache in-memory，每 runtime 迁移一次
        // （调查实证：逐次执行开库的全量迁移成本是全量套 t2 家族衰变
        // 的机制级根因，非负载表象——solo ~75ms、负载放大秒级）。
        // URI 必须进程内唯一：测试进程多 runtime 并存，同名共享库
        // 会跨测试串味（虽消费面真空，但 agents/permissions 等表若被
        // 写入会污染 bash 经 sessions 的空表读语义）。
        static SHIM_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let shim_uri = format!(
            "file:hxshm-{}-{}?mode=memory&cache=shared",
            std::process::id(),
            SHIM_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        );
        let shim_anchor = crate::db::Db::open_shim_anchor(&shim_uri)?;
        let clock = config.clock.clone().unwrap_or(Clock::Realtime);
        let (stop_tx, stop_rx) = channel::<()>();
        let dispatcher = Dispatcher {
            project_id: config.project_id.clone(),
            read_conn,
            writer: writer.clone(),
            providers: config.providers,
            lease_duration_ms: config.lease_duration_ms,
            process_incarnation: config.process_incarnation.clone(),
            tool_exec: config.tool_exec,
            token_log_path: config.token_log_path.clone(),
            clock: clock.clone(),
            heartbeat_interval_ms: config.heartbeat_interval_ms.unwrap_or(2000),
            spawned: HashSet::new(),
            tokens: HashMap::new(),
            _shim_anchor: shim_anchor,
            shim_uri,
        };
        // ScanRecovery 只在 runtime startup 运行（spec §6.5）：先于
        // dispatcher 首次扫描提交——分类写入单事务完成后 pending 重派/
        // outcome_unknown 事实才面对 dispatcher。同 incarnation 重扫幂等
        // （scan_key 派生，spec §4.3）。
        {
            let env = CommandEnvelope::new(
                super::CMD_SCAN_RECOVERY,
                super::cmd::scan_key(&config.project_id, &config.process_incarnation),
                // payload 只带 incarnation——scan_wall_ms 曾在此但从未
                // 被 decider 使用（wall 取 envelope.received_wall_ms），
                // 且破坏 exact-duplicate 幂等指纹：同 incarnation 重扫
                // wall 必不同 → idempotency_conflict 假 rejected。
                serde_json::json!({
                    "process_incarnation": config.process_incarnation,
                }),
                clock.now_ms(),
            )
            .with_incarnation(&config.process_incarnation);
            let receipt = writer.submit(env);
            // scan 失败不静默——runtime 启动失败比错误分类好（fail-closed）。
            // 首启空库 scan 是合法 no-op accepted；rejected 即实现错误信号。
            assert!(
                receipt.status == super::cmd::ReceiptStatus::Accepted,
                "ScanRecovery must accept at startup: {:?}",
                receipt.error_code
            );
        }
        let drain_project_id = config.project_id.clone();
        let join = std::thread::spawn(move || dispatcher.run(notice_rx, stop_rx));
        // exporter drain 独立线程（slice 2 修正）：slice 1 挂在
        // dispatcher commit-notice 关键路径上——read_conn 写 tx 与 writer
        // BEGIN IMMEDIATE 争锁可 stall 派发循环（busy_timeout 上界 5s），
        // turn 推进被会计展示面拖累是范畴错误。独立线程+独立连接+定时器
        // 驱动：lag 有界（200ms 节奏）且崩溃安全不变（outbox cursor
        // 幂等，投影永远可重建——translated 行丢失由后轮补齐）。
        let (exporter_stop_tx, exporter_stop_rx) = channel::<()>();
        let exporter_join = {
            let db_path = config.db_path.clone();
            let project_id = drain_project_id.clone();
            std::thread::spawn(move || {
                let Ok(conn) = Connection::open(&db_path) else {
                    return;
                };
                let _ = conn.pragma_update(None, "busy_timeout", 5000_i64);
                loop {
                    if exporter_stop_rx.try_recv().is_ok() {
                        // 停止前终扫——drain/停止语义与 kernel in-flight
                        // drain 同构：尽量不留未翻译残留（崩溃也安全，
                        // 这只是 lag 优化不是正确性依赖）。
                        let _ = super::exporter::drain(&conn, &project_id);
                        break;
                    }
                    let _ = super::exporter::drain(&conn, &project_id);
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
            })
        };
        Ok(Self {
            writer,
            project_id: config.project_id,
            process_incarnation: config.process_incarnation,
            clock,
            dispatcher_join: Mutex::new(Some(join)),
            dispatcher_stop: stop_tx,
            exporter_join: Mutex::new(Some(exporter_join)),
            exporter_stop: exporter_stop_tx,
            started: std::time::Instant::now(),
        })
    }

    /// envelope 盖章入口（spec §3.5）：received_wall_ms 由 runtime 在
    /// submission 处盖章，worker/owner payload 自带时间只是 evidence。
    pub fn envelope(&self, kind: &str, idempotency_key: String, payload: Value) -> CommandEnvelope {
        let mut env = CommandEnvelope::new(kind, idempotency_key, payload, self.clock.now_ms());
        env.process_incarnation = self.process_incarnation.clone();
        env
    }

    pub fn submit(
        &self,
        kind: &str,
        idempotency_key: String,
        payload: Value,
    ) -> super::cmd::Receipt {
        let env = self.envelope(kind, idempotency_key, payload);
        self.writer.submit(env)
    }

    /// test-only：以指定 incarnation 提交——crash matrix 用其模拟死亡
    /// incarnation 的僵尸 worker 迟到 completion（R1C-STALE-COMPLETION：
    /// 真实僵尸出示的是自己合法的 lease 凭证，token 验证身份、状态机
    /// 验证时效——harness 必须能重建同一 credential 面）。
    #[cfg(test)]
    pub fn submit_as(
        &self,
        incarnation: &str,
        kind: &str,
        idempotency_key: String,
        payload: Value,
    ) -> super::cmd::Receipt {
        let mut env = self.envelope(kind, idempotency_key, payload);
        env.process_incarnation = incarnation.to_string();
        self.writer.submit(env)
    }

    pub fn uptime(&self) -> std::time::Duration {
        self.started.elapsed()
    }

    pub fn shutdown(&self) {
        // spec §4.2 幽灵预占自然层：runtime 停止流程强制最终
        // ScanRecovery 再退出——death 瞬间 started/leased effect 的
        // outstanding reservation 在此 terminalize（started 无 winner
        // →outcome_unknown settle；leased 未 start→supersede+voided），
        // 并写 kernel_runtime_stopped fact（会计展示面区分活跃/残留
        // 的最强证据）。同步 submit 完成才停线程——writer 还活着是
        // 前提，故必须先于 writer.shutdown()。失败不阻断停止流程：
        // 停止是 owner/进程生命周期动作不可 veto，残留由下次 boot 的
        // startup scan 或 reconcile 维护动作兜底（scan 幂等同构）。
        let final_key = format!(
            "scan:{}:{}:final",
            self.project_id, self.process_incarnation
        );
        let env = CommandEnvelope::new(
            super::CMD_SCAN_RECOVERY,
            final_key,
            serde_json::json!({
                "process_incarnation": self.process_incarnation,
                "final": true,
            }),
            self.clock.now_ms(),
        )
        .with_incarnation(&self.process_incarnation);
        let _ = self.writer.submit(env);
        let _ = self.dispatcher_stop.send(());
        let _ = self.exporter_stop.send(());
        self.writer.shutdown();
        if let Some(join) = self.dispatcher_join.lock().unwrap().take() {
            let _ = join.join();
        }
        if let Some(join) = self.exporter_join.lock().unwrap().take() {
            let _ = join.join();
        }
    }
}

impl Drop for KernelRuntime {
    fn drop(&mut self) {
        let _ = self.dispatcher_stop.send(());
        let _ = self.exporter_stop.send(());
        self.writer.shutdown();
    }
}

static TOKEN_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// dispatcher lease 扫描行（clippy type_complexity 因子化）：attempt/
/// effect 标识+kind+input/resolution facts+owning turn 与 per-attempt agent。
type LeaseScanRow = (
    String,
    String,
    String,
    Value,
    Value,
    Option<String>,
    Option<String>,
);

struct Dispatcher {
    project_id: String,
    read_conn: Connection,
    writer: WriterHandle,
    providers: HashMap<String, Arc<dyn ModelProvider>>,
    lease_duration_ms: i64,
    process_incarnation: String,
    tool_exec: Option<ToolExecConfig>,
    token_log_path: Option<std::path::PathBuf>,
    clock: Clock,
    heartbeat_interval_ms: u64,
    /// 已派 worker 的 attempt——内存调度状态，不是业务事实（重启后由
    /// ScanRecovery 按 durable facts 重建，spec §6.5）。
    spawned: HashSet<String>,
    /// lease token 明文（只 hash 持久化；worker packet 携带明文用于
    /// start/heartbeat/complete 的 generation 校验）。
    tokens: HashMap<String, String>,
    /// 锚点连接持活 shared-cache shim 库（worker 首开前库必须存在；
    /// worker 自连后任一存活连接续命）。唯一目的是生命周期——
    /// 字段不读，下划线豁免 dead_code。
    _shim_anchor: crate::db::Db,
    shim_uri: String,
}

impl Dispatcher {
    fn run(mut self, notice_rx: Receiver<PostCommitNotice>, stop_rx: Receiver<()>) {
        // 启动即扫一遍（ConfigureKernel 前的命令面不存在 pending effect，
        // 但 recovery 重启路径有——spec §6.5 pending 无 lease 可重新 dispatch）。
        self.scan();
        let mut last_live_scan = std::time::Instant::now();
        let mut live_scan_seq: i64 = 0;
        loop {
            if stop_rx.try_recv().is_ok() {
                break;
            }
            match notice_rx.recv_timeout(std::time::Duration::from_millis(50)) {
                Ok(_) => self.scan(),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
            // R2-P4 lease expiry 矩阵（spec §5.3）：live 过期分类的唯一
            // 触发面——commit-notice 扫描只驱动 dispatch 维度不评估时钟。
            // 1s 节奏：过期判定精度要求=秒级（lease 30s/收紧 10s 量级）。
            // key 带递增序号——startup scan_key 幂等槽不被占用，每次扫描
            // 都是新 envelope（扫面空转时零事件零 mutation，成本可控；
            // 命令行增长与 heartbeat 同量级，P6 硬化期再评估合并）。
            if last_live_scan.elapsed() >= std::time::Duration::from_secs(1) {
                last_live_scan = std::time::Instant::now();
                live_scan_seq += 1;
                let mut env = CommandEnvelope::new(
                    super::CMD_SCAN_RECOVERY,
                    format!(
                        "scan:{}:{}:live-{live_scan_seq}",
                        self.project_id, self.process_incarnation
                    ),
                    serde_json::json!({}),
                    self.clock.now_ms(),
                );
                env.process_incarnation = self.process_incarnation.clone();
                env.actor_kind = "dispatcher".into();
                env.actor_id = "dispatcher".into();
                let _ = self.writer.submit(env);
            }
        }
    }

    /// commit 后扫 outbox（spec §3.1 dispatcher 责任）。只读查询——状态
    /// 变更全走 command。
    fn scan(&mut self) {
        // 1. pending effects → lease。
        let pending: Vec<(String, Option<String>, i64)> = (|| {
            let mut st = self
                .read_conn
                .prepare(
                    "SELECT effect_id,turn_id,current_attempt_no FROM kernel_effects WHERE project_id=?1 AND state='pending' ORDER BY created_event_seq",
                )
                .ok()?;
            let rows = st
                .query_map([&self.project_id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, i64>(2)?))
                })
                .ok()?;
            Some(rows.flatten().collect())
        })()
        .unwrap_or_default();
        for (effect_id, _turn_id, current_attempt_no) in pending {
            let attempt_no = current_attempt_no + 1;
            // lease token 由 command submitter（本 dispatcher）生成——decider
            // 外/runtime 边界，不污染 pure 面（spec §3.5）。
            let token = format!(
                "lt-{}-{}-{}",
                self.process_incarnation,
                self.clock.now_ms(),
                TOKEN_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            );
            let token_sha = crate::kernel::canon::sha256_hex(token.as_bytes());
            let payload = serde_json::json!({
                "effect_id": effect_id,
                "attempt_no": attempt_no,
                "worker_id": format!("w-{}", self.process_incarnation),
                "lease_duration_ms": self.lease_duration_ms,
                "lease_token_sha256": token_sha,
            });
            let mut env = CommandEnvelope::new(
                super::CMD_LEASE_EFFECT,
                super::cmd::lease_key(&effect_id, attempt_no),
                payload,
                self.clock.now_ms(),
            );
            env.process_incarnation = self.process_incarnation.clone();
            env.actor_kind = "dispatcher".into();
            env.actor_id = "dispatcher".into();
            let receipt = self.writer.submit(env);
            if receipt.status == super::cmd::ReceiptStatus::Accepted {
                // test-only instrumentation（R1C-STALE-COMPLETION）：generation
                // token 落 jsonl——进程死后 parent 仍能按正确 generation 伪造
                // 迟到 completion。不是业务事实，不进决策面。
                if let Some(path) = &self.token_log_path {
                    if let Ok(mut f) = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)
                    {
                        use std::io::Write;
                        let _ = writeln!(
                            f,
                            "{{\"effect_id\":\"{}\",\"attempt_no\":{},\"token\":\"{}\"}}",
                            effect_id, attempt_no, token
                        );
                    }
                }
                self.tokens.insert(effect_id.clone(), token);
            }
        }
        // 2. leased attempts 未派 worker → materialize + spawn。
        // R2-P5a：per-attempt agent_id 从 owning turn 事实取（生产 multi-agent
        // 项目共享 per-project runtime——ToolContext.agent_id 进 readstate
        // 记录/bash session 标签，runtime-wide fixture 标签在生产是错标）。
        // flatten 清除（R2-ACCEPT-2 模式级纪律同族）：行 decode 失败=
        // schema 漂移/DB 损坏，panic fail-loud 不静默吞行——静默跳过
        // leased attempt 是 effect 永久悬空的隐形死锁源。
        let leased: Vec<LeaseScanRow> = (|| {
            let mut st = self
                .read_conn
                .prepare(
                    "SELECT a.attempt_id,a.effect_id,e.kind,e.input_json,e.resolution_json,e.turn_id,t.agent_id
                     FROM kernel_effect_attempts a JOIN kernel_effects e ON e.project_id=a.project_id AND e.effect_id=a.effect_id
                     LEFT JOIN kernel_turns t ON t.project_id=e.project_id AND t.turn_id=e.turn_id
                     WHERE a.project_id=?1 AND a.state='leased' AND e.state='leased'",
                )
                .ok()?;
            let rows = st
                .query_map([&self.project_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        crate::kernel::schema_json(r.get::<_, String>(3)?),
                        crate::kernel::schema_json(r.get::<_, String>(4)?),
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, Option<String>>(6)?,
                    ))
                })
                .ok()?;
            Some(
                rows.collect::<Result<Vec<_>, _>>()
                    .expect("lease scan row decode failure—schema drift, never drop rows silently"),
            )
        })()
        .unwrap_or_default();
        for (attempt_id, effect_id, kind, input_json, resolution_json, turn_id, turn_agent_id) in
            leased
        {
            if self.spawned.contains(&attempt_id) {
                continue;
            }
            let Some(token) = self.tokens.get(&effect_id).cloned() else {
                continue;
            };
            if kind == "tool" {
                let Some(exec) = self.tool_exec.clone() else {
                    continue;
                };
                let tool_name = input_json["tool_name"].as_str().unwrap_or("").to_string();
                let tool_input = input_json["input"].clone();
                self.spawned.insert(attempt_id.clone());
                // per-attempt agent 覆盖（R2-P5a）：turn 事实携带的 agent_id
                // 优先于 runtime-wide exec 标签；缺席（孤儿 effect/fixture）
                // 回退 exec.agent_id 不变。
                let mut exec = exec.clone();
                if let Some(aid) = &turn_agent_id {
                    exec.agent_id = aid.clone();
                }
                let worker = ToolWorker {
                    heartbeat_interval_ms: self.heartbeat_interval_ms,
                    writer: self.writer.clone(),
                    process_incarnation: self.process_incarnation.clone(),
                    effect_id,
                    attempt_id,
                    token,
                    shim_uri: self.shim_uri.clone(),
                    tool_name,
                    input: tool_input,
                    effect_input: input_json.clone(),
                    exec,
                    clock: self.clock.clone(),
                };
                std::thread::spawn(move || worker.run());
                continue;
            }
            if kind != "model_request" {
                continue;
            }
            let Some(turn_id) = turn_id else { continue };
            // materialize：base facts + frozen env + materialize_wall_ms 全部
            // 来自 durable facts——崩溃重放同一 attempt 不得重新观察（spec §3.3）。
            let Some((request, _materialize_wall_ms)) = self.materialize_model_request(
                &turn_id,
                &input_json,
                &resolution_json,
                &effect_id,
                &attempt_id,
            ) else {
                continue;
            };
            let model_slot = resolution_json["model_slot"]
                .as_str()
                .unwrap_or("default")
                .to_string();
            let Some(provider) = self.providers.get(&model_slot).cloned() else {
                continue;
            };
            self.spawned.insert(attempt_id.clone());
            let worker = ModelWorker {
                heartbeat_interval_ms: self.heartbeat_interval_ms,
                writer: self.writer.clone(),
                process_incarnation: self.process_incarnation.clone(),
                effect_id,
                attempt_id,
                token,
                request,
                provider,
                clock: self.clock.clone(),
                repo_root: self.tool_exec.as_ref().map(|t| t.repo_root.clone()),
            };
            std::thread::spawn(move || worker.run());
        }
    }

    /// spec §3.3：dispatcher 在 lease 后由 durable facts deterministic 生成
    /// tail 并 materialize `ChatRequest`；禁止凭当前项目配置重组（§4.5）。
    fn materialize_model_request(
        &self,
        turn_id: &str,
        input_json: &Value,
        resolution_json: &Value,
        effect_id: &str,
        attempt_id: &str,
    ) -> Option<(ChatRequest, i64)> {
        let through_seq = input_json["messages_through_seq"].as_i64()?;
        let round = input_json["round_in_continuation"].as_i64()?;
        let max_rounds = input_json["max_rounds"].as_i64()?;
        // lease event payload 的 materialize_wall_ms 是唯一权威盖章。
        let materialize_wall_ms: i64 = self
            .read_conn
            .query_row(
                "SELECT json_extract(payload_json,'$.materialize_wall_ms') FROM kernel_events
                 WHERE project_id=?1 AND kind='effect_lease_committed'
                 AND json_extract(payload_json,'$.effect_id')=?2 AND json_extract(payload_json,'$.attempt_id')=?3
                 ORDER BY seq DESC LIMIT 1",
                rusqlite::params![self.project_id, effect_id, attempt_id],
                |r| r.get(0),
            )
            .ok()?;
        let (tools_json, model_slot): (String, String) = self
            .read_conn
            .query_row(
                "SELECT initial_tools_json,model_slot FROM kernel_turns WHERE project_id=?1 AND turn_id=?2",
                rusqlite::params![self.project_id, turn_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok()?;
        let frozen_env = resolution_json.pointer("/frozen_env").cloned().or_else(|| {
            // frozen env 在 turn resolution（spec §3.3）——effect resolution
            // 引用 resolution_sha256；从 turn resolution 取。
            self.read_conn
                .query_row(
                    "SELECT json_extract(resolution_json,'$.frozen_env') FROM kernel_turns WHERE project_id=?1 AND turn_id=?2",
                    rusqlite::params![self.project_id, turn_id],
                    |r| r.get::<_, String>(0),
                )
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
        })?;
        let mut st = self
            .read_conn
            .prepare(
                "SELECT role,content_json FROM kernel_turn_messages WHERE project_id=?1 AND turn_id=?2 AND seq<=?3 ORDER BY seq",
            )
            .ok()?;
        let rows = st
            .query_map(
                rusqlite::params![self.project_id, turn_id, through_seq],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .ok()?;
        let mut messages: Vec<Message> = Vec::new();
        for row in rows.flatten() {
            let role = match row.0.as_str() {
                "system" => Role::System,
                "user" => Role::User,
                "assistant" => Role::Assistant,
                "tool" => Role::Tool,
                _ => continue,
            };
            let content: Vec<crate::provider::ContentBlock> = serde_json::from_str(&row.1).ok()?;
            messages.push(Message { role, content });
        }
        let tail_text = crate::kernel::decider::materialize_tail_text(
            &frozen_env,
            round,
            max_rounds,
            materialize_wall_ms,
        );
        messages.push(Message {
            role: Role::User,
            content: vec![crate::provider::ContentBlock::Text {
                text: tail_text,
                citations: None,
            }],
        });
        let tools: Vec<crate::provider::ToolDef> = serde_json::from_str(&tools_json).ok()?;
        let _ = model_slot;
        // frozen ingress 原样重放（spec §3.7）：search_route 在 turn
        // resolution 冻结，恢复/重建必须 byte-identical——golden parity
        // model_request byte-exact 面依赖此（cross-parity 首跑实证：
        // hardcoded None 与 legacy Unavailable 语义不等价）。
        let search_route: Option<Box<crate::search_route::SearchRoute>> = self
            .read_conn
            .query_row(
                "SELECT json_extract(resolution_json,'$.search_route') FROM kernel_turns WHERE project_id=?1 AND turn_id=?2",
                rusqlite::params![self.project_id, turn_id],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .filter(|v| !v.is_null())
            .and_then(|v| serde_json::from_value::<crate::search_route::SearchRoute>(v).ok())
            .map(Box::new);
        Some((
            ChatRequest {
                model_slot: resolution_json["model_slot"]
                    .as_str()
                    .unwrap_or("default")
                    .into(),
                messages,
                tools,
                search_route,
            },
            materialize_wall_ms,
        ))
    }
}

/// R2-P4 lease expiry 矩阵的 worker 侧义务（spec §5.3）：lease 存续期
/// 按节奏 heartbeat——缺席即过期证据。返回停止旗（置 true 即退出）。
/// 2s 节奏：lease_duration 30s 默认下 15 跳/lease，收紧 10s 下 5 跳——
/// 时钟矩阵精度要求远低于此粒度。
/// heartbeat 线程参数包（clippy 纪律：多项身份/配置成组传递）。
struct HeartbeatParams {
    writer: WriterHandle,
    process_incarnation: String,
    effect_id: String,
    attempt_id: String,
    token_sha: String,
    clock: Clock,
    interval_ms: u64,
    // R2-P4 cancel 反压（spec §5.2）：decider 在 turn cancelling 时给
    // heartbeat receipt 附 turn_cancelling 通知，本线程置此旗——
    // worker 执行侧（StreamSink/exec 循环）读旗叫停。None=无反压义务。
    cancel_flag: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

fn spawn_heartbeat(p: HeartbeatParams) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    let HeartbeatParams {
        writer,
        process_incarnation,
        effect_id,
        attempt_id,
        token_sha,
        clock,
        interval_ms,
        cancel_flag,
    } = p;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_t = stop.clone();
    std::thread::spawn(move || {
        let mut seq: i64 = 0;
        loop {
            // 200ms 粒度检查停止旗——exec 完成到 heartbeat 退出最大延迟
            // 有界，completion 后的迟到 heartbeat 由 generation 校验拒绝。
            // 停止旗检查粒度=min(200ms, interval)——interval 调小的
            // 测试场景下退出延迟仍有界。
            let step = interval_ms.clamp(1, 200);
            let mut waited = 0u64;
            while waited < interval_ms.max(1) {
                if stop_t.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(step));
                waited += step;
            }
            seq += 1;
            let mut env = CommandEnvelope::new(
                super::CMD_HEARTBEAT_EFFECT,
                super::cmd::heartbeat_key(&effect_id, &attempt_id, seq),
                serde_json::json!({
                    "effect_id": effect_id,
                    "attempt_id": attempt_id,
                    "lease_token_sha256": token_sha,
                    "heartbeat_seq": seq,
                }),
                clock.now_ms(),
            );
            env.process_incarnation = process_incarnation.clone();
            env.actor_kind = "worker".into();
            env.actor_id = format!("w-{process_incarnation}");
            // 拒绝不打断：stale/expired 拒绝是预期终局面，worker 的义务
            // 只是存续期如实上报。
            let receipt = writer.submit(env);
            // spec §5.2 cancel notice：turn_cancelling 是信息性侧信道
            // （receipt 接受语义不变）——置旗即完成 worker 侧义务，停流
            // 与 completion observation 由执行侧闭环。
            if receipt.notice.as_deref() == Some("turn_cancelling") {
                if let Some(flag) = &cancel_flag {
                    flag.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }
    });
    stop
}

/// model effect worker（spec §3.6 协议）：
/// submit MarkEffectStarted → 等 committed ack → 之后才可 provider I/O →
/// submit CompleteEffect exactly once。heartbeat 在 I/O 期间按 lease
/// 节奏发出（scripted provider 同步返回，R1 fixture 心跳路径由 blocking
/// fixture 构造，spec §7.2）。
struct ModelWorker {
    heartbeat_interval_ms: u64,
    writer: WriterHandle,
    process_incarnation: String,
    effect_id: String,
    attempt_id: String,
    token: String,
    request: ChatRequest,
    provider: Arc<dyn ModelProvider>,
    clock: Clock,
    /// fs evidence 采集的项目根（R2-P3 T1）：tool_use 块里的 fs_read
    /// 路径判定 I/O 在 worker 边界采集，decider 侧 ReplayIo 纯回放。
    /// None=未配置工具面→fs evidence 缺失→decider fail-closed。
    repo_root: Option<std::path::PathBuf>,
}

impl ModelWorker {
    fn token_sha(&self) -> String {
        crate::kernel::canon::sha256_hex(self.token.as_bytes())
    }

    fn envelope(&self, kind: &str, key: String, payload: Value) -> CommandEnvelope {
        let mut env = CommandEnvelope::new(kind, key, payload, self.clock.now_ms());
        env.process_incarnation = self.process_incarnation.clone();
        env.actor_kind = "worker".into();
        env.actor_id = format!("w-{}", self.process_incarnation);
        env
    }

    fn run(self) {
        // 1. start witness。
        let start = self.envelope(
            super::CMD_MARK_EFFECT_STARTED,
            super::cmd::start_key(&self.effect_id, &self.attempt_id),
            serde_json::json!({
                "effect_id": self.effect_id,
                "attempt_id": self.attempt_id,
                "lease_token_sha256": self.token_sha(),
                "started_wall_ms": self.clock.now_ms(),
            }),
        );
        let receipt = self.writer.submit(start);
        if receipt.status != super::cmd::ReceiptStatus::Accepted {
            // typed loser：stale lease/attempt——不得产生外部副作用（spec §3.6）。
            return;
        }
        // R2-P4：streaming 是长 I/O——heartbeat 义务与 tool worker 同。
        // cancel 反压旗（spec §5.2）：heartbeat 通知置旗→sink 读旗返
        // false→ProviderError::Interrupted 作 completion observation
        // 回灌（legacy 票 04 唯一反压通道原样继承）。
        let cancel_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hb_stop = spawn_heartbeat(HeartbeatParams {
            writer: self.writer.clone(),
            process_incarnation: self.process_incarnation.clone(),
            effect_id: self.effect_id.clone(),
            attempt_id: self.attempt_id.clone(),
            token_sha: self.token_sha(),
            clock: self.clock.clone(),
            interval_ms: self.heartbeat_interval_ms,
            cancel_flag: Some(cancel_flag.clone()),
        });
        // 2. ack 后才允许 I/O。R2 spec §3.1.1：真实 substrate 经 stream()
        // ——scripted provider 的默认 stream 实现 = complete+一次性全文
        // delta（诚实兜底不造假流），R1 fixture 语义不回归；真 HTTP
        // provider 走真 SSE 全链。
        //
        // checkpoint 三触发器（spec §5.1，取先到）：累计约 4KB 未
        // checkpoint 文本/距上次 checkpoint 约 1s（delta 驱动检查——
        // 「约」覆盖稀疏 delta 的粒度，无独立计时线程）/content block
        // 边界。block 边界触发器暂缓：StreamDelta 只有 Text/Thinking 两
        // 型，codec 不透出块边界而 codec diff 为零是反向义务——已回问
        // spec/PM，未决前 text-only 面不受影响（单块响应的块边界即终态
        // checkpoint，必落纪律已覆盖）。
        let mut acc_text = String::new();
        let mut acc_thinking = String::new();
        let mut pending_bytes = 0usize;
        let mut last_checkpoint_wall = self.clock.now_ms();
        let mut checkpoint_seq: i64 = 0;
        let bytes_observed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let bytes_flag = bytes_observed.clone();
        let outcome = {
            let mut sink = |delta: &crate::provider::StreamDelta| -> bool {
                // spec §5.2 反压叫停：旗已置即返 false——provider 侧折
                // 叠为 Interrupted 完成观察，流不再消费一个 token。
                if cancel_flag.load(std::sync::atomic::Ordering::Relaxed) {
                    return false;
                }
                bytes_flag.store(true, std::sync::atomic::Ordering::Relaxed);
                match delta {
                    crate::provider::StreamDelta::Text(t) => {
                        pending_bytes += t.len();
                        acc_text.push_str(t);
                    }
                    crate::provider::StreamDelta::Thinking(t) => {
                        pending_bytes += t.len();
                        acc_thinking.push_str(t);
                    }
                }
                let now = self.clock.now_ms();
                let trigger = if pending_bytes >= 4096 {
                    Some("size_4kb")
                } else if now - last_checkpoint_wall >= 1000 {
                    Some("elapsed_1s")
                } else {
                    None
                };
                if let Some(trigger) = trigger {
                    // token delta 永不落库——checkpoint 是 coarse 累计段
                    // （spec §5.1 纪律）。失败不阻断流：checkpoint 是取证
                    // 事实不是业务关键路径，乱序/拒绝由 decider 闸守护。
                    let checkpoint = self.envelope(
                        super::CMD_COMMIT_STREAM_CHECKPOINT,
                        super::cmd::checkpoint_key(
                            &self.effect_id,
                            &self.attempt_id,
                            checkpoint_seq,
                        ),
                        serde_json::json!({
                            "effect_id": self.effect_id,
                            "attempt_id": self.attempt_id,
                            "lease_token_sha256": self.token_sha(),
                            "checkpoint_seq": checkpoint_seq,
                            "trigger": trigger,
                            "content": {
                                "block_ordinal": 0,
                                "text": acc_text,
                                "thinking": acc_thinking,
                            },
                        }),
                    );
                    let receipt = self.writer.submit(checkpoint);
                    if receipt.status == super::cmd::ReceiptStatus::Accepted {
                        checkpoint_seq += 1;
                        pending_bytes = 0;
                        last_checkpoint_wall = now;
                        // R2C-CRASH-MIDSTREAM 注入点（crash_hooks.rs 注释
                        // 有确定性论证）：checkpoint 已 durable、流阻塞在
                        // sink 内——死亡时刻两事实无竞态。
                        super::crash_hooks::maybe_exit(super::crash_hooks::WORKER_AFTER_CHECKPOINT);
                    }
                }
                true
            };
            self.provider.stream(&self.request, &mut sink)
        };
        hb_stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let bytes_observed = bytes_observed.load(std::sync::atomic::Ordering::Relaxed);
        // 3. completion 只报告观察事实（spec §3.6）；decider 决定分类。
        let mut observation = match outcome {
            Ok(resp) => {
                let stop = match resp.stop {
                    crate::provider::StopReason::EndTurn => "end_turn",
                    crate::provider::StopReason::ToolUse => "tool_use",
                    crate::provider::StopReason::MaxTokens => "max_tokens",
                    crate::provider::StopReason::Error => "error",
                };
                serde_json::json!({
                    "status": "ok",
                    "stop_reason": stop,
                    "content": serde_json::to_value(&resp.content).unwrap_or(Value::Null),
                    "usage": {
                        "observed_model": resp.usage.observed_model,
                        "model_conflict": resp.usage.model_conflict,
                        "unpriced": resp.usage.unpriced,
                        "prompt_reported": resp.usage.prompt_reported,
                        "completion_reported": resp.usage.completion_reported,
                        "prompt_tokens": resp.usage.prompt_tokens,
                        "completion_tokens": resp.usage.completion_tokens,
                    },
                })
            }
            Err(err) => {
                let usage = err.usage();
                let empty = crate::provider::Usage::default();
                let usage = usage.unwrap_or(&empty);
                serde_json::json!({
                    "status": "error",
                    // failure_code 词表 1:1 继承 legacy（spec §3.1.2 纪律：
                    // 同一函数不新造）——retryable/partial 分类的事实输入。
                    "failure_code": crate::model_failure::failure_code(&err),
                    "bytes_observed": bytes_observed,
                    "error_class": format!("{err:?}").split(' ').next().unwrap_or("unknown"),
                    "usage": {
                        "observed_model": usage.observed_model.clone(),
                        "model_conflict": usage.model_conflict,
                        "unpriced": usage.unpriced,
                        "prompt_reported": usage.prompt_reported,
                        "completion_reported": usage.completion_reported,
                        "prompt_tokens": usage.prompt_tokens,
                        "completion_tokens": usage.completion_tokens,
                    },
                })
            }
        };
        // R2-P3 T1：tool_use 块中的 fs_read 路径判定 evidence 在 worker
        // 边界采集（spec §3.3——I/O 不进 decider）。同一纯核跑 RecordingIo
        // 恰好录下控制流触碰的全部 key——evidence 完备性是构造性保证不
        // 是人工清单。verdict 本身丢弃：判定唯一权威是 decider 的 ReplayIo
        // 重放（时点解耦由对拍 harness 验证）。
        if let (Some(root), Some(blocks)) = (
            self.repo_root.clone(),
            observation["content"].as_array().cloned(),
        ) {
            let mut fs_evidence = serde_json::Map::new();
            let mut captures = serde_json::Map::new();
            for block in &blocks {
                if block["type"].as_str() != Some("tool_use") {
                    continue;
                }
                let (Some(call_id), Some(name)) = (block["id"].as_str(), block["name"].as_str())
                else {
                    continue;
                };
                // fs 三族共用同一 evidence 采集：写面判定链（repo_path/
                // sensitive/ownership 解析）与读面共享 canonicalize 等
                // I/O 原语——evidence key 按路径字符串索引天然兼容。
                // 写面额外跑 builtin_deny+ownership 纯核采集其 query 序列。
                if !matches!(name, "fs_read" | "fs_write" | "fs_patch") {
                    continue;
                }
                let raw = block["input"]["path"].as_str().unwrap_or("");
                let rec = crate::tools::path_io::RecordingIo::new();
                let _ = crate::tools::path_io::core_agent_read_path(&rec, &root, raw);
                if name != "fs_read" {
                    // 写面：ownership glob 是 decider 侧冻结事实不进采集
                    // （纯字符串无 I/O）——采集只录 io query；globs 用
                    // 空切片跑 builtin 链不影响其 io query 序列。
                    let _ = crate::tools::path_io::core_fs_write_builtin_deny(&rec, &root, raw);
                    let _ =
                        crate::tools::path_io::core_write_ownership_violates(&rec, &root, raw, &[]);
                }
                let ev = rec.evidence.into_inner().unwrap_or_default();
                if let Ok(v) = serde_json::to_value(&ev) {
                    fs_evidence.insert(call_id.to_string(), v);
                }
                // R2-P3 T2 writeguard capture（spec §3.3.2）：审批绑定完整
                // durable target manifest。capture 在 completion 提交边界采集
                // ——与 batch decision/permission request 同一逻辑时点（legacy
                // capture 在 ask 生成前，序位等价）。manifest 算法复用
                // writeguard::targets_manifest 单实现 byte-exact；采集失败
                // （逃逸/IO）即无 capture——decider 侧缺 evidence fail-closed
                // 不 lease。fs_patch 的 write_targets 与 fs_write 同为单 path。
                if matches!(name, "fs_write" | "fs_patch") {
                    let root_c = root.canonicalize().unwrap_or_else(|_| root.clone());
                    if let Ok(manifest) =
                        crate::tools::writeguard::targets_manifest(&root_c, &[raw.to_string()])
                    {
                        captures.insert(call_id.to_string(), Value::String(manifest));
                    }
                }
            }
            if !fs_evidence.is_empty() {
                observation["fs_evidence"] = Value::Object(fs_evidence);
            }
            if !captures.is_empty() {
                observation["writeguard_capture"] = Value::Object(captures);
            }
        }
        // crash hook：provider script pop 完成、CompleteEffect 未提交
        // （R1C-C3-MODEL 注入点，spec §6.1）。
        super::crash_hooks::maybe_exit(super::crash_hooks::WORKER_AFTER_IO);
        let complete = self.envelope(
            super::CMD_COMPLETE_EFFECT,
            super::cmd::complete_key(&self.effect_id, &self.attempt_id),
            serde_json::json!({
                "effect_id": self.effect_id,
                "attempt_id": self.attempt_id,
                "lease_token_sha256": self.token_sha(),
                "observation": observation,
            }),
        );
        let _ = self.writer.submit(complete);
    }
}

/// tool effect worker（spec §3.6 同一协议）：start witness ack 前不得产生
/// 外部副作用——对 fixture write，打开目标文件写即算 I/O；对 fs_read，
/// 打开文件读即算 I/O。worker 线程不持有可写 Db（spec §3.6）：fixture
/// 路径下 fs_read/fixture_write_file 都不写 SQLite；内存一次性 Db 上
/// 任何意外写既无 durable 效果也是正确失败信号。
struct ToolWorker {
    heartbeat_interval_ms: u64,
    writer: WriterHandle,
    process_incarnation: String,
    effect_id: String,
    attempt_id: String,
    token: String,
    tool_name: String,
    shim_uri: String,
    input: Value,
    /// 完整 effect input_json——writeguard_capture 等批决策期嵌入的
    /// durable evidence 所在层（input 只是模型工具输入内层）。
    effect_input: Value,
    exec: ToolExecConfig,
    clock: Clock,
}

impl ToolWorker {
    fn token_sha(&self) -> String {
        crate::kernel::canon::sha256_hex(self.token.as_bytes())
    }

    fn envelope(&self, kind: &str, key: String, payload: Value) -> CommandEnvelope {
        let mut env = CommandEnvelope::new(kind, key, payload, self.clock.now_ms());
        env.process_incarnation = self.process_incarnation.clone();
        env.actor_kind = "worker".into();
        env.actor_id = format!("w-{}", self.process_incarnation);
        env
    }

    fn run(self) {
        // 1. start witness——ack 前零副作用（spec §3.6 硬边界）。
        let start = self.envelope(
            super::CMD_MARK_EFFECT_STARTED,
            super::cmd::start_key(&self.effect_id, &self.attempt_id),
            serde_json::json!({
                "effect_id": self.effect_id,
                "attempt_id": self.attempt_id,
                "lease_token_sha256": self.token_sha(),
                "started_wall_ms": self.clock.now_ms(),
            }),
        );
        let receipt = self.writer.submit(start);
        if receipt.status != super::cmd::ReceiptStatus::Accepted {
            return;
        }
        // 2. ack 后执行。窄文法只允许两个工具名；其它名字在 decider 层已
        // fail-closed，这里再兜一道——不得静默当成功。
        // R2-P4：lease 存续期 heartbeat 义务——长 exec（bash 可达 600s
        // 超时）无心跳必被 expiry 矩阵误分类，本线程是唯一防误报面。
        let hb_stop = spawn_heartbeat(HeartbeatParams {
            writer: self.writer.clone(),
            process_incarnation: self.process_incarnation.clone(),
            effect_id: self.effect_id.clone(),
            attempt_id: self.attempt_id.clone(),
            token_sha: self.token_sha(),
            clock: self.clock.clone(),
            interval_ms: self.heartbeat_interval_ms,
            // spec §5.2 tool_batch_active 行：已 started tool effect 不可
            // 撤销跑完照常入账；bash kill 是「可」不是「须」——R2 执行
            // 面不做 SIGTERM（kernel 不把 kill 当证据，做了也无账本差
            // 异），故无反压旗义务。
            cancel_flag: None,
        });
        let observation = self.execute();
        hb_stop.store(true, std::sync::atomic::Ordering::Relaxed);
        // crash hook：fixture bytes write 完成、CompleteEffect 未提交
        // （R1C-C5-WRITE 注入点，spec §6.1）。
        super::crash_hooks::maybe_exit(super::crash_hooks::WORKER_AFTER_IO);
        // 3. completion 只报告观察事实；canonical result 由 decider 构造。
        let complete = self.envelope(
            super::CMD_COMPLETE_EFFECT,
            super::cmd::complete_key(&self.effect_id, &self.attempt_id),
            serde_json::json!({
                "effect_id": self.effect_id,
                "attempt_id": self.attempt_id,
                "lease_token_sha256": self.token_sha(),
                "observation": observation,
            }),
        );
        let _ = self.writer.submit(complete);
    }

    /// T2 activation evidence 采集（worker 边界 I/O）：canonical path+
    /// writeguard digest+byte_len。digest 为 None=目标不存在（legacy
    /// writeguard Target.digest 同语义）；整体 None=路径解析失败（逃逸/
    /// io——decider 侧缺 evidence fail-closed）。
    fn collect_activation_evidence(repo_root: &std::path::Path, raw: &str) -> Option<Value> {
        let resolved = crate::tools::repo_path(repo_root, raw).ok()?;
        let canonical = resolved.canonicalize().unwrap_or(resolved);
        let digest = crate::tools::writeguard::digest(&canonical).ok().flatten();
        let byte_len = std::fs::metadata(&canonical)
            .ok()
            .map(|m| m.len())
            .unwrap_or(0);
        Some(serde_json::json!({
            "path_canonical": canonical.to_string_lossy(),
            "digest": digest,
            "byte_len": byte_len,
        }))
    }

    fn execute(&self) -> Value {
        let tool: Arc<dyn crate::tools::Tool> = match self.tool_name.as_str() {
            "fs_read" => Arc::new(crate::tools::FsRead),
            // R2-P3 T2：执行复用 legacy Tool impl（spec §3.3 纪律——毕业
            // 的是治理语义不是执行）。writeguard capture/verify/host lock
            // 由 kernel evidence 链承担，不经 legacy 内联控制流。
            "fs_write" => Arc::new(crate::tools::FsWrite),
            "fs_patch" => Arc::new(crate::tools::FsPatch),
            // R2-P4 T3（spec §3.3.3）：bash 执行复用 legacy Bash::exec
            // foreground 路径——sandbox funnel（seatbelt/bwrap wrap+net
            // 默认关+Unavailable fail-closed）是执行面豁免同 flock。
            // 分类层已保证 background/session 不到达（Unsupported
            // typed），此处命中的一定是 oneshot 分支。输出形状即 legacy
            // run_oneshot canonical 词表镜像（F3 冻结点：exit_code/
            // timed_out/command_elapsed_ms/stdout/stderr 逐键同一函数
            // 产出，截断与 ring overflow 标记同源）。
            "bash" => Arc::new(crate::tools::Bash),
            "fixture_write_file" => Arc::new(crate::kernel::fixture_write::FixtureWriteFile::new(
                self.exec.exec_log_path.clone(),
            )),
            other => {
                return serde_json::json!({
                    "status": "error",
                    "error_class": format!("unsupported_in_r1:{other}"),
                });
            }
        };
        // shim worker 连接（t2 衰变调查根因修复，机制细节见
        // db::open_shim_anchor 注释）：微秒级打开、零迁移、跨 worker
        // 无串行化。工具对 db 的使用在 kernel 窄文法下本即真空
        // （bash 空表读/fs_read outside 记录写后即弃），语义与
        // 原逐次开库全等，成本全消。
        let db = match crate::db::Db::open_shim_worker(&self.shim_uri) {
            Ok(db) => db,
            Err(e) => {
                return serde_json::json!({
                    "status": "error",
                    "error_class": format!("worker_db_unavailable:{e}"),
                });
            }
        };
        let db: &crate::db::Db = &db;
        let ctx = crate::tools::ToolContext {
            // kernel effect 不用 legacy project 面；action_key 进 fixture
            // exec log 的审计行（spec §5.1 第 3 级 oracle）。
            project_id: String::new(),
            agent_id: self.exec.agent_id.clone(),
            repo_root: self.exec.repo_root.clone(),
            action_key: Some(self.effect_id.clone()),
            ..Default::default()
        };
        // R2-P3 T2 writeguard verify（spec §3.3.2）：winner worker 执行前
        // 重算 target manifest 比对 capture——drift 即不执行，verify
        // evidence 随 completion 入 observation，decider 独立重比对出
        // typed WriteConflict（worker 的比对是执行闸，decider 的比对是
        // 权威判定——两层同源算法 byte-exact）。
        let mut write_conflict: Option<String> = None;
        let mut pre_exec_manifest: Option<String> = None;
        if matches!(self.tool_name.as_str(), "fs_write" | "fs_patch") {
            let capture = self.effect_input["writeguard_capture"]
                .as_str()
                .unwrap_or("");
            let raw = self.input["path"].as_str().unwrap_or("");
            let root_c = ctx
                .repo_root
                .canonicalize()
                .unwrap_or_else(|_| ctx.repo_root.clone());
            let actual = crate::tools::writeguard::targets_manifest(&root_c, &[raw.to_string()])
                .unwrap_or_default();
            // verify evidence=执行前 manifest（与 capture 同口径比对面）——
            // 写后 manifest 必然不等（写本身就改文件），绝不可混用。
            pre_exec_manifest = Some(actual.clone());
            if capture.is_empty() || actual != capture {
                write_conflict = Some(actual);
            }
        }
        if let Some(actual) = write_conflict {
            return serde_json::json!({
                "status": "error",
                "error_class": "write_conflict",
                "writeguard_verify": actual,
            });
        }
        let exec_result = tool.exec(db, &self.input, &ctx);
        match exec_result {
            Ok(output) => {
                let mut obs = serde_json::json!({
                    "status": "ok",
                    "output": output,
                });
                if let Some(pre) = pre_exec_manifest {
                    obs["writeguard_verify"] = Value::String(pre);
                }
                // R2-P3 T2 activation evidence：fs_read 成功→read_activation
                // （path canonical+digest+byte_len，digest 算法复用
                // writeguard::digest byte-exact）；fs_write/fs_patch 成功→
                // write_refresh（写后文件 digest——legacy exec 后
                // reads.record 重戳语义的内核对应）。采集失败静默降级为无
                // evidence——decider 侧缺失即 activation 不成立 fail-closed。
                if matches!(self.tool_name.as_str(), "fs_read" | "fs_write" | "fs_patch") {
                    if let Some(ev) = Self::collect_activation_evidence(
                        &self.exec.repo_root,
                        self.input["path"].as_str().unwrap_or(""),
                    ) {
                        if self.tool_name == "fs_read" {
                            obs["read_activation"] = ev;
                        } else {
                            obs["write_refresh"] = ev;
                        }
                    }
                }
                obs
            }
            Err(e) => serde_json::json!({
                "status": "error",
                "error_class": format!("{e:?}").split(' ').next().unwrap_or("unknown"),
            }),
        }
    }
}
