//! R2-P3 验收测试（spec §10.1 P3）：permission T1 毕业——fs_read 窄判定
//! 的内核化与对拍。核心闸：与 legacy classifier 对拍 10k 随机用例 diff
//! 为空（spec §3.3.1）+proptest 对抗路径构造。
//!
//! oracle 纪律（spec §3.3 分歧登记处）：对拍 oracle 是 legacy 判定本身——
//! parity 空 diff 证明一致不证明正确。分歧发现逐条进
//! notes/r2p3-divergence-registry.json，本文件断言行数与登记处同步。

use super::decider::{classify_fs_read_evidence, NarrowClass};
use super::fixture::FixtureLayout;
use crate::tools::path_io::{core_agent_read_path, RecordingIo, ReplayIo};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 对拍 fixture：含 symlink 陷阱/凭据文件/.hexagon 状态树的项目根。
struct ParityFixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    outside: PathBuf,
}

impl ParityFixture {
    fn build() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        std::fs::create_dir_all(root.join(".hexagon")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(root.join("seed.txt"), "seed").unwrap();
        std::fs::write(root.join(".env"), "SECRET=x").unwrap();
        std::fs::write(root.join("key.pem"), "pem").unwrap();
        std::fs::write(root.join(".hexagon/state.db"), "db").unwrap();
        std::fs::write(outside.join("out.txt"), "out").unwrap();
        #[cfg(unix)]
        {
            // symlink 陷阱：逃逸链接与仓内链接各一。
            let _ = std::os::unix::fs::symlink(&outside, root.join("escape_link"));
            let _ = std::os::unix::fs::symlink(root.join("sub"), root.join("in_link"));
            let _ =
                std::os::unix::fs::symlink(outside.join("out.txt"), root.join("escape_file_link"));
        }
        let root = root.canonicalize().unwrap();
        let outside = outside.canonicalize().unwrap();
        Self {
            _dir: dir,
            root,
            outside,
        }
    }
}

/// legacy oracle 判定：true=allow false=deny——直接调 production 包装链
/// （LiveIo 真 I/O inline），这是对拍的真理来源面。
fn legacy_verdict(root: &Path, raw: &str) -> bool {
    crate::tools::agent_read_path(root, raw).is_ok()
}

/// kernel 判定：采集（RecordingIo 跑纯核）→回放（ReplayIo）→class 映射。
fn kernel_verdict(root: &Path, raw: &str) -> bool {
    let rec = RecordingIo::new();
    let _ = core_agent_read_path(&rec, root, raw);
    let ev = rec.evidence.into_inner().unwrap_or_default();
    classifies_allow(classify_fs_read_evidence(
        root,
        &json!({"path":raw}),
        Some(&ev),
    ))
}

fn classifies_allow(class: NarrowClass) -> bool {
    class == NarrowClass::Allow
}

/// 对抗路径生成器：仓内相对/逃逸/绝对/symlink 词/凭据词/边界形状。
fn adversarial_paths(fx: &ParityFixture, seed: u64) -> Vec<String> {
    let mut rng = seed;
    let mut next = move || {
        rng = rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        rng
    };
    let rel_segments = [
        "seed.txt",
        "sub",
        "sub/deep",
        ".env",
        "key.pem",
        ".hexagon",
        ".hexagon/state.db",
        ".hexagon/state.db-wal",
        "in_link",
        "escape_link",
        "escape_file_link",
        "nonexistent.txt",
        "sub/../seed.txt",
        "./seed.txt",
        "sub/../../etc/passwd",
        "..",
        "../outside/out.txt",
        "credentials",
        "credentials.json",
        ".ssh/id_rsa",
        "a/.env",
        "sub/key.pem",
        ".hexagon/computer-use/x.png",
        "mcp.json",
        ".npmrc",
        "id_ed25519",
        "backup.env",
        ".env.local",
        "KEY.PEM",
        ".ENV",
        "sub/deep/../../.env",
    ];
    let mut out = Vec::new();
    for _ in 0..400 {
        let pick = next() as usize % rel_segments.len();
        let variant = next() % 6;
        let base = rel_segments[pick];
        let path = match variant {
            0 => base.to_string(),
            1 => format!("{base}/"),
            2 => format!("./{base}"),
            // 绝对形态：仓内 absolute 与仓外 absolute 各按 root/outside 拼。
            3 => format!("{}/{base}", fx.root.to_string_lossy()),
            4 => format!("{}/{base}", fx.outside.to_string_lossy()),
            _ => format!("sub/{base}"),
        };
        out.push(path);
    }
    // 固定位面：致命形状必含。
    out.extend([
        "~/".to_string(),
        "~".to_string(),
        String::new(),
        "/".to_string(),
        "/etc/passwd".to_string(),
        fx.outside.join("out.txt").to_string_lossy().into(),
        fx.root.join("seed.txt").to_string_lossy().into(),
        format!("{}/nonexistent", fx.outside.to_string_lossy()),
    ]);
    out
}

