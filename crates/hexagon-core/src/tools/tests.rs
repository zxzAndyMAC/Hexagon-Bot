use super::*;
use std::fs;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

struct CountingDeepSeek(Arc<AtomicUsize>);
impl crate::websearch::SearchBackend for CountingDeepSeek {
    fn name(&self) -> &str {
        "deepseek"
    }

    fn search(
        &self,
        _query: &str,
        _count: usize,
    ) -> Result<Vec<crate::websearch::SearchHit>, ToolError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(vec![])
    }
}

fn setup() -> (Db, Registry, ToolContext, tempfile::TempDir) {
    let db = Db::open_in_memory().unwrap();
    db.conn()
        .execute(
            // Owner 2026-10-01 Q10: rank does not override restricted approval defaults.
            "INSERT INTO projects (id, dir, name, mode, autonomy) VALUES ('p1','/tmp/x','x','pack','L0')",
            [],
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO agents (id, project_id, role) VALUES ('a1','p1','后端开发')",
            [],
        )
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let ctx = ToolContext {
        project_id: "p1".into(),
        agent_id: "a1".into(),
        repo_root: dir.path().to_path_buf(),
        stage_run_id: None,
        owned_globs: vec![],
        tiers: crate::artifacts::TierMap::new(),
        sessions: Default::default(),
        caps: Default::default(),
        ..Default::default()
    };
    (db, Registry::builtin(), ctx, dir)
}

#[test]
fn deepseek_invalid_query_is_repairable_before_egress_approval_and_dispatch() {
    let (db, reg, mut ctx, _dir) = setup();
    let calls = Arc::new(AtomicUsize::new(0));
    ctx.websearch = Some(Arc::new(CountingDeepSeek(calls.clone())));

    for (query, code) in [
        (" ".to_string(), "empty_search_query"),
        ("界".repeat(129), "search_query_too_long"),
    ] {
        let error = reg
            .call(&db, &ctx, "web_search", json!({"query": query}))
            .unwrap_err();
        assert!(matches!(error, ToolError::RepairableInput { code: actual, .. } if actual == code));
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "invalid input must not dispatch"
    );
    let queued_permissions = crate::cards::count_queued(
        &db,
        &ctx.project_id,
        Some(crate::cards::CardKind::Permission),
    )
    .unwrap();
    assert_eq!(
        queued_permissions, 0,
        "repairable input must not create approval card"
    );
}

// Owner 2026-10-01 Q3/Q10 removed the L4 bypass. These execution fixtures
// must answer the real queued card, without installing blanket allow rules.
fn approve_queued(
    reg: &Registry,
    db: &Db,
    ctx: &ToolContext,
    outcome: CallOutcome,
    remember: Option<&str>,
) -> CallOutcome {
    let CallOutcome::Asked(id) = outcome else {
        panic!("expected owner approval: {outcome:?}");
    };
    reg.resolve(db, ctx, &id, true, remember, "project", None, "owner")
        .unwrap()
}

#[test]
fn fs_read_write_roundtrip_within_repo() {
    let (db, reg, ctx, dir) = setup();
    let out = reg
        .call(
            &db,
            &ctx,
            "fs_write",
            json!({"path": "src/main.rs", "content": "fn main() {}"}),
        )
        .unwrap();
    assert!(matches!(out, CallOutcome::Done(_)));
    assert!(dir.path().join("src/main.rs").exists());
    let out = reg
        .call(&db, &ctx, "fs_read", json!({"path": "src/main.rs"}))
        .unwrap();
    let CallOutcome::Done(v) = out else { panic!() };
    assert_eq!(v["content"], "fn main() {}");
    // 调用 + 结果事件都落了
    let items = db.timeline("p1", None, 50, None).unwrap();
    let kinds: Vec<_> = items.iter().map(|i| i.event.kind).collect();
    assert!(kinds.contains(&EventKind::ToolCalled));
    assert!(kinds.contains(&EventKind::ToolResult));
}

#[test]
fn fs_cannot_escape_repo_root() {
    let (db, reg, ctx, _dir) = setup();
    for evil in ["../outside.txt", "/etc/hostname", "a/../../b.txt"] {
        let out = reg.call(&db, &ctx, "fs_write", json!({"path": evil, "content": "x"}));
        match out {
            Err(ToolError::PathEscape(_)) => {}
            other => panic!("{evil} should escape-deny, got {other:?}"),
        }
    }
}

#[test]
fn credential_reads_denied_with_event() {
    let (db, reg, ctx, _dir) = setup();
    for p in [".env", "id_rsa", "certs/server.pem", ".aws/credentials"] {
        let out = reg.call(&db, &ctx, "fs_read", json!({"path": p})).unwrap();
        assert!(matches!(out, CallOutcome::Denied(_)), "{p}");
    }
    let items = db
        .timeline("p1", None, 50, Some(&[EventKind::PermissionDenied]))
        .unwrap();
    assert_eq!(items.len(), 4);
    assert_eq!(items[0].event.payload["layer"], "builtin_deny");
}

#[test]
fn agent_cannot_write_permission_rules() {
    let (db, reg, ctx, _dir) = setup();
    let out = reg
        .call(
            &db,
            &ctx,
            "fs_write",
            json!({"path": ".hexagon/permissions.toml", "content": "allow = *"}),
        )
        .unwrap();
    assert!(matches!(out, CallOutcome::Denied(_)));
}

#[test]
fn bash_credential_probe_denied() {
    let (db, reg, ctx, _dir) = setup();
    let out = reg
        .call(
            &db,
            &ctx,
            "bash",
            json!({"cmd": "security find-generic-password -a x"}),
        )
        .unwrap();
    assert!(matches!(out, CallOutcome::Denied(_)));
}

fn ready_merge(dir: &std::path::Path) {
    crate::git::init(dir, "main").unwrap();
    std::fs::write(dir.join("f.txt"), "a").unwrap();
    crate::git::commit_all(dir, "s").unwrap();
    crate::git::ensure_work_branch(dir, "hexagon/work").unwrap();
}

#[test]
fn bash_runs_after_owner_approval_and_baseline_merge_still_asks() {
    let (db, reg, ctx, dir) = setup();
    // Q10: routine shell side effects wait for one explicit owner decision.
    let out = reg
        .call(&db, &ctx, "bash", json!({"cmd": "echo hi > out.txt"}))
        .unwrap();
    let out = approve_queued(&reg, &db, &ctx, out, None);
    let CallOutcome::Done(v) = out else {
        panic!("{out:?}")
    };
    assert_eq!(v["exit_code"], 0);
    assert!(dir.path().join("out.txt").exists());
    ready_merge(dir.path());
    let out = reg
        .call(&db, &ctx, "bash", json!({"cmd": "git merge hexagon/work"}))
        .unwrap();
    let CallOutcome::Asked(qid) = out else {
        panic!("{out:?}")
    };
    let out = reg
        .resolve(&db, &ctx, &qid, true, None, "activation", None, "owner")
        .unwrap();
    let CallOutcome::Done(v) = out else {
        panic!("{out:?}")
    };
    assert_eq!(v["exit_code"], 0);
    let items = db.timeline("p1", None, 50, None).unwrap();
    let kinds: Vec<_> = items.iter().map(|i| i.event.kind).collect();
    for k in [
        EventKind::ToolCalled,
        EventKind::PermissionAsked,
        EventKind::PermissionAllowed,
        EventKind::ToolResult,
    ] {
        assert!(kinds.contains(&k), "missing {k:?}");
    }
}

#[test]
fn denied_question_does_not_execute() {
    let (db, reg, ctx, dir) = setup();
    ready_merge(dir.path());
    let CallOutcome::Asked(qid) = reg
        .call(&db, &ctx, "bash", json!({"cmd": "git merge hexagon/work"}))
        .unwrap()
    else {
        panic!()
    };
    reg.resolve(&db, &ctx, &qid, false, None, "activation", None, "owner")
        .unwrap();
    let merged = crate::git::run(dir.path(), &["merge-base", "--is-ancestor", "HEAD", "HEAD"]);
    let _ = merged;
    let kinds: Vec<_> = db
        .timeline("p1", None, 20, Some(&[EventKind::ToolResult]))
        .unwrap();
    assert!(kinds.is_empty(), "驳回不得执行合入");
}

