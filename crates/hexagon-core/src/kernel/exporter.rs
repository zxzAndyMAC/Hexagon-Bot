//! R2-P5c projection exporter（spec §4.3）：kernel facts→legacy 读模型
//! 的唯一双写方向。用途二合一：UI 连续性+切回 legacy 后上下文连续性
//! （承重墙——缺了它 flip-back 即失忆）。
//!
//! 纪律：
//! - 单向：kernel 永不读 exporter 写的行；legacy operational 逻辑
//!   （resume/recovery/actions 状态机）不得操作 source='kernel' 行
//!   ——防混线由 check-arch 扫描闸机检（本包落地）。
//! - 崩溃只丢 postcommit 翻译不丢事实：kernel_events 是永久真相，
//!   outbox 只是 cursor，恢复=重放未翻译行（投影永远可重建）。
//! - 行内时间戳用 kernel fact 的 wall_ms 不是翻译时刻——exporter lag/
//!   重放补齐的行乱序进入，消费方以行内时间戳排序（§4.3 写者纪律）。
//! - 无映射 kind=无操作完成：不是沉默丢失而是显式无对应物——legacy
//!   读模型本来就没有该事实的形状（kernel_events 里永远可查）。

use rusqlite::Connection;

/// drain 一轮：翻译全部待翻译 outbox 行，返回翻译行数（含无操作完成）。
/// 幂等——同一 event_seq 重复 drain 不产生重复行：翻译写带
/// source+event_seq 因果键去重（重放安全）。
pub fn drain(conn: &Connection, project_id: &str) -> Result<usize, rusqlite::Error> {
    let mut st = conn.prepare(
        "SELECT event_seq, kind FROM kernel_export_outbox
         WHERE project_id=?1 AND translated_wall_ms IS NULL ORDER BY event_seq",
    )?;
    let rows: Vec<(i64, String)> = st
        .query_map([project_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut done = 0usize;
    for (seq, kind) in rows {
        translate_one(conn, project_id, seq, &kind)?;
        conn.execute(
            "UPDATE kernel_export_outbox SET translated_wall_ms=?3 WHERE project_id=?1 AND event_seq=?2",
            rusqlite::params![project_id, seq, now_wall_ms()],
        )?;
        done += 1;
    }
    Ok(done)
}

fn now_wall_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn wall_ms_to_datetime(ms: i64) -> String {
    // legacy created_at 形状=datetime('now') 的 'YYYY-MM-DD HH:MM:SS' UTC。
    // 表驱动年月日换算——手搓 civil-from-days 常量曾在首轮测试写成
    // 2024-02--169（负日），教训：日期算法不靠记忆用验证过的笨办法。
    let secs = ms.div_euclid(1000);
    let mut days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (h, m, sec) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let leap = |y: i64| (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let mut y: i64 = 1970;
    loop {
        let diy = if leap(y) { 366 } else { 365 };
        if days < diy {
            break;
        }
        days -= diy;
        y += 1;
    }
    const CUM: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let mut mo = 12i64;
    for (i, &c) in CUM.iter().enumerate() {
        let mut start = c;
        if i >= 2 && leap(y) {
            start += 1;
        }
        let len = match i + 1 {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            _ => {
                if leap(y) {
                    29
                } else {
                    28
                }
            }
        };
        if days >= start && days < start + len {
            mo = i as i64 + 1;
            days -= start;
            break;
        }
    }
    let d = days + 1;
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02}:{sec:02}")
}

fn translate_one(
    conn: &Connection,
    project_id: &str,
    seq: i64,
    kind: &str,
) -> Result<(), rusqlite::Error> {
    match kind {
        // owner instruction→messages（author='owner'）：turn 首条事实。
        // instruction 文本从 kernel_turns 投影读（turn_admitted payload
        // 不复制正文——投影是唯一物化面）。
        super::EV_TURN_ADMITTED => {
            let row: Option<(String, i64)> = conn
                .query_row(
                    "SELECT json_extract(e.payload_json,'$.turn_id'), e.wall_ms FROM kernel_events e WHERE e.project_id=?1 AND e.seq=?2",
                    rusqlite::params![project_id, seq],
                    |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get::<_, i64>(1)?)),
                )
                .ok();
            if let Some((turn_id, wall)) = row {
                if let Ok((agent_id, instruction)) = conn.query_row(
                    "SELECT agent_id, instruction FROM kernel_turns WHERE project_id=?1 AND turn_id=?2",
                    rusqlite::params![project_id, turn_id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                ) {
                    insert_message_once(
                        conn,
                        project_id,
                        "owner",
                        &format_instruction_echo(&instruction),
                        wall,
                        seq,
                        &format!("ktr-in-{}", turn_id),
                    )?;
                    let _ = agent_id; // 保留：mention/token 解析随切片 2 对齐
                }
                // events 翻译面：turn_started 上 UI 时间线。注意——本臂
                // 与 messages 同kind 同事务翻译是合并实现不是重复：
                // match 臂按 kind 唯一分派（Rust const pattern 不做
                // 等值不可达检查——同kind 双臂会静默遮蔽，exporter-4
                // 首版即在此踩坑，测试空集断言抓获）。
                let agent = turn_agent(conn, project_id, &turn_id);
                insert_event_once(
                    conn,
                    project_id,
                    "turn_started",
                    serde_json::json!({
                        "subagent": false,
                        "activation_root_turn_id": null,
                        "kernel_turn_id": turn_id,
                    }),
                    agent.as_deref(),
                    wall,
                    &format!("kev-ts-{seq}"),
                )?;
            }
        }
        // turn terminal(finished)→messages（author=agent_id，body=最终
        // assistant 文本）——切回 legacy 后上下文连续性的承重行。
        super::EV_TURN_TERMINAL => {
            let row: Option<(String, String, i64)> = conn
                .query_row(
                    "SELECT json_extract(payload_json,'$.turn_id'), json_extract(payload_json,'$.outcome'), wall_ms FROM kernel_events WHERE project_id=?1 AND seq=?2",
                    rusqlite::params![project_id, seq],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                            r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                            r.get::<_, i64>(2)?,
                        ))
                    },
                )
                .ok();
            if let Some((turn_id, outcome, wall)) = row {
                // events 翻译面：outcome 分派词表——finished→turn_finished；
                // failed/interrupted→turn_failed（票 04/13 判例：
                // interrupted 收束语义=回合没正常完归 TurnFailed）。
                let reason: String = conn
                    .query_row(
                        "SELECT COALESCE(json_extract(payload_json,'$.reason'),'') FROM kernel_events WHERE project_id=?1 AND seq=?2",
                        rusqlite::params![project_id, seq],
                        |r| r.get(0),
                    )
                    .unwrap_or_default();
                let ev_kind = if outcome == "finished" {
                    "turn_finished"
                } else {
                    "turn_failed"
                };
                let agent = turn_agent(conn, project_id, &turn_id);
                insert_event_once(
                    conn,
                    project_id,
                    ev_kind,
                    serde_json::json!({
                        "kernel_turn_id": turn_id,
                        "outcome": outcome,
                        "reason": reason,
                    }),
                    agent.as_deref(),
                    wall,
                    &format!("kev-tt-{seq}"),
                )?;
                if outcome == "finished" {
                    if let Ok(agent_id) = conn.query_row(
                        "SELECT agent_id FROM kernel_turns WHERE project_id=?1 AND turn_id=?2",
                        rusqlite::params![project_id, turn_id],
                        |r| r.get::<_, String>(0),
                    ) {
                        // 最终 assistant 文本=kernel_turn_messages 最后一条
                        // assistant 行（content_json 数组取 text 块拼接）。
                        if let Ok(content_json) = conn.query_row(
                            "SELECT content_json FROM kernel_turn_messages WHERE project_id=?1 AND turn_id=?2 AND role='assistant' ORDER BY seq DESC LIMIT 1",
                            rusqlite::params![project_id, turn_id],
                            |r| r.get::<_, String>(0),
                        ) {
                            let body = extract_text_blocks(&content_json);
                            if !body.is_empty() {
                                insert_message_once(
                                    conn,
                                    project_id,
                                    &agent_id,
                                    &body,
                                    wall,
                                    seq,
                                    &format!("ktr-out-{}", turn_id),
                                )?;
                            }
                        }
                    }
                }
            }
        }
        // kernel usage settle→legacy usage 展示行（UI 会计连续；source=
        // 'kernel' 永不进会计 union——排除谓词已前置，spec §4.1 防双计）。
        // 只翻 settled：voided=零消费无展示内容；reserved=in-flight 实时
        // 性差且 legacy recover 逻辑会误操作 pending 行（operational 不
        // 得碰 kernel 行——干脆不产生）。cost_known=0 的 settle 翻
        // outcome_unknown 不是 settled——INV-B9：unknown 不得在展示面
        // 被当作零或确定值坍缩。
        super::EV_USAGE_SETTLED => {
            let row: Option<(String, i64)> = conn
                .query_row(
                    "SELECT json_extract(payload_json,'$.usage_entry_id'), wall_ms FROM kernel_events WHERE project_id=?1 AND seq=?2",
                    rusqlite::params![project_id, seq],
                    |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get::<_, i64>(1)?)),
                )
                .ok();
            if let Some((entry_id, wall)) = row {
                translate_usage_row(conn, project_id, &entry_id, wall)?;
            }
        }
        // ---- events 翻译面（exporter-4）：UI 时间线连续。映射裁决----
        // 只翻 UI 时间线有对应物的 kind；kernel 特有事实（lease/checkpoint/
        // recovery/epoch…）legacy 读模型无形状=显式无操作非丢失。
        // payload 形状 mimic legacy 键（UI 消费面），kernel 特有维度以
        // kernel_* 前缀键附带不冒充；question_id/action_id/stage_run_id
        // 等 legacy 状态机外键无对应物=诚实缺位不编造。turn_admitted/
        // turn_terminal 的 events 翻译合并在上方 messages 同 kind 臂
        //（match 按 kind 唯一分派——双臂静默遮蔽教训见臂内注释）。
        super::EV_PERMISSION_REQUESTED => {
            if let Some((turn_id, wall)) = event_turn_wall(conn, project_id, seq) {
                let (tool, perm_id) = conn
                    .query_row(
                        "SELECT json_extract(payload_json,'$.tool_name'), json_extract(payload_json,'$.permission_id') FROM kernel_events WHERE project_id=?1 AND seq=?2",
                        rusqlite::params![project_id, seq],
                        |r| {
                            Ok((
                                r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                            ))
                        },
                    )
                    .unwrap_or_default();
                let agent = turn_agent(conn, project_id, &turn_id);
                insert_event_once(
                    conn,
                    project_id,
                    "permission_asked",
                    serde_json::json!({
                        "tool": tool,
                        "kernel_permission_id": perm_id,
                        "kernel_turn_id": turn_id,
                    }),
                    agent.as_deref(),
                    wall,
                    &format!("kev-pa-{seq}"),
                )?;
            }
        }
        super::EV_PERMISSION_RESOLVED => {
            if let Some((turn_id, wall)) = event_turn_wall(conn, project_id, seq) {
                let (decision, perm_id, actor) = conn
                    .query_row(
                        "SELECT json_extract(payload_json,'$.decision'), json_extract(payload_json,'$.permission_id'), json_extract(payload_json,'$.actor') FROM kernel_events WHERE project_id=?1 AND seq=?2",
                        rusqlite::params![project_id, seq],
                        |r| {
                            Ok((
                                r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                            ))
                        },
                    )
                    .unwrap_or_default();
                let kind = if decision == "deny" {
                    "permission_denied"
                } else {
                    "permission_allowed"
                };
                // tool 名经 kernel_permissions→kernel_effects 溯源（resolved
                // payload 不载 tool——裁决面与请求面分离是 kernel 设计）。
                let tool: String = conn
                    .query_row(
                        "SELECT e.kind FROM kernel_permissions p JOIN kernel_effects e ON e.project_id=p.project_id AND e.effect_id=p.effect_id WHERE p.project_id=?1 AND p.permission_id=?2",
                        rusqlite::params![project_id, perm_id],
                        |r| r.get(0),
                    )
                    .unwrap_or_default();
                let agent = turn_agent(conn, project_id, &turn_id);
                insert_event_once(
                    conn,
                    project_id,
                    kind,
                    serde_json::json!({
                        "tool": tool,
                        "layer": "owner",
                        "kernel_permission_id": perm_id,
                        "decision": decision,
                        "actor": actor,
                        "kernel_turn_id": turn_id,
                    }),
                    agent.as_deref(),
                    wall,
                    &format!("kev-pr-{seq}"),
                )?;
            }
        }
        super::EV_EFFECT_STARTED => {
            // ToolCalled：只翻 tool 类 effect——model_request 是模型调用
            // 不是工具，legacy 词表无对应（模型生命周期在 messages/usage
            // 与 turn_* 已覆盖）。
            if let Some((effect_id, wall)) = conn
                .query_row(
                    "SELECT json_extract(payload_json,'$.effect_id'), wall_ms FROM kernel_events WHERE project_id=?1 AND seq=?2",
                    rusqlite::params![project_id, seq],
                    |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get::<_, i64>(1)?)),
                )
                .ok()
            {
                if let Some((tool, input_json, turn_id)) = effect_tool_row(conn, project_id, &effect_id) {
                    let input: serde_json::Value =
                        serde_json::from_str(&input_json).unwrap_or(serde_json::json!({}));
                    let agent = turn_agent(conn, project_id, &turn_id);
                    insert_event_once(
                        conn,
                        project_id,
                        "tool_called",
                        serde_json::json!({
                            "tool": tool,
                            "input": input,
                            "seq": seq,
                            "kernel_effect_id": effect_id,
                        }),
                        agent.as_deref(),
                        wall,
                        &format!("kev-tc-{seq}"),
                    )?;
                }
            }
        }
        super::EV_EFFECT_FINISHED => {
            if let Some((effect_id, outcome, wall)) = conn
                .query_row(
                    "SELECT json_extract(payload_json,'$.effect_id'), json_extract(payload_json,'$.outcome'), wall_ms FROM kernel_events WHERE project_id=?1 AND seq=?2",
                    rusqlite::params![project_id, seq],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                            r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                            r.get::<_, i64>(2)?,
                        ))
                    },
                )
                .ok()
            {
                if let Some((tool, _input, turn_id)) = effect_tool_row(conn, project_id, &effect_id) {
                    let agent = turn_agent(conn, project_id, &turn_id);
                    insert_event_once(
                        conn,
                        project_id,
                        "tool_result",
                        serde_json::json!({
                            "tool": tool,
                            "outcome": outcome,
                            "kernel_effect_id": effect_id,
                        }),
                        agent.as_deref(),
                        wall,
                        &format!("kev-tr-{seq}"),
                    )?;
                }
            }
        }
        _ => {
            // 无映射 kind：legacy 读模型无该事实形状——显式无操作完成
            //（kernel_events 永久在场，非丢失）。
        }
    }
    Ok(())
}