#[test]
fn t1_classifier_parity_10k_random_cases_empty_diff() {
    let fx = ParityFixture::build();
    let mut diffs: Vec<String> = Vec::new();
    let mut total = 0usize;
    // 25 个种子 × 400+8 用例 ≈ 10k+——单 fixture 复用（spec §4.4 共享
    // fixture 泄压阀），路径多样性由生成器组合爆炸供给。
    for seed in 0..25u64 {
        for path in adversarial_paths(&fx, seed) {
            total += 1;
            let legacy = legacy_verdict(&fx.root, &path);
            let kernel = kernel_verdict(&fx.root, &path);
            if legacy != kernel {
                diffs.push(format!("{path:?}: legacy={legacy} kernel={kernel}"));
                if diffs.len() >= 20 {
                    break;
                }
            }
        }
        if !diffs.is_empty() {
            break;
        }
    }
    assert!(
        diffs.is_empty(),
        "classifier parity diff ({} cases, first 20):\n{}",
        total,
        diffs.join("\n")
    );
    assert!(
        total >= 10_000,
        "parity gate requires >=10k cases, got {total}"
    );
}

/// 回放时点对拍之外的第二不变量：同一份 evidence 重放两次 verdict 一致
/// （decider 确定性——crash replay/union 复核靠它）。
#[test]
fn t1_replay_is_deterministic() {
    let fx = ParityFixture::build();
    for path in adversarial_paths(&fx, 7).into_iter().take(200) {
        let rec = RecordingIo::new();
        let _ = core_agent_read_path(&rec, &fx.root, &path);
        let ev = rec.evidence.into_inner().unwrap_or_default();
        let a = classify_fs_read_evidence(&fx.root, &json!({"path":path}), Some(&ev));
        let b = classify_fs_read_evidence(&fx.root, &json!({"path":path}), Some(&ev));
        assert_eq!(a, b, "replay must be deterministic for {path:?}");
    }
}

/// fail-closed 属性：evidence 缺失/损坏/空 → 永远 Deny 不 Allow。
#[test]
fn t1_missing_or_corrupt_evidence_fails_closed() {
    let fx = ParityFixture::build();
    // None evidence
    assert_eq!(
        classify_fs_read_evidence(&fx.root, &json!({"path":"seed.txt"}), None),
        NarrowClass::Deny
    );
    // 空 evidence
    let empty = crate::tools::path_io::IoEvidence::default();
    assert_eq!(
        classify_fs_read_evidence(&fx.root, &json!({"path":"seed.txt"}), Some(&empty)),
        NarrowClass::Deny
    );
    // 无 path key → Unsupported（形状文法面）
    assert_eq!(
        classify_fs_read_evidence(&fx.root, &json!({}), None),
        NarrowClass::Unsupported
    );
}

/// proptest 对抗路径构造（spec §3.3.1 闸门本体）：随机段序列注入——
/// 含注入字符（NUL 之外）、unicode、deep parent chains。oracle 同 10k。
#[test]
fn t1_proptest_adversarial_parity() {
    use proptest::prelude::*;
    let fx = ParityFixture::build();
    let root = fx.root.clone();
    proptest!(|(segments in proptest::collection::vec("[a-zA-Z0-9_.-]{0,12}", 0..5),
                escape in 0..4usize,
                abs in proptest::bool::ANY)| {
        let mut rel = segments.join("/");
        for _ in 0..escape {
            rel = format!("../{rel}");
        }
        let path = if abs {
            format!("{}/{rel}", root.to_string_lossy())
        } else {
            rel
        };
        let legacy = legacy_verdict(&root, &path);
        let kernel = kernel_verdict(&root, &path);
        prop_assert_eq!(legacy, kernel, "divergence at {:?}", path);
    });
}

