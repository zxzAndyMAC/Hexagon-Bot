//! 单 writer command loop（R1-SPEC §3.2）——kernel_* 表的唯一写者。
//!
//! 纪律（spec 原文）：
//! - 只有一个 `KernelWriter` 线程持有可写 SQLite connection；
//! - queue 分 high/low lane：owner intent 优先于 worker bookkeeping，同 lane FIFO；
//! - snapshot 在写锁外构造；`BEGIN IMMEDIATE` 开事务；事务内复核
//!   `max(kernel_events.seq)`，不匹配则 reject/redecide 不得盲写；
//! - 同一事务写 receipt/events/projections/outbox——SQLite commit 是原子
//!   事实边界；commit 后才发布 postcommit notice；
//! - 不得执行模型/工具/网络/文件副作用（本模块没有任何此类调用）。

use super::cmd::{CommandEnvelope, Receipt, ReceiptStatus};
use super::decider::{decide, DecisionBatch, Mutation};
use super::schema::load_snapshot;
use crate::measure;
use rusqlite::Connection;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, Sender};

/// lane 结构（spec §3.2）：R1 不实现 CancelTurn，但 lane 结构必须存在，
/// 避免后续架构倒退。owner intent（ResolvePermission/ResolveRecovery/
/// R2-P4 起 CancelTurn）走 high。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    High,
    Low,
}

pub fn lane_of(kind: &str) -> Lane {
    match kind {
        // spec §5.2：CancelTurn 是 owner 显式终局意图——high lane 保证
        // 不被 worker bookkeeping 洪流饿死（取消的实时性就是其语义）。
        super::CMD_RESOLVE_PERMISSION | super::CMD_RESOLVE_RECOVERY | super::CMD_CANCEL_TURN => {
            Lane::High
        }
        _ => Lane::Low,
    }
}

pub struct QueuedCommand {
    pub envelope: CommandEnvelope,
    pub reply: Sender<Receipt>,
}

enum WriterMsg {
    Command(Box<QueuedCommand>),
    Shutdown,
}

/// writer 句柄：提交命令 + 等 receipt（receipt 只在 commit 后发出——
/// 这就是 spec §3.6 worker 等待的 committed ack）。
#[derive(Clone)]
pub struct WriterHandle {
    tx: Sender<WriterMsg>,
}

impl WriterHandle {
    /// 提交并阻塞等 committed receipt。exact duplicate 回显原 receipt。
    pub fn submit(&self, envelope: CommandEnvelope) -> Receipt {
        let (tx, rx) = channel();
        self.tx
            .send(WriterMsg::Command(Box::new(QueuedCommand {
                envelope,
                reply: tx,
            })))
            .expect("writer thread alive");
        rx.recv().expect("writer thread replies")
    }

    /// 提交后立即返回——等 receipt 的时机由调用方控制（dispatcher/worker
    /// 流水线重叠用）。返回的 Receiver 仍只在 commit 后有信。
    pub fn submit_async(&self, envelope: CommandEnvelope) -> Receiver<Receipt> {
        let (tx, rx) = channel();
        self.tx
            .send(WriterMsg::Command(Box::new(QueuedCommand {
                envelope,
                reply: tx,
            })))
            .expect("writer thread alive");
        rx
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(WriterMsg::Shutdown);
    }
}

/// postcommit 通知（spec §3.2 步骤 6：commit 后才发布）。dispatcher 按
/// notice 扫 outbox/投影，不发指令直改 effect 状态。
#[derive(Debug, Clone)]
pub struct PostCommitNotice {
    pub command_kind: String,
    pub max_event_seq: i64,
}

pub struct KernelWriter {
    conn: Connection,
    project_id: String,
}

/// postcommit 注入点选择（spec §6.1 表）：按批内事件语义而非 command
/// 名——permission_requested 可能由批决策或 read completion 两路产生，
/// 语义边界才是注入点（MISS-REC-REV1-01 P0 实证依据）。
fn postcommit_hook_of(batch: &DecisionBatch, kind: &str) -> &'static str {
    use super::crash_hooks as hooks;
    if batch
        .events
        .iter()
        .any(|e| e.kind == super::EV_PERMISSION_REQUESTED)
    {
        return hooks::AFTER_PERMISSION_COMMIT;
    }
    if batch
        .events
        .iter()
        .any(|e| e.kind == super::EV_EFFECT_AUTHORIZED)
    {
        return hooks::AFTER_AUTHORIZATION_COMMIT;
    }
    if batch
        .events
        .iter()
        .any(|e| e.kind == super::EV_EFFECT_LEASE_COMMITTED)
    {
        return hooks::AFTER_LEASE_COMMIT;
    }
    if kind == super::CMD_COMPLETE_EFFECT {
        return hooks::AFTER_COMPLETION_COMMIT;
    }
    // 无匹配点位的命令永远不打标——maybe_exit 对不匹配点名零成本。
    ""
}

impl KernelWriter {
    /// 启动 writer 线程。`conn` 是本线程独占的可写连接（同一 project 任一
    /// 时刻只有一个 runtime，spec §3.6 harness 串行纪律）。
    pub fn spawn(
        conn: Connection,
        project_id: String,
        notice_tx: Sender<PostCommitNotice>,
    ) -> WriterHandle {
        let (tx, rx) = channel::<WriterMsg>();
        let writer = Self { conn, project_id };
        std::thread::spawn(move || writer.run(rx, notice_tx));
        WriterHandle { tx }
    }

