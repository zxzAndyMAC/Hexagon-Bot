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
        _ => {
            // 无映射 kind：legacy 读模型无该事实形状——显式无操作完成
            //（kernel_events 永久在场，非丢失）。
        }
    }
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
}
