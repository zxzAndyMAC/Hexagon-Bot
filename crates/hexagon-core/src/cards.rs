//! 决策卡队列：`pending_questions` 表的唯一属主（ADR 0053 / arch-review 票 04）。
//!
//! 之前全仓 14 个文件各写各的 SQL——kind 词表、状态机、幂等键、裁决人
//! 四件事散在工具管线/编排/提案/发布/安装五处（诊断卡 D04/D09/D14）。
//! 本模块收口：enqueue/answer/annotate/queued 四个动词 + 读模型；
//! `rg "pending_questions"` 在本模块外只允许命中 schema 迁移与注释。
//!
//! 词表对齐 schema CHECK（migrations 0001/0006/0007/0017/0022/0060/0064/0066/0067）：
//! kind ∈ {permission, stamp, escalation, push, release, release_target, recovery, install, grant, stall, worktree}
//! （push 原名 publish，ADR 0093 改名，迁移 0064 映射旧行；release 是发布确认卡，迁移 0066；release_target 是登记发布目标卡，迁移 0067）
//! state ∈ {queued, answered, expired}
//!
//! 注意 kind='stamp' 是过载的：阶段盖章卡（payload={stage,run_id}）与
//! 提案确认卡（payload={proposal_id,...}）共用一个 kind——票 04 只收口
//! 不拆分，拆分是后续 ADR 的事（payload 形状已由调用方各自解读）。

use crate::db::Db;
use rusqlite::OptionalExtension;
use serde_json::Value;

#[derive(Debug, thiserror::Error)]
pub enum CardsError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Db(#[from] crate::db::DbError),
    #[error("question not found: {0}")]
    NotFound(String),
    #[error("question {qid} not queued (state={state})")]
    NotQueued { qid: String, state: String },
    #[error("bad input: {0}")]
    BadInput(String),
}

/// 卡种（schema CHECK 词表）。提案确认卡搭 Stamp——见模块文档过载注记。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardKind {
    Permission,
    Stamp,
    Escalation,
    Recovery,
    Install,
    /// 推送确认卡（原 publish，ADR 0093 / 迁移 0064 改名）。
    Push,
    /// 发布确认卡（owner-followups-1015 #15，迁移 0066）：执行已登记的发布目标。必问、永不记忆——
    /// 没有任何记住入口（不写 permission_rules、不读记忆层），每次发布都是一张新卡。
    Release,
    /// 「登记发布目标」卡（owner-followups-1015 #16，迁移 0067）：Agent 在聊天里拟的发布目标，负责人批准才
    /// 写入登记表。托管不代批（managed `decision_key` 不接管）。被否决：搭 release 卡种加 sub——托管可确认
    /// release 卡，同卡种让托管路由按 sub 分叉，漏判一处就是托管替负责人登记了一条命令。
    ReleaseTarget,
    /// 技能或 MCP 的授权确认（票 04）。不是权限卡。
    Grant,
    /// 失速卡（stall-watch 票 02 / ADR 0074）：只有「再试一次」「知道了」，
    /// 自治不代点。没有复用 escalation{sub}——升级卡的批准是「同意打回」，
    /// 键盘批准键打在失速卡上语义不同，分卡种界面与词典都不必再猜 sub。
    Stall,
    /// 工作树确认卡（SessionHost Wayfinder-07 补充 A）：负责人请求会话工作树
    /// 的物理 create/cleanup，不挂 Agent，每次必问、永不记忆。卡 id 就是这次
    /// 物理动作的 action identity。被否决：权限卡 + 注册表工具（要冒名 Agent）。
    Worktree,
}

impl CardKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Stamp => "stamp",
            Self::Escalation => "escalation",
            Self::Recovery => "recovery",
            Self::Install => "install",
            Self::Push => "push",
            Self::Release => "release",
            Self::ReleaseTarget => "release_target",
            Self::Grant => "grant",
            Self::Stall => "stall",
            Self::Worktree => "worktree",
        }
    }

    /// 名字 → 卡种（API/DSL 边界的字符串入参在此解析，未知名直报）。
    pub fn from_name(s: &str) -> Result<Self, CardsError> {
        match s {
            "permission" => Ok(Self::Permission),
            "stamp" => Ok(Self::Stamp),
            "escalation" => Ok(Self::Escalation),
            "recovery" => Ok(Self::Recovery),
            "install" => Ok(Self::Install),
            "push" => Ok(Self::Push),
            "release" => Ok(Self::Release),
            "release_target" => Ok(Self::ReleaseTarget),
            "grant" => Ok(Self::Grant),
            "stall" => Ok(Self::Stall),
            "worktree" => Ok(Self::Worktree),
            other => Err(CardsError::BadInput(format!("unknown card kind: {other}"))),
        }
    }
}