    fn run(self, rx: Receiver<WriterMsg>, notice_tx: Sender<PostCommitNotice>) {
        // high/low lane（spec §3.2）：channel 保序，lane 拆分在 drain 时做——
        // 先把挂起的全部收进 lane，再按 high 优先弹出。
        let mut high: VecDeque<Box<QueuedCommand>> = VecDeque::new();
        let mut low: VecDeque<Box<QueuedCommand>> = VecDeque::new();
        let mut open = true;
        while open {
            let first = if high.is_empty() && low.is_empty() {
                match rx.recv() {
                    Ok(msg) => Some(msg),
                    Err(_) => break,
                }
            } else {
                rx.try_recv().ok()
            };
            match first {
                Some(WriterMsg::Command(q)) => match lane_of(&q.envelope.kind) {
                    Lane::High => high.push_back(q),
                    Lane::Low => low.push_back(q),
                },
                Some(WriterMsg::Shutdown) => open = false,
                None => {}
            }
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    WriterMsg::Command(q) => match lane_of(&q.envelope.kind) {
                        Lane::High => high.push_back(q),
                        Lane::Low => low.push_back(q),
                    },
                    WriterMsg::Shutdown => open = false,
                }
            }
            let next = high.pop_front().or_else(|| low.pop_front());
            let Some(queued) = next else {
                if !open && high.is_empty() && low.is_empty() {
                    break;
                }
                continue;
            };
            let outcome = self.process(&queued.envelope);
            let kind = queued.envelope.kind.clone();
            let _ = queued.reply.send(outcome.0);
            if let Some(max_seq) = outcome.1 {
                let _ = notice_tx.send(PostCommitNotice {
                    command_kind: kind,
                    max_event_seq: max_seq,
                });
            }
        }
    }

    /// 单命令生命周期（spec §3.2 步骤 1-6）。measure span 词表按 spec §7.1。
    fn process(&self, cmd: &CommandEnvelope) -> (Receipt, Option<i64>) {
        // ScanRecovery 的诊断面独立词表（spec §7.1：kernel.recovery_scan
        // 不进普通 p95 gate——扫描是 startup 一次性大事务，混进 command_
        // total 会污染核心 kind 的延迟口径）。
        let total_span = if cmd.kind == super::CMD_SCAN_RECOVERY {
            "kernel.recovery_scan"
        } else {
            "kernel.command_total"
        };
        let _total = measure::SpanGuard::new(
            measure::KIND_KERNEL,
            total_span,
            &[("command", cmd.kind.as_str())],
        );
        let batch = {
            let _d = measure::SpanGuard::new(
                measure::KIND_KERNEL,
                "kernel.decide",
                &[("command", cmd.kind.as_str())],
            );
            let snap = load_snapshot(&self.conn, &self.project_id).unwrap_or_default();
            decide(&snap, &self.project_id, cmd)
        };
        let command_id = cmd.command_id(&self.project_id);
        let receipt = Receipt {
            command_id: command_id.clone(),
            status: batch.receipt_status,
            error_code: batch.receipt_error_code.clone(),
            notice: batch.receipt_notice.clone(),
        };
        if !batch.write_command_row {
            // exact duplicate：不写 row，回显原 receipt（spec §4.3）。
            return (receipt, None);
        }
        // crash hook 点位（spec §6.1 表）：commit 已返回、postcommit notice
        // 未发。hook 只 exit(73)，不改业务决策。点位按批内事件语义选择——
        // permission_requested/effect_authorized/lease/completion 各有专用
        // 注入点（MISS-REC-REV1-01 的 P0/P1 与 R1C-C1/C2/C7 行）。
        let postcommit_hook = postcommit_hook_of(&batch, &cmd.kind);
        let committed = {
            let _c = measure::SpanGuard::new(
                measure::KIND_KERNEL,
                "kernel.commit_lock",
                &[("command", cmd.kind.as_str())],
            );
            self.commit_batch(cmd, &command_id, batch)
        };
        if committed.is_ok() {
            super::crash_hooks::maybe_exit(postcommit_hook);
        }
        match committed {
            Ok(max_seq) => (receipt, Some(max_seq)),
            Err(code) => (
                Receipt {
                    command_id,
                    status: ReceiptStatus::Rejected,
                    error_code: Some(code.into()),
                    notice: None,
                },
                None,
            ),
        }
    }

    /// BEGIN IMMEDIATE 单事务：receipt + events + projections。事务内复核
    /// snapshot 版本（spec §3.2 步骤 4——单 writer 已结构性消除并发写者，
    /// 复核仍保留：它验证 decider 合同并保护未来多入口重构）。
    fn commit_batch(
        &self,
        cmd: &CommandEnvelope,
        command_id: &str,
        batch: DecisionBatch,
    ) -> Result<i64, &'static str> {
        let precheck_seq: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(seq),0) FROM kernel_events WHERE project_id=?1",
                [&self.project_id],
                |r| r.get(0),
            )
            .map_err(|_| "recheck_failed")?;
        self.conn
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(|_| "begin_failed")?;
        let result = self.commit_inner(cmd, command_id, &batch, precheck_seq);
        match result {
            Ok(max_seq) => {
                self.conn
                    .execute_batch("COMMIT")
                    .map_err(|_| "commit_failed")?;
                Ok(max_seq)
            }
            Err(code) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(code)
            }
        }
    }

    fn commit_inner(
        &self,
        cmd: &CommandEnvelope,
        command_id: &str,
        batch: &DecisionBatch,
        precheck_seq: i64,
    ) -> Result<i64, &'static str> {
        // 事务内复核：写锁内版本与快照不一致即 reject/redecide。
        let in_tx_seq: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(seq),0) FROM kernel_events WHERE project_id=?1",
                [&self.project_id],
                |r| r.get(0),
            )
            .map_err(|_| "recheck_failed")?;
        if in_tx_seq != precheck_seq {
            return Err("snapshot_version_conflict");
        }

        // ---- budget admission 权威复核（R2 spec v1.5 §3.2.2）----
        // decider fast path 从 snapshot 算投影；本复核在 BEGIN IMMEDIATE
        // 事务内重读 live union（kernel 投影+legacy usage 表只读跨读），
        // 「查-写」在同一 SQLite 写锁上原子——跨 runtime admitting 在
        // cap 边界无重叠窗口。kernel-only 世界单写者串行使复核与 fast
        // path 必然同判（结构正确性由 divergence 单测实证）；legacy 侧
        // union 扩展（request_with_admission 加 kernel 投影只读）是 P5
        // 路由落地的配套件，届时两侧对称。diverge 时用共享纯函数生成
        // 拒绝批整体替换——writer 不发明第二种 facts 形状。
        let batch_override = self.budget_union_recheck(batch);
        let batch = batch_override.as_ref().unwrap_or(batch);
        // ---- epoch 静窗权威复核（R2-P5b，spec §6.2 同型机制）----
        // decider fast path 从 snapshot 判静窗；本复核在写锁内重读 live
        // pending——epoch check-and-import 与 legacy admission tx 同锁
        // 串行无竞态。diverge 整批替换为 typed rejection 并点名 live
        // 阻塞行（v1.7 决策输入快照：否决与放行同律——放行侧的输入
        // 快照由 epoch fact 载荷承担）。
        let batch_override2 = self.epoch_quiet_window_recheck(batch);
        let batch = batch_override2.as_ref().unwrap_or(batch);
        // ---- R2C-ADMIT-SNAPSHOT pass 侧权威补丁（spec v1.7 批次末
        // 追加）：admission pass 的 union 决策输入以 writer 事务内 live
        // 数字为权威——legacy 行可跨 runtime 并行变动，decider snapshot
        // 天然滞后。复核 pass 时用 live union 覆写 usage_reserved 的
        // admission_projection（basis=writer_in_tx），仅凭事实流可重建
        // 权威输入重判同结论。rejection 批无 usage_reserved 行=自然
        // no-op；cap 缺席=admission 未运行，无快照义务不编造。
        let patched;
        let batch = if let Some(projection) = self.budget_union_pass_projection(batch) {
            patched = patch_usage_reserved_projection(batch, projection);
            &patched
        } else {
            batch
        };
        // 1. command receipt（append-only；trigger 守 UPDATE/DELETE）。
        self.conn
            .execute(
                "INSERT INTO kernel_commands(project_id,command_id,kind,schema_version,idempotency_key,actor_kind,actor_id,process_incarnation,causation_event_seq,correlation_id,payload_json,payload_sha256,received_wall_ms,receipt_status,receipt_error_code)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
                rusqlite::params![
                    self.project_id,
                    command_id,
                    cmd.kind,
                    super::SCHEMA_VERSION_V1,
                    cmd.idempotency_key,
                    cmd.actor_kind,
                    cmd.actor_id,
                    cmd.process_incarnation,
                    cmd.causation_event_seq,
                    cmd.correlation_id,
                    crate::kernel::canon::canonical_string(&cmd.payload)
                        .map_err(|_| "uncanonicalizable_payload")?,
                    cmd.payload_sha256(),
                    cmd.received_wall_ms,
                    batch.receipt_status.as_str(),
                    batch.receipt_error_code,
                ],
            )
            .map_err(|_| "command_insert_failed")?;
        // 2. domain events：seq 由 AUTOINCREMENT 分配，ordinal→seq 解析表。
        let mut ordinal_to_seq: Vec<i64> = Vec::with_capacity(batch.events.len());
        for (ordinal, ev) in batch.events.iter().enumerate() {
            let event_id = crate::kernel::canon::kernel_id(
                "kev_",
                &[
                    Value::String(self.project_id.clone()),
                    Value::String(command_id.into()),
                    Value::from(ordinal as i64),
                ],
                32,
            );
            self.conn
                .execute(
                    "INSERT INTO kernel_events(project_id,event_id,kind,schema_version,command_id,causation_event_seq,correlation_id,turn_id,payload_json,payload_sha256,wall_ms)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                    rusqlite::params![
                        self.project_id,
                        event_id,
                        ev.kind,
                        super::SCHEMA_VERSION_V1,
                        command_id,
                        cmd.causation_event_seq,
                        cmd.correlation_id,
                        ev.turn_id,
                        crate::kernel::canon::canonical_string(&ev.payload)
                            .map_err(|_| "uncanonicalizable_payload")?,
                        crate::kernel::canon::digest_canon(&ev.payload)
                            .map_err(|_| "uncanonicalizable_payload")?,
                        cmd.received_wall_ms,
                    ],
                )
                .map_err(|_| "event_insert_failed")?;
            ordinal_to_seq.push(self.conn.last_insert_rowid());
            // export outbox 同事务（spec §4.3 原子纪律）：崩溃只丢
            // postcommit 翻译不丢事实——恢复重放未翻译行补齐。全 kind
            // 登记：kernel_events 是永久真相，outbox 只是 cursor 机制，
            // drain 对无映射 kind 标无操作完成不丢信息（重放永远可从
            // seq 0 重建投影）。
            self.conn
                .execute(
                    "INSERT INTO kernel_export_outbox(project_id,event_seq,kind) VALUES(?1,?2,?3)",
                    rusqlite::params![self.project_id, self.conn.last_insert_rowid(), ev.kind],
                )
                .map_err(|_| "outbox_insert_failed")?;
        }
        // 3. projection/outbox mutations。
        for m in &batch.mutations {
            apply_mutation(&self.conn, &self.project_id, m, &ordinal_to_seq)
                .map_err(|_| "mutation_failed")?;
        }
        // 3b. epoch messages import（spec §6.2，R2-P5b）：batch 含 epoch
        // fact 时同事务内从 legacy messages 机械拷贝进 normalized
        // projection 表。决策面无自由裁量（全量投影是 spec 写死的语义），
        // 故不走 decider evidence 通道——且拷贝与静窗复核同锁原子，无
        // snapshot 陈旧洞。epoch fact 的 ordinal→seq 解析给
        // epoch_event_seq 列取证。clone 纪律：行内容机械复制不改写。
        if let Some(epoch_ordinal) = batch
            .events
            .iter()
            .position(|e| e.kind == "kernel_epoch_committed")
        {
            let epoch_seq = ordinal_to_seq[epoch_ordinal];
            let mut st = self
                .conn
                .prepare(
                    "SELECT id, author, body, tokens, created_at FROM messages WHERE project_id=?1 ORDER BY id",
                )
                .map_err(|_| "epoch_import_failed")?;
            let rows = st
                .query_map([&self.project_id], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                })
                .map_err(|_| "epoch_import_failed")?;
            let mut import_seq: i64 = 0;
            for row in rows {
                // flatten 禁令同 loader 纪律：decode 失败即事务失败回滚
                // ——半 import 比无 import 更坏（spec §6.2 原子性明文）。
                let (legacy_id, author, body, tokens, created_at) =
                    row.map_err(|_| "epoch_import_failed")?;
                import_seq += 1;
                self.conn
                    .execute(
                        "INSERT INTO kernel_legacy_messages(project_id,import_seq,legacy_message_id,author,body,tokens_json,created_at,provenance,epoch_event_seq)
                         VALUES(?1,?2,?3,?4,?5,?6,?7,'epoch_import',?8)",
                        rusqlite::params![
                            self.project_id,
                            import_seq,
                            legacy_id,
                            author,
                            body,
                            tokens,
                            created_at,
                            epoch_seq,
                        ],
                    )
                    .map_err(|_| "epoch_import_failed")?;
            }
        }
        // inside-tx crash hooks（spec §6.1）：writes 已部分执行、commit 未
        // 调用——此时 exit(73) 由 SQLite 连接销毁保证 rollback，验证
        // 「无半授权/半投影」（MISS-REC-PERM-TX / R1C-C7-TX-ATOMIC）。
        match cmd.kind.as_str() {
            super::CMD_RESOLVE_PERMISSION => {
                super::crash_hooks::maybe_exit(super::crash_hooks::INSIDE_PERMISSION_TX)
            }
            super::CMD_COMPLETE_EFFECT => {
                super::crash_hooks::maybe_exit(super::crash_hooks::INSIDE_COMPLETION_TX)
            }
            _ => {}
        }
        Ok(in_tx_seq + batch.events.len() as i64)
    }

    /// R2C-ADMIT-SNAPSHOT pass 侧（spec v1.7）：batch 含 lease 预占且
    /// admission 复核 pass 时返回事务内 live union 投影——调用方据此
    /// 补丁 usage_reserved 事实。与 budget_union_recheck 同源查询，
    /// 数字语义逐字一致（分离实现=INV-MINE 发散温床，故共享查询段落
    /// 形状故意镜像；拒绝路径在 recheck 内先判，pass 到这里必然 fits）。
    fn budget_union_pass_projection(&self, batch: &DecisionBatch) -> Option<serde_json::Value> {
        use super::decider::Mutation;
        let reservation = batch.mutations.iter().find_map(|m| match m {
            Mutation::InsertUsageEntry {
                turn_id,
                reserved_mc,
                state,
                ..
            } if state == "reserved" => Some((turn_id.clone(), reserved_mc.unwrap_or(0))),
            _ => None,
        })?;
        let (turn_id, needed) = reservation;
        let resolution_json: String = self
            .conn
            .query_row(
                "SELECT resolution_json FROM kernel_turns WHERE project_id=?1 AND turn_id=?2",
                rusqlite::params![self.project_id, turn_id],
                |r| r.get(0),
            )
            .ok()?;
        let resolution: serde_json::Value = serde_json::from_str(&resolution_json).ok()?;
        let cap = resolution["budget_cap_mc"].as_i64()?;
        if resolution["output_token_limit"].is_null() {
            return None;
        }
        let kernel_spent: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(cost_millicents),0) FROM kernel_usage_entries WHERE project_id=?1 AND state='settled'",
                [&self.project_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let kernel_in_flight: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(reserved_mc),0) FROM kernel_usage_entries WHERE project_id=?1 AND state='reserved'",
                [&self.project_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let (high_water, baseline_mc): (i64, i64) = self
            .conn
            .query_row(
                "SELECT payload_json FROM kernel_events WHERE project_id=?1 AND kind='kernel_epoch_committed' ORDER BY seq DESC LIMIT 1",
                [&self.project_id],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|p| serde_json::from_str::<serde_json::Value>(&p).ok())
            .map(|v| {
                (
                    v["epoch_usage_rowid_high_water"].as_i64().unwrap_or(0),
                    v["budget_baseline_mc"].as_i64().unwrap_or(0),
                )
            })
            .unwrap_or((0, 0));
        let legacy_spent: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(CASE WHEN request_state!='pending' THEN
                   CASE WHEN cost_known=1 THEN cost_millicents ELSE reserved_mc END
                 ELSE 0 END),0)
                 FROM usage WHERE project_id=?1 AND rowid>?2 AND (source IS NULL OR source!='kernel')",
                rusqlite::params![self.project_id, high_water],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let legacy_in_flight: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(reserved_mc),0) FROM usage WHERE project_id=?1 AND request_state='pending' AND rowid>?2 AND (source IS NULL OR source!='kernel')",
                rusqlite::params![self.project_id, high_water],
                |r| r.get(0),
            )
            .unwrap_or(0);
        Some(serde_json::json!({
            "spent_mc": kernel_spent + legacy_spent + baseline_mc,
            "in_flight_mc": kernel_in_flight + legacy_in_flight,
            "needed_mc": needed,
            "cap_mc": cap,
            "basis": "writer_in_tx",
        }))
    }

    /// epoch 静窗权威复核（R2-P5b spec §6.2）：batch 含 epoch fact 时在
    /// 事务内重读 live pending usage——竞态窗口（snapshot 后新开张的
    /// legacy admission）唯一权威关闭点。
    fn epoch_quiet_window_recheck(&self, batch: &DecisionBatch) -> Option<DecisionBatch> {
        let has_epoch = batch
            .events
            .iter()
            .any(|e| e.kind == super::EV_KERNEL_EPOCH_COMMITTED);
        if !has_epoch {
            return None;
        }
        let mut blocking: Vec<serde_json::Value> = Vec::new();
        if let Ok(mut st) = self.conn.prepare(
            "SELECT rowid, COALESCE(request_id,'') FROM usage
             WHERE project_id=?1 AND record_kind='request' AND request_state='pending'",
        ) {
            if let Ok(rows) = st.query_map([&self.project_id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            }) {
                // decode 失败=schema 漂移——fail-loud panic 不静默漏判
                //（漏判=静窗假开，R2-ACCEPT-2 纪律同族）。
                for row in rows {
                    let row =
                        row.expect("usage pending row decode—schema drift, never drop silently");
                    blocking.push(
                        serde_json::json!({"rowid": row.0, "request_id": row.1, "source": "usage"}),
                    );
                }
            }
        }
        // image_dispatches 镜像覆盖（walkthrough 受试者键外发现核验属实，
        // R2-P6 封口前修复）：静窗承重语义=pre-epoch usage-bearing 行全
        // terminal，而 image 行在 legacy admission union（usage.rs:265）
        // 同型属会计面在飞使用——decider snapshot loader 已全覆盖
        // （schema.rs 保守方向注释），writer 权威复核不镜像则留竞态洞：
        // snapshot 后新开的 image 生成可穿过写锁内复核，epoch 在
        // usage-bearing 行在飞时建立=双计/漏计洞。两侧覆盖必须一致——
        // 不一致本身即缺陷，与 image 是否入会计面的裁量无关。
        if let Ok(mut st2) = self.conn.prepare(
            "SELECT rowid, COALESCE(timing_key,'') FROM image_dispatches
             WHERE project_id=?1 AND timing_key IS NOT NULL",
        ) {
            if let Ok(rows) = st2.query_map([&self.project_id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            }) {
                for row in rows {
                    let row =
                        row.expect("image_dispatches row decode—schema drift, never drop silently");
                    blocking.push(serde_json::json!({"rowid": row.0, "request_id": row.1, "source": "image_dispatches"}));
                }
            }
        }
        if blocking.is_empty() {
            return None;
        }
        // diverge：写锁内 pending 非零=静窗在 snapshot 后关闭——整批替换
        // 为 typed rejection（不产生半 import，spec §6.2 原子性纪律）。
        Some(super::decider::DecisionBatch::rejected_with(
            "epoch_quiet_window_required",
            serde_json::json!({"blocking_rows": blocking, "recheck": "writer_in_tx"}),
        ))
    }

    /// union 权威复核（spec §3.2.2）：batch 含 fresh reservation 时在
    /// 事务内重读 live union 重判 cap 不变式。返回 Some(rejection batch)
    /// 表示 diverge——调用方整体替换。fast path 判拒的批本就不含
    /// reservation mutation，天然不再复核（幂等收敛）。
    fn budget_union_recheck(&self, batch: &DecisionBatch) -> Option<DecisionBatch> {
        use super::decider::Mutation;
        let reservation = batch.mutations.iter().find_map(|m| match m {
            Mutation::InsertUsageEntry {
                turn_id,
                effect_id,
                state,
                reserved_mc,
                ..
            } if state == "reserved" => {
                Some((turn_id.clone(), effect_id.clone(), reserved_mc.unwrap_or(0)))
            }
            _ => None,
        })?;
        let (turn_id, effect_id, needed) = reservation;
        if needed <= 0 {
            return None; // price 缺席的零预占不进 cap 判定（legacy 同语义）
        }
        // frozen cap 与 turn counters 从 live 表读（事务内真相）。
        let row: Option<(String, i64, i64, i64)> = self
            .conn
            .query_row(
                "SELECT resolution_json,continuation_index,round,next_message_seq FROM kernel_turns WHERE project_id=?1 AND turn_id=?2",
                rusqlite::params![self.project_id, turn_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .ok();
        let (resolution_json, cont, round, next_seq) = row?;
        let resolution: serde_json::Value = serde_json::from_str(&resolution_json).ok()?;
        let cap = resolution["budget_cap_mc"].as_i64()?;
        if resolution["output_token_limit"].is_null() {
            return None; // estimated_prompt 缺席 fast path 不查，复核同判
        }
        // live union：kernel 投影+legacy usage 只读跨读（spec §4.1 会计
        // 面显式扩展——exporter 翻译行进 legacy 表时按来源标记排除的
        // 纪律在 P5 落地，届时本查询加排除谓词；R2-P2 kernel-only 世界
        // legacy 表无 kernel 来源行，语义已正确）。
        let kernel_spent: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(cost_millicents),0) FROM kernel_usage_entries WHERE project_id=?1 AND state='settled'",
                [&self.project_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let kernel_in_flight: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(reserved_mc),0) FROM kernel_usage_entries WHERE project_id=?1 AND state='reserved'",
                [&self.project_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        // 双记分治 waterline（spec §6.2/§3.2，R2-P5b）：committed epoch
        // fact 的 high water/baseline 从事务内 kernel_events 读回（epoch
        // fact immutable——读最新即唯一）。legacy 侧只计 rowid 严格大于
        // high water 的行；水下行已被 baseline 保守覆盖，再计=双计洞。
        // 无 epoch=0/0 退化为全量计数（kernel-only 世界语义不变）。
        let (high_water, baseline_mc): (i64, i64) = self
            .conn
            .query_row(
                "SELECT payload_json FROM kernel_events WHERE project_id=?1 AND kind='kernel_epoch_committed' ORDER BY seq DESC LIMIT 1",
                [&self.project_id],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|p| serde_json::from_str::<serde_json::Value>(&p).ok())
            .map(|v| {
                (
                    v["epoch_usage_rowid_high_water"].as_i64().unwrap_or(0),
                    v["budget_baseline_mc"].as_i64().unwrap_or(0),
                )
            })
            .unwrap_or((0, 0));
        let legacy_spent: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(CASE WHEN request_state!='pending' THEN
                   CASE WHEN cost_known=1 THEN cost_millicents ELSE reserved_mc END
                 ELSE 0 END),0)
                 FROM usage WHERE project_id=?1 AND rowid>?2 AND (source IS NULL OR source!='kernel')",
                rusqlite::params![self.project_id, high_water],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let legacy_in_flight: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(reserved_mc),0) FROM usage WHERE project_id=?1 AND request_state='pending' AND rowid>?2 AND (source IS NULL OR source!='kernel')",
                rusqlite::params![self.project_id, high_water],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let spent = kernel_spent + legacy_spent + baseline_mc;
        let in_flight = kernel_in_flight + legacy_in_flight;
        if super::usage_pure::admission_fits(
            &super::usage_pure::BudgetProjection {
                spent_mc: spent,
                in_flight_mc: in_flight,
            },
            needed,
            Some(cap),
        ) {
            return None;
        }
        let attempt_no = batch
            .mutations
            .iter()
            .find_map(|m| match m {
                Mutation::InsertAttempt { attempt_no, .. } => Some(*attempt_no),
                _ => None,
            })
            .unwrap_or(1);
        // wall 盖章权威=原 batch 的 lease wall——复核不发明新时刻
        //（decider 唯一时间真相纪律不因复核位置改变）。
        let wall = batch
            .mutations
            .iter()
            .find_map(|m| match m {
                Mutation::InsertAttempt { leased_wall_ms, .. } => Some(*leased_wall_ms),
                _ => None,
            })
            .unwrap_or(0);
        let (events, mutations) = super::decider::budget_rejection_batch(
            (cont, round, next_seq),
            &turn_id,
            &effect_id,
            attempt_no - 1,
            spent,
            in_flight,
            needed,
            cap,
            wall,
        );
        let mut out = DecisionBatch::accepted(events, mutations);
        out.receipt_status = batch.receipt_status;
        out.receipt_error_code = batch.receipt_error_code.clone();
        Some(out)
    }
}