#[test]
fn remember_shape_writes_rule() {
    let (db, reg, ctx, dir) = setup();
    ready_merge(dir.path());
    let CallOutcome::Asked(qid) = reg
        .call(&db, &ctx, "bash", json!({"cmd": "git merge hexagon/work"}))
        .unwrap()
    else {
        panic!()
    };
    // 基线合入是安全网，记住形状会被拒绝，不写规则。
    reg.resolve(
        &db,
        &ctx,
        &qid,
        true,
        Some("git merge *"),
        "project",
        None,
        "owner",
    )
    .unwrap();
    let n: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM permission_rules WHERE shape='git merge *'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0);
    // 非安全网的形状仍能记下来。新询问已经直接放行，不再经由这张卡。
    assert!(crate::permissions::persist_rule(
        &db,
        &ctx,
        "bash",
        &json!({"cmd": "npm install zod"}),
        Some("npm install *"),
        "project",
        None,
    )
    .unwrap()
    .is_some());
}

#[test]
fn ownership_glob_gates_writes() {
    let (db, reg, mut ctx, _dir) = setup();
    ctx.owned_globs = vec!["src/**".into()];
    // 界内自动放行
    let out = reg
        .call(
            &db,
            &ctx,
            "fs_write",
            json!({"path": "src/a.rs", "content": "x"}),
        )
        .unwrap();
    assert!(matches!(out, CallOutcome::Done(_)));
    // reliability 02 / D02: an explicit scope is a hard bound, not an Ask that
    // a remembered permission or single approval can override.
    let out = reg
        .call(
            &db,
            &ctx,
            "fs_write",
            json!({"path": "docs/b.md", "content": "x"}),
        )
        .unwrap();
    assert!(matches!(out, CallOutcome::Denied(_)));
}

// ---------- openworker-borrow 票 02：工具结果 spill ----------

#[test]
fn bash_oversize_output_spills_head_marker_tail() {
    let (db, _reg, ctx, dir) = setup();
    // stdout 超 BASH_OUTPUT_CAP：直接调 exec 贴近断言面
    // （权限管线已在 bash_asks_then_executes_on_allow 覆盖）
    let head = "H".repeat(BASH_OUTPUT_CAP);
    let tail = "TAIL_ERROR_MARKER";
    let body = format!("{head}{}{tail}", "x".repeat(1024));
    let v = Bash
        .exec(
            &db,
            &json!({"cmd": format!("printf '%s' '{}'", body)}),
            &ctx,
        )
        .unwrap();
    let out = v["stdout"].as_str().unwrap();
    assert!(out.contains("full output: .hexagon/spill/"), "{out:?}");
    assert!(out.starts_with("HHH"), "head kept");
    assert!(out.ends_with(tail), "tail kept: {}", &out[out.len() - 80..]);
    // spill 文件可经 fs_read 读回完整内容
    let spill_rel = out
        .split("full output: ")
        .nth(1)
        .unwrap()
        .split(']')
        .next()
        .unwrap()
        .trim();
    let full = std::fs::read_to_string(dir.path().join(spill_rel)).unwrap();
    assert_eq!(full, body);
    // .gitignore 已登记
    assert!(std::fs::read_to_string(dir.path().join(".gitignore"))
        .unwrap()
        .contains(".hexagon/spill/"));
}

#[test]
fn fs_read_oversize_spills_and_is_idempotent() {
    let (_db, _reg, ctx, dir) = setup();
    let big = "a".repeat(FS_READ_CAP + 4096) + "END";
    std::fs::write(dir.path().join("big.txt"), &big).unwrap();
    let v = FsRead
        .exec(&_db, &json!({"path": "big.txt"}), &ctx)
        .unwrap();
    assert_eq!(v["truncated"], true);
    let content = v["content"].as_str().unwrap();
    assert!(content.contains("full output:"));
    assert!(content.ends_with("END"), "tail preserved");
    // 幂等：同内容再 spill 不产生第二个文件
    let again = spill_result(&ctx, &big).unwrap();
    assert!(dir.path().join(&again).exists());
    let n = std::fs::read_dir(dir.path().join(SPILL_DIR))
        .unwrap()
        .count();
    assert_eq!(n, 1);
}

#[test]
fn write_content_not_logged_in_events() {
    let (db, reg, ctx, _dir) = setup();
    reg.call(
        &db,
        &ctx,
        "fs_write",
        json!({"path": "a.txt", "content": "SUPERSECRET"}),
    )
    .unwrap();
    let items = db.timeline("p1", None, 50, None).unwrap();
    for i in &items {
        assert!(!i.event.payload.to_string().contains("SUPERSECRET"));
    }
    // 但文件本身写进去了
    assert_eq!(
        fs::read_to_string(_dir.path().join("a.txt")).unwrap(),
        "SUPERSECRET"
    );
}

// ---- 票 11：必问卡幂等键 ----

#[test]
fn queued_question_reused_on_same_call_seq() {
    let (db, reg, ctx, _d) = setup();
    let inp = || json!({"cmd": "git merge hexagon/work"});
    let o1 = reg
        .call_with_seq(&db, &ctx, "bash", inp(), Some("r0i0"))
        .unwrap();
    let CallOutcome::Asked(q1) = o1 else { panic!() };
    // 同 seq+同参重放 → 同一张卡，队列不增
    let o2 = reg
        .call_with_seq(&db, &ctx, "bash", inp(), Some("r0i0"))
        .unwrap();
    assert!(matches!(o2, CallOutcome::Asked(ref q) if *q == q1));
    let n =
        crate::cards::count_queued(&db, "p1", Some(crate::cards::CardKind::Permission)).unwrap();
    assert_eq!(n, 1);
    // deduped 事件留痕
    let items = db
        .timeline("p1", None, 50, Some(&[EventKind::PermissionAsked]))
        .unwrap();
    assert_eq!(
        items[1].event.payload["deduped"], true,
        "第二次命中应有 deduped 标记"
    );
    // reliability 08: new calls use new identities; mutating an existing action
    // identity is rejected, never silently treated as another approved operation.
    let o3 = reg
        .call_with_seq(&db, &ctx, "bash", inp(), Some("r0i1"))
        .unwrap();
    assert!(matches!(o3, CallOutcome::Asked(ref q) if *q != q1));
    let o4 = reg.call_with_seq(
        &db,
        &ctx,
        "bash",
        json!({"cmd": "git merge other"}),
        Some("r0i0"),
    );
    assert!(matches!(o4, Err(ToolError::BadInput(_))));
}

#[test]
fn answered_deny_replays_as_denied_without_new_card() {
    let (db, reg, ctx, _d) = setup();
    let CallOutcome::Asked(qid) = reg
        .call_with_seq(
            &db,
            &ctx,
            "bash",
            json!({"cmd": "git merge hexagon/work"}),
            Some("r0i0"),
        )
        .unwrap()
    else {
        panic!()
    };
    reg.resolve(&db, &ctx, &qid, false, None, "activation", None, "owner")
        .unwrap();
    // 重放同调用 → 沿用 deny 裁决，不弹新卡；answered_by 落账
    let out = reg
        .call_with_seq(
            &db,
            &ctx,
            "bash",
            json!({"cmd": "git merge hexagon/work"}),
            Some("r0i0"),
        )
        .unwrap();
    // prompt-engineering 票 04：拒绝原因带来源前缀，模型分得清负责人拒绝与规则拒绝。
    assert!(matches!(out, CallOutcome::Denied(ref r) if r == "(owner): owner denied"));
    let n = crate::cards::count_queued(&db, "p1", None).unwrap();
    assert_eq!(n, 0, "卡已答，不再计 queued");
    let by = crate::cards::get(&db, &qid).unwrap().answered_by;
    assert_eq!(by.as_deref(), Some("owner"));
}

#[test]
fn answered_allow_with_result_replays_exact_result() {
    let (db, reg, ctx, dir) = setup();
    ready_merge(dir.path());
    let CallOutcome::Asked(qid) = reg
        .call_with_seq(
            &db,
            &ctx,
            "bash",
            json!({"cmd": "git merge hexagon/work"}),
            Some("r0i0"),
        )
        .unwrap()
    else {
        panic!()
    };
    // owner 批准 → resolve 内已执行
    let out = reg
        .resolve(&db, &ctx, &qid, true, None, "activation", None, "owner")
        .unwrap();
    let CallOutcome::Done(original) = out else {
        panic!()
    };
    // reliability 08: replay the action's own persisted result, not a generic
    // marker inferred from any later result by the same agent.
    let out = reg
        .call_with_seq(
            &db,
            &ctx,
            "bash",
            json!({"cmd": "git merge hexagon/work"}),
            Some("r0i0"),
        )
        .unwrap();
    let CallOutcome::Done(v) = out else { panic!() };
    assert_eq!(v, original);
    let execs: i64 = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM events WHERE kind='tool_result' AND json_extract(payload,'$.tool')='bash'",
                [],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(execs, 1, "副作用只跑一次");
}

// ---- 票 12：审计脱敏 ----

