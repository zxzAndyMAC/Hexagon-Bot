# R2 P6-B3 exporter 防混线 enumeration 三类清单（spec §4.3/§11 验收义务）

生成锚：HEAD a7e9f9b0（enumeration 生成期工作树含 B1 未提交改动——清单面不受 golden/parity 影响，SQL 命中面零交集）；生成方式：机器枚举+逐点人工审计，两者并列。

扫描对象表：messages/events/usage（kernel 翻译行与 legacy operational 行的混线风险面）。
闸门逻辑：legacy operational mutation 必须携带 kernel 来源排除谓词（`(source IS NULL OR source!='kernel')`）或 R2C-exempt 行内豁免；豁免路径 kernel/（生产者）、exporter.rs、测试面。

## 清单一：SQL 字面量命中点全枚举（78 命中，机器生成）

分类计数：predicate-carried 10 / inline-exempt 8（其中 7 件 cfg(test) 篡改面+1 件生产 indexer）/ test-fixture(path-exempt) 60 / UNCLASSIFIED 0。

| file:line | 分类 | SQL 摘要 |
|---|---|---|
| crates/hexagon-core/src/invariant.rs:240 | inline-exempt | `"UPDATE events SET payload=json_set(payload,'$.params.tool_definitions_sha',?1)` |
| crates/hexagon-core/src/invariant.rs:273 | inline-exempt | `"UPDATE events SET payload = json_set(payload,'$.layers[0].sha','0000')` |
| crates/hexagon-core/src/invariant.rs:302 | inline-exempt | `"DELETE FROM events` |
| crates/hexagon-core/src/invariant.rs:519 | inline-exempt | `"UPDATE events SET payload =` |
| crates/hexagon-core/src/orchestra.rs:3077 | inline-exempt | `db.conn().execute("UPDATE events SET execution_facts=NULL,root_turn_id=NULL,turn_id=NULL WHERE id>=?1",[parent` |
| crates/hexagon-core/src/trace/execution/index.rs:588 | inline-exempt | `tx.execute("UPDATE events SET root_turn_id=CASE WHEN kind='turn_started' THEN coalesce(?1,id) ELSE ?1 END,` |
| crates/hexagon-core/src/usage.rs:2093 | inline-exempt | `"UPDATE events SET created_at=datetime('now','-20 days') WHERE id=?1",` |
| crates/hexagon-core/src/usage.rs:2186 | inline-exempt | `"UPDATE usage SET created_at='2026-01-02 23:59:00' WHERE rowid=(SELECT MIN(rowid) FROM usage)",` |
| crates/hexagon-core/src/hooks/activation/delivery.rs:116 | predicate-carried | `let n = db.conn().execute("UPDATE usage SET origin_ref=?2 WHERE request_id=?1 AND request_state='pending' AND ` |
| crates/hexagon-core/src/hooks/activation/delivery.rs:445 | predicate-carried | `"UPDATE usage SET origin_ref=?2 WHERE request_id=?1 AND origin_ref=?3 AND (source IS NULL OR source!='kernel')` |
| crates/hexagon-core/src/request_timing.rs:293 | predicate-carried | `if db.conn().execute("UPDATE usage SET request_timing=?1 WHERE project_id=?2 AND request_id=?3 AND timing_key=` |
| crates/hexagon-core/src/usage.rs:179 | predicate-carried | `db.conn().execute("UPDATE usage SET error_code=?3 WHERE request_id=?1 AND origin_ref=?2 AND request_state='pen` |
| crates/hexagon-core/src/usage.rs:210 | predicate-carried | `let changed = db.conn().execute("UPDATE usage SET request_state='outcome_unknown',reserved_mc=0,cost_known=0 W` |
| crates/hexagon-core/src/usage.rs:459 | predicate-carried | `"UPDATE usage SET error_code=?2 WHERE request_id=?1 AND record_kind='request' AND request_state='pending'` |
| crates/hexagon-core/src/usage.rs:494 | predicate-carried | `if db.conn().execute("UPDATE usage SET request_state='not_sent',reserved_mc=0,cost_known=1,prompt_known=1,comp` |
| crates/hexagon-core/src/usage.rs:874 | predicate-carried | `db.conn().execute("UPDATE usage SET request_state='not_sent',reserved_mc=0,cost_known=1,prompt_known=1,complet` |
| crates/hexagon-core/src/usage.rs:888 | predicate-carried | `"UPDATE usage SET origin_ref=?2 WHERE request_id=?1 AND request_state='pending'` |
| crates/hexagon-core/src/usage.rs:1005 | predicate-carried | `db.conn().execute("UPDATE usage SET reserved_mc=0,prompt_tokens=?1,completion_tokens=?2,cost_millicents=?3,cos` |
| crates/hexagon-core/src/api/model_recovery_tests.rs:519 | test-fixture(path-exempt) | `"UPDATE events SET payload='{\"kind\":\"model_request_checkpoint\"}' WHERE id=?1",` |
| crates/hexagon-core/src/api/model_recovery_tests.rs:1151 | test-fixture(path-exempt) | `"UPDATE events SET payload=?1 WHERE id=?2",` |
| crates/hexagon-core/src/api/model_recovery_tests.rs:1464 | test-fixture(path-exempt) | `"UPDATE usage SET origin_ref=json_set(?2,'$.accepted',?3) WHERE request_id=?1",` |
| crates/hexagon-core/src/api/model_recovery_tests.rs:1474 | test-fixture(path-exempt) | `"UPDATE usage SET origin_ref=?2 WHERE request_id=?1",` |
| crates/hexagon-core/src/api/model_recovery_tests.rs:1491 | test-fixture(path-exempt) | `"UPDATE events SET payload=?2 WHERE id=?1",` |
| crates/hexagon-core/src/api/model_recovery_tests.rs:1518 | test-fixture(path-exempt) | `"UPDATE events SET payload=?2 WHERE id=?1",` |
| crates/hexagon-core/src/api/model_recovery_tests.rs:1582 | test-fixture(path-exempt) | `"UPDATE usage SET origin_ref=?2 WHERE request_id=?1",` |
| crates/hexagon-core/src/api/model_recovery_tests.rs:1594 | test-fixture(path-exempt) | `"UPDATE usage SET origin_ref=?2 WHERE request_id=?1",` |
| crates/hexagon-core/src/api/search_route_tests.rs:1988 | test-fixture(path-exempt) | `"UPDATE events SET payload=?1 WHERE id=?2",` |
| crates/hexagon-core/src/api/taskboard_tests.rs:184 | test-fixture(path-exempt) | `wb.db.conn().execute("UPDATE events SET payload=json_set(payload,'$.result.output.schema_version',9) WHERE kin` |
| crates/hexagon-core/src/api/taskboard_tests.rs:292 | test-fixture(path-exempt) | `wb.db.conn().execute("UPDATE events SET payload=json_remove(payload,'$.task_board_source') WHERE kind='tool_re` |
| crates/hexagon-core/src/api/tests.rs:255 | test-fixture(path-exempt) | `wb.db.conn().execute("UPDATE events SET payload=json_remove(payload,'$.turn_id','$.code'),` |
| crates/hexagon-core/src/api/tests.rs:1160 | test-fixture(path-exempt) | `wb.db.conn().execute("DELETE FROM events WHERE json_extract(payload,'$.kind')='activation_observation' AND jso` |
| crates/hexagon-core/src/api/tests.rs:1161 | test-fixture(path-exempt) | `wb.db.conn().execute("UPDATE events SET payload=json_remove(payload,'$.turn_id','$.subagent','$.activation_roo` |
| crates/hexagon-core/src/api/tests.rs:1222 | test-fixture(path-exempt) | `1=>{wb.db.conn().execute("UPDATE events SET payload=json_set(payload,'$.instruction','') WHERE id=?1",[root]).` |
| crates/hexagon-core/src/api/tests.rs:1223 | test-fixture(path-exempt) | `2=>{wb.db.conn().execute("UPDATE events SET payload=json_set(payload,'$.resume_from_turn_id',id) WHERE id=?1",` |
| crates/hexagon-core/src/api/tests.rs:1224 | test-fixture(path-exempt) | `3=>{wb.db.conn().execute("UPDATE events SET agent_id='a1' WHERE id=?1",[root]).unwrap();}` |
| crates/hexagon-core/src/api/tests.rs:1225 | test-fixture(path-exempt) | `4=>{wb.db.conn().execute("UPDATE events SET stage_run_id=NULL WHERE id=?1",[root]).unwrap();}` |
| crates/hexagon-core/src/api/tests.rs:1226 | test-fixture(path-exempt) | `5=>{wb.db.conn().execute("UPDATE events SET payload=json_set(payload,'$.subagent',json('true')) WHERE id=?1",[` |
| crates/hexagon-core/src/api/tests.rs:1227 | test-fixture(path-exempt) | `6=>{wb.db.conn().execute("UPDATE events SET payload=json_set(payload,'$.activation_root_turn_id',id) WHERE id=` |
| crates/hexagon-core/src/api/tests.rs:1229 | test-fixture(path-exempt) | `8=>{wb.db.conn().execute("DELETE FROM events WHERE kind='stage_started' AND stage_run_id=?1",[&run]).unwrap();` |
| crates/hexagon-core/src/api/tests.rs:14229 | test-fixture(path-exempt) | `wb.db.conn().execute("UPDATE events SET payload=json_remove(payload,'$.policy_binding') WHERE kind='proposal_q` |
| crates/hexagon-core/src/api/tests.rs:14272 | test-fixture(path-exempt) | `wb.db.conn().execute("UPDATE events SET payload=json_remove(payload,'$.policy_binding') WHERE kind='proposal_q` |
| crates/hexagon-core/src/api/tests.rs:19906 | test-fixture(path-exempt) | `12 => { wb.db.conn().execute("UPDATE events SET agent_id='a1' WHERE id=?1", [read.id]).unwrap(); }` |
| crates/hexagon-core/src/api/tests.rs:19921 | test-fixture(path-exempt) | `wb.db.conn().execute("UPDATE events SET payload=?1 WHERE id=?2",rusqlite::params![payload.to_string(),read.id]` |
| crates/hexagon-core/src/api/tests.rs:20101 | test-fixture(path-exempt) | `wb.db.conn().execute("UPDATE events SET stage_run_id=NULL WHERE kind='fastpath_dispatched'", []).unwrap();` |
| crates/hexagon-core/src/api/tests.rs:20164 | test-fixture(path-exempt) | `wb.db.conn().execute("DELETE FROM events WHERE kind='stage_started'", []).unwrap();` |
| crates/hexagon-core/src/api/tests.rs:20166 | test-fixture(path-exempt) | `wb.db.conn().execute("UPDATE events SET payload=json_set(payload,'$.subagent',1) WHERE kind='turn_started'", [` |
| crates/hexagon-core/src/api/tests/experience_load.rs:414 | test-fixture(path-exempt) | `wb.db.conn().execute("DELETE FROM events WHERE kind='system' AND json_extract(payload,'$.kind')='activation_ob` |
| crates/hexagon-core/src/api/tests/experience_load.rs:677 | test-fixture(path-exempt) | `wb.db.conn().execute("UPDATE events SET payload=json_remove(payload,'$.native_effect.effect.scope') WHERE kind` |
| crates/hexagon-core/src/api/tests/experience_load.rs:683 | test-fixture(path-exempt) | `wb.db.conn().execute("UPDATE events SET payload=json_remove(payload,'$.native_effect.effect.revision') WHERE k` |
| crates/hexagon-core/src/api/tests/experience_load.rs:742 | test-fixture(path-exempt) | `"UPDATE events SET turn_id=?1 WHERE kind='tool_result' AND action_id=?2",` |
| crates/hexagon-core/src/api/tests/experience_load.rs:772 | test-fixture(path-exempt) | `"UPDATE events SET payload=json_set(payload,'$.native_effect.output_digest','wrong') WHERE kind='tool_result' ` |
| crates/hexagon-core/src/api/tests/experience_load.rs:773 | test-fixture(path-exempt) | `"UPDATE events SET payload=json_set(payload,'$.native_effect.root','/unrelated') WHERE kind='tool_result' AND ` |
| crates/hexagon-core/src/api/tests/experience_load.rs:774 | test-fixture(path-exempt) | `"UPDATE events SET payload=json_set(payload,'$.native_effect.action_id','unknown') WHERE kind='tool_result' AN` |
| crates/hexagon-core/src/api/tests/experience_load.rs:775 | test-fixture(path-exempt) | `"UPDATE events SET payload=json_set(payload,'$.native_effect.input_digest','wrong') WHERE kind='tool_result' A` |
| crates/hexagon-core/src/api/tests/experience_load.rs:776 | test-fixture(path-exempt) | `"UPDATE events SET payload=json_set(payload,'$.native_effect.tool','mcp:fixture:read') WHERE kind='tool_result` |
| crates/hexagon-core/src/api/tests/experience_load.rs:777 | test-fixture(path-exempt) | `"UPDATE events SET payload=json_set(payload,'$.native_effect.effect.kind','file_write') WHERE kind='tool_resul` |
| crates/hexagon-core/src/api/tests/experience_load.rs:778 | test-fixture(path-exempt) | `"DELETE FROM events WHERE kind='tool_result' AND action_id=?1",` |
| crates/hexagon-core/src/hooks/activation_tests/joint.rs:239 | test-fixture(path-exempt) | `"UPDATE usage SET request_state='pending' WHERE request_id=?1",` |
| crates/hexagon-core/src/hooks/activation_tests/joint.rs:365 | test-fixture(path-exempt) | `"UPDATE usage SET origin_event_id=NULL",` |
| crates/hexagon-core/src/hooks/activation_tests/joint.rs:366 | test-fixture(path-exempt) | `"UPDATE usage SET origin_kind='project'",` |
| crates/hexagon-core/src/hooks/activation_tests/joint.rs:367 | test-fixture(path-exempt) | `"UPDATE usage SET record_kind='legacy'",` |
| crates/hexagon-core/src/hooks/activation_tests/joint.rs:368 | test-fixture(path-exempt) | `"UPDATE usage SET request_state='not_sent'",` |
| crates/hexagon-core/src/hooks/activation_tests/joint.rs:369 | test-fixture(path-exempt) | `"UPDATE usage SET origin_root=origin_root+1",` |
| crates/hexagon-core/src/hooks/activation_tests/joint.rs:370 | test-fixture(path-exempt) | `"UPDATE usage SET agent_id=NULL",` |
| crates/hexagon-core/src/hooks/activation_tests/joint.rs:371 | test-fixture(path-exempt) | `"UPDATE usage SET origin_ref=json_set(origin_ref,'$.intent.project','another')",` |
| crates/hexagon-core/src/hooks/activation_tests/joint.rs:372 | test-fixture(path-exempt) | `"UPDATE usage SET origin_ref=json_set(origin_ref,'$.intent.turn',-10)",` |
| crates/hexagon-core/src/hooks/activation_tests/joint.rs:373 | test-fixture(path-exempt) | `"UPDATE usage SET origin_ref=json_set(origin_ref,'$.intent.stage','another')",` |
| crates/hexagon-core/src/hooks/activation_tests/joint.rs:374 | test-fixture(path-exempt) | `"UPDATE usage SET origin_ref=json_set(origin_ref,'$.intent.request_sha256','another')",` |
| crates/hexagon-core/src/hooks/activation_tests/joint.rs:375 | test-fixture(path-exempt) | `"UPDATE usage SET origin_ref=json_set(origin_ref,'$.intent.views[0].snapshot','another')",` |
| crates/hexagon-core/src/hooks/activation_tests/joint.rs:376 | test-fixture(path-exempt) | `"UPDATE usage SET origin_ref=json_set(origin_ref,'$.attempt','another')",` |
| crates/hexagon-core/src/hooks/activation_tests/joint.rs:811 | test-fixture(path-exempt) | `db.conn().execute("UPDATE usage SET origin_ref=json_set(origin_ref,'$.scope_sha256','damaged') WHERE request_i` |
| crates/hexagon-core/src/hooks/activation_tests/joint.rs:1198 | test-fixture(path-exempt) | `strip.push_str("UPDATE usage SET origin_ref=NULL WHERE record_kind='request';\n");` |
| crates/hexagon-core/src/trace/execution/tests.rs:271 | test-fixture(path-exempt) | `"UPDATE events SET execution_facts=NULL,root_turn_id=NULL,turn_id=NULL",` |
| crates/hexagon-core/src/trace/execution/tests.rs:300 | test-fixture(path-exempt) | `"UPDATE events SET payload=?1,execution_facts=NULL WHERE id=?2",` |
| crates/hexagon-core/src/trace/execution/tests.rs:329 | test-fixture(path-exempt) | `"UPDATE events SET execution_facts=NULL,turn_id=NULL,root_turn_id=NULL",` |
| crates/hexagon-core/src/trace/execution/tests/evidence_cases.rs:308 | test-fixture(path-exempt) | `db.conn().execute("UPDATE events SET execution_facts=NULL,root_turn_id=NULL,turn_id=NULL WHERE id=?1 AND json_` |
| crates/hexagon-core/src/trace/execution/tests/evidence_cases.rs:545 | test-fixture(path-exempt) | `.execute("UPDATE events SET execution_facts=NULL WHERE id=?1", [root])` |
| crates/hexagon-core/src/trace/execution/tests/support_cases.rs:114 | test-fixture(path-exempt) | `"UPDATE events SET payload=?2,created_at='PRIVATE_future_timestamp' WHERE id=?1",` |