/// 卡状态机。合法迁移只有 queued→answered / queued→expired；
/// 本模块不提供 answered→queued 或 *_→expired 之外的出口（无此 API 即证明）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardState {
    Queued,
    Answered,
    Expired,
}

impl CardState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Answered => "answered",
            Self::Expired => "expired",
        }
    }

    fn from_str(s: &str) -> Self {
        match s {
            "answered" => Self::Answered,
            "expired" => Self::Expired,
            _ => Self::Queued,
        }
    }
}

/// 表名单源（D04 门禁对齐）：pending_questions 的物理表名只许在属主
/// 模块字面量出现——引用方（如 golden forensic provenance）一律用本常量，
/// 不得在己侧重写字面量（重写=写路径门禁的误伤面+改名时的漂移洞）。
// cfg(test)：引用面目前只有 golden forensic provenance（cfg(test) 夹具），
// 生产写路径在本模块内部直接用字面量单源——若未来生产面跨模块引用
// 再撤门控（clippy -D warnings dead_code 门禁 2026-12-14 自捕修复）。
#[cfg(test)]
pub(crate) const TABLE_PENDING_QUESTIONS: &str = "pending_questions";

/// 一行卡的读取视图。
#[derive(Debug, Clone)]
pub struct Card {
    pub id: String,
    pub project_id: String,
    pub kind: String,
    pub agent_id: Option<String>,
    pub payload: Value,
    pub state: CardState,
    pub idem_key: Option<String>,
    pub answered_by: Option<String>,
}

// ---------- 四个动词 ----------

/// 入队一张卡：qid 由 id_counters 发号。返回 qid。
/// `idem_key` 只有必问卡用（幂等索引 idx_pending_idem 只管 queued）。
/// 事件不入本函数——各卡种的 asked 事件 kind/payload 不同，归调用方。
pub fn enqueue(
    db: &Db,
    project_id: &str,
    agent_id: Option<&str>,
    kind: CardKind,
    payload: Value,
    idem_key: Option<&str>,
) -> Result<String, CardsError> {
    let qid = format!("q{}", db.next_id("q")?);
    db.conn().execute(
        "INSERT INTO pending_questions (id, project_id, agent_id, kind, payload, idem_key)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![
            qid,
            project_id,
            agent_id,
            kind.as_str(),
            payload.to_string(),
            idem_key,
        ],
    )?;
    Ok(qid)
}

/// 销卡：queued→answered（写 answered_at + answered_by 一次性补齐——
/// 历史上有几处只写 answered_by 漏了 answered_at，收口后统一补全）。
/// 不挡重答：调用方先做 get_queued/get 判定；本函数只执行迁移。
pub fn answer(db: &Db, qid: &str, by: &str) -> Result<(), CardsError> {
    db.conn().execute(
        "UPDATE pending_questions SET state='answered', answered_at=datetime('now'),
         answered_by=?2 WHERE id=?1",
        rusqlite::params![qid, by],
    )?;
    Ok(())
}

/// 认领一张卡：queued→answered 的原子条件迁移（同一条 UPDATE 里判 state + kind + project）。
/// 返回 false = 卡已不在 queued（被别人答过 / 过期 / 不是这个卡种）。
///
/// 发布确认卡（owner-followups-1015 #15）用它代替 `get_queued` + `answer` 两步：两步之间负责人连点、
/// 或负责人与托管同时裁决，会让同一条不可逆发布命令跑两次。代价模型：认领失败只让这次点击报错，
/// 漏挡一次是一次重复发布——所以只认这条 UPDATE 的受影响行数。
pub fn claim(
    db: &Db,
    project_id: &str,
    qid: &str,
    kind: CardKind,
    by: &str,
) -> Result<bool, CardsError> {
    let n = db.conn().execute(
        "UPDATE pending_questions SET state='answered', answered_at=datetime('now'), answered_by=?4
         WHERE id=?1 AND project_id=?2 AND kind=?3 AND state='queued'",
        rusqlite::params![qid, project_id, kind.as_str(), by],
    )?;
    Ok(n == 1)
}

/// 载荷补丁：把 fields 的键值合进卡 payload（读-改-写，等价于
/// 历史上 reviewer 的整列覆写与 judge 的 json_set 原地位补丁）。
pub fn annotate(db: &Db, qid: &str, fields: &[(&str, Value)]) -> Result<(), CardsError> {
    let mut card = get(db, qid)?;
    for (k, v) in fields {
        card.payload[*k] = v.clone();
    }
    db.conn().execute(
        "UPDATE pending_questions SET payload=?1 WHERE id=?2",
        rusqlite::params![card.payload.to_string(), qid],
    )?;
    Ok(())
}