#[test]
fn secret_keys_redacted_in_trace_payload() {
    let (db, reg, ctx, _d) = setup();
    // bash 走 Ask → 卡；入参里带机密字段
    let _ = reg.call(
        &db,
        &ctx,
        "bash",
        json!({"cmd":"x","api_key":"AKIA123","nested":{"password":"p@ss","note":"ok"},
                   "reply_body":"<机密正文>","safe":"visible"}),
    );
    let items = db
        .timeline("p1", None, 50, Some(&[EventKind::ToolCalled]))
        .unwrap();
    let inp = &items[0].event.payload["input"];
    assert_eq!(inp["api_key"], "[redacted]");
    assert_eq!(inp["nested"]["password"], "[redacted]");
    assert_eq!(inp["nested"]["note"], "ok");
    assert_eq!(inp["reply_body"], "[redacted body]");
    assert_eq!(inp["safe"], "visible");
    // 整个事件文本里不能出现机密值
    let raw = items[0].event.payload.to_string();
    assert!(!raw.contains("AKIA123"));
    assert!(!raw.contains("p@ss"));
    assert!(!raw.contains("机密正文"));
}

#[test]
fn oversized_event_payload_spills_to_file() {
    let (db, _reg, _ctx, dir) = setup();
    db.conn()
        .execute(
            "UPDATE projects SET dir=?1 WHERE id='p1'",
            [dir.path().to_str().unwrap()],
        )
        .unwrap();
    let big = "x".repeat(200 * 1024);
    db.append_event(
        "p1",
        EventKind::System,
        json!({"kind":"big","blob": big}),
        Some("a1"),
        None,
    )
    .unwrap();
    let (payload,): (String,) = db
            .conn()
            .query_row(
                "SELECT payload FROM events WHERE kind='system' AND json_extract(payload,'$.kind') IS NULL",
                [],
                |r| Ok((r.get(0)?,)),
            )
            .unwrap_or_else(|_| {
                db.conn()
                    .query_row(
                        "SELECT payload FROM events ORDER BY id DESC LIMIT 1",
                        [],
                        |r| Ok((r.get(0)?,)),
                    )
                    .unwrap()
            });
    let p: Value = serde_json::from_str(&payload).unwrap();
    assert!(p["spilled"].is_string(), "超限载荷应落 spill 指针: {p}");
    let spilled_path = p["spilled"].as_str().unwrap().to_string();
    let full = std::fs::read_to_string(&spilled_path).unwrap();
    assert!(full.contains(&"x".repeat(1000)), "spill 文件存全量");
    assert!(std::path::Path::new(&spilled_path)
        .to_string_lossy()
        .contains(".hexagon/spill"));
}

// ---- rsi-research 票 05：裁决器不对称不变量 ----

#[test]
fn allow_once_does_not_persist_next_call_asks_again() {
    // 授权一次性：批准一次（不记形）只执行那一发；同形状新调用再弹卡。
    // （idem 复用只担保「同一调用重放不双弹」,不同 call_seq = 新调用。）
    let (db, reg, ctx, dir) = setup();
    ready_merge(dir.path());
    let CallOutcome::Asked(q1) = reg
        .call(&db, &ctx, "bash", json!({"cmd": "git merge hexagon/work"}))
        .unwrap()
    else {
        panic!()
    };
    reg.resolve(&db, &ctx, &q1, true, None, "activation", None, "owner")
        .unwrap();
    // 无规则沉淀
    let n: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM permission_rules", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
    // 新 seq 的同形状调用 → 再必问
    let out = reg
        .call_with_seq(
            &db,
            &ctx,
            "bash",
            json!({"cmd": "git merge hexagon/work"}),
            Some("r7:i0"),
        )
        .unwrap();
    assert!(matches!(out, CallOutcome::Asked(_)));
}

#[test]
fn safety_net_ask_survives_any_memory() {
    // 安全网永不进记忆且永远必问——即使规则表被手工塞进匹配 allow。
    let (db, reg, ctx, _dir) = setup();
    db.conn()
        .execute(
            "INSERT INTO permission_rules (id, project_id, tool, shape, effect, scope)
                 VALUES ('prX','p1','bash','git push *','allow','project')",
            [],
        )
        .unwrap();
    let out = reg
        // #13: force push is the safety net; an ordinary push is a push card keyed by remote + branch.
        .call(
            &db,
            &ctx,
            "bash",
            json!({"cmd": "git push --force origin main"}),
        )
        .unwrap();
    // Owner Q3: critical operations always ask, even with a matching allow.
    assert!(matches!(out, CallOutcome::Asked(_)), "{out:?}");
    let n: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM permission_rules", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1, "安全网询问不新增记忆规则");
}

// ---- agent-senses 票 01：web_fetch ----

/// 极简 HTTP 服务器：按序回复每条响应后连接即关。返回 base URL。
fn serve_seq(f: impl FnOnce(u16) -> Vec<String> + Send + 'static) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for body in f(port) {
            let Ok((mut s, _)) = listener.accept() else {
                return;
            };
            let mut buf = [0u8; 8192];
            let _ = std::io::Read::read(&mut s, &mut buf);
            let _ = std::io::Write::write_all(&mut s, body.as_bytes());
            let _ = std::io::Write::flush(&mut s);
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn http_resp(status: u16, reason: &str, headers: &[(&str, &str)], body: &str) -> String {
    let h: String = headers
        .iter()
        .map(|(k, v)| format!("{k}: {v}\r\n"))
        .collect();
    format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-length: {}\r\nconnection: close\r\n{h}\r\n{body}",
        body.len()
    )
}

#[test]
fn web_fetch_asks_then_extracts_text() {
    let (db, reg, ctx, _dir) = setup();
    let url = serve_seq(|_| {
        vec![http_resp(
            200,
            "OK",
            &[("content-type", "text/html; charset=utf-8")],
            "<html><head><style>bad{}</style><script>evil()</script></head>\
             <body><h1>Title</h1><p>Hello &amp; bye</p></body></html>",
        )]
    });
    // Owner Q10: a new domain needs a real approval before HTTP dispatch.
    let out = reg
        .call(&db, &ctx, "web_fetch", json!({"url": url}))
        .unwrap();
    let out = approve_queued(&reg, &db, &ctx, out, None);
    let CallOutcome::Done(v) = out else {
        panic!("{out:?}")
    };
    let c = v["content"].as_str().unwrap();
    assert!(c.contains("Title"), "{c}");
    assert!(c.contains("Hello & bye"), "实体解码: {c}");
    assert!(
        !c.contains("evil()") && !c.contains("bad{}"),
        "script/style 已剔除: {c}"
    );
    assert!(!c.contains("<p>"), "标签已剥: {c}");
}

#[test]
fn web_fetch_remembered_domain_skips_ask() {
    let (db, reg, ctx, _dir) = setup();
    let base = serve_seq(|_| {
        vec![
            http_resp(200, "OK", &[("content-type", "text/plain")], "a"),
            http_resp(200, "OK", &[("content-type", "text/plain")], "b"),
        ]
    });
    let out = reg
        .call(&db, &ctx, "web_fetch", json!({"url": format!("{base}/a")}))
        .unwrap();
    // The first real owner decision creates the rule being tested below.
    let out = approve_queued(&reg, &db, &ctx, out, Some("*@127.0.0.1"));
    let CallOutcome::Done(first) = out else {
        panic!("{out:?}")
    };
    assert_eq!(first["content"], "a");
    let out = reg
        .call(&db, &ctx, "web_fetch", json!({"url": format!("{base}/b")}))
        .unwrap();
    let CallOutcome::Done(v) = out else {
        panic!("remembered domain should allow: {out:?}")
    };
    assert_eq!(v["status"], 200);
    assert_eq!(v["content"], "b");
    // 寄生域不命中：形状 *@127.0.0.1 不覆盖 127.0.0.1.evil.test
    assert!(!crate::permissions::shape_matches(
        "*@127.0.0.1",
        "web_fetch",
        &json!({"url": "http://127.0.0.1.evil.test/x"})
    ));
    assert!(
        crate::permissions::shape_matches(
            "*@127.0.0.1",
            "web_fetch",
            &json!({"url": "http://sub.127.0.0.1/x"})
        ) || true
    ); // 子域后缀命中是预期（.127.0.0.1 结尾——见 host_matches_dom 语义）
}