### 清单一逐点审计注记

- **inline-exempt 中唯一生产路径**：`trace/execution/index.rs:588`——indexer 的 id 键控 UPDATE。豁免理由核验为**真**：目标 id 集合全部来自上方 PENDING 扫描，而 `PENDING` 常量本体即携带 `(source IS NULL OR source!='kernel')`（index.rs:15 原文核验）——kernel 行结构性进不了 ids 集合，谓词在 builder 定义点一次带过全部调用点（正是 spec 要求的 builder 审计形态）。
- **inline-exempt 余 7 件**（usage.rs:2093/2186、orchestra.rs:3077、invariant.rs:240/273/302/519）：均为生产文件内 cfg(test) 模块的 fixture 篡改面——测试故意构造损坏/老化行验证检测器，不操作生产数据；注释逐点自述。
- **predicate-carried 10 件**：全部命中 `(source IS NULL OR source!='kernel')` 谓词内联（usage.rs 8 件 ledger 状态机、request_timing.rs:293、hooks/activation/delivery.rs×2——注：计数含同文件多行）。
- **kernel/+exporter.rs 命中数=0**：exporter 只 INSERT 翻译行，从不 UPDATE/DELETE——append-only 翻译纪律与扫描面零交集，混线风险单向度只剩消费侧。

