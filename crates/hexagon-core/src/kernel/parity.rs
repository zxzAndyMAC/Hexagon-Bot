//! golden parity comparator（R1-SPEC §5）——semantic fact stream 的
//! canonicalize 与 empty-diff 比较。pure：不读 DB、不读文件、不读时钟；
//! extractor 把事实装配成 fact stream 后交给本模块。
//!
//! 纪律（spec §5.3/§5.4 原文）：
//! - 路径替换 `<FIXTURE_ROOT>` 占位符，不得正则宽泛吞掉路径片段；
//! - dynamic tail 的 `env.unix_time` 替换 `<UNIX_TIME>`，其余 byte-exact；
//! - 默认要求 diff 为空；explainable diff registry 初始为空，不得预注册；
//! - diff 输出第一处 mismatch 的 JSON path、两边 normalized value、出处。

use serde_json::Value;

pub const STREAM_KIND: &str = "hexagon.r1-golden/v1";

/// diff artifact forensic schema id（spec §3.5.2 六项合同，QA 封口 B1 修
/// 复件）：机检钉死 artifact 形状——schema 演进必须显式 bump，否则
/// selfcheck 静默钉住旧合同面（本次正是钉了 §10.3 五字段而非 §3.5.2
/// forensic 六项的历史教训）。
pub const DIFF_ARTIFACT_SCHEMA: &str = "hexagon.r2-golden-diff/v1";

/// canonicalize 一个 fact stream（spec §5.3）：纯函数。
/// - `fixture_root` 已 canonicalize 的绝对路径；串内出现一律占位化。
/// - dynamic tail text 若能 parse 为含 env.unix_time 的 JSON object，只替换
///   unix_time；round/max_rounds/python/browser_verify 仍 byte-exact。
pub fn canonicalize_stream(stream: &Value, fixture_root: &str) -> Value {
    canonicalize_value(stream, fixture_root)
}

