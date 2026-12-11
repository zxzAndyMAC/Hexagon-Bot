# R1 终审：spec conformance 报告（R1-P5）

实施分支 zxzAndyMAC/rearch-r1-impl，依据 notes/rearch-r1-spec.md v1.2（zxzAndyMAC/rearch-r1-spec @ 3c96209）。包际证据：P0 e5f63fe / P1 d0f63ea / P2 a0746e0 / P3 8c043d3 / P4 6321552 / P5 本提交。

## §10 验收清单逐项回答

1. **是否只实现了 §2 竖切，未把 shadow 说成 production？** 是。`kernel_runtime_modes` 只认 `off`/`shadow_fixture` 两态，configure evidence 缺项即 rejected（precondition_failed）；无 legacy 路径接线，row absent=off 默认关闭。全部 kernel 测试在 fixture 项目内运行，不触生产 db。
2. **0090 是否 additive、idempotent、row absent=off？** 是。db.rs schema 测试实证：迁移纯 additive（只 CREATE TABLE/INDEX/TRIGGER），重复 open idempotent，append-only trigger 拒 UPDATE/DELETE kernel_commands/events/messages/checkpoints。
3. **pure decider 是否无 I/O/无时钟/无随机？证据？** 是。证据链：(a) `decide_is_pure_on_random_commands` proptest——同 snapshot+command 两跑指纹一致；(b) decider.rs 全文无文件/网络/系统时钟/随机调用（时钟唯一入口是 envelope.received_wall_ms 由 caller 注入）；(c) lease token 在 dispatcher（decider 外）生成。P1 停止点复核通过。
4. **是否所有 permissioned effect 都有 durable effect_authorized 才能 start？** 是。narrow classifier fail-closed（`narrow_classify_fail_closed_on_random_inputs` proptest + P2 unsupported 样例）；dispatcher lease 只对 effect.state=pending 且（非 permissioned 或已有 effect_authorized 投影）；INV no-authorization/no-execution 在 P2 approve/deny/duplicate 三案机检。
5. **golden approve/deny diff 是否为空？** 为空。case0 自对拍先行校准（抓到过 extraction digest 打在 raw bytes 的假差异，修复后控制组 empty）；case1 approve/case2 deny/case3 duplicate cross-parity empty diff；豁免清单初始为空全程零预注册；tail placeholder 人为篡改 comparator 必红（反向义务实证）。
6. **MISS-REC-REV1-01 P0 approve/deny、P1 approve 是否真实 subprocess 通过？** 是。`HEXAGON_R1_CRASH_HARNESS=1` 子进程模式 + exit(73) marker + 文件武装 hook，parent/child 只共享文件系统。三行全绿且 3 轮重复零 flake。
7. **C3/C5 outcome_unknown 是否无自动 retry？** 是，机检：r1c_c5_write_confirm_observed 断言 scan 后零 tool_results_committed 零新 lease；r1c_c3_model 断言 restart provider pops=0（不自动重发），owner 显式 decision 后才 +1。
8. **stale completion 是否有 explicit loser fact？** 是。`effect_completion_rejected` 事件 + typed rejected receipt（stale_completion）；r1c_stale_completion_loser_rejected 用 instrumentation token log 重建僵尸 credential 实证：rejected、状态不覆盖、无双 winner。注意：本行逼出了真实现 bug——防护检查是 matrix 驱动后加入的（P4 commit 有完整出处）。
9. **commit latency p95 是否 <10ms？artifact 在哪？** **全达标，余量约 20×**。release build（Apple M3 Pro / macOS 26.6.2）：aggregate p95 **0.479ms**（p99 0.981 / max 4.522）；最慢 kind CompleteEffect p95 0.668ms；SubmitTurn 0.387 / LeaseEffect 0.371 / MarkEffectStarted 0.280 / HeartbeatEffect 0.119 / ResolvePermission 0.469。样本 105 SubmitTurn+Resolve / 420 Lease+Mark+Complete / 60 Heartbeat（全超 50 下限）。artifact：notes/r1-p5-latency-artifact.json（含 WAL 21.3MB/db 9.7MB/payload 622KB/checkpoint frames 4251/机器信息）。
10. **R0-D 不变量「未破坏」vs「架构吸收」？** 见下方 §8.2 逐条表。
11. **INV-A7/C6/C7/C8 是否仍明确 not yet migrated？** 是——见 §8.2 表末行，R1 不声称完成移植。
12. **tail not_started 是否与 legacy byte-exact？** 是。golden cross-parity 的 feedback_committed byte-exact 含 tail placeholder（`did not prepare` 形状），case1/2/3 empty diff 覆盖；P4 matrix 重启后该占位不丢（P0 approve/deny 断言原文）。
13. **token delta 是否完全没有进入 durable log？** 是。kernel_events payload 扫描（P1 起）：事件词表无 stream delta kind；model response 以 normalized `kernel_turn_messages` 完整 message 落库，token 流只存在于 worker 内存到 completion 的路径上。
14. **未覆盖面是否明确列出？** 是——见下方「未覆盖工具面/矩阵面」一节（spec §6.3 + §8.3 表第三行义务）。

## §8.2 架构吸收失效条件逐条回核