## 清单二：builder/helper 调用点清单（查询构造函数面）

凡 SQL 经常量片段拼装/参数化 condition 注入构造、且触及三表的构造函数，逐点列出；谓词携带性在定义点审计。

| builder/片段 | 定义点 | 调用点 | 触及表 | 谓词携带审计 |
|---|---|---|---|---|
| `PENDING` 常量片段 | trace/execution/index.rs:15 | index.rs:388/560（format! 注入）+ evidence.rs:88 | events | **携带**——定义点本体含 source 排除谓词（核验原文），全部调用点继承 |
| `LEGACY_CHECKPOINT` 常量片段 | trace/execution/attempts.rs:101 | attempts.rs:123/233 | events+usage | 读模型配对子查询——observability 读面不写；execution_facts 配对只读 exporter 已译行的 ledger 键，kernel 行无 ledger 键自然不匹配（结构性排斥非谓词） |
| `ACTOR_SQL` 常量片段 | usage.rs（定义点见该行上方） | usage.rs:1416 聚合读 | usage | observability 聚合读——会计展示面按设计双源并列（spec §4.3 读模型共存条）；非状态机写路径 |
| window.rs `condition` 参数化 SELECT | trace/window.rs:217/237 | items() 内部两调用点 | events⋈messages | condition 为调用方传入的编译期常量片段（核验全部上游调用点无用户输入拼接）；timeline observability 读面 |
| credentials.rs:263 表名参数化扫描 | credentials.rs:263 | 泄漏扫描循环单点 | events/messages/artifacts | 表名来自函数内固定三元组字面量（非外部输入）；泄漏扫描是安全 observability 读面，全表扫描按设计不区分 source |