/// 条件批量补丁（judge 扫尾用）：scope 内所有 queued 卡同打 fields。
/// 单语句 json_set 保持原子的原地更新语义。
pub fn annotate_queued_where(
    db: &Db,
    project_id: &str,
    kind: CardKind,
    payload_key: &str,
    payload_val: &str,
    fields: &[(&str, Value)],
) -> Result<usize, CardsError> {
    let mut sets = String::from("payload = json_set(payload");
    let mut params: Vec<rusqlite::types::Value> = Vec::new();
    for (i, (k, v)) in fields.iter().enumerate() {
        sets.push_str(&format!(", '$.{k}', json(?{})", i + 4));
        params.push(serde_json::to_string(v)?.into());
    }
    sets.push(')');
    let sql = format!(
        "UPDATE pending_questions SET {sets}
         WHERE project_id=?1 AND kind=?2 AND state='queued'
           AND json_extract(payload,'$.{payload_key}')=?3"
    );
    let mut all: Vec<rusqlite::types::Value> = vec![
        project_id.to_string().into(),
        kind.as_str().to_string().into(),
        payload_val.to_string().into(),
    ];
    all.extend(params);
    let n = db
        .conn()
        .execute(&sql, rusqlite::params_from_iter(all.iter()))?;
    Ok(n)
}

/// 待决卡读模型行（ADR 0054）：payload 出列即解析成对象——IPC 面消灭
/// SQL TEXT→String→`JSON.parse` 三层编码，字段漂移由类型兜住。
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct QueuedCard {
    pub id: String,
    #[ts(
        type = "'permission' | 'stamp' | 'escalation' | 'recovery' | 'install' | 'push' | 'release' | 'release_target' | 'grant' | 'stall' | 'worktree'"
    )]
    // schema CHECK 词表钉死（migrations/*.sql / CardKind::as_str）
    pub kind: String,
    pub agent_id: Option<String>,
    /// 票 06：payload 出列即嵌套对象，不再是 JSON 字符串。
    #[ts(type = "Record<string, unknown>")]
    pub payload: Value,
    #[ts(type = "'queued' | 'answered' | 'expired'")]
    // schema CHECK 词表钉死（migrations/*.sql / CardKind::as_str）
    pub state: String,
}