fn canonicalize_value(v: &Value, fixture_root: &str) -> Value {
    match v {
        Value::String(s) => Value::String(canonicalize_string(s, fixture_root)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|it| canonicalize_value(it, fixture_root))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, val)| (k.clone(), canonicalize_value(val, fixture_root)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn canonicalize_string(s: &str, fixture_root: &str) -> String {
    // dynamic tail 形状判定（spec §5.3.7）：能 parse 且形状含 env.unix_time
    // 才按 tail 豁免；否则不是 dynamic tail，不得按此豁免。
    if let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(s) {
        let is_tail = obj
            .get("env")
            .and_then(Value::as_object)
            .is_some_and(|env| env.contains_key("unix_time"));
        if is_tail {
            if let Some(env) = obj.get_mut("env").and_then(Value::as_object_mut) {
                env.insert("unix_time".into(), Value::String("<UNIX_TIME>".into()));
            }
            let mut out = crate::kernel::canon::canonical_string(&Value::Object(obj))
                .unwrap_or_else(|_| s.to_string());
            out = out.replace(fixture_root, "<FIXTURE_ROOT>");
            return out;
        }
    }
    s.replace(fixture_root, "<FIXTURE_ROOT>")
}

/// fact 的 byte-exact 比较面（spec §5.2 表）：漂移字段在 extraction 期就
/// 不放进 stream（row id/event seq/wall time/attempt id/provider id），
/// 所以 comparator 做全字节比较——豁免清单为空是刻意的：spec §5.4 初始
/// registry 为空，任何非空 diff 都不是「合法漂移」而是停止点信号。
#[derive(Debug, Clone, PartialEq)]
pub struct FactDiff {
    pub index: usize,
    pub kind: String,
    pub json_path: String,
    pub legacy_value: Value,
    pub kernel_value: Value,
}

/// 找出两个 canonical 值的第一处差异，返回 JSON path。纯函数。
pub fn first_diff_path(legacy: &Value, kernel: &Value) -> Option<(String, Value, Value)> {
    if legacy == kernel {
        return None;
    }
    fn walk(path: &str, a: &Value, b: &Value) -> Option<(String, Value, Value)> {
        if a == b {
            return None;
        }
        match (a, b) {
            (Value::Object(ma), Value::Object(mb)) => {
                let mut keys: Vec<&String> = ma.keys().chain(mb.keys()).collect();
                keys.sort();
                keys.dedup();
                for key in keys {
                    let child = format!("{path}.{key}");
                    match (ma.get(key), mb.get(key)) {
                        (Some(va), Some(vb)) => {
                            if let Some(d) = walk(&child, va, vb) {
                                return Some(d);
                            }
                        }
                        (la, lb) => {
                            return Some((
                                child,
                                la.cloned().unwrap_or(Value::Null),
                                lb.cloned().unwrap_or(Value::Null),
                            ));
                        }
                    }
                }
                None
            }
            (Value::Array(xa), Value::Array(xb)) => {
                for (i, (va, vb)) in xa.iter().zip(xb.iter()).enumerate() {
                    if let Some(d) = walk(&format!("{path}[{i}]"), va, vb) {
                        return Some(d);
                    }
                }
                if xa.len() != xb.len() {
                    let i = xa.len().min(xb.len());
                    return Some((
                        format!("{path}[{i}]"),
                        xa.get(i).cloned().unwrap_or(Value::Null),
                        xb.get(i).cloned().unwrap_or(Value::Null),
                    ));
                }
                None
            }
            _ => Some((path.to_string(), a.clone(), b.clone())),
        }
    }
    walk("$", legacy, kernel)
}

/// spec §5.2 里程碑固定顺序——canonical fixture 的因果 ordinal。
/// extractor 必须按此序发射；comparator 同时校验 kind 序与内容。
pub const MILESTONE_ORDER: &[&str] = &[
    "turn_admitted",
    "model_request",
    "model_output",
    "usage_settled",
    "tool_batch_decided",
    "tool_finished", // read
    "permission_requested",
    "permission_resolved",
    "tool_finished", // write
    "feedback_committed",
    "model_request",
    "model_output",
    "usage_settled",
    "turn_terminal",
];

/// 比较结果：空 diff 是唯一绿态（spec §5.4）。
#[derive(Debug)]
pub struct CompareOutcome {
    pub diffs: Vec<FactDiff>,
    pub legacy_fact_count: usize,
    pub kernel_fact_count: usize,
    /// 双侧 provenance side-band（spec §3.5.2）：与 facts 按下标对齐。
    /// extractor 发射在 stream 顶层 "provenance" 键——comparator 比较面
    /// 只读 facts 数组，provenance 永不进入 byte-exact 面（被否决方案：
    /// 嵌进 fact 内再 canonicalize 剥离——污染比较面路径，一处漏剥即
    /// 假绿/假红）。非 extraction 来路（合成 stream）则为空 vec，
    /// artifact 写显式哨兵对象而非 null。
    pub legacy_provenance: Vec<Value>,
    pub kernel_provenance: Vec<Value>,
}

impl CompareOutcome {
    pub fn is_empty(&self) -> bool {
        self.diffs.is_empty()
    }

    /// 失败 artifact（spec §5.4+§3.5.2 forensic 六项合同）：schema id +
    /// 第一处 mismatch 显式 ordinal + 每 diff 双侧 provenance。
    /// provenance 对象形状三取一——durable 行 `{"table":<表名>,"rowid":N}`；
    /// durable 事件 `{"table":"kernel_events","event_seq":N}`；extractor 推导
    /// （fixture/driver 无 durable 起源）`{"table":"extractor_derived","derivation":<构造说明>}`。
    /// 非 extraction 来路或下标越界写显式哨兵——歧义 null 是 forensic
    /// 退化成猜的通道（与本文件 missing-row 哨兵同一纪律）。
    pub fn artifact(&self) -> Value {
        let sentinel = || {
            serde_json::json!({
                "table": "<absent:no-provenance>",
                "derivation": "stream not produced by forensic extractor",
            })
        };
        let prov_at = |prov: &[Value], idx: usize| -> Value {
            prov.get(idx).cloned().unwrap_or_else(sentinel)
        };
        serde_json::json!({
            "schema": DIFF_ARTIFACT_SCHEMA,
            "stream": STREAM_KIND,
            "verdict": if self.is_empty() { "empty" } else { "nonempty" },
            "legacy_fact_count": self.legacy_fact_count,
            "kernel_fact_count": self.kernel_fact_count,
            "first_mismatch_ordinal": self.diffs.first().map(|d| d.index),
            "diffs": self.diffs.iter().map(|d| serde_json::json!({
                "index": d.index,
                "kind": d.kind,
                "json_path": d.json_path,
                "legacy_value": d.legacy_value,
                "kernel_value": d.kernel_value,
                "legacy_provenance": prov_at(&self.legacy_provenance, d.index),
                "kernel_provenance": prov_at(&self.kernel_provenance, d.index),
            })).collect::<Vec<_>>(),
        })
    }
}

/// empty-diff comparator。两个 stream 都必须已经 canonicalize 过。
pub fn compare(legacy: &Value, kernel: &Value) -> CompareOutcome {
    let empty = Vec::new();
    let lfacts = legacy["facts"].as_array().unwrap_or(&empty);
    let kfacts = kernel["facts"].as_array().unwrap_or(&empty);
    let mut diffs = Vec::new();
    let n = lfacts.len().max(kfacts.len());
    for i in 0..n {
        match (lfacts.get(i), kfacts.get(i)) {
            (Some(l), Some(k)) => {
                // kind 序不符是第一类语义差异（顺序漂移不允许，spec §5.2）。
                if l["kind"] != k["kind"] {
                    diffs.push(FactDiff {
                        index: i,
                        kind: format!("{} vs {}", l["kind"], k["kind"]),
                        json_path: format!("$.facts[{i}].kind"),
                        legacy_value: l["kind"].clone(),
                        kernel_value: k["kind"].clone(),
                    });
                    continue;
                }
                if let Some((path, lv, kv)) = first_diff_path(l, k) {
                    diffs.push(FactDiff {
                        index: i,
                        kind: l["kind"].as_str().unwrap_or("unknown").to_string(),
                        json_path: format!("$.facts[{i}]{}", &path[1..]),
                        legacy_value: lv,
                        kernel_value: kv,
                    });
                }
            }
            // schema 纪律（spec §10.3 五字段非空机检）：缺席行写显式
            // 哨兵非 null——null 无法区分「值字面为 null」与「行缺席」，
            // forensic provenance 的歧义正是 diff 处置退化成猜的通道。
            (l, k) => diffs.push(FactDiff {
                index: i,
                kind: "stream_length".into(),
                json_path: format!("$.facts[{i}]"),
                legacy_value: l
                    .cloned()
                    .unwrap_or(Value::String("<absent:missing-row>".into())),
                kernel_value: k
                    .cloned()
                    .unwrap_or(Value::String("<absent:missing-row>".into())),
            }),
        }
    }
    let prov_of = |stream: &Value| -> Vec<Value> {
        stream["provenance"].as_array().cloned().unwrap_or_default()
    };
    CompareOutcome {
        diffs,
        legacy_fact_count: lfacts.len(),
        kernel_fact_count: kfacts.len(),
        legacy_provenance: prov_of(legacy),
        kernel_provenance: prov_of(kernel),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unix_time_is_the_only_tail_drift() {
        let tail =
            r#"{"env":{"unix_time":1700000000,"round":0,"max_rounds":32,"python":"python3"}}"#;
        let c = canonicalize_string(tail, "/tmp/fixture");
        assert!(c.contains("<UNIX_TIME>"));
        assert!(c.contains("\"round\":0"));
        assert!(!c.contains("1700000000"));
        // round 不同不豁免——byte-exact。
        let other =
            r#"{"env":{"unix_time":1700000001,"round":1,"max_rounds":32,"python":"python3"}}"#;
        let c2 = canonicalize_string(other, "/tmp/fixture");
        assert_ne!(c, c2, "round difference must survive canonicalization");
    }

    #[test]
    fn fixture_root_is_placeholder_not_regexed() {
        let c = canonicalize_string("/tmp/fixture/seed.txt", "/tmp/fixture");
        assert_eq!(c, "<FIXTURE_ROOT>/seed.txt");
        // 非 root 前缀路径不替换。
        let c2 = canonicalize_string("/tmp/other/seed.txt", "/tmp/fixture");
        assert_eq!(c2, "/tmp/other/seed.txt");
    }

    #[test]
    fn comparator_reports_first_mismatch_path() {
        let legacy = json!({"facts":[{"kind":"x","a":{"b":[1,2,3]}}]});
        let kernel = json!({"facts":[{"kind":"x","a":{"b":[1,2,4]}}]});
        let outcome = compare(&legacy, &kernel);
        assert!(!outcome.is_empty());
        assert_eq!(outcome.diffs[0].json_path, "$.facts[0].a.b[2]");
    }

    #[test]
    fn comparator_green_on_identical() {
        let stream = json!({"facts":[{"kind":"turn_terminal","outcome":"finished"}]});
        assert!(compare(&stream, &stream).is_empty());
    }

    #[test]
    fn comparator_red_on_kind_order_drift() {
        let legacy = json!({"facts":[{"kind":"a"},{"kind":"b"}]});
        let kernel = json!({"facts":[{"kind":"b"},{"kind":"a"}]});
        let outcome = compare(&legacy, &kernel);
        assert!(!outcome.is_empty());
    }

    /// spec §5.4 反向义务：人为改变 tail placeholder 或 guidance 时
    /// comparator 必红——这不是测试便利，是 comparator 有效性的证明。
    #[test]
    fn comparator_red_on_placeholder_tampering() {
        let legacy = json!({"facts":[{"kind":"feedback_committed","results":[{"content":"Host did not prepare or start this call. No execution result exists; do not assume success."}]}]});
        let kernel = json!({"facts":[{"kind":"feedback_committed","results":[{"content":"host did not prepare or start this call."}]}]});
        assert!(!compare(&legacy, &kernel).is_empty());
    }
}