## 清单三：动态拼装人工审计名单（spec 要求零或可枚举小常数）

无法用静态形态判定的动态拼装路径=format!/execute_batch 内含运行时插值且触三表者。全仓机器枚举（`format!`+SQL 关键字、`push_str`、`execute_batch` 交叉）后逐点人工审计，**名单=2 件**（可枚举小常数）：

| 点位 | 动态部分 | 审计结论 |
|---|---|---|
| cards.rs:916 `CREATE TEMP TRIGGER paper_approval` | `{previous_sends}` 整数插值 | **cfg(test) fixture 专用**——测试构造触发器模拟迟到 paper 卡时序；插值是测试内 count 整数非外部输入；TEMP TRIGGER 会话级不持久化；不触混线面（trigger 体写 pending_questions 不读 source 面） |
| attempts.rs:233 CTE 拼装 | `{LEGACY_CHECKPOINT}` 常量嵌入 | 动态部分是编译期常量（见清单二审计）；无运行时用户输入；observability 读面 |

其余 format! SQL 命中（p4/p5/r2p1 测试计数查询、experience/storage.rs 非三表）经枚举与三表混线面无交集或纯测试面，不入名单。

## 审计结论

- 字面量扫描闸绿（check-arch R2C 在跑）+ 本枚举零 UNCLASSIFIED——枚举完整性由机检背书。
- builder 面 5 件全部在定义点完成谓词/排斥性审计；动态拼装人工审计名单=2 件可枚举小常数，满足 spec §4.3 enumeration 形态义务。
- 反向义务：新增三表 SQL 拼装路径时本清单必须同步增生——扫描闸只守字面量+豁免标签，builder/动态面的增生守门是本清单的复检义务（post-R2 不变量转化候选同族）。