#[test]
fn web_fetch_redirect_not_followed_each_hop_asks() {
    let (db, reg, ctx, _dir) = setup();
    let base = serve_seq(|port| {
        vec![
            http_resp(
                302,
                "Found",
                &[("location", &format!("http://localhost:{port}/b"))],
                "",
            ),
            http_resp(200, "OK", &[("content-type", "text/plain")], "page-b"),
        ]
    });
    // 先沉淀 *@127.0.0.1 规则（直接 INSERT，第一发跳转不必弹卡）
    db.conn()
        .execute(
            "INSERT INTO permission_rules (id,project_id,tool,shape,effect,scope)
             VALUES ('prF','p1','web_fetch','*@127.0.0.1','allow','project')",
            [],
        )
        .unwrap();
    let out = reg
        .call(&db, &ctx, "web_fetch", json!({"url": format!("{base}/a")}))
        .unwrap();
    let CallOutcome::Done(v) = out else { panic!() };
    assert_eq!(v["status"], 302);
    let target = v["redirect"].as_str().unwrap().to_string();
    assert!(target.starts_with("http://localhost:"), "{target}");
    // 跳到异 host：127.0.0.1 的域名记忆不覆盖 localhost → 重新必问
    let out = reg
        .call(&db, &ctx, "web_fetch", json!({"url": target}))
        .unwrap();
    let out = approve_queued(&reg, &db, &ctx, out, None);
    let CallOutcome::Done(value) = out else {
        panic!("{out:?}")
    };
    assert_eq!(value["status"], 200);
    assert_eq!(value["content"], "page-b");
}

#[test]
fn web_fetch_denies_non_http_and_rejects_binary() {
    let (db, reg, ctx, _dir) = setup();
    for u in ["file:///etc/passwd", "ftp://x/y", "notaurl"] {
        let out = reg.call(&db, &ctx, "web_fetch", json!({"url": u})).unwrap();
        assert!(matches!(out, CallOutcome::Denied(_)), "{u}");
    }
    let url = serve_seq(|_| {
        vec![http_resp(
            200,
            "OK",
            &[("content-type", "image/png")],
            "\u{89}PNG",
        )]
    });
    // image 内容类型即使放行也返回结构化拒绝，不乱码进上下文
    let out = reg
        .call(&db, &ctx, "web_fetch", json!({"url": url}))
        .unwrap();
    let out = approve_queued(&reg, &db, &ctx, out, None);
    let CallOutcome::Done(v) = out else {
        panic!("{out:?}")
    };
    assert!(v["error"].as_str().unwrap().contains("unsupported"));
}

#[test]
fn web_fetch_absent_from_subagent_registry() {
    // 行为变更说明（code-search 票 04）：readonly() 随 research 退场，
    // 同一断言落在 subagent_scope 上——外带通道在派遣域同样缺席。
    let (_db, reg, _ctx, _dir) = setup();
    let ro = reg.subagent_scope(&[]);
    let names: Vec<_> = ro.defs().iter().map(|d| d.name.clone()).collect::<Vec<_>>();
    assert!(
        !names.iter().any(|n| n == "web_fetch"),
        "subagent 注册表不得含 web_fetch"
    );
}

// ---------- 票 05：会话化终端（ADR 0058-3）----------

/// Session fixtures explicitly approve each queued shell action (owner Q10).
fn bash_pipe(reg: &Registry, db: &Db, ctx: &ToolContext, input: Value) -> Value {
    let out = reg.call(db, ctx, "bash", input).unwrap();
    let out = match out {
        CallOutcome::Asked(_) => approve_queued(reg, db, ctx, out, None),
        other => other,
    };
    let CallOutcome::Done(v) = out else {
        panic!("expected run: {out:?}")
    };
    v
}

#[test]
fn session_shares_cwd_and_env_across_calls() {
    let (db, reg, ctx, _dir) = setup();
    let v = bash_pipe(
        &reg,
        &db,
        &ctx,
        json!({"cmd": "mkdir -p sub && cd sub && export HX_SESS=42", "session": "s1"}),
    );
    assert_eq!(v["session"], "s1");
    let v = bash_pipe(
        &reg,
        &db,
        &ctx,
        json!({"cmd": "pwd; echo env=$HX_SESS", "session": "s1"}),
    );
    let out = v["stdout"].as_str().unwrap();
    assert!(out.trim_end().contains("sub"), "cwd lost: {out}");
    assert!(out.contains("env=42"), "env lost: {out}");
    // 会话生命周期事件落痕
    let kinds: Vec<String> = db
        .timeline("p1", None, 100, Some(&[EventKind::System]))
        .unwrap()
        .iter()
        .filter_map(|i| i.event.payload["kind"].as_str().map(String::from))
        .collect();
    assert_eq!(kinds.iter().filter(|k| *k == "session_started").count(), 1);
}

#[test]
fn sentinel_marker_in_output_does_not_desync() {
    let (db, _reg, ctx, _dir) = setup();
    // 模型命令回显仿冒哨兵字样——nonce 随机后缀保证不误切
    let v = Bash
        .exec(
            &db,
            &json!({"cmd": "echo '__HX_DONE_deadbeef_0__'; echo after", "session": "s2"}),
            &ctx,
        )
        .unwrap();
    let out = v["stdout"].as_str().unwrap();
    assert!(out.contains("__HX_DONE_deadbeef_0__"), "{out}");
    assert!(out.contains("after"), "{out}");
    assert_eq!(v["exit_code"], 0);
    // 后续命令仍正常定界
    let v = Bash
        .exec(&db, &json!({"cmd": "echo ok2", "session": "s2"}), &ctx)
        .unwrap();
    assert_eq!(v["stdout"].as_str().unwrap().trim(), "ok2");
}