| 不变量/纪律 | 状态 | 证据/理由 |
| --- | --- | --- |
| INV-A1 durable effect_authorized 是 lease/start 唯一前置 | **absorbed** | lease decider 只读 effect_authorized 投影；worker 无内存 permission 通道；P2/P4 全矩阵零绕过 |
| INV-A2/D5 writer serialization + explicit completion loser | **absorbed** | 单 writer+BEGIN IMMEDIATE；stale completion loser 写 effect_completion_rejected（P4 实证） |
| INV-B10/D4 events/projections/outbox/receipt 同 commit | **absorbed** | commit_batch 单事务；C7 双变体实证无半投影、commit 后 facts 完整可见 |
| INV-A11 row absent/off 默认关闭 | **absorbed** | mode row 缺失即无 kernel 行为；env var 不能单独打开（configure 是纯 command 唯一入口） |
| INV-D7 admission 单入口 | **absorbed（竖切范围内）** | kernel turn 的 usage/permission/precondition 全在 decider；worker 不补判。限界：legacy 未混跑因为根本没接线 |
| INV-B5/B9 usage unknown-aware | **absorbed** | usage_voided 是新事实非改写；reservation/settled/voided 状态机；C2-MODEL 实证。token unknown=NULL 由 usage 词表维持 |
| INV-A13/D2 不扩大逐动作权限 | **absorbed** | narrow classifier fail-closed；fixture write 走完整 permission 流无特例 |
| INV-A7/C6/C7/C8 fusion 不变量移植 | **not yet absorbed（明示）** | R1 不声称移植：shadow fixture 只是语义竖切证据，governance/MCP/desktop/browser 面未进内核 |

## §8.3 反向依赖登记回核（13 行全核）

1. 单 writer+同事务：C7 + latency gate 双过 → **pass**
2. scripted provider 竖切：golden diff 空 → **pass**
3. fs_read+fixture write 窄面：未覆盖工具面列在下节 → **pass**
4. tail not_started 冻结语义：golden feedback byte-exact → **pass**
5. command receipt append-only：trigger 测试 + idempotency proptest → **pass**
6. lease/attempt/start witness：stale completion + C2/C5 tests → **pass**
7. outcome_unknown 不自动 retry：C3/C5 execution/provider count 精确断言 → **pass**
8. normalized kernel_turn_messages：latency artifact 报告 payload/WAL bytes；golden model request digest 对拍 → **pass**
9. 窄权限 fail-closed：unsupported input 不执行测试 → **pass**
10. usage unknown-aware narrow ledger：usage proptest + fixture precondition → **pass**
11. row absent=off：fresh fixture migration 测试（P0 db 测试）→ **pass**
12. 测试 wait policy/无 sleep：全部 kernel/crash 测试零 wall-clock 时序假设（SQL 条件轮询+文件武装 barrier）；p4 全套 ~5s → **pass**
13. measure.rs 复用：KIND_KERNEL 词表扩展无 fork；latency artifact 行格式与 R0-A 一致 → **pass**

## 未覆盖工具面/矩阵面（spec §6.3/§8.3 义务——防误读为全矩阵）

- 工具面未进竖切：bash、fs_write（非 fixture）、MCP 全部、desktop、browser、ACP。窄 registry exactly `fs_read`+`fixture_write_file`。
- 矩阵面未进 R1 mandatory：mcp/desktop/browser/acp 混合 batch；cancel（命令本体未纳入 §2.3）；stream checkpoint 中间稳定段；lease expiry 纯时钟矩阵（语义字段存在，完整 L0 待可控假时钟）；连续崩溃/恢复流程内崩溃的进程级矩阵（两条结构纪律已钉：scan 单事务幂等 + living-row 复活 proptest）。
- read-only whitelist 自动 retry 未启用（统一显式 recovery）。
- post-recovery continuation 不声称 legacy byte-exact（无 oracle；只证事实不撒谎/因果正确/execution count 正确）。
- model effect confirm_observed 是 unsupported（spec §6.5 表），只有 retry/abandon。

## §11 规格三个最可能错的假设——证伪结果

1. **p95 <10ms 容易达到**——**成立未被证伪**：release aggregate p95 0.479ms，max 4.5ms；WAL/db 写放大比 ~2.2×，1500+ 样本 max 无长尾爆炸，无 projection O(n) rebuild 迹象。
2. **冻结 tail not_started 是最安全 parity 语义**——golden comparator 对 legacy byte-exact 通过（case1/2/3 empty diff），假设成立未被证伪。
3. **pure decider 可覆盖 permission/usage/continuation 而不牺牲语义**——成立：proptest+golden+crash matrix 三证伪手段全绿；实现全程未要求 decider 读文件/时钟/provider 状态（scan_wall_ms 曾误入 payload 但从未被 decider 使用，已除）。

## 遗留诚实清单

- latency artifact 的 WAL bytes 是 shutdown 前采样快照；checkpoint frames 已按 PRAGMA wal_checkpoint(PASSIVE) 实测（4251/4251 全 checkpointed）。
- 僵尸 completion 的 harness 重建依赖 instrumentation token log——这是测试接缝不是业务面；生产 adapter 的等价物是 worker 进程本身持有 token。