## 补遗（R2-FLIP 批次 2026-12-14）：admission operational READ 面同族新审计点

原枚举扫 UPDATE/DELETE 写面+builder/动态拼装。R2-FLIP flipback 测试
实证捕获 READ 面穿越新族——**operational 决策读取把 kernel 投影行
误作操作对象**：

| 点 | 面 | 处置 |
|---|---|---|
| `kernel_seam::inflight_conflict` events turn_started 扫描 | admission 串行判别读 kernel 投影行→幻影 inflight（投影永无 root_turn_id 收束链） | 已修：source 排除谓词携带，kernel 持有事实归 kernel_turns 权威 |
| `api.rs run_turn_agent_with_history` legacy 分支 kernel 侧检查 mode guard | flip off 后检查失效=双向串行破洞 | 已修：guard 移除无条件读 kernel_turns |
| `actions.rs activation_superseded` turn_started 扫描 | **审计结论=语义正确不排除**：kernel turn 新激活对 legacy 挂起 action 的 supersede 语义真实成立（per-agent 串行保证 kernel turn 启动即 legacy 上下文死亡）；投影 payload 已带 subagent:false 形状兼容 | 免修，登记 |
| `tools/effects/repository_reads.rs` execution_facts 依赖 join | kernel 行 execution_facts 恒 NULL 天然不命中 | 结构性免疫，登记 |
| `trace/execution/index.rs` PENDING | 已带排除（R2 批次原工事） | 既有覆盖 |

**增生纪律增补**：凡新增 operational 决策读取（admission/recovery/状态机
判别）扫 events/messages/usage 表，谓词携带审计同写面纪律——kernel
投影行只能服务 UI/上下文连续性读模型，永不进 operational 判别。