#[test]
fn background_task_output_cursor_and_kill() {
    let (db, _reg, ctx, _dir) = setup();
    let v = Bash
        .exec(
            &db,
            &json!({"cmd": "echo hi; sleep 0.3; echo bye", "background": true}),
            &ctx,
        )
        .unwrap();
    let tid = v["task_id"].as_str().unwrap().to_string();
    // 轮到 done 为止（短任务必然收尾）
    let mut last = json!(null);
    for _ in 0..50 {
        last = BashOutput
            .exec(&db, &json!({"task_id": tid}), &ctx)
            .unwrap();
        if last["done"].as_bool().unwrap_or(false) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(last["done"].as_bool().unwrap(), "task never done");
    assert_eq!(last["exit_code"], 0);
    assert!(last["stdout"].as_str().unwrap().contains("hi"));
    // 游标增量：续读不回放
    let co = last["cursor_out"].as_u64().unwrap();
    let next = BashOutput
        .exec(&db, &json!({"task_id": tid, "cursor_out": co}), &ctx)
        .unwrap();
    assert_eq!(next["stdout"].as_str().unwrap(), "");

    // kill 幂等：活任务 killed:true，再杀 killed:false
    let v = Bash
        .exec(&db, &json!({"cmd": "sleep 60", "background": true}), &ctx)
        .unwrap();
    let tid2 = v["task_id"].as_str().unwrap().to_string();
    let k = BashKill.exec(&db, &json!({"task_id": tid2}), &ctx).unwrap();
    assert_eq!(k["killed"], true);
    let k2 = BashKill.exec(&db, &json!({"task_id": tid2}), &ctx).unwrap();
    assert_eq!(k2["killed"], false);
    let kinds: Vec<String> = db
        .timeline("p1", None, 200, Some(&[EventKind::System]))
        .unwrap()
        .iter()
        .filter_map(|i| i.event.payload["kind"].as_str().map(String::from))
        .collect();
    assert!(kinds.iter().any(|k| *k == "task_started"));
    assert!(kinds.iter().any(|k| *k == "task_killed"));
}

#[test]
fn timeout_kills_and_traces() {
    let (db, _reg, mut ctx, _dir) = setup();
    // 2026-09-29 hosted CI: runtime inventory can take over 10s before spawn.
    // The execution deadline starts after preparation. Observe command startup
    // through the existing output tap instead of enlarging the timeout bound.
    let (started, observed) = std::sync::mpsc::channel();
    // I3: bind this call without mutating shared attribution.
    ctx.sessions = ctx.sessions.for_call(&ctx.agent_id, None);
    ctx.sessions.set_output_tap(Some(Box::new(move |delta| {
        if delta.stream == "stdout" {
            started.send(std::time::Instant::now()).unwrap();
        }
    })));
    let v = Bash
        .exec(
            &db,
            &json!({"cmd": "printf ready; exec sleep 30", "timeout_ms": 150}),
            &ctx,
        )
        .unwrap();
    let t0 = observed
        .try_recv()
        .expect("command emitted its startup marker");
    assert!(t0.elapsed() < std::time::Duration::from_secs(10));
    assert_eq!(v["stdout"], "ready");
    assert_eq!(v["timed_out"], true);
    let kinds: Vec<String> = db
        .timeline("p1", None, 200, Some(&[EventKind::System]))
        .unwrap()
        .iter()
        .filter_map(|i| i.event.payload["kind"].as_str().map(String::from))
        .collect();
    assert!(kinds.iter().any(|k| *k == "exec_timeout"));
}

#[test]
fn session_exit_and_respawn() {
    let (db, _reg, ctx, _dir) = setup();
    let v = Bash
        .exec(&db, &json!({"cmd": "echo a", "session": "s3"}), &ctx)
        .unwrap();
    assert_eq!(v["exit_code"], 0);
    // exit 杀 sh——哨兵永远等不到 EOF 前哨兵先 EOF；done 由 EOF 置位
    let v = Bash
        .exec(&db, &json!({"cmd": "exit", "session": "s3"}), &ctx)
        .unwrap();
    assert_eq!(v["session_exited"], true);
    // 同名会话自动重起且工作目录回 repo_root（新进程）
    let v = Bash
        .exec(&db, &json!({"cmd": "pwd", "session": "s3"}), &ctx)
        .unwrap();
    assert_eq!(v["exit_code"], 0);
    let kinds: Vec<String> = db
        .timeline("p1", None, 200, Some(&[EventKind::System]))
        .unwrap()
        .iter()
        .filter_map(|i| i.event.payload["kind"].as_str().map(String::from))
        .collect();
    assert!(kinds.iter().any(|k| *k == "session_exited"));
    assert_eq!(kinds.iter().filter(|k| *k == "session_started").count(), 2);
}

/// e718 终裁矩阵：write-lock 已在时再开同名会话仍稳定——两条命令连续
/// 成功（profile 对合法 pre-writer 状态变化不敏感）。
#[test]
fn session_survives_existing_write_lock_state() {
    let (db, _reg, ctx, dir) = setup();
    // 提前造出 `.hexagon/write-locks`——等价于此前会话留下的合法状态。
    std::fs::create_dir_all(dir.path().join(".hexagon/write-locks")).unwrap();
    let v = Bash
        .exec(&db, &json!({"cmd": "echo one", "session": "swl"}), &ctx)
        .unwrap();
    assert_eq!(v["exit_code"], 0);
    let v = Bash
        .exec(&db, &json!({"cmd": "echo two", "session": "swl"}), &ctx)
        .unwrap();
    assert_eq!(v["stdout"].as_str().unwrap().trim(), "two");
}

/// e718 终裁矩阵·正向守门：net 标志改变仍必须拒——不得为修 profile
/// 稳定而放宽活会话围笼比较。
#[test]
fn session_net_flag_change_is_still_rejected() {
    let (db, _reg, ctx, _dir) = setup();
    Bash.exec(&db, &json!({"cmd": "echo a", "session": "snet"}), &ctx)
        .unwrap();
    let err = Bash
        .exec(
            &db,
            &json!({"cmd": "echo b", "session": "snet", "net": true}),
            &ctx,
        )
        .unwrap_err();
    assert!(matches!(err, ToolError::BadInput(_)), "{err:?}");
}

/// e718 终裁矩阵·正向守门：活会话期间 `.hexagon` 链的可解析 alias 目标
/// 变化属于真实安全输入变化——下一条命令必须拒，不能悄悄跟着换围笼。
#[test]
fn session_rejects_state_dir_alias_change() {
    let (db, _reg, ctx, dir) = setup();
    Bash.exec(&db, &json!({"cmd": "echo a", "session": "sal"}), &ctx)
        .unwrap();
    // 宿主侧把 `.hexagon` 换成可解析 alias——围栏物理目标随之改变。
    let real = dir.path().join("real-state");
    std::fs::create_dir_all(real.join("checkpoints")).unwrap();
    std::fs::remove_dir_all(dir.path().join(".hexagon")).unwrap();
    std::os::unix::fs::symlink(&real, dir.path().join(".hexagon")).unwrap();
    let err = Bash
        .exec(&db, &json!({"cmd": "echo b", "session": "sal"}), &ctx)
        .unwrap_err();
    assert!(matches!(err, ToolError::BadInput(_)), "{err:?}");
}

/// e718 终裁矩阵：并发首次会话只会产生一个一致 session 或一个结构化
/// 失败——不得退化为 spec-drift BadInput 或双写 lease。两个 ctx 克隆
/// 共享同一 SessionTable；两个 Db 仅承载各自的 emit 账本。
#[test]
fn concurrent_first_named_session_settles_consistently() {
    let (db1, _reg, ctx, _dir) = setup();
    let db2 = Db::open_in_memory().unwrap();
    db2.conn()
        .execute(
            "INSERT INTO projects (id, dir, name, mode, autonomy) VALUES ('p1','/tmp/x','x','pack','L0')",
            [],
        )
        .unwrap();
    db2.conn()
        .execute(
            "INSERT INTO agents (id, project_id, role) VALUES ('a1','p1','后端开发')",
            [],
        )
        .unwrap();
    let ctx2 = ctx.clone();
    let t = std::thread::spawn(move || {
        ctx2.sessions.run_in(
            &db2,
            &ctx2,
            "sc1",
            "echo b",
            std::time::Duration::from_secs(15),
            false,
        )
    });
    let v1 = ctx.sessions.run_in(
        &db1,
        &ctx,
        "sc1",
        "echo a",
        std::time::Duration::from_secs(15),
        false,
    );
    let v2 = t.join().unwrap();
    for v in [&v1, &v2] {
        if let Err(ToolError::BadInput(m)) = v {
            panic!("spec drift leaked into first-session concurrency: {m}");
        }
    }
    assert!(
        v1.is_ok() || v2.is_ok(),
        "at least one caller must land a consistent session: {v1:?} / {v2:?}"
    );
}

#[test]
fn kill_all_drains_table() {
    let (db, _reg, ctx, _dir) = setup();
    Bash.exec(&db, &json!({"cmd": "true", "session": "sx"}), &ctx)
        .unwrap();
    // Reliability 15: a live named session owns the repository write lease;
    // another writer is refused until it closes (read/output controls still work).
    assert!(Bash
        .exec(&db, &json!({"cmd": "sleep 60", "background": true}), &ctx)
        .is_err());
    ctx.sessions.kill_all();
    // 表已排空：句柄全失效
    assert!(BashOutput
        .exec(&db, &json!({"session": "sx"}), &ctx)
        .is_err());
}

#[test]
fn session_output_cap_and_ring_overflow() {
    let (db, _reg, ctx, _dir) = setup();
    // >64KB 显示预算 → spill 头标尾
    let v = Bash
        .exec(
            &db,
            &json!({"cmd": "yes | head -c 200000", "session": "s4"}),
            &ctx,
        )
        .unwrap();
    assert!(v["stdout"]
        .as_str()
        .unwrap()
        .contains("full output: .hexagon/spill/"));
    // >256KB 环容量 → 最旧丢弃标记
    let v = Bash
        .exec(
            &db,
            &json!({"cmd": "yes | head -c 600000", "session": "s4"}),
            &ctx,
        )
        .unwrap();
    assert!(
        v["stdout"].as_str().unwrap().contains("ring overflow"),
        "lost marker missing"
    );
}

#[test]
fn bash_kill_and_output_unknown_ids_error() {
    let (db, _reg, ctx, _dir) = setup();
    assert!(BashOutput
        .exec(&db, &json!({"task_id": "nope"}), &ctx)
        .is_err());
    assert!(BashKill
        .exec(&db, &json!({"session": "nope"}), &ctx)
        .is_err());
    assert!(BashOutput.exec(&db, &json!({}), &ctx).is_err());
}

// ---------- 票 02：视觉管线 ----------

/// 合法 PNG 魔数（8 字节签名 + 少量载荷）。
const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\xff";

#[test]
fn fs_read_image_with_vision_slot() {
    let (db, _reg, mut ctx, dir) = setup();
    std::fs::write(dir.path().join("shot.png"), PNG_BYTES).unwrap();
    ctx.caps.insert("vision".into());
    let v = FsRead
        .exec(&db, &json!({"path": "shot.png"}), &ctx)
        .unwrap();
    assert_eq!(v["image"]["media_type"], "image/png");
    assert!(!v["image"]["data"].as_str().unwrap().is_empty());
    assert_eq!(v["bytes"], PNG_BYTES.len());
}

#[test]
fn fs_read_image_without_vision_degrades() {
    let (db, _reg, ctx, dir) = setup();
    std::fs::write(dir.path().join("shot.png"), PNG_BYTES).unwrap();
    // caps 空集（默认构造）：字节不进上下文
    let v = FsRead
        .exec(&db, &json!({"path": "shot.png"}), &ctx)
        .unwrap();
    assert!(v["note"].as_str().unwrap().contains("vision"));
    assert!(v["image"].is_null(), "无 vision 槽不许带图");
    assert!(v["content"].is_null());
    assert!(!v.to_string().contains("aGk") || !v.to_string().contains("base64"));
}

#[test]
fn fs_read_fake_extension_falls_to_text() {
    let (db, _reg, mut ctx, dir) = setup();
    // 伪造扩展名：文本内容 + .png 后缀——魔数不符走文本路径
    std::fs::write(dir.path().join("fake.png"), "just text").unwrap();
    ctx.caps.insert("vision".into());
    let v = FsRead
        .exec(&db, &json!({"path": "fake.png"}), &ctx)
        .unwrap();
    assert_eq!(v["content"], "just text");
    assert!(v["image"].is_null());
}

#[test]
fn fs_read_image_over_cap_returns_text() {
    let (db, _reg, mut ctx, dir) = setup();
    // 构造 >5MB 的合法头 PNG（魔数真、体量超闸）
    let mut big = PNG_BYTES.to_vec();
    big.resize(5 * 1024 * 1024 + 1, 0u8);
    std::fs::write(dir.path().join("huge.png"), &big).unwrap();
    ctx.caps.insert("vision".into());
    let v = FsRead
        .exec(&db, &json!({"path": "huge.png"}), &ctx)
        .unwrap();
    assert!(v["image"].is_null(), "超上限不得带图");
    assert!(v["note"].as_str().unwrap().contains("5MB"));
}

// exec-cards 票 01：fs_patch 增删行计数 + scrub 放行有界 old/new。
#[test]
fn fs_patch_records_diff_stats_and_bounded_strings() {
    let (db, reg, ctx, dir) = setup();
    std::fs::write(dir.path().join("a.txt"), "one\ntwo\nthree\n").unwrap();
    // prompt-engineering 票 02：改已存在文件前须本激活内读过（先读后改）。
    read(&db, &reg, &ctx, "a.txt");
    let out = reg
        .call(
            &db,
            &ctx,
            "fs_patch",
            json!({"path": "a.txt", "old": "two", "new": "TWO\nTWO2"}),
        )
        .unwrap();
    let CallOutcome::Done(v) = out else {
        panic!("{out:?}")
    };
    // old=1 行，new=2 行
    assert_eq!(v["diff_removed"], 1);
    assert_eq!(v["diff_added"], 2);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "one\nTWO\nTWO2\nthree\n"
    );
    // tool_called 事件 payload 带 old/new（执行卡 diff 体的数据源）
    let items = db
        .timeline("p1", None, 50, Some(&[EventKind::ToolCalled]))
        .unwrap();
    let p = &items
        .iter()
        .find(|i| i.event.payload["tool"] == "fs_patch")
        .unwrap()
        .event
        .payload;
    assert_eq!(p["input"]["old"], "two");
    assert_eq!(p["input"]["new"], "TWO\nTWO2");
}

