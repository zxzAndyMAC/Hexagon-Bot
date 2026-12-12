//! usage 纯函数面（R2 spec v1.5 §3.2）——estimation/cost/admission 三件。
//! 全部 deterministic pure 无 I/O：tiktoken 是纯函数，合规进 decider。
//! 算法必须与 legacy usage.rs 同一实现（usage parity byte-equal 依据）——
//! 任何一侧改动必须两侧同步，此注释即出处（spec §3.2 usage parity 验收
//! 定义：token 估计算法同一实现所以 byte-equal 是合理要求）。

/// legacy usage.rs:569 `reservation_input` 的 kernel 对应——fixture/parity
/// 场景无 citations replay，simple 路径：`serde_json::to_string((&messages,
/// &tools))`。**必须传 typed struct 不是 canonical Value**——serde derive
/// 按字段声明序输出而 Value::Object 是 BTreeMap 字节排序，两者 key 序
/// 不同会破坏 byte-equal parity（P2 首跑实证前防患：类型两侧共享同一
/// crate 定义，tuple-of-references 序列化形状与 legacy 逐字节一致）。
pub fn reservation_input_bytes(
    messages: &[crate::provider::Message],
    tools: &[crate::provider::ToolDef],
) -> serde_json::Result<String> {
    serde_json::to_string(&(messages, tools))
}

/// cl100k encode_ordinary 真估计——与 legacy usage.rs:710 同一调用
/// （encode_ordinary 非 encode_with_special_tokens，差异在特殊 token
/// 处理，ordinary 是 legacy 实证选择）。
pub fn estimate_prompt_tokens(input: &str) -> u64 {
    tiktoken_rs::cl100k_base_singleton()
        .encode_ordinary(input)
        .len() as u64
}

/// legacy usage.rs:45 `cost_for` 逐字移植——i128 checked 乘加/1000，
/// overflow→None（reliability 12 出处注释见 legacy 原文，不再复制）。
/// 返回 None=cost unknown，绝不坍缩零。
pub fn cost_for(
    prompt_per_1k_mc: i64,
    completion_per_1k_mc: i64,
    prompt_tokens: u64,
    completion_tokens: u64,
) -> Option<i64> {
    let prompt = (prompt_tokens as i128).checked_mul(prompt_per_1k_mc as i128)?;
    let completion = (completion_tokens as i128).checked_mul(completion_per_1k_mc as i128)?;
    let cost = prompt.checked_add(completion)? / 1000;
    i64::try_from(cost).ok()
}

/// legacy usage.rs:59 `reservation_fits` 逐字移植——i128 比较防 wrap。
pub fn reservation_fits(spent: i64, held: i64, needed: i64, limit_mc: i64) -> bool {
    let limit = i128::from(limit_mc);
    i128::from(spent) < limit && i128::from(spent) + i128::from(held) + i128::from(needed) <= limit
}

/// budget 投影输入（decider fast path 从 snapshot 算；writer 权威复核
/// 从 live union 重读——同一纯函数两路供数，spec §3.2.2 事务内复核）。
pub struct BudgetProjection {
    pub spent_mc: i64,
    pub in_flight_mc: i64,
}

/// admission 判定：投影+新需求+上限。cap None=无上限放行（legacy 同
/// 语义——usage_limit_cents 缺席不查）。返回 false=budget_unavailable。
pub fn admission_fits(projection: &BudgetProjection, needed_mc: i64, cap_mc: Option<i64>) -> bool {
    match cap_mc {
        Some(cap) => reservation_fits(projection.spent_mc, projection.in_flight_mc, needed_mc, cap),
        None => true,
    }
}