/// 读模型：项目全部 queued 卡（壳层 pending_questions 命令的数据源）。
pub fn queued(db: &Db, project_id: &str) -> Result<Vec<QueuedCard>, CardsError> {
    let mut st = db.conn().prepare(
        "SELECT id, kind, agent_id, payload, state FROM pending_questions
         WHERE project_id=?1 AND state='queued' ORDER BY created_at",
    )?;
    let mut rows = st
        .query_map([project_id], |r| {
            Ok(QueuedCard {
                id: r.get(0)?,
                kind: r.get(1)?,
                agent_id: r.get(2)?,
                payload: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                state: r.get(4)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    // Evaluation18: read current candidate state on the same polling path as
    // other cards. Do not rewrite pending_questions or trust its old summary.
    for row in &mut rows {
        if let Some(id) = row.payload["proposal_id"].as_str() {
            if row.payload["surface"] == "pack_copy" || row.payload["policy_candidate"] == true {
                row.payload["policy_quality"] =
                    serde_json::to_value(crate::proposals::quality_for(
                        db,
                        project_id,
                        id,
                        "pack_copy",
                        "awaiting_stamp",
                    ))?;
            }
        }
    }
    Ok(rows)
}

// ---------- 读路径（各调用方的既有查询形状） ----------

/// 按 id 取卡（任意状态）。
pub fn get(db: &Db, qid: &str) -> Result<Card, CardsError> {
    db.conn()
        .query_row(
            "SELECT id, project_id, kind, agent_id, payload, state, idem_key, answered_by
             FROM pending_questions WHERE id=?1",
            [qid],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                ))
            },
        )
        .map_err(|_| CardsError::NotFound(qid.into()))
        .map(
            |(id, project_id, kind, agent_id, payload, state, idem_key, answered_by)| Card {
                id,
                project_id,
                kind,
                agent_id,
                payload: serde_json::from_str(&payload).unwrap_or_default(),
                state: CardState::from_str(&state),
                idem_key,
                answered_by,
            },
        )
}

/// 按 id 取某一卡种、属于 `project_id` 的卡（任意状态）：没有这张卡、卡种或项目不符 → `Ok(None)`；
/// 数据库读失败如实上抛。ticket 33（2026-10-25 批次审查 S2，原票 #15 / #16）：发布与登记拟稿的裁决入口
/// 曾写 `get(..).ok()`，把锁表 / I/O 这类读失败当成「未知卡」报给负责人（`release_question_unknown`），
/// 掩盖了真正的故障；[`get`] 自身也把所有读错映成 `NotFound`，所以另起这个助手而不是在调用方 `.ok()`。
pub fn get_kind(
    db: &Db,
    project_id: &str,
    qid: &str,
    kind: CardKind,
) -> Result<Option<Card>, CardsError> {
    use rusqlite::OptionalExtension;
    let row = db
        .conn()
        .query_row(
            "SELECT id, agent_id, payload, state, idem_key, answered_by
             FROM pending_questions WHERE id=?1 AND project_id=?2 AND kind=?3",
            rusqlite::params![qid, project_id, kind.as_str()],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()?;
    Ok(row.map(
        |(id, agent_id, payload, state, idem_key, answered_by)| Card {
            id,
            project_id: project_id.to_string(),
            kind: kind.as_str().to_string(),
            agent_id,
            payload: serde_json::from_str(&payload).unwrap_or_default(),
            state: CardState::from_str(&state),
            idem_key,
            answered_by,
        },
    ))
}

/// 测试接缝：让之后的卡读取全部失败（表改名），用来钉「读失败如实上抛」（ticket 33 S2）。
/// 放在属主模块里，测试不在别处直接写 pending_questions（D04）。
#[cfg(test)]
pub(crate) fn break_reads_for_test(db: &Db) {
    db.conn()
        .execute_batch("ALTER TABLE pending_questions RENAME TO pending_questions_gone")
        .unwrap();
}

/// The queued card holding one idempotency key, if any (managed-followups
/// ticket 03: a role's model-request item is located by its request key).
pub fn queued_by_key(db: &Db, project_id: &str, key: &str) -> Result<Option<String>, CardsError> {
    use rusqlite::OptionalExtension;
    Ok(db
        .conn()
        .query_row(
            "SELECT id FROM pending_questions WHERE project_id=?1 AND idem_key=?2 AND state='queued'",
            rusqlite::params![project_id, key],
            |r| r.get(0),
        )
        .optional()?)
}

/// 按 id + kind + queued 态取卡（裁决入口的标准前置闸）。
pub fn get_queued(db: &Db, qid: &str, kind: CardKind) -> Result<Card, CardsError> {
    let card = get(db, qid)?;
    if card.kind != kind.as_str() {
        return Err(CardsError::NotFound(qid.into()));
    }
    if card.state != CardState::Queued {
        return Err(CardsError::NotQueued {
            qid: qid.into(),
            state: card.state.as_str().into(),
        });
    }
    Ok(card)
}

/// 升级卡（kind='escalation'）的 sub 分发型（payload.sub）：
/// 默认=打回裁决（flag_id 进 review::adjudicate_flag）；
/// context_overflow=上下文撞限挂起（US37），放行=续跑、驳回=收场。
/// 分发决定归本模块——payload 形状知识不外泄（arch-review 票 05）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EscalationSub {
    Flag,
    ContextOverflow,
}

/// 读升级卡的 sub 分发位。
pub fn escalation_sub(card: &Card) -> EscalationSub {
    match card.payload["sub"].as_str() {
        Some("context_overflow") => EscalationSub::ContextOverflow,
        _ => EscalationSub::Flag,
    }
}

/// 队列里某 kind 的第一张待决卡（按 created_at）。
pub fn first_queued(
    db: &Db,
    project_id: &str,
    kind: CardKind,
) -> Result<Option<String>, CardsError> {
    Ok(db
        .conn()
        .query_row(
            "SELECT id FROM pending_questions
             WHERE project_id=?1 AND kind=?2 AND state='queued' ORDER BY created_at LIMIT 1",
            rusqlite::params![project_id, kind.as_str()],
            |r| r.get(0),
        )
        .ok())
}

/// 某 kind 全部 queued 卡 id。
pub fn queued_ids(db: &Db, project_id: &str, kind: CardKind) -> Result<Vec<String>, CardsError> {
    let mut st = db.conn().prepare(
        "SELECT id FROM pending_questions WHERE project_id=?1 AND kind=?2 AND state='queued'",
    )?;
    let rows = st
        .query_map(rusqlite::params![project_id, kind.as_str()], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 全部 queued 卡 id（按 id 排序）。失速监视的进度指纹用——不关心 kind。
pub fn all_queued_ids(db: &Db, project_id: &str) -> Result<Vec<String>, CardsError> {
    let mut st = db.conn().prepare(
        "SELECT id FROM pending_questions WHERE project_id=?1 AND state='queued' ORDER BY id",
    )?;
    let rows = st
        .query_map([project_id], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 某 kind 的 queued 计数（kind=None → 全部 queued）。
pub fn count_queued(db: &Db, project_id: &str, kind: Option<CardKind>) -> Result<i64, CardsError> {
    let n = db.conn().query_row(
        "SELECT COUNT(*) FROM pending_questions
         WHERE project_id=?1 AND state='queued' AND (?2 IS NULL OR kind=?2)",
        rusqlite::params![project_id, kind.map(|k| k.as_str())],
        |r| r.get(0),
    )?;
    Ok(n)
}

/// I03: a terminal records a historical wait. Display its present state only
/// when the referenced card still belongs to this project and agent.
/// I03: only the immutable role-turn recovery packet proves this card's
/// activation. Never infer origin from the agent's most recent request.
pub(crate) fn recovery_origin(
    db: &Db,
    project: &str,
    agent: Option<&str>,
    stage: Option<&str>,
    id: &str,
) -> rusqlite::Result<Option<i64>> {
    db.conn().query_row("SELECT json_extract(payload,'$.packet.origin_turn_id')
        FROM pending_questions WHERE id=?1 AND project_id=?2 AND agent_id IS ?3 AND kind='recovery'
        AND json_extract(payload,'$.purpose')='turn' AND json_extract(payload,'$.sub')='model_request'
        AND json_extract(payload,'$.packet.agent_id') IS ?3 AND json_extract(payload,'$.packet.run_id') IS ?4
        AND json_type(payload,'$.packet.origin_turn_id')='integer'",
        rusqlite::params![id,project,agent,stage], |r| r.get(0)).optional()
}

/// I04 permission evidence requires both the card and the action to name
/// one another. Never expose the card payload (it may contain raw input).
pub(crate) fn permission_action(
    db: &Db,
    project: &str,
    agent: Option<&str>,
    stage: Option<&str>,
    q: &str,
) -> rusqlite::Result<Option<String>> {
    db.conn().query_row("SELECT a.id FROM pending_questions c JOIN tool_actions a
        ON a.id=json_extract(c.payload,'$.action_id') AND a.question_id=c.id
        AND a.project_id=c.project_id AND a.agent_id=c.agent_id
        WHERE c.id=?1 AND c.project_id=?2 AND c.agent_id IS ?3 AND a.stage_run_id IS ?4 AND c.kind='permission'",
        rusqlite::params![q,project,agent,stage], |r| r.get(0)).optional()
}

/// Read only identities from recovery cards; their raw packets can include prompts and screen material.
pub(crate) fn action_review_item(
    db: &Db,
    project: &str,
    agent: Option<&str>,
    stage: Option<&str>,
    action: &str,
) -> rusqlite::Result<Option<String>> {
    db.conn().query_row("SELECT id FROM pending_questions WHERE project_id=?1 AND agent_id IS ?2 AND kind='recovery' AND state='queued'
        AND idem_key=?3 AND json_extract(payload,'$.sub')='tool_outcome_unknown' AND json_extract(payload,'$.action_id')=?4 AND json_extract(payload,'$.stage_run_id') IS ?5",
        rusqlite::params![project,agent,format!("unknown:{action}"),action,stage],|r|r.get(0)).optional()
}

pub(crate) fn question_queued_for_agent(
    db: &Db,
    project: &str,
    agent: Option<&str>,
    id: &str,
) -> rusqlite::Result<Option<bool>> {
    db.conn().query_row("SELECT state='queued' FROM pending_questions WHERE id=?1 AND project_id=?2 AND agent_id IS ?3",
        rusqlite::params![id,project,agent], |r| r.get(0)).optional()
}

/// 挂在某个 Agent 名下的 queued 卡数（gap D2「移出团队」守门：有待决就拒）。
pub fn count_queued_for_agent(
    db: &Db,
    project_id: &str,
    agent_id: &str,
) -> Result<i64, CardsError> {
    let n = db.conn().query_row(
        "SELECT COUNT(*) FROM pending_questions
         WHERE project_id=?1 AND agent_id=?2 AND state='queued'",
        rusqlite::params![project_id, agent_id],
        |r| r.get(0),
    )?;
    Ok(n)
}

/// queued 卡按 kind 分组计数（autonomy 待办读模型）。
pub fn queued_kind_counts(db: &Db, project_id: &str) -> Result<Vec<(String, i64)>, CardsError> {
    let mut st = db.conn().prepare(
        "SELECT kind, COUNT(*) FROM pending_questions
         WHERE project_id=?1 AND state='queued' GROUP BY kind",
    )?;
    let rows = st
        .query_map([project_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// reliability 08: upgrade only legacy permission cards without an action link.
pub(crate) fn legacy_permission_ids(db: &Db, project: &str) -> Result<Vec<String>, CardsError> {
    let mut st = db.conn().prepare("SELECT id FROM pending_questions WHERE project_id=?1 AND kind='permission' AND json_extract(payload,'$.action_id') IS NULL")?;
    let rows = st
        .query_map([project], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

/// 幂等键查重：同 agent+idem_key 的最新卡（含可靠性 08 的动作恢复卡）。
/// 命中语义（queued 复用/answered 沿用裁决/expired 不算）由调用方解释。
pub fn find_by_idem(db: &Db, agent_id: &str, idem_key: &str) -> Result<Option<Card>, CardsError> {
    let row = db
        .conn()
        .query_row(
            "SELECT id, project_id, kind, agent_id, payload, state, idem_key, answered_by
             FROM pending_questions
             WHERE agent_id=?1 AND idem_key=?2
             ORDER BY id DESC LIMIT 1",
            rusqlite::params![agent_id, idem_key],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                ))
            },
        )
        .optional()?;
    let Some((id, project_id, kind, agent_id, payload, state, idem, answered_by)) = row else {
        return Ok(None);
    };
    Ok(Some(Card {
        id,
        project_id,
        kind,
        agent_id,
        payload: serde_json::from_str(&payload)?,
        state: CardState::from_str(&state),
        idem_key: idem,
        answered_by,
    }))
}

/// scope 销卡（recovery 走这个）：queued 且 payload 某键匹配 → answered。
/// 返回销掉的张数。
pub fn answer_queued_where(
    db: &Db,
    project_id: &str,
    kind: CardKind,
    payload_key: &str,
    payload_val: &str,
    by: &str,
) -> Result<usize, CardsError> {
    let n = db.conn().execute(
        "UPDATE pending_questions SET state='answered', answered_at=datetime('now'), answered_by=?5
         WHERE project_id=?1 AND kind=?2 AND state='queued'
           AND json_extract(payload,?3)=?4",
        rusqlite::params![
            project_id,
            kind.as_str(),
            format!("$.{payload_key}"),
            payload_val,
            by
        ],
    )?;
    Ok(n)
}

/// judge 扫尾的提案×卡联查：awaiting_stamp 且其 queued stamp 卡缺
/// judge_verdict/judge_skip 的提案 id 列表。
pub fn unjudged_stamp_proposals(db: &Db, project_id: &str) -> Result<Vec<String>, CardsError> {
    let mut st = db.conn().prepare(
        "SELECT p.id FROM proposals p
         JOIN pending_questions q ON q.project_id=p.project_id
           AND q.kind='stamp' AND q.state='queued'
           AND json_extract(q.payload,'$.proposal_id')=p.id
         WHERE p.project_id=?1 AND p.status='awaiting_stamp'
           AND json_extract(q.payload,'$.judge_verdict') IS NULL
           AND json_extract(q.payload,'$.judge_skip') IS NULL",
    )?;
    let ids = st
        .query_map([project_id], |r| r.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(ids)
}

/// 泄漏扫描（credentials::leak_scan 的卡片分片）：payload 含明文的卡 id。
pub fn ids_with_payload_like(
    db: &Db,
    project_id: &str,
    needle: &str,
) -> Result<Vec<String>, CardsError> {
    let mut st = db.conn().prepare(
        "SELECT CAST(id AS TEXT) FROM pending_questions
         WHERE project_id=?1 AND payload LIKE ?2",
    )?;
    let ids = st
        .query_map(rusqlite::params![project_id, format!("%{needle}%")], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ids)
}

/// Reliability 11: a bounded retry can still be uncertain. Restore the same
/// recovery identity instead of losing it after the intermediate result closes it.
pub(crate) fn requeue_action_recovery(db: &Db, id: &str) -> Result<(), CardsError> {
    db.conn().execute("UPDATE pending_questions SET state='queued',answered_by=NULL,answered_at=NULL WHERE id=?1 AND kind='recovery' AND json_extract(payload,'$.sub')='tool_outcome_unknown'", [id])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Db {
        let db = Db::open_in_memory().unwrap();
        db.conn()
            .execute(
                "INSERT INTO projects (id, dir, name, mode) VALUES ('p1','/tmp/x','x','pack')",
                [],
            )
            .unwrap();
        db.conn()
            .execute(
                "INSERT INTO agents (id, project_id, role) VALUES ('a1','p1','后端'),('a2','p1','前端')",
                [],
            )
            .unwrap();
        db
    }

    #[test]
    fn get_kind_separates_absent_from_read_failure() {
        // ticket 33（2026-10-25 批次审查 S2）：不存在 / 卡种不符 / 项目不符 = Ok(None)；读库失败 = Err。
        let db = db();
        let qid = enqueue(
            &db,
            "p1",
            Some("a1"),
            CardKind::Release,
            serde_json::json!({"target_id":"t1"}),
            None,
        )
        .unwrap();
        let card = get_kind(&db, "p1", &qid, CardKind::Release)
            .unwrap()
            .unwrap();
        assert_eq!(card.kind, "release");
        assert_eq!(card.state, CardState::Queued);
        assert_eq!(card.payload["target_id"], "t1");
        assert!(get_kind(&db, "p1", &qid, CardKind::ReleaseTarget)
            .unwrap()
            .is_none());
        assert!(get_kind(&db, "p2", &qid, CardKind::Release)
            .unwrap()
            .is_none());
        assert!(get_kind(&db, "p1", "q-nope", CardKind::Release)
            .unwrap()
            .is_none());
        break_reads_for_test(&db);
        assert!(get_kind(&db, "p1", &qid, CardKind::Release).is_err());
    }

    #[test]
    fn state_machine_no_illegal_paths() {
        let db = db();
        let qid = enqueue(
            &db,
            "p1",
            Some("a1"),
            CardKind::Permission,
            serde_json::json!({"tool":"bash"}),
            None,
        )
        .unwrap();
        // queued → answered 合法
        answer(&db, &qid, "owner").unwrap();
        let card = get(&db, &qid).unwrap();
        assert_eq!(card.state, CardState::Answered);
        // answered 卡不再被 get_queued 认——没有回到 queued 的 API 路径
        assert!(matches!(
            get_queued(&db, &qid, CardKind::Permission),
            Err(CardsError::NotQueued { .. })
        ));
        // 错误 kind 也拿不到（kind 闸）
        assert!(matches!(
            get_queued(&db, &qid, CardKind::Stamp),
            Err(CardsError::NotFound(_))
        ));
    }

    #[test]
    fn annotate_merges_fields_and_preserves_rest() {
        let db = db();
        let qid = enqueue(
            &db,
            "p1",
            None,
            CardKind::Stamp,
            serde_json::json!({"proposal_id":"pr1","surface":"pack"}),
            None,
        )
        .unwrap();
        annotate(
            &db,
            &qid,
            &[
                ("judge_verdict", Value::from("reject")),
                ("judge_advice", Value::from("缺证据")),
            ],
        )
        .unwrap();
        let card = get(&db, &qid).unwrap();
        assert_eq!(card.payload["judge_verdict"], "reject");
        assert_eq!(card.payload["proposal_id"], "pr1"); // 其余字段不动
    }

    #[test]
    fn annotate_queued_where_only_touches_scope() {
        let db = db();
        let hit = enqueue(
            &db,
            "p1",
            None,
            CardKind::Stamp,
            serde_json::json!({"proposal_id":"pr1"}),
            None,
        )
        .unwrap();
        let miss = enqueue(
            &db,
            "p1",
            None,
            CardKind::Stamp,
            serde_json::json!({"proposal_id":"pr2"}),
            None,
        )
        .unwrap();
        let n = annotate_queued_where(
            &db,
            "p1",
            CardKind::Stamp,
            "proposal_id",
            "pr1",
            &[("judge_skip", Value::from("no-evidence"))],
        )
        .unwrap();
        assert_eq!(n, 1);
        assert_eq!(get(&db, &hit).unwrap().payload["judge_skip"], "no-evidence");
        assert!(get(&db, &miss).unwrap().payload["judge_skip"].is_null());
        // 已答卡不在 scope 内
        answer(&db, &hit, "owner").unwrap();
        let n = annotate_queued_where(
            &db,
            "p1",
            CardKind::Stamp,
            "proposal_id",
            "pr1",
            &[("judge_skip", Value::from("again"))],
        )
        .unwrap();
        assert_eq!(n, 0);
        assert_eq!(get(&db, &hit).unwrap().payload["judge_skip"], "no-evidence");
    }

    #[test]
    fn idem_lookup_finds_latest_card_in_agent_domain() {
        let db = db();
        let q1 = enqueue(
            &db,
            "p1",
            Some("a1"),
            CardKind::Permission,
            serde_json::json!({"tool":"bash"}),
            Some("sr1:0:bash:abc"),
        )
        .unwrap();
        assert_eq!(
            find_by_idem(&db, "a1", "sr1:0:bash:abc")
                .unwrap()
                .unwrap()
                .id,
            q1
        );
        assert!(find_by_idem(&db, "a1", "other").unwrap().is_none());
        // 注意：idx_pending_idem 是 (agent, idem_key) 全局唯一——不区分 kind。
        // 同 agent 同 key 的第二张卡（哪怕别的 kind）会撞 UNIQUE；换 agent
        // 才是独立幂等域。reliability 08：恢复卡也查重，查询不再限制 kind。
        enqueue(
            &db,
            "p1",
            Some("a2"),
            CardKind::Stamp,
            serde_json::json!({}),
            Some("sr1:0:bash:abc"),
        )
        .unwrap();
        assert_eq!(
            find_by_idem(&db, "a2", "sr1:0:bash:abc")
                .unwrap()
                .unwrap()
                .kind,
            "stamp"
        );
        assert_eq!(
            find_by_idem(&db, "a1", "sr1:0:bash:abc")
                .unwrap()
                .unwrap()
                .id,
            q1
        );
    }
}

// The synthetic approval is queued exactly when a paper review attempt enters
// the usage ledger. Only the cards owner writes its queue in this test fixture.
#[cfg(test)]
pub(crate) fn queue_paper_approval_at_closeout(db: &Db, previous_sends: usize) -> String {
    let card = enqueue(
        db,
        "p1",
        Some("a0"),
        CardKind::Permission,
        serde_json::json!({"marker":"late-paper"}),
        None,
    )
    .unwrap();
    answer(db, &card, "owner").unwrap();
    db.conn().execute_batch(&format!("CREATE TEMP TRIGGER paper_approval AFTER INSERT ON usage
      WHEN NEW.record_kind='request' AND EXISTS(SELECT 1 FROM events WHERE id=NEW.origin_event_id AND json_type(payload,'$.task_closeout_check_id')='integer')
        AND (SELECT count(*) FROM events WHERE json_extract(payload,'$.kind')='task_closeout_check' AND json_extract(payload,'$.phase')='dispatch')={previous_sends}
        AND NOT EXISTS(SELECT 1 FROM usage WHERE origin_event_id=NEW.origin_event_id AND request_state='not_sent')
      BEGIN UPDATE pending_questions SET state='queued' WHERE project_id=NEW.project_id AND agent_id=NEW.agent_id AND json_extract(payload,'$.marker')='late-paper'; END;")).unwrap();
    card
}

#[cfg(test)]
#[test]
fn r11_approval_queued_during_model_admission_preserves_the_original_final_text() {
    // Use the queue owner's synthetic DB fixture at the exact host ledger seam.
    // An interrupted transport would discard the draft and misrepresent a send.
    use crate::turn::{text_response, tool_response};
    let dir = tempfile::tempdir().unwrap();
    let mut wb = crate::api::Workbench::for_test(dir.path(), &["printer"], None).unwrap();
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    let card = queue_paper_approval_at_closeout(&wb.db, 0);
    let p = std::sync::Arc::new(crate::provider::ScriptedProvider::new(vec![
        tool_response(vec![(
            "paper",
            "tasks",
            serde_json::json!({"action":"create","title":"Check label"}),
        )]),
        text_response("The two labels still need checking."),
    ]));
    wb.ctx_for("a0", None).skill_hooks.own_fixture(dir.path());
    wb.register_provider("default", p.clone());
    wb.run_instance("a0", "Read the labels.").unwrap();
    assert_eq!(p.recorded().len(), 2);
    assert_eq!(wb.db.conn().query_row("SELECT count(*) FROM events WHERE json_extract(payload,'$.kind')='task_closeout_check' AND json_extract(payload,'$.phase')='dispatch'",[],|r|r.get::<_,i64>(0)).unwrap(),0);
    assert_eq!(wb.db.conn().query_row("SELECT count(*) FROM messages WHERE author='a0' AND body='The two labels still need checking.'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
    let reason:String=wb.db.conn().query_row("SELECT json_extract(payload,'$.skip_reason') FROM events WHERE json_extract(payload,'$.kind')='task_closeout'",[],|r|r.get(0)).unwrap();
    assert_eq!(reason, "pending_decision");
    assert_eq!(get(&wb.db, &card).unwrap().state, CardState::Queued);
}