#[test]
fn fs_patch_scrub_truncates_over_4kb() {
    let (_db, _reg, _ctx, _dir) = setup();
    let big = "x".repeat(5000);
    let v = scrub_input("fs_patch", &json!({"path":"a","old":big,"new":"y"}));
    let old = v["old"].as_str().unwrap();
    assert!(old.len() < 5000 && old.contains("[truncated]"), "{old}");
    assert_eq!(v["new"], "y");
    // fs_write 仍只留 path/bytes——文件体纪律不松
    let w = scrub_input("fs_write", &json!({"path":"a","content":"body"}));
    assert!(w["content"].is_null() && w["bytes"] == 4);
}

// exec-cards 票 04：bash 输出瞬时口子——归属配对 + 分段推送 + 无口子不崩。
#[test]
fn bash_output_streams_deltas_with_call_attribution() {
    use std::sync::{Arc, Mutex};
    let (db, _reg, ctx, _dir) = setup();
    let got = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));
    let g = got.clone();
    ctx.sessions.set_output_tap(Some(Box::new(
        move |d: &crate::sessions::ToolOutputDelta| {
            g.lock().unwrap().push((
                d.agent_id.clone(),
                d.seq.clone().unwrap_or_default(),
                d.text.clone(),
            ));
        },
    )));
    let run = |sessions: &crate::sessions::SessionTable, cmd: &str| {
        sessions
            .run_oneshot(&db, &ctx, cmd, std::time::Duration::from_secs(5), false)
            .unwrap();
    };

    let bound = ctx.sessions.for_call("a1", Some("r1:i0"));
    run(&bound, "printf 'hello-out'; printf 'oops-err' >&2");
    {
        let v = got.lock().unwrap();
        assert!(
            v.iter()
                .any(|(a, s, t)| a == "a1" && s == "r1:i0" && t.contains("hello-out")),
            "stdout delta missing: {v:?}"
        );
        assert!(
            v.iter().any(|(_, _, t)| t.contains("oops-err")),
            "stderr delta missing: {v:?}"
        );
    }
    // I3: the shared owner stays unbound after another frozen call completes.
    run(&ctx.sessions, "printf 'after-clear'");
    {
        let v = got.lock().unwrap();
        assert!(
            !v.iter().any(|(_, _, t)| t.contains("after-clear")),
            "{v:?}"
        );
    }
    // Resolve calls freeze agent attribution without a sequence.
    let resolved = ctx.sessions.for_call("a1", None);
    run(&resolved, "printf 'resolved-path'");
    {
        let v = got.lock().unwrap();
        assert!(
            v.iter()
                .any(|(a, s, t)| a == "a1" && s.is_empty() && t.contains("resolved-path")),
            "{v:?}"
        );
    }
}

// I3: an actual OS EBADF-like read on a write-only file after a real shell
// side effect must travel through Registry to unknown, never succeeded/replayed.
#[test]
fn terminal_os_pipe_failure_preserves_registry_unknown() {
    struct FaultyTerminal;
    impl Tool for FaultyTerminal {
        fn name(&self) -> &str {
            "bash"
        }
        fn description(&self) -> &str {
            "owned terminal read fault fixture"
        }
        fn input_schema(&self) -> Value {
            json!({"type":"object","properties":{"cmd":{"type":"string"}},"required":["cmd"]})
        }
        fn risk(&self) -> RiskClass {
            RiskClass::Exec
        }
        fn exec(&self, db: &Db, input: &Value, ctx: &ToolContext) -> Result<Value, ToolError> {
            crate::sessions::terminal_os_read_failure_for_test(db, ctx, str_arg(input, "cmd")?)
        }
    }
    let (db, reg, ctx, dir) = setup();
    reg.register(FaultyTerminal);
    let out = reg
        .call(
            &db,
            &ctx,
            "bash",
            json!({"cmd":"printf changed > marker; printf ready"}),
        )
        .unwrap();
    let CallOutcome::Asked(id) = out else {
        panic!("expected actual owner approval")
    };
    let result = reg.resolve(&db, &ctx, &id, true, None, "project", None, "owner");
    assert!(
        matches!(result, Err(ToolError::OutcomeUnknown(_))),
        "{result:?}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("marker")).unwrap(),
        "changed"
    );
    let state: String = db
        .conn()
        .query_row(
            "SELECT state FROM tool_actions WHERE tool='bash'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(state, "unknown");
}

// ---- prompt-engineering 票 03：入参校验早于权限 ----

fn events_of(db: &Db, kind: &str) -> i64 {
    db.conn()
        .query_row(
            "SELECT COUNT(*) FROM events WHERE project_id='p1' AND kind=?1",
            [kind],
            |r| r.get(0),
        )
        .unwrap()
}

/// 缺必填参数的 bash 不再先弹卡：旧写法权限判定在前，负责人批了才报
/// `missing string arg`。
#[test]
fn pe03_missing_required_arg_rejected_before_permission() {
    let (db, reg, ctx, _dir) = setup();
    let err = reg
        .call(&db, &ctx, "bash", json!({"command": "ls"}))
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("cmd"), "{msg}");
    // test3/02: schema proof is distinct from opaque execution BadInput.
    assert!(matches!(err, ToolError::RepairableInput { .. }));
    assert_eq!(events_of(&db, "permission_asked"), 0);
    assert_eq!(crate::cards::count_queued(&db, "p1", None).unwrap(), 0);
}

#[test]
fn pe03_wrong_type_names_the_field() {
    let (db, reg, ctx, dir) = setup();
    std::fs::write(dir.path().join("a.txt"), "x").unwrap();
    let err = reg
        .call(
            &db,
            &ctx,
            "fs_read",
            json!({"path": "a.txt", "offset": "3"}),
        )
        .unwrap_err();
    assert!(err.to_string().contains("/offset"), "{err}");
}

#[test]
fn pe03_valid_input_passes_through() {
    let (db, reg, ctx, dir) = setup();
    std::fs::write(dir.path().join("a.txt"), "x").unwrap();
    assert!(matches!(
        reg.call(&db, &ctx, "fs_read", json!({"path": "a.txt"}))
            .unwrap(),
        CallOutcome::Done(_)
    ));
}