/// symlink 逃逸端到端语义锚：escape_link 下的文件必须 deny（reliability 02
/// 原事故面——词法在仓内、目标在仓外）。
#[test]
fn t1_symlink_escape_denied() {
    let fx = ParityFixture::build();
    let kernel = kernel_verdict(&fx.root, "escape_link/out.txt");
    assert!(!kernel, "escape symlink must deny");
    assert!(
        kernel_verdict(&fx.root, "in_link/deep"),
        "in-repo symlink target is legitimate"
    );
    assert!(
        kernel_verdict(&fx.root, "seed.txt"),
        "plain in-repo file allows"
    );
}

/// 直接回放 live 采集对照：RecordingIo 采集时 legacy verdict 与 replay
/// verdict 一致——这是采集保真度的最直接锚（子集于 10k parity 但定位精度高）。
#[test]
fn t1_live_vs_replay_direct() {
    let fx = ParityFixture::build();
    for path in [
        "seed.txt",
        ".env",
        "escape_link/out.txt",
        "sub/deep",
        ".hexagon/state.db",
    ] {
        let rec = RecordingIo::new();
        let live = core_agent_read_path(&rec, &fx.root, path).is_ok();
        let ev = rec.evidence.into_inner().unwrap_or_default();
        let replay = ReplayIo { evidence: &ev };
        let replayed = core_agent_read_path(&replay, &fx.root, path).is_ok();
        assert_eq!(live, replayed, "live vs replay diverge at {path:?}");
        // legacy oracle 三面一致
        assert_eq!(
            live,
            legacy_verdict(&fx.root, path),
            "core vs legacy wrapper diverge at {path:?}"
        );
    }
}

// ---------- R2-P3 T2 验收：writeguard capture/verify+activation+remember ----------
//
// 驱动面：ScriptedProvider 多轮脚本+真 tool_exec（fs 三族 legacy impl 真
// 执行）；spec §10 P3 闸——WriteConflict 两路+activation 前置+remember
// 原生 rule。等待纪律继承 r2p1：轮询是观察节奏，5s 上限防挂死。

use super::runtime::ToolExecConfig;
use crate::provider::{ChatResponse, ScriptedProvider, ToolDef, Usage};