/// kernel_events 行直读 turn_id 列+wall_ms（turn_id 是物化列不必
/// json_extract——0090 schema 设计即为此类投影消费）。
fn event_turn_wall(conn: &Connection, project_id: &str, seq: i64) -> Option<(String, i64)> {
    conn.query_row(
        "SELECT turn_id, wall_ms FROM kernel_events WHERE project_id=?1 AND seq=?2 AND turn_id IS NOT NULL",
        rusqlite::params![project_id, seq],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
    )
    .ok()
}

/// turn→agent 溯源。kernel turn 的 agent 在 legacy agents 表未必存在
///（FK wedge 同 usage 面纪律）——调用方负责 NULL 化。
fn turn_agent(conn: &Connection, project_id: &str, turn_id: &str) -> Option<String> {
    let raw: String = conn
        .query_row(
            "SELECT agent_id FROM kernel_turns WHERE project_id=?1 AND turn_id=?2",
            rusqlite::params![project_id, turn_id],
            |r| r.get(0),
        )
        .ok()?;
    conn.query_row(
        "SELECT id FROM agents WHERE project_id=?1 AND id=?2",
        rusqlite::params![project_id, raw],
        |r| r.get(0),
    )
    .ok()
}

/// tool 类 effect 溯源行：(kind, input_json, turn_id)。model_request
/// 与非 tool effect=None（legacy 词表无对应物）；turn_id 缺席=None
///（agent 溯源必需，无线索的 effect 不上时间线）。
fn effect_tool_row(
    conn: &Connection,
    project_id: &str,
    effect_id: &str,
) -> Option<(String, String, String)> {
    let (kind, input_json, turn_id): (String, String, Option<String>) = conn
        .query_row(
            "SELECT kind, input_json, turn_id FROM kernel_effects WHERE project_id=?1 AND effect_id=?2",
            rusqlite::params![project_id, effect_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok()?;
    if kind == "model_request" {
        return None;
    }
    Some((kind, input_json, turn_id?))
}

/// events 幂等写：因果键 export_key 嵌 payload 对象（events.payload
/// 是 JSON object 有自由键空间，比 messages 的 tokens 数组更干净的
/// 机检面）。agent_id 已 FK 安全化（NULL=诚实缺位）。stage_run_id/
/// action_id/execution_facts 等 legacy 状态机列不填=NULL 诚实缺位
/// ——operational 路径本就被 source 排除谓词挡在门外。
fn insert_event_once(
    conn: &Connection,
    project_id: &str,
    kind: &str,
    mut payload: serde_json::Value,
    agent_id: Option<&str>,
    wall_ms: i64,
    causal_key: &str,
) -> Result<(), rusqlite::Error> {
    let exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM events WHERE project_id=?1 AND source='kernel' AND json_extract(payload,'$.export_key')=?2",
        rusqlite::params![project_id, causal_key],
        |r| r.get(0),
    )?;
    if exists > 0 {
        return Ok(());
    }
    payload["export_key"] = serde_json::Value::String(causal_key.to_string());
    conn.execute(
        "INSERT INTO events(project_id,kind,payload,agent_id,created_at,source) VALUES(?1,?2,?3,?4,?5,'kernel')",
        rusqlite::params![
            project_id,
            kind,
            serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into()),
            agent_id,
            wall_ms_to_datetime(wall_ms),
        ],
    )?;
    Ok(())
}