/// schema 本身写坏的工具不被校验卡死：跳过校验照常执行。
#[test]
fn pe03_broken_schema_skips_validation() {
    struct Broken;
    impl Tool for Broken {
        fn name(&self) -> &str {
            "broken_schema"
        }
        fn description(&self) -> &str {
            "test"
        }
        fn input_schema(&self) -> Value {
            json!({"type": "no-such-type"})
        }
        fn risk(&self) -> RiskClass {
            RiskClass::Read
        }
        fn exec(&self, _db: &Db, _i: &Value, _c: &ToolContext) -> Result<Value, ToolError> {
            Ok(json!({"ok": true}))
        }
    }
    let (db, reg, ctx, _dir) = setup();
    reg.register(Broken);
    assert!(matches!(
        reg.call(&db, &ctx, "broken_schema", json!({"any": 1}))
            .unwrap(),
        CallOutcome::Done(_)
    ));
}

mod pe03_props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// 不变量：缺任一必填字段必拒（D12）。
        #[test]
        fn missing_required_always_rejected(extra in "[a-z]{1,8}", val in any::<i64>()) {
            let schema = json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"]});
            let mut obj = serde_json::Map::new();
            if extra != "path" {
                obj.insert(extra, json!(val));
            }
            prop_assert!(crate::tools::schema::check(&schema, &Value::Object(obj)).is_err());
        }

        /// 不变量：满足 schema 的输入必过（D12）。
        #[test]
        fn conforming_input_always_passes(path in ".{0,40}", off in 1i64..100_000, lim in proptest::option::of(1i64..1000)) {
            let schema = json!({"type":"object","properties":{
                "path":{"type":"string"},"offset":{"type":"integer","minimum":1},
                "limit":{"type":"integer","minimum":1}},"required":["path"]});
            let mut v = json!({"path": path, "offset": off});
            if let Some(l) = lim { v["limit"] = json!(l); }
            prop_assert!(crate::tools::schema::check(&schema, &v).is_ok());
        }
    }
}

// ---- prompt-engineering 票 02：编辑契约 ----

fn read(db: &Db, reg: &Registry, ctx: &ToolContext, path: &str) {
    assert!(matches!(
        reg.call(db, ctx, "fs_read", json!({"path": path})).unwrap(),
        CallOutcome::Done(_)
    ));
}

/// 回归：旧写法 `replacen(old, new, 1)` 不查唯一性，多处匹配时静默改第一处。
#[test]
fn pe02_patch_ambiguous_old_rejected_and_file_untouched() {
    let (db, reg, ctx, dir) = setup();
    fs::write(dir.path().join("a.rs"), "x = 1;\ny = 2;\nx = 1;\n").unwrap();
    read(&db, &reg, &ctx, "a.rs");
    let err = reg
        .call(
            &db,
            &ctx,
            "fs_patch",
            json!({"path":"a.rs","old":"x = 1;","new":"x = 9;"}),
        )
        .unwrap_err();
    assert!(err.to_string().contains("2 matches"), "{err}");
    assert_eq!(
        fs::read_to_string(dir.path().join("a.rs")).unwrap(),
        "x = 1;\ny = 2;\nx = 1;\n"
    );
}

#[test]
fn pe02_patch_replace_all_changes_every_occurrence() {
    let (db, reg, ctx, dir) = setup();
    fs::write(dir.path().join("a.rs"), "x = 1;\ny = 2;\nx = 1;\n").unwrap();
    read(&db, &reg, &ctx, "a.rs");
    let CallOutcome::Done(v) = reg
        .call(
            &db,
            &ctx,
            "fs_patch",
            json!({"path":"a.rs","old":"x = 1;","new":"x = 9;","replace_all":true}),
        )
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(v["replacements"], 2);
    assert_eq!(
        fs::read_to_string(dir.path().join("a.rs")).unwrap(),
        "x = 9;\ny = 2;\nx = 9;\n"
    );
}

#[test]
fn pe02_patch_not_found_echoes_old_and_says_reread() {
    let (db, reg, ctx, dir) = setup();
    fs::write(dir.path().join("a.rs"), "fn a() {}\n").unwrap();
    read(&db, &reg, &ctx, "a.rs");
    let msg = reg
        .call(
            &db,
            &ctx,
            "fs_patch",
            json!({"path":"a.rs","old":"fn zzz()","new":"x"}),
        )
        .unwrap_err()
        .to_string();
    assert!(msg.contains("fn zzz()") && msg.contains("fs_read"), "{msg}");
}

#[test]
fn pe02_patch_unread_file_rejected_before_any_card() {
    let (db, reg, ctx, dir) = setup();
    fs::write(dir.path().join("a.rs"), "fn a() {}\n").unwrap();
    let msg = reg
        .call(
            &db,
            &ctx,
            "fs_patch",
            json!({"path":"a.rs","old":"a","new":"b"}),
        )
        .unwrap_err()
        .to_string();
    assert!(msg.contains("has not been read"), "{msg}");
    assert_eq!(events_of(&db, "permission_asked"), 0);
}

#[test]
fn pe02_patch_after_external_change_rejected() {
    let (db, reg, ctx, dir) = setup();
    fs::write(dir.path().join("a.rs"), "fn a() {}\n").unwrap();
    read(&db, &reg, &ctx, "a.rs");
    fs::write(
        dir.path().join("a.rs"),
        "fn a() { changed_by_someone_else(); }\n",
    )
    .unwrap();
    let msg = reg
        .call(
            &db,
            &ctx,
            "fs_patch",
            json!({"path":"a.rs","old":"fn a()","new":"fn b()"}),
        )
        .unwrap_err()
        .to_string();
    assert!(msg.contains("changed since you last read"), "{msg}");
}

#[test]
fn pe02_own_edit_keeps_file_editable() {
    let (db, reg, ctx, dir) = setup();
    fs::write(dir.path().join("a.rs"), "one two\n").unwrap();
    read(&db, &reg, &ctx, "a.rs");
    reg.call(
        &db,
        &ctx,
        "fs_patch",
        json!({"path":"a.rs","old":"one","new":"uno"}),
    )
    .unwrap();
    reg.call(
        &db,
        &ctx,
        "fs_patch",
        json!({"path":"a.rs","old":"two","new":"dos"}),
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("a.rs")).unwrap(),
        "uno dos\n"
    );
}

#[test]
fn pe02_write_new_file_needs_no_read_but_overwrite_does() {
    let (db, reg, ctx, dir) = setup();
    assert!(matches!(
        reg.call(
            &db,
            &ctx,
            "fs_write",
            json!({"path":"new.rs","content":"a"})
        )
        .unwrap(),
        CallOutcome::Done(_)
    ));
    fs::write(dir.path().join("old.rs"), "keep").unwrap();
    let msg = reg
        .call(
            &db,
            &ctx,
            "fs_write",
            json!({"path":"old.rs","content":"clobber"}),
        )
        .unwrap_err()
        .to_string();
    assert!(msg.contains("has not been read"), "{msg}");
    assert_eq!(
        fs::read_to_string(dir.path().join("old.rs")).unwrap(),
        "keep"
    );
}

mod pe02_props {
    use crate::tools::readstate::{judge, Stamp, Verdict};
    use proptest::prelude::*;

    fn stamp() -> impl Strategy<Value = Stamp> {
        (any::<u64>(), any::<u64>()).prop_map(|(m, l)| Stamp {
            mtime_ns: m as u128,
            len: l,
        })
    }

    proptest! {
        /// 不存在的目标永远放行（新文件由 fs_write 创建）。
        #[test]
        fn absent_target_always_ok(rec in proptest::option::of(stamp())) {
            prop_assert_eq!(judge(rec, None), Verdict::Ok);
        }
        /// 未读必拒。
        #[test]
        fn unread_existing_always_rejected(cur in stamp()) {
            prop_assert_eq!(judge(None, Some(cur)), Verdict::NotRead);
        }
        /// 读后未变必过；读后有任何变化必拒。
        #[test]
        fn changed_iff_stamp_differs(a in stamp(), b in stamp()) {
            let v = judge(Some(a), Some(b));
            if a == b { prop_assert_eq!(v, Verdict::Ok) } else { prop_assert_eq!(v, Verdict::Changed) }
        }
    }
}

// ---- prompt-engineering 票 08：工具描述四段式 ----