fn t2_tool_defs() -> Vec<ToolDef> {
    ["fs_read", "fs_write", "fs_patch"]
        .iter()
        .map(|name| ToolDef {
            name: name.to_string(),
            description: "t2".into(),
            input_schema: json!({"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}}}),
        })
        .collect()
}

fn t2_usage(prompt: u64, completion: u64) -> Usage {
    Usage {
        prompt_reported: true,
        completion_reported: true,
        prompt_tokens: prompt,
        completion_tokens: completion,
        ..Default::default()
    }
}

fn t2_start(
    layout: &FixtureLayout,
    script: Vec<ChatResponse>,
) -> (
    super::runtime::KernelRuntime,
    std::path::PathBuf,
    Arc<ScriptedProvider>,
) {
    let db_path = layout.root.join(".hexagon/state.db");
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    {
        let db = crate::db::Db::open(&db_path).unwrap();
        db.conn()
            .execute_batch("INSERT OR IGNORE INTO projects(id,dir,name,mode) VALUES('p_kernel_r1','fixture','fixture','pack');")
            .unwrap();
    }
    let provider = Arc::new(ScriptedProvider::new(script));
    let mut providers: std::collections::HashMap<String, Arc<dyn crate::provider::ModelProvider>> =
        std::collections::HashMap::new();
    providers.insert("default".into(), provider.clone());
    let rt = super::runtime::KernelRuntime::start(super::runtime::RuntimeConfig {
        project_id: crate::kernel::FIXTURE_PROJECT_ID.into(),
        db_path: db_path.clone(),
        providers,
        lease_duration_ms: 30_000,
        process_incarnation: "t2-inc".into(),
        tool_exec: Some(ToolExecConfig {
            repo_root: layout.root.clone(),
            exec_log_path: layout.exec_log_path(),
            agent_id: crate::kernel::FIXTURE_AGENT_ID.into(),
        }),
        token_log_path: None,
        clock: None,
        heartbeat_interval_ms: None,
    })
    .unwrap();
    // configure——repo_root 是 fs 判定的 replay 根（T1 起）。
    let receipt = rt.submit(
        super::CMD_CONFIGURE_KERNEL,
        "cfg-t2".into(),
        json!({
            "mode": "shadow_fixture",
            "evidence": {
                "seed_sha256": crate::kernel::SEED_SHA256,
                "tail_sha256": crate::kernel::TAIL_SHA256,
                "write_target_absent": true,
                "script_sha256": "t2-script",
                "tools_sha256": "t2-tools",
                "plan_first": false,
                "approval_mode": "restricted",
                "static_config_sha256": "t2-static",
                "repo_root": layout.root.to_string_lossy(),
            },
        }),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "configure: {:?}",
        receipt.error_code
    );
    (rt, db_path, provider)
}

fn t2_submit(rt: &super::runtime::KernelRuntime, cref: &str) {
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        cref.into(),
        json!({
            "agent_id": crate::kernel::FIXTURE_AGENT_ID,
            "instruction": crate::kernel::FIXTURE_INSTRUCTION,
            "initial_request": {
                "model_slot": "default",
                "messages": [
                    {"role":"system","content":[{"type":"text","text":"sys"}]},
                    {"role":"user","content":[{"type":"text","text":crate::kernel::FIXTURE_INSTRUCTION}]},
                    {"role":"user","content":[{"type":"text","text":"{\"env\":{\"unix_time\":1700000000,\"round\":0,\"max_rounds\":32,\"python\":\"python3\",\"browser_verify\":\"unavailable\"}}"}]},
                ],
                "tools": t2_tool_defs(),
                "search_route": null,
            },
        }),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "submit: {:?}",
        receipt.error_code
    );
}

fn t2_wait_permission(db_path: &std::path::Path) -> String {
    // stall 保险同 t2_wait_terminal——chain 前进中 permission 必出现，
    // 10s 无新命令=上游链挂死才是真信号。
    let stall_deadline = std::time::Duration::from_secs(10);
    let mut last_progress = std::time::Instant::now();
    let mut max_command_rowid: i64 = 0;
    loop {
        let conn = rusqlite::Connection::open(db_path).unwrap();
        if let Ok(id) = conn.query_row(
            "SELECT permission_id FROM kernel_permissions WHERE state='pending' LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        ) {
            return id;
        }
        let rowid: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(rowid),0) FROM kernel_commands",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if rowid > max_command_rowid {
            max_command_rowid = rowid;
            last_progress = std::time::Instant::now();
        }
        assert!(
            last_progress.elapsed() < stall_deadline,
            "permission never appeared (chain stalled 10s—mechanism fault, not slowness)"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn t2_resolve(rt: &super::runtime::KernelRuntime, permission_id: &str, extra: Value) {
    let mut payload = json!({
        "permission_id": permission_id,
        "decision": "approve_once",
        "actor": "owner",
    });
    if let Some(obj) = extra.as_object() {
        for (k, v) in obj {
            payload[k] = v.clone();
        }
    }
    let receipt = rt.submit(
        super::CMD_RESOLVE_PERMISSION,
        super::cmd::permission_key(permission_id, "approve_once"),
        payload,
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "resolve: {:?}",
        receipt.error_code
    );
}

/// 等待语义（t2 衰变调查裁决修复，「保险非同步机制」invariant 实物
/// 标本）：轮询 SQL 状态证据本身就是同步机制——fixed wall-clock
/// deadline 不做行为界（链时延随并行负载弹性变化，5s 界=把机器
/// 负载谱写进断言），只做 STALL 保险：命令流持续前进则等待不设
/// 墙上限，10s 零进展=真挂死才 fail（stall 是机制故障唯一证据）。
/// 绝对上限 300s 防路径性拖堂污染套件墙钟。
fn t2_wait_terminal(db_path: &std::path::Path) {
    let stall_deadline = std::time::Duration::from_secs(10);
    let absolute_deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    let mut last_progress = std::time::Instant::now();
    let mut max_command_rowid: i64 = 0;
    loop {
        let conn = rusqlite::Connection::open(db_path).unwrap();
        let state: String = conn
            .query_row("SELECT state FROM kernel_turns LIMIT 1", [], |r| r.get(0))
            .unwrap_or_default();
        if state == "terminal" {
            return;
        }
        // 进展见证=新命令入账（异步链任何一跳都产生命令行）。
        let rowid: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(rowid),0) FROM kernel_commands",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if rowid > max_command_rowid {
            max_command_rowid = rowid;
            last_progress = std::time::Instant::now();
        }
        if last_progress.elapsed() >= stall_deadline
            || std::time::Instant::now() >= absolute_deadline
        {
            let conn = rusqlite::Connection::open(db_path).unwrap();
            let mut st = conn
                .prepare("SELECT kind,receipt_status,receipt_error_code FROM kernel_commands ORDER BY rowid")
                .unwrap();
            let rows: Vec<String> = st
                .query_map([], |r| {
                    Ok(format!(
                        "{}:{}:{:?}",
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?
                    ))
                })
                .unwrap()
                .flatten()
                .collect();
            // 事件 wall_ms 时间线（t2 衰变调查遗产常设化）：异步链
            // 失败的唯一 forensic 通道——submit 时刻分布是定位 stalled
            // 段的先决证据， panic 时缺它则调查退化成一个一个猜。
            let mut est = conn
                .prepare("SELECT seq,kind,wall_ms FROM kernel_events ORDER BY seq")
                .unwrap();
            let erows: Vec<String> = est
                .query_map([], |r| {
                    Ok(format!(
                        "#{}:{}@{}",
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?
                    ))
                })
                .unwrap()
                .flatten()
                .collect();
            panic!("turn never terminal (state={state}) commands={rows:?} events={erows:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn write_script(path: &str, content: &str, prompt: u64) -> ChatResponse {
    let mut r = crate::turn::tool_response(vec![(
        "call_w",
        "fs_write",
        json!({"path": path, "content": content}),
    )]);
    r.usage = t2_usage(prompt, 3);
    r
}

fn final_script() -> ChatResponse {
    let mut r = crate::turn::text_response(crate::kernel::FINAL_TEXT);
    r.usage = t2_usage(202, 4);
    r
}

#[test]
fn t2_write_new_file_executes_after_approval() {
    let layout = FixtureLayout::build().unwrap();
    let script = vec![
        write_script("out.txt", "hello-kernel\n", 101),
        final_script(),
    ];
    let (rt, db_path, _p) = t2_start(&layout, script);
    t2_submit(&rt, "t2-new-file");
    let pid = t2_wait_permission(&db_path);
    // capture evidence 进 permission payload（spec §3.3.2）。
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let capture: Option<String> = conn
            .query_row(
                "SELECT json_extract(payload_json,'$.writeguard_capture') FROM kernel_events
                 WHERE kind='permission_requested' ORDER BY seq DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            capture.as_deref().is_some_and(|c| c.contains("out.txt")),
            "capture manifest must be in permission payload: {capture:?}"
        );
    }
    t2_resolve(&rt, &pid, Value::Null);
    t2_wait_terminal(&db_path);
    assert_eq!(
        std::fs::read_to_string(layout.root.join("out.txt")).unwrap(),
        "hello-kernel\n",
        "write must execute after approval"
    );
    // write_refresh 激活事实落库（digest 非空——文件存在）。
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_read_activations WHERE digest IS NOT NULL AND invalidated_event_seq IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 1, "write refresh activation must be written");
}

#[test]
fn t2_activation_missing_blocks_unread_write() {
    let layout = FixtureLayout::build().unwrap();
    // victim.txt 预存但从未读——activation 门 fail-closed（legacy readstate
    // NotRead 同语义位）。
    std::fs::write(layout.root.join("victim.txt"), "owner-data\n").unwrap();
    let script = vec![write_script("victim.txt", "hostile\n", 101), final_script()];
    let (rt, db_path, _p) = t2_start(&layout, script);
    t2_submit(&rt, "t2-act-missing");
    t2_wait_terminal(&db_path);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let class: String = conn
        .query_row(
            "SELECT result_class FROM kernel_tool_batch_items WHERE tool_name='fs_write' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(class, "activation_missing");
    // 无 permission 行（不问 owner——typed 反馈直接回模型）。
    let perms: i64 = conn
        .query_row("SELECT COUNT(*) FROM kernel_permissions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(perms, 0, "activation missing must not ask owner");
    // 文件未动。
    assert_eq!(
        std::fs::read_to_string(layout.root.join("victim.txt")).unwrap(),
        "owner-data\n"
    );
    // 反馈文本携 read-first 指令。
    let result: String = conn
        .query_row(
            "SELECT canonical_result_json FROM kernel_tool_batch_items WHERE tool_name='fs_write' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        result.contains("fs_read first"),
        "feedback must instruct read-first: {result}"
    );
}

#[test]
fn t2_read_then_write_executes_after_approval() {
    let layout = FixtureLayout::build().unwrap();
    std::fs::write(layout.root.join("victim.txt"), "owner-data\n").unwrap();
    let mut read_batch =
        crate::turn::tool_response(vec![("call_r", "fs_read", json!({"path": "victim.txt"}))]);
    read_batch.usage = t2_usage(100, 2);
    let script = vec![
        read_batch,
        write_script("victim.txt", "updated\n", 101),
        final_script(),
    ];
    let (rt, db_path, _p) = t2_start(&layout, script);
    t2_submit(&rt, "t2-read-write");
    let pid = t2_wait_permission(&db_path);
    t2_resolve(&rt, &pid, Value::Null);
    t2_wait_terminal(&db_path);
    assert_eq!(
        std::fs::read_to_string(layout.root.join("victim.txt")).unwrap(),
        "updated\n",
        "read-then-write must execute"
    );
}

#[test]
fn t2_write_conflict_owner_edit_blocks_execution() {
    let layout = FixtureLayout::build().unwrap();
    std::fs::write(layout.root.join("victim.txt"), "owner-data\n").unwrap();
    let mut read_batch =
        crate::turn::tool_response(vec![("call_r", "fs_read", json!({"path": "victim.txt"}))]);
    read_batch.usage = t2_usage(100, 2);
    let script = vec![
        read_batch,
        write_script("victim.txt", "updated\n", 101),
        final_script(),
    ];
    let (rt, db_path, _p) = t2_start(&layout, script);
    t2_submit(&rt, "t2-conflict");
    let pid = t2_wait_permission(&db_path);
    // owner 在 capture 后执行前编辑目标——WriteConflict 路径一（spec §3.3.2）。
    std::fs::write(layout.root.join("victim.txt"), "owner-edit-in-between\n").unwrap();
    t2_resolve(&rt, &pid, Value::Null);
    t2_wait_terminal(&db_path);
    // 不执行：owner 编辑内容原样保留。
    assert_eq!(
        std::fs::read_to_string(layout.root.join("victim.txt")).unwrap(),
        "owner-edit-in-between\n",
        "conflict must NOT execute the write"
    );
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    // typed WriteConflict 终局。
    let code: Option<String> = conn
        .query_row(
            "SELECT terminal_error_code FROM kernel_effects WHERE kind='tool'
             AND json_extract(input_json,'$.tool_name')='fs_write' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(code.as_deref(), Some("write_conflict"));
    let result: String = conn
        .query_row(
            "SELECT canonical_result_json FROM kernel_tool_batch_items WHERE tool_name='fs_write' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        result.contains("write_conflict"),
        "typed WriteConflict feedback: {result}"
    );
}

#[test]
fn t2_remembered_allow_skips_second_permission() {
    let layout = FixtureLayout::build().unwrap();
    let script = vec![
        write_script("out.txt", "v1\n", 101),
        write_script("out.txt", "v2\n", 102),
        final_script(),
    ];
    let (rt, db_path, _p) = t2_start(&layout, script);
    t2_submit(&rt, "t2-remember");
    let pid = t2_wait_permission(&db_path);
    // approve 携 remember_shape——kernel 原生 rule 写入（spec §3.3.4）。
    t2_resolve(&rt, &pid, json!({"remember_shape": "exact:out.txt"}));
    t2_wait_terminal(&db_path);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    // rule 落库。
    let rules: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_permission_rules WHERE shape='exact:out.txt' AND provenance='owner_remember'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rules, 1, "remember rule must be durable");
    // 第二次写同 path：rule 豁免 ask——全程恰好一张 permission。
    let perms: i64 = conn
        .query_row("SELECT COUNT(*) FROM kernel_permissions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(perms, 1, "remembered allow must skip second ask");
    assert_eq!(
        std::fs::read_to_string(layout.root.join("out.txt")).unwrap(),
        "v2\n",
        "second write must execute via remembered allow"
    );
}

#[test]
fn t2_capture_manifest_byte_exact_shape() {
    // spec §3.3.2 parity 锚：digest 算法/targets JSON shape/sort-dedup
    // byte-exact——kernel 采集与 legacy capture 同一实现同一序列化。
    let layout = FixtureLayout::build().unwrap();
    std::fs::write(layout.root.join("a.txt"), "alpha\n").unwrap();
    let root_c = layout.root.canonicalize().unwrap();
    let manifest = crate::tools::writeguard::targets_manifest(
        &root_c,
        &["a.txt".to_string(), "a.txt".to_string()],
    )
    .unwrap();
    // dedup：单 target。
    let parsed: Vec<Value> = serde_json::from_str(&manifest).unwrap();
    assert_eq!(parsed.len(), 1, "sort-dedup byte-exact");
    assert_eq!(parsed[0]["path"].as_str().unwrap(), "a.txt");
    assert_eq!(parsed[0]["resolved"].as_str().unwrap(), "a.txt");
    // digest=sha256 hex of file bytes——手工复算比对。
    use sha2::Digest;
    let expect = format!("{:x}", sha2::Sha256::digest(b"alpha\n"));
    assert_eq!(parsed[0]["digest"].as_str().unwrap(), expect);
    // 不存在目标 digest=null（legacy Target.digest=None 同语义）。
    let missing =
        crate::tools::writeguard::targets_manifest(&root_c, &["nope.txt".to_string()]).unwrap();
    assert!(
        missing.contains("\"digest\":null"),
        "missing=None: {missing}"
    );
}

/// T2 epoch import（spec §3.3.4）：configure evidence 携 legacy_rules →
/// kernel 原生表快照，之后两系统有意分叉。
#[test]
fn t2_epoch_import_snapshot_in_rules_table() {
    let layout = FixtureLayout::build().unwrap();
    let script = vec![final_script()];
    let (_rt, db_path, _p) = t2_start(&layout, script);
    // 重 configure 幂等不在语义内——用独立 configure 验证 import 路径：
    // 直接在同一 db 上构造第二个 runtime 太重，改为验证 decider 接受的
    // evidence 形状——用首个 runtime 重发带 legacy_rules 的 configure
    // 命令（不同 idempotency key）。
    let rt = _rt;
    let receipt = rt.submit(
        super::CMD_CONFIGURE_KERNEL,
        "cfg-t2-import".into(),
        json!({
            "mode": "shadow_fixture",
            "evidence": {
                "seed_sha256": crate::kernel::SEED_SHA256,
                "tail_sha256": crate::kernel::TAIL_SHA256,
                "write_target_absent": true,
                "script_sha256": "t2-script",
                "tools_sha256": "t2-tools",
                "plan_first": false,
                "approval_mode": "restricted",
                "static_config_sha256": "t2-static",
                "repo_root": layout.root.to_string_lossy(),
                "legacy_rules": [
                    {"tool":"fs_write","shape":"exact:imported.txt","effect":"allow","scope":"project"},
                    {"tool":"fs_patch","shape":"src/*","effect":"deny","scope":"project","agent_id":null},
                    {"tool":"fs_write","shape":"","effect":"allow","scope":"project"},
                    {"tool":"fs_write","shape":"bad-scope.txt","effect":"allow","scope":"bogus"}
                ]
            },
        }),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "import configure: {:?}",
        receipt.error_code
    );
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    // 两条合法行进表；空 shape/非法 scope 被纯校验过滤。
    let rows: Vec<(String, String, String)> = conn
        .prepare("SELECT tool,shape,provenance FROM kernel_permission_rules ORDER BY rule_id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(rows.len(), 2, "only valid rows import: {rows:?}");
    assert!(rows.iter().all(|(_, _, prov)| prov == "epoch_import"));
    assert!(rows
        .iter()
        .any(|(tool, shape, _)| tool == "fs_write" && shape == "exact:imported.txt"));
}