/// usage 翻译写：kernel_usage_entries→legacy usage 展示行。幂等键=
/// request_id+source 对（usage_entry_id 全局唯一天然因果键）。
/// 列映射裁决：record_kind='request'（翻译行表示模型请求事实）；
/// reserved_mc=0（settled 释放预占同 legacy settle 原地 UPDATE 形状）；
/// origin_* 不翻（kernel 事实体系无 legacy envelope 对应物，NULL=
/// 诚实的无对应不编造）。
fn translate_usage_row(
    conn: &Connection,
    project_id: &str,
    entry_id: &str,
    wall_ms: i64,
) -> Result<(), rusqlite::Error> {
    let exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM usage WHERE project_id=?1 AND request_id=?2 AND source='kernel'",
        rusqlite::params![project_id, entry_id],
        |r| r.get(0),
    )?;
    if exists > 0 {
        return Ok(());
    }
    let row = conn.query_row(
        "SELECT u.turn_id, u.cost_known, u.cost_millicents, u.prompt_known, u.completion_known,
                COALESCE(u.prompt_tokens,0), COALESCE(u.completion_tokens,0), u.actual_model,
                u.estimated_prompt_tokens, u.output_limit
         FROM kernel_usage_entries u WHERE u.project_id=?1 AND u.usage_entry_id=?2 AND u.state='settled'",
        rusqlite::params![project_id, entry_id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<i64>>(8)?,
                r.get::<_, Option<i64>>(9)?,
            ))
        },
    );
    let Ok((
        turn_id,
        cost_known,
        cost_mc,
        prompt_known,
        completion_known,
        prompt_tokens,
        completion_tokens,
        actual_model,
        est_prompt,
        output_limit,
    )) = row
    else {
        return Ok(()); // 非 settled/行缺席=无可展示事实，显式无操作
    };
    // usage.agent_id 有 FK（messages.author 无）——agent 被 owner 移除
    // 后 FK 会拒写。缺席=NULL 诚实缺位：若让 FK 失败 wedge 住 drain
    // 循环，后续全部翻译被一行阻塞=展示面拒绝服务，比缺 attribution
    // 更坏；NULL 列语义合规且 UI 对 NULL agent 已有渲染路径（legacy
    // 系统行同形）。
    let turn_agent: String = conn
        .query_row(
            "SELECT agent_id FROM kernel_turns WHERE project_id=?1 AND turn_id=?2",
            rusqlite::params![project_id, turn_id],
            |r| r.get(0),
        )
        .unwrap_or_default();
    let agent_id: Option<String> = conn
        .query_row(
            "SELECT id FROM agents WHERE project_id=?1 AND id=?2",
            rusqlite::params![project_id, turn_agent],
            |r| r.get(0),
        )
        .ok();
    let cost = cost_mc.unwrap_or(0);
    let state = if cost_known == 1 {
        "settled"
    } else {
        "outcome_unknown"
    };
    conn.execute(
        "INSERT INTO usage(project_id,agent_id,model,prompt_tokens,completion_tokens,cost_millicents,created_at,record_kind,request_id,request_state,cost_known,prompt_known,completion_known,reserved_mc,estimated_prompt_tokens,output_limit,actual_model,source)
         VALUES(?1,?2,?3,?4,?5,?6,?7,'request',?8,?9,?10,?11,?12,0,?13,?14,?15,'kernel')",
        rusqlite::params![
            project_id,
            agent_id,
            actual_model,
            prompt_tokens,
            completion_tokens,
            cost,
            wall_ms_to_datetime(wall_ms),
            entry_id,
            state,
            cost_known,
            prompt_known,
            completion_known,
            est_prompt,
            output_limit,
            actual_model,
        ],
    )?;
    Ok(())
}