/// mutation 应用：ordinal 解析为事务内真实 event seq。
fn permission_class_str(class: &super::decider::NarrowClass) -> &'static str {
    super::decider::narrow_class_str(*class)
}

fn apply_mutation(
    conn: &Connection,
    project_id: &str,
    m: &Mutation,
    ordinal_to_seq: &[i64],
) -> Result<(), rusqlite::Error> {
    let seq_of = |ordinal: usize| -> i64 { ordinal_to_seq.get(ordinal).copied().unwrap_or(0) };
    match m {
        Mutation::UpsertRuntimeMode {
            mode,
            updated_by,
            updated_wall_ms,
            epoch_event_ordinal,
        } => {
            // R2-P5a 写入侧纪律（0091 migration 注释预定「P5 路由实现时执行」）：
            // R2 词表值一律写 mode_r2，mode 列是 R1 词表（CHECK 只许
            // off/shadow_fixture）的 NOT NULL 占位——新行写 'off' 占位，
            // 有效 mode 永远走 COALESCE(mode_r2, mode) 读取（schema loader
            // 同规）。R1 存量行 mode_r2 NULL 时 base mode 仍承重，语义不变。
            conn.execute(
                "INSERT INTO kernel_runtime_modes(project_id,mode,mode_r2,kernel_epoch_event_seq,updated_by,updated_wall_ms)
                 VALUES(?1,'off',?2,?3,?4,?5)
                 ON CONFLICT(project_id) DO UPDATE SET mode_r2=excluded.mode_r2,kernel_epoch_event_seq=excluded.kernel_epoch_event_seq,updated_by=excluded.updated_by,updated_wall_ms=excluded.updated_wall_ms",
                rusqlite::params![project_id, mode, seq_of(*epoch_event_ordinal), updated_by, updated_wall_ms],
            )?;
        }
        Mutation::InsertTurn {
            turn_id,
            agent_id,
            activation_root_turn_id,
            state,
            instruction,
            instruction_sha256,
            model_slot,
            resolution_json,
            resolution_sha256,
            initial_tools_json,
            initial_tools_sha256,
            continuation_index,
            round,
            next_message_seq,
            created_event_ordinal,
            updated_event_ordinal,
            created_wall_ms,
            updated_wall_ms,
        } => {
            conn.execute(
                "INSERT INTO kernel_turns(project_id,turn_id,agent_id,stage_run_id,activation_root_turn_id,state,instruction,instruction_sha256,model_slot,resolution_json,resolution_sha256,binding_resolution_id,initial_tools_json,initial_tools_sha256,continuation_index,round,next_message_seq,active_batch_id,terminal_outcome,terminal_reason,created_event_seq,updated_event_seq,created_wall_ms,updated_wall_ms)
                 VALUES(?1,?2,?3,NULL,?4,?5,?6,?7,?8,?9,?10,NULL,?11,?12,?13,?14,?15,NULL,NULL,NULL,?16,?17,?18,?19)",
                rusqlite::params![
                    project_id, turn_id, agent_id, activation_root_turn_id, state, instruction,
                    instruction_sha256, model_slot,
                    crate::kernel::canon::canonical_string(resolution_json).unwrap_or_default(),
                    resolution_sha256,
                    crate::kernel::canon::canonical_string(initial_tools_json).unwrap_or_default(),
                    initial_tools_sha256,
                    continuation_index, round, next_message_seq,
                    seq_of(*created_event_ordinal), seq_of(*updated_event_ordinal),
                    created_wall_ms, updated_wall_ms,
                ],
            )?;
        }
        Mutation::UpdateTurnCancelIntent {
            turn_id,
            updated_wall_ms: _,
        } => {
            // seq 值=本事务内 cancel intent 事件的绝对 seq——由 writer
            // 统一在事件落库后回填（见 commit 路径的 cancel_seq_override）。
            // 此处先置 0 占位？否——exact seq 在写入时未知事件序？事件
            // 先于 mutation 落库且 ordinal 0 即 intent 事件——
            // base_event_seq+ordinal 推导与同批 UpdatePermission 同机制。
            conn.execute(
                "UPDATE kernel_turns SET cancel_intent_seq=?3 WHERE project_id=?1 AND turn_id=?2 AND cancel_intent_seq IS NULL",
                rusqlite::params![project_id, turn_id, seq_of(0)],
            )?;
        }
        Mutation::UpdateTurnState {
            turn_id,
            state,
            terminal_outcome,
            terminal_reason,
            continuation_index,
            round,
            next_message_seq,
            active_batch_id,
            updated_event_ordinal,
            updated_wall_ms,
        } => {
            conn.execute(
                "UPDATE kernel_turns SET state=?3,terminal_outcome=?4,terminal_reason=?5,continuation_index=?6,round=?7,next_message_seq=?8,active_batch_id=?9,updated_event_seq=?10,updated_wall_ms=?11 WHERE project_id=?1 AND turn_id=?2",
                rusqlite::params![
                    project_id, turn_id, state, terminal_outcome, terminal_reason,
                    continuation_index, round, next_message_seq, active_batch_id,
                    seq_of(*updated_event_ordinal), updated_wall_ms,
                ],
            )?;
        }
        Mutation::InsertMessage {
            turn_id,
            seq,
            role,
            content_json,
            content_sha256,
            origin_event_ordinal,
            wall_ms,
        } => {
            conn.execute(
                "INSERT INTO kernel_turn_messages(project_id,turn_id,seq,role,content_json,content_sha256,origin_event_seq,wall_ms)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                rusqlite::params![
                    project_id, turn_id, seq, role,
                    crate::kernel::canon::canonical_string(content_json).unwrap_or_default(),
                    content_sha256, seq_of(*origin_event_ordinal), wall_ms,
                ],
            )?;
        }
        Mutation::InsertEffect {
            effect_id,
            kind,
            turn_id,
            batch_id,
            batch_ordinal,
            tool_call_id,
            state,
            input_json,
            input_sha256,
            resolution_json,
            resolution_sha256,
            idempotency_key,
            current_attempt_no,
            created_event_ordinal,
            updated_event_ordinal,
            created_wall_ms,
            updated_wall_ms,
        } => {
            conn.execute(
                "INSERT INTO kernel_effects(project_id,effect_id,kind,turn_id,batch_id,batch_ordinal,tool_call_id,state,input_json,input_sha256,resolution_json,resolution_sha256,idempotency_key,current_attempt_no,not_before_wall_ms,outcome_json,terminal_error_code,created_event_seq,updated_event_seq,created_wall_ms,updated_wall_ms)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,NULL,NULL,NULL,?15,?16,?17,?18)",
                rusqlite::params![
                    project_id, effect_id, kind, turn_id, batch_id, batch_ordinal, tool_call_id,
                    state,
                    crate::kernel::canon::canonical_string(input_json).unwrap_or_default(),
                    input_sha256,
                    crate::kernel::canon::canonical_string(resolution_json).unwrap_or_default(),
                    resolution_sha256,
                    idempotency_key, current_attempt_no,
                    seq_of(*created_event_ordinal), seq_of(*updated_event_ordinal),
                    created_wall_ms, updated_wall_ms,
                ],
            )?;
        }
        Mutation::UpdateEffect {
            effect_id,
            state,
            current_attempt_no,
            outcome_json,
            terminal_error_code,
            updated_event_ordinal,
            updated_wall_ms,
        } => {
            let outcome_str = outcome_json
                .as_ref()
                .map(|v| crate::kernel::canon::canonical_string(v).unwrap_or_default());
            conn.execute(
                "UPDATE kernel_effects SET state=?3,current_attempt_no=?4,outcome_json=?5,terminal_error_code=?6,updated_event_seq=?7,updated_wall_ms=?8 WHERE project_id=?1 AND effect_id=?2",
                rusqlite::params![
                    project_id, effect_id, state, current_attempt_no, outcome_str,
                    terminal_error_code, seq_of(*updated_event_ordinal), updated_wall_ms,
                ],
            )?;
        }
        Mutation::InsertAttempt {
            attempt_id,
            effect_id,
            attempt_no,
            retry_class,
            worker_id,
            lease_incarnation,
            lease_token_sha256,
            leased_wall_ms,
            lease_duration_ms,
            lease_expires_wall_ms,
            state,
            created_event_ordinal,
            updated_event_ordinal,
        } => {
            // retry_class 词表扩展分流（0092/spec §7 additive 列）：
            // R1 三词表值写兼容列；扩展值（in_turn_transport_retry）兼容列
            // 落 'initial' 形（语义真值：每次都是独立新执行）+扩展列承载
            // 真类。读取侧统一 COALESCE(retry_class_r2, retry_class)——
            // 兼容列是 lossy 投影不是事实面（事实在 lease event payload）。
            const R1_RETRY_CLASSES: [&str; 3] =
                ["initial", "not_started_redispatch", "same_resolution_retry"];
            let (retry_class_compat, retry_class_r2) =
                if R1_RETRY_CLASSES.contains(&retry_class.as_str()) {
                    (retry_class.clone(), None)
                } else {
                    ("initial".to_string(), Some(retry_class.clone()))
                };
            conn.execute(
                "INSERT INTO kernel_effect_attempts(project_id,attempt_id,effect_id,attempt_no,retry_class,retry_class_r2,worker_id,lease_incarnation,lease_token_sha256,leased_wall_ms,lease_duration_ms,lease_expires_wall_ms,heartbeat_seq,last_heartbeat_wall_ms,started_wall_ms,completed_wall_ms,state,created_event_seq,updated_event_seq)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,0,NULL,NULL,NULL,?13,?14,?15)",
                rusqlite::params![
                    project_id, attempt_id, effect_id, attempt_no, retry_class_compat, retry_class_r2, worker_id,
                    lease_incarnation, lease_token_sha256, leased_wall_ms, lease_duration_ms,
                    lease_expires_wall_ms, state,
                    seq_of(*created_event_ordinal), seq_of(*updated_event_ordinal),
                ],
            )?;
        }
        Mutation::UpdateAttempt {
            attempt_id,
            state,
            started_wall_ms,
            completed_wall_ms,
            updated_event_ordinal,
        } => {
            // None = 保留原值（sql 层面用 COALESCE 语义手写）。
            if let Some(started) = started_wall_ms {
                conn.execute(
                    "UPDATE kernel_effect_attempts SET state=?3,started_wall_ms=?4,updated_event_seq=?5 WHERE project_id=?1 AND attempt_id=?2",
                    rusqlite::params![project_id, attempt_id, state, started, seq_of(*updated_event_ordinal)],
                )?;
            } else if let Some(completed) = completed_wall_ms {
                conn.execute(
                    "UPDATE kernel_effect_attempts SET state=?3,completed_wall_ms=?4,updated_event_seq=?5 WHERE project_id=?1 AND attempt_id=?2",
                    rusqlite::params![project_id, attempt_id, state, completed, seq_of(*updated_event_ordinal)],
                )?;
            } else {
                conn.execute(
                    "UPDATE kernel_effect_attempts SET state=?3,updated_event_seq=?4 WHERE project_id=?1 AND attempt_id=?2",
                    rusqlite::params![project_id, attempt_id, state, seq_of(*updated_event_ordinal)],
                )?;
            }
        }
        Mutation::UpdateAttemptHeartbeat {
            attempt_id,
            heartbeat_seq,
            last_heartbeat_wall_ms,
            lease_expires_wall_ms,
        } => {
            // spec §4.5 唯一例外：updated_event_seq 保持上一个 domain event
            // 不变，不得伪造 event seq——所以本 UPDATE 不碰该列。
            conn.execute(
                "UPDATE kernel_effect_attempts SET heartbeat_seq=?3,last_heartbeat_wall_ms=?4,lease_expires_wall_ms=?5 WHERE project_id=?1 AND attempt_id=?2",
                rusqlite::params![project_id, attempt_id, heartbeat_seq, last_heartbeat_wall_ms, lease_expires_wall_ms],
            )?;
        }
        Mutation::InsertUsageEntry {
            usage_entry_id,
            turn_id,
            effect_id,
            attempt_id,
            state,
            reserved_mc,
            estimated_prompt_tokens,
            output_limit,
            actual_model,
            prompt_known,
            completion_known,
            prompt_tokens,
            completion_tokens,
            cost_known,
            cost_millicents,
            price_basis,
            evidence_json,
            created_event_ordinal,
            updated_event_ordinal,
            created_wall_ms,
            updated_wall_ms,
        } => {
            conn.execute(
                "INSERT INTO kernel_usage_entries(project_id,usage_entry_id,turn_id,effect_id,attempt_id,state,reserved_mc,estimated_prompt_tokens,output_limit,actual_model,prompt_known,completion_known,prompt_tokens,completion_tokens,cost_known,cost_millicents,price_basis,evidence_json,created_event_seq,updated_event_seq,created_wall_ms,updated_wall_ms)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22)",
                rusqlite::params![
                    project_id, usage_entry_id, turn_id, effect_id, attempt_id, state,
                    reserved_mc, estimated_prompt_tokens, output_limit, actual_model,
                    *prompt_known as i64, *completion_known as i64, prompt_tokens, completion_tokens,
                    *cost_known as i64, cost_millicents, price_basis,
                    crate::kernel::canon::canonical_string(evidence_json).unwrap_or_default(),
                    seq_of(*created_event_ordinal), seq_of(*updated_event_ordinal),
                    created_wall_ms, updated_wall_ms,
                ],
            )?;
        }
        Mutation::UpdateUsageEntry {
            usage_entry_id,
            state,
            actual_model,
            prompt_known,
            completion_known,
            prompt_tokens,
            completion_tokens,
            cost_known,
            cost_millicents,
            price_basis,
            evidence_json,
            updated_event_ordinal,
            updated_wall_ms,
        } => {
            conn.execute(
                "UPDATE kernel_usage_entries SET state=?3,actual_model=?4,prompt_known=?5,completion_known=?6,prompt_tokens=?7,completion_tokens=?8,cost_known=?9,cost_millicents=?10,price_basis=COALESCE(?14,price_basis),evidence_json=?11,updated_event_seq=?12,updated_wall_ms=?13,reserved_mc=CASE WHEN ?3 IN ('settled','voided') THEN 0 ELSE reserved_mc END WHERE project_id=?1 AND usage_entry_id=?2",
                rusqlite::params![
                    project_id, usage_entry_id, state, actual_model,
                    *prompt_known as i64, *completion_known as i64, prompt_tokens, completion_tokens,
                    *cost_known as i64, cost_millicents,
                    crate::kernel::canon::canonical_string(evidence_json).unwrap_or_default(),
                    seq_of(*updated_event_ordinal), updated_wall_ms, price_basis,
                ],
            )?;
        }
        Mutation::InsertBatchItem {
            batch_id,
            ordinal,
            turn_id,
            tool_call_id,
            tool_name,
            input_json,
            input_sha256,
            status,
            effect_id,
            result_class,
            result_json,
            canonical_result_json,
            placeholder_reason,
            permission_class,
            writeguard_capture,
            created_event_ordinal,
            updated_event_ordinal,
        } => {
            conn.execute(
                "INSERT INTO kernel_tool_batch_items(project_id,batch_id,ordinal,turn_id,tool_call_id,tool_name,input_json,input_sha256,status,effect_id,result_class,result_json,canonical_result_json,placeholder_reason,permission_class,writeguard_capture,created_event_seq,updated_event_seq)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
                rusqlite::params![
                    project_id, batch_id, ordinal, turn_id, tool_call_id, tool_name,
                    crate::kernel::canon::canonical_string(input_json).unwrap_or_default(),
                    input_sha256, status, effect_id, result_class,
                    result_json.as_ref().map(|v| crate::kernel::canon::canonical_string(v).unwrap_or_default()),
                    canonical_result_json.as_ref().map(|v| crate::kernel::canon::canonical_string(v).unwrap_or_default()),
                    placeholder_reason,
                    permission_class_str(permission_class),
                    writeguard_capture,
                    seq_of(*created_event_ordinal), seq_of(*updated_event_ordinal),
                ],
            )?;
        }
        Mutation::UpdateBatchItem {
            batch_id,
            ordinal,
            status,
            effect_id,
            result_class,
            result_json,
            canonical_result_json,
            placeholder_reason,
            updated_event_ordinal,
        } => {
            // None 字段 = 保留原值（与 UpdateAttempt 同一 COALESCE 纪律）。
            conn.execute(
                "UPDATE kernel_tool_batch_items SET status=?4,
                 effect_id=COALESCE(?5,effect_id),
                 result_class=COALESCE(?6,result_class),
                 result_json=COALESCE(?7,result_json),
                 canonical_result_json=COALESCE(?8,canonical_result_json),
                 placeholder_reason=COALESCE(?9,placeholder_reason),
                 updated_event_seq=?10
                 WHERE project_id=?1 AND batch_id=?2 AND ordinal=?3",
                rusqlite::params![
                    project_id,
                    batch_id,
                    ordinal,
                    status,
                    effect_id,
                    result_class,
                    result_json
                        .as_ref()
                        .map(|v| crate::kernel::canon::canonical_string(v).unwrap_or_default()),
                    canonical_result_json
                        .as_ref()
                        .map(|v| crate::kernel::canon::canonical_string(v).unwrap_or_default()),
                    placeholder_reason,
                    seq_of(*updated_event_ordinal),
                ],
            )?;
        }
        Mutation::InsertActivation {
            activation_id,
            turn_id,
            path_canonical,
            digest,
            byte_len,
            read_attempt_id,
            event_ordinal,
        } => {
            conn.execute(
                "INSERT INTO kernel_read_activations(project_id,activation_id,turn_id,path_canonical,digest,byte_len,read_attempt_id,created_event_seq,invalidated_event_seq)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,NULL)",
                rusqlite::params![
                    project_id, activation_id, turn_id, path_canonical, digest,
                    byte_len, read_attempt_id, seq_of(*event_ordinal),
                ],
            )?;
        }
        Mutation::InsertPermissionRule {
            rule_id,
            tool,
            shape,
            effect,
            scope,
            agent_id,
            turn_id,
            provenance,
            wall_ms,
            event_ordinal,
        } => {
            conn.execute(
                "INSERT INTO kernel_permission_rules(project_id,rule_id,tool,shape,effect,scope,agent_id,turn_id,provenance,created_event_seq,created_wall_ms)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                rusqlite::params![
                    project_id, rule_id, tool, shape, effect, scope, agent_id,
                    turn_id, provenance, seq_of(*event_ordinal), wall_ms,
                ],
            )?;
        }
        Mutation::InvalidateActivations {
            turn_id,
            path_canonical,
            event_ordinal,
        } => {
            conn.execute(
                "UPDATE kernel_read_activations SET invalidated_event_seq=?3
                 WHERE project_id=?1 AND turn_id=?2 AND path_canonical=?4 AND invalidated_event_seq IS NULL",
                rusqlite::params![
                    project_id, turn_id, seq_of(*event_ordinal), path_canonical,
                ],
            )?;
        }
        Mutation::InsertPermission {
            permission_id,
            turn_id,
            batch_id,
            ordinal,
            effect_id,
            request_event_ordinal,
            created_wall_ms,
        } => {
            conn.execute(
                "INSERT INTO kernel_permissions(project_id,permission_id,turn_id,batch_id,ordinal,effect_id,state,decision,decision_actor,scope,reason,request_event_seq,decision_event_seq,created_wall_ms,decision_wall_ms)
                 VALUES(?1,?2,?3,?4,?5,?6,'pending',NULL,NULL,NULL,NULL,?7,NULL,?8,NULL)",
                rusqlite::params![
                    project_id, permission_id, turn_id, batch_id, ordinal, effect_id,
                    seq_of(*request_event_ordinal), created_wall_ms,
                ],
            )?;
        }
        Mutation::UpdatePermission {
            permission_id,
            state,
            decision,
            decision_actor,
            scope,
            reason,
            decision_event_ordinal,
            decision_wall_ms,
        } => {
            conn.execute(
                "UPDATE kernel_permissions SET state=?3,decision=?4,decision_actor=?5,scope=?6,reason=?7,decision_event_seq=?8,decision_wall_ms=?9
                 WHERE project_id=?1 AND permission_id=?2",
                rusqlite::params![
                    project_id, permission_id, state, decision, decision_actor, scope, reason,
                    seq_of(*decision_event_ordinal), decision_wall_ms,
                ],
            )?;
        }
        Mutation::UpsertRecoveryOpen {
            recovery_id,
            effect_id,
            turn_id,
            evidence_json,
            opened_event_ordinal,
            opened_wall_ms,
        } => {
            // living row（spec §4.5）：首次 INSERT reopen_count=0；复活时
            // state 回 open、reopen_count+1、resolution 清零、opened_* 更新。
            // 序次历史由 append-only events 承载，row 只表达当前状态。
            conn.execute(
                "INSERT INTO kernel_recovery_items(project_id,recovery_id,effect_id,turn_id,state,classification,required_action,evidence_json,resolution_json,opened_event_seq,resolved_event_seq,opened_wall_ms,resolved_wall_ms,reopen_count)
                 VALUES(?1,?2,?3,?4,'open','outcome_unknown','owner_resolution_required',?5,NULL,?6,NULL,?7,NULL,0)
                 ON CONFLICT(project_id,effect_id) DO UPDATE SET state='open',evidence_json=excluded.evidence_json,resolution_json=NULL,opened_event_seq=excluded.opened_event_seq,resolved_event_seq=NULL,opened_wall_ms=excluded.opened_wall_ms,resolved_wall_ms=NULL,reopen_count=kernel_recovery_items.reopen_count+1",
                rusqlite::params![
                    project_id, recovery_id, effect_id, turn_id,
                    crate::kernel::canon::canonical_string(evidence_json).unwrap_or_default(),
                    seq_of(*opened_event_ordinal), opened_wall_ms,
                ],
            )?;
        }
        Mutation::ResolveRecoveryItem {
            effect_id,
            resolution_json,
            resolved_event_ordinal,
            resolved_wall_ms,
        } => {
            conn.execute(
                "UPDATE kernel_recovery_items SET state='resolved',resolution_json=?3,resolved_event_seq=?4,resolved_wall_ms=?5 WHERE project_id=?1 AND effect_id=?2",
                rusqlite::params![
                    project_id, effect_id,
                    crate::kernel::canon::canonical_string(resolution_json).unwrap_or_default(),
                    seq_of(*resolved_event_ordinal), resolved_wall_ms,
                ],
            )?;
        }
        Mutation::InsertCheckpoint {
            turn_id,
            effect_id,
            attempt_id,
            checkpoint_seq,
            kind,
            content_json,
            content_sha256,
            byte_len,
            origin_event_ordinal,
            wall_ms,
        } => {
            conn.execute(
                "INSERT INTO kernel_stream_checkpoints(project_id,turn_id,effect_id,attempt_id,checkpoint_seq,kind,content_json,content_sha256,byte_len,origin_event_seq,wall_ms)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                rusqlite::params![
                    project_id, turn_id, effect_id, attempt_id, checkpoint_seq, kind,
                    crate::kernel::canon::canonical_string(content_json).unwrap_or_default(),
                    content_sha256, byte_len, seq_of(*origin_event_ordinal), wall_ms,
                ],
            )?;
        }
    }
    Ok(())
}