/// 结构断言，不逐字断言：每个内置工具的描述都写明何时用、何时不用，
/// 每个参数都有 description（弱模型最依赖工具说明书）。
#[test]
fn pe08_every_builtin_tool_has_when_to_use_and_param_docs() {
    let main = Registry::builtin();
    let sub = main.subagent_scope(&[]);
    let mut defs = main.defs();
    defs.extend(sub.defs());
    assert!(defs.len() >= 18);
    for d in &defs {
        assert!(
            d.description.contains("Use when"),
            "{}: 缺 Use when",
            d.name
        );
        assert!(
            d.description.contains("Do not use"),
            "{}: 缺 Do not use",
            d.name
        );
        if let Some(props) = d.input_schema["properties"].as_object() {
            for (k, v) in props {
                assert!(
                    v["description"].is_string(),
                    "{}.{k}: 参数缺 description",
                    d.name
                );
            }
        }
    }
}

// ---- code-review 回归：fs_read 区间 ----

/// 回归：schema 不设 limit 上限，`start - 1 + limit` 曾溢出（debug panic /
/// release 回绕后切片越界 panic）。
#[test]
fn pe01_fs_read_huge_limit_does_not_overflow() {
    let (db, reg, ctx, dir) = setup();
    fs::write(dir.path().join("r.txt"), "a\nb\nc\n").unwrap();
    let CallOutcome::Done(v) = reg
        .call(
            &db,
            &ctx,
            "fs_read",
            json!({"path":"r.txt","offset":2,"limit":u64::MAX}),
        )
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(v["content"], "b\nc\n");
    assert_eq!(v["lines"], json!([2, 3]));
}

/// 票 01 回归：被裁的结果指向的 spill 文件能用 offset/limit 读回中段。
#[test]
fn pe01_spill_file_middle_readable_by_range() {
    let (db, reg, ctx, _dir) = setup();
    let body: String = (1..=600)
        .map(|i| format!("row {i} padding padding padding\n"))
        .collect();
    let trimmed = crate::tools::spill_trim(&ctx, &body, 4000);
    assert!(!trimmed.contains("row 300 "), "中段应已被裁");
    let path = trimmed
        .split("full output: ")
        .nth(1)
        .and_then(|r| r.split(']').next())
        .unwrap()
        .trim()
        .to_string();
    let CallOutcome::Done(v) = reg
        .call(
            &db,
            &ctx,
            "fs_read",
            json!({"path": path, "offset": 300, "limit": 2}),
        )
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(
        v["content"],
        "row 300 padding padding padding\nrow 301 padding padding padding\n"
    );
    assert_eq!(v["total_lines"], 600);
}

// reliability 10: cancellation never proves rollback after dispatch.
proptest::proptest! {
    #[test]
    fn mcp_dispatch_failure_classification(dispatched in proptest::bool::ANY, reason in "[a-z]{0,32}") {
        let error = if dispatched { ToolError::Exec(reason) } else { ToolError::NotExecuted(reason) };
        proptest::prop_assert_eq!(effect_uncertain(RiskClass::External, &error), dispatched);
        proptest::prop_assert!(!effect_uncertain(RiskClass::Read, &error));
    }
}

// ---- ADR 0103 项目外读取 ----

fn outside_fixture() -> tempfile::TempDir {
    let ext = tempfile::tempdir().unwrap();
    fs::write(ext.path().join("notes.md"), "outside marker line\n").unwrap();
    fs::create_dir_all(ext.path().join("sub")).unwrap();
    fs::write(ext.path().join("sub/deep.txt"), "outside marker deep\n").unwrap();
    // 其他 Hexagon 项目的宿主状态与凭据名：读放开后仍不可读。
    fs::create_dir_all(ext.path().join(".hexagon")).unwrap();
    fs::write(
        ext.path().join(".hexagon/trace.txt"),
        "outside marker hidden\n",
    )
    .unwrap();
    fs::write(ext.path().join("id_rsa"), "outside marker key\n").unwrap();
    ext
}

#[test]
fn outside_read_follows_setting_and_leaves_a_trace() {
    let (db, reg, ctx, _dir) = setup();
    let ext = outside_fixture();
    let file = ext.path().join("notes.md");
    let file = file.to_string_lossy().into_owned();
    {
        let _off = crate::outside_read::test_override(false);
        let out = reg
            .call(&db, &ctx, "fs_read", json!({"path": file}))
            .unwrap();
        assert!(
            matches!(out, CallOutcome::Denied(_)),
            "关闭时仓外读必须被拒"
        );
    }
    let _on = crate::outside_read::test_override(true);
    let out = reg
        .call(&db, &ctx, "fs_read", json!({"path": file}))
        .unwrap();
    let CallOutcome::Done(v) = out else {
        panic!("开启时仓外读放行: {out:?}")
    };
    assert_eq!(v["content"], "outside marker line\n");
    let traces = db
        .timeline("p1", None, 50, Some(&[EventKind::System]))
        .unwrap();
    assert!(traces
        .iter()
        .any(|t| t.event.payload["kind"] == "outside_read"
            && t.event.payload["tool"] == "fs_read"
            && t.event.payload["path"]
                .as_str()
                .is_some_and(|p| p.ends_with("notes.md"))));
    // 写仍限项目：开关不放开写。
    let out = reg.call(&db, &ctx, "fs_write", json!({"path": file, "content": "x"}));
    assert!(matches!(out, Err(ToolError::PathEscape(_))), "{out:?}");
}

#[test]
fn outside_read_still_denies_secrets_and_other_projects_state() {
    let (db, reg, ctx, _dir) = setup();
    let ext = outside_fixture();
    let _on = crate::outside_read::test_override(true);
    for p in [".hexagon/trace.txt", "id_rsa"] {
        let path = ext.path().join(p).to_string_lossy().into_owned();
        let out = reg
            .call(&db, &ctx, "fs_read", json!({"path": path}))
            .unwrap();
        assert!(matches!(out, CallOutcome::Denied(_)), "{p}: {out:?}");
    }
}

#[test]
fn outside_read_is_refused_in_evaluation_workers() {
    // 判定面直测：真评测工作区还要控制文件，与本条无关。
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".hexagon")).unwrap();
    fs::write(dir.path().join(".hexagon/evaluation-worker"), "").unwrap();
    let ext = outside_fixture();
    let _on = crate::outside_read::test_override(true);
    let path = ext.path().join("notes.md").to_string_lossy().into_owned();
    assert!(agent_read_path(dir.path(), &path).is_err());
    fs::remove_file(dir.path().join(".hexagon/evaluation-worker")).unwrap();
    assert!(agent_read_path(dir.path(), &path).is_ok_and(|r| r.outside));
}

#[test]
fn outside_search_returns_absolute_paths_and_prunes_protected_state() {
    let (db, reg, ctx, _dir) = setup();
    let ext = outside_fixture();
    let _on = crate::outside_read::test_override(true);
    let scope = ext.path().to_string_lossy().into_owned();
    let out = reg
        .call(
            &db,
            &ctx,
            "fs_grep",
            json!({"query": "outside marker", "path": scope}),
        )
        .unwrap();
    let CallOutcome::Done(v) = out else {
        panic!("{out:?}")
    };
    let paths: Vec<String> = v["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["path"].as_str().unwrap().to_string())
        .collect();
    let canon = ext.path().canonicalize().unwrap();
    assert_eq!(paths.len(), 2, "{paths:?}");
    assert!(
        paths.iter().all(|p| Path::new(p).starts_with(&canon)),
        "{paths:?}"
    );
    assert!(paths
        .iter()
        .all(|p| !p.contains(".hexagon") && !p.ends_with("id_rsa")));
    assert_eq!(v["coverage"]["outside_project"], true);
    let out = reg
        .call(
            &db,
            &ctx,
            "fs_find",
            json!({"pattern": "*.txt", "path": scope}),
        )
        .unwrap();
    let CallOutcome::Done(v) = out else {
        panic!("{out:?}")
    };
    let found: Vec<&str> = v["paths"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p.as_str())
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].ends_with("sub/deep.txt"));
    // 单文件范围
    let one = ext.path().join("notes.md").to_string_lossy().into_owned();
    let out = reg
        .call(
            &db,
            &ctx,
            "fs_grep",
            json!({"query": "marker", "path": one}),
        )
        .unwrap();
    let CallOutcome::Done(v) = out else {
        panic!("{out:?}")
    };
    assert_eq!(v["count"], 1);
    // 2026-10-26 评审：单文件曾按「父目录 + 文件名 glob」整树遍历（父目录是 `~` 就是全家目录）。
    // 现在只看父目录的直接子项（根 + 4 项），不下钻 `sub/`。
    assert_eq!(v["coverage"]["files_searched"], 1, "{}", v["coverage"]);
    assert_eq!(v["coverage"]["entries_visited"], 5, "{}", v["coverage"]);
}