/// 幂等写：因果键去重——同一 event_seq 重放不产生重复行。去重键藏在
/// tokens_json 的 export 标记里（messages 表无自由列，tokens 是 JSON
/// 数组结构可机检不污染正文语义）。
fn insert_message_once(
    conn: &Connection,
    project_id: &str,
    author: &str,
    body: &str,
    wall_ms: i64,
    event_seq: i64,
    causal_key: &str,
) -> Result<(), rusqlite::Error> {
    let marker = format!("\"export_key\":\"{causal_key}\"");
    let exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM messages WHERE project_id=?1 AND source='kernel' AND tokens LIKE ?2",
        rusqlite::params![project_id, format!("%{marker}%")],
        |r| r.get(0),
    )?;
    if exists > 0 {
        return Ok(());
    }
    let tokens = format!(
        "[{{\"type\":\"export\",\"export_key\":\"{causal_key}\",\"event_seq\":{event_seq}}}]"
    );
    conn.execute(
        "INSERT INTO messages(project_id,author,body,tokens,created_at,source) VALUES(?1,?2,?3,?4,?5,'kernel')",
        rusqlite::params![project_id, author, body, tokens, wall_ms_to_datetime(wall_ms)],
    )?;
    Ok(())
}

fn format_instruction_echo(instruction: &str) -> String {
    instruction.to_string()
}