/// R2C-ADMIT-SNAPSHOT：用 writer 权威投影覆写 batch 内 usage_reserved
/// 事件的 admission_projection 字段——事件其他字节不动（canonical
/// digest 在插入时重算，覆写先于插入无陈旧 hash 面）。
fn patch_usage_reserved_projection(
    batch: &DecisionBatch,
    projection: serde_json::Value,
) -> DecisionBatch {
    let mut out = batch.clone();
    for ev in out.events.iter_mut() {
        if ev.kind == super::EV_USAGE_RESERVED {
            if let Some(obj) = ev.payload.as_object_mut() {
                obj.insert("admission_projection".into(), projection.clone());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    //! epoch 静窗 writer 权威复核的覆盖对称性回归（walkthrough 受试者
    //! 键外发现核验属实修复——image_dispatches 镜像）。竞态窗集成的
    //! 构造健全性在批次复审已核验，缺陷纯在本函数覆盖面，故决定性
    //! 测试层级=函数直测：竞态编排驱动测试恰恰是本批次钉死的
    //! 「保险非同步机制」反模式族。

    /// image-only 在飞行必须触发复核 diverge——修复前镜像缺失时
    /// 本测试翻红（blocking 为空返回 None=epoch 放行洞）。
    #[test]
    fn epoch_recheck_covers_image_dispatches_mirror() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("state.db");
        // 迁移后经独立裸连接构造 writer（与生产 spawn 同型）。
        {
            let _db = crate::db::Db::open(&db_path).unwrap();
        }
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        // 只插 image 在飞行（无 usage pending）——覆盖判别面：
        // 修复前 blocking 空=静窗假开。
        conn.execute(
            "INSERT INTO image_dispatches(project_id,event,request_id,timing_key,proposal,model) VALUES('p','gen','r1','tk-1','{}','m')",
            [],
        )
        .unwrap();
        let writer = super::KernelWriter {
            conn,
            project_id: "p".into(),
        };
        let batch = super::super::decider::DecisionBatch {
            receipt_status: super::super::cmd::ReceiptStatus::Accepted,
            receipt_error_code: None,
            receipt_notice: None,
            events: vec![super::super::decider::NewEvent {
                kind: super::super::EV_KERNEL_EPOCH_COMMITTED.into(),
                turn_id: None,
                payload: serde_json::json!({}),
            }],
            mutations: Vec::new(),
            write_command_row: true,
            echoed_receipt: None,
        };
        let diverged = writer.epoch_quiet_window_recheck(&batch);
        let batch = diverged.expect("image-only in-flight row must close quiet window");
        assert_eq!(
            batch.receipt_error_code.as_deref(),
            Some("epoch_quiet_window_required")
        );
        let notice = batch.receipt_notice.unwrap_or_default();
        assert!(
            notice.contains("image_dispatches"),
            "blocking row must name image source: {notice}"
        );
    }

    /// 干净面不回弹：无 usage pending 无 image 在飞=复核放行（None）。
    #[test]
    fn epoch_recheck_passes_when_truly_quiet() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("state.db");
        {
            let _db = crate::db::Db::open(&db_path).unwrap();
        }
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let writer = super::KernelWriter {
            conn,
            project_id: "p".into(),
        };
        let batch = super::super::decider::DecisionBatch {
            receipt_status: super::super::cmd::ReceiptStatus::Accepted,
            receipt_error_code: None,
            receipt_notice: None,
            events: vec![super::super::decider::NewEvent {
                kind: super::super::EV_KERNEL_EPOCH_COMMITTED.into(),
                turn_id: None,
                payload: serde_json::json!({}),
            }],
            mutations: Vec::new(),
            write_command_row: true,
            echoed_receipt: None,
        };
        assert!(writer.epoch_quiet_window_recheck(&batch).is_none());
    }
}