fn extract_text_blocks(content_json: &str) -> String {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(content_json) else {
        return String::new();
    };
    v.as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|b| {
                    if b["type"].as_str() == Some("text") {
                        b["text"].as_str().map(|s| s.to_string())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wall_ms_datetime_conversion_matches_legacy_shape() {
        // 1700000000000ms = 2023-11-14 22:13:20 UTC。
        assert_eq!(
            wall_ms_to_datetime(1_700_000_000_000),
            "2023-11-14 22:13:20"
        );
        assert_eq!(wall_ms_to_datetime(0), "1970-01-01 00:00:00");
    }

    #[test]
    fn extract_text_blocks_joins_text_only() {
        let j = r#"[{"type":"text","text":"hello"},{"type":"tool_use","id":"x"},{"type":"text","text":" world"}]"#;
        assert_eq!(extract_text_blocks(j), "hello world");
        assert_eq!(extract_text_blocks("not json"), "");
    }

    /// events 翻译面合成钉死：tool/permission 类 kernel fact→legacy 词表
    /// 映射、model_request 显式无对应、因果键幂等、agent 缺席=NULL 不
    /// wedge drain。合成行直插（不跑 runtime）——翻译函数是纯投影
    /// 机械，e2e 时序已由 r2p5 承重墙测试覆盖。
    #[test]
    fn events_translation_maps_tool_and_permission_vocabulary() {
        let db = crate::db::Db::open_in_memory().unwrap();
        let conn = db.conn();
        conn.execute_batch(
            "INSERT OR IGNORE INTO projects(id,dir,name,mode) VALUES('p1','fixture','fixture','pack');
             INSERT INTO kernel_commands(project_id,command_id,kind,schema_version,idempotency_key,actor_kind,actor_id,process_incarnation,payload_json,payload_sha256,received_wall_ms,receipt_status)
               VALUES('p1','c1','submit_turn',1,'idem','owner','owner','inc','{}','sha',1000,'accepted');
             INSERT INTO kernel_turns(project_id,turn_id,agent_id,activation_root_turn_id,state,instruction,instruction_sha256,model_slot,resolution_json,resolution_sha256,initial_tools_json,initial_tools_sha256,continuation_index,round,next_message_seq,created_event_seq,updated_event_seq,created_wall_ms,updated_wall_ms)
               VALUES('p1','t1','a1','t1','terminal','instr','sha','default','{}','sha','[]','sha',0,0,1,1,1,1000,1000);
             INSERT INTO kernel_effects(project_id,effect_id,kind,turn_id,state,input_json,input_sha256,resolution_json,resolution_sha256,idempotency_key,current_attempt_no,created_event_seq,updated_event_seq,created_wall_ms,updated_wall_ms)
               VALUES
               ('p1','e1','fs_write','t1','succeeded','{}','sha','{}','sha','idem-e1',1,1,1,1000,1000),
               ('p1','e2','model_request','t1','succeeded','{}','sha','{}','sha','idem-e2',1,1,1,1000,1000);
             INSERT INTO kernel_permissions(project_id,permission_id,turn_id,batch_id,ordinal,effect_id,state,request_event_seq,created_wall_ms)
               VALUES('p1','perm1','t1','b1',0,'e1','approved',4,1000);",
        )
        .unwrap();
        let ev = |seq_kind: (i64, &str), turn: &str, payload: &str| {
            conn.execute(
                "INSERT INTO kernel_events(project_id,event_id,kind,schema_version,command_id,turn_id,payload_json,payload_sha256,wall_ms) VALUES('p1',?1,?2,1,'c1',?3,?4,'sha',1000)",
                rusqlite::params![format!("ev{}", seq_kind.0), seq_kind.1, turn, payload],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO kernel_export_outbox(project_id,event_seq,kind) VALUES('p1',?1,?2)",
                rusqlite::params![seq_kind.0, seq_kind.1],
            )
            .unwrap();
        };
        // seq 直控（AUTOINCREMENT 第一行从 1 起——插入序即因果序）。
        ev(
            (1, "effect_started"),
            "t1",
            r#"{"effect_id":"e1","attempt_id":"at1"}"#,
        );
        ev(
            (2, "effect_finished"),
            "t1",
            r#"{"effect_id":"e1","attempt_id":"at1","outcome":"succeeded"}"#,
        );
        ev(
            (3, "effect_started"),
            "t1",
            r#"{"effect_id":"e2","attempt_id":"at2"}"#,
        );
        ev(
            (4, "permission_requested"),
            "t1",
            r#"{"permission_id":"perm1","effect_id":"e1","batch_id":"b1","ordinal":0,"tool_name":"fs_write"}"#,
        );
        ev(
            (5, "permission_resolved"),
            "t1",
            r#"{"permission_id":"perm1","decision":"approve_once","actor":"owner","ordinal":0}"#,
        );
        // event_seq 必须与 kernel_events.seq 对齐——上面插入序保证
        // 1:1（AUTOINCREMENT 单调）。断言前置防误判。
        let maxseq: i64 = conn
            .query_row("SELECT MAX(seq) FROM kernel_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(maxseq, 5, "synthetic seq control precondition");
        let n1 = drain(conn, "p1").unwrap();
        assert_eq!(n1, 5, "all outbox rows complete (no-op or translated)");
        let kinds: Vec<String> = conn
            .prepare(
                "SELECT kind FROM events WHERE project_id='p1' AND source='kernel' ORDER BY id",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            kinds,
            vec![
                "tool_called",
                "tool_result",
                "permission_asked",
                "permission_allowed"
            ],
            "model_request must NOT translate; vocabulary exact: {kinds:?}"
        );
        // tool 名溯源：permission_allowed 的 tool 经 kernel_permissions
        // →kernel_effects 链解出 fs_write。
        let tool: String = conn
            .query_row(
                "SELECT json_extract(payload,'$.tool') FROM events WHERE kind='permission_allowed' AND project_id='p1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tool, "fs_write");
        // agent 缺席=NULL 不 wedge（FK 诚实缺位纪律）。
        let null_agents: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM events WHERE project_id='p1' AND source='kernel' AND agent_id IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(null_agents, 4);
        // 幂等重放零新增。
        let n2 = drain(conn, "p1").unwrap();
        assert_eq!(n2, 0);
        let total: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM events WHERE project_id='p1' AND source='kernel'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(total, 4, "idempotent replay—no duplicates");
    }
}
