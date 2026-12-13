# R2 发布翻转裁决证据包（spec §10.8）

> 本包只呈现事实与风险，不含「建议翻转/不建议翻转」的预设结论——
> 裁决权在 owner。每项：一句话结论+原始 artifact 指针+未覆盖/未证伪
> 面诚实清单。freeze 点：本包组装时的分支 HEAD（见末节 commits 序列）。

## 1. parity（golden/对拍，spec §10.3）

- 结论：【待填——release 收口时核最终全量腿】
- artifact：`crates/hexagon-core/src/kernel/golden.rs`（orchestrating test
  单一控制流，905d981）+parity comparator artifact schema 机检同测试内
- 覆盖：case0 self-parity 结构强制（并行 harness 下 cross 永不先于
  case0 执行）/case1 approve/case2 deny/case3/case4 fingerprint
  fail-fast/usage+classifier 对拍空 diff/人为 mismatch 五字段非空
- 诚实清单：真实供应商 smoke 附报告不门禁（spec 明示）

## 2. usage 对账

- 结论：union 记账双方向无失明——mixed_cap（kernel→legacy）+
  flipflop_budget（真实双纪元消费+epoch baseline 捕获+cap 边界 typed
  拒绝）实证
- artifact：c5a2b5f kernel_seam_tests 15/15
- **重大捕获**：seam configure evidence 缺 pricing（生产 kernel 全纪元
  cost_known=0 记账失明）——FLIPFLOP 测试抓获并已修复，修复本身即
  hardening 价值证据
- 诚实清单：pricing 缺席槽退保守定额是设计方向非缺陷；pre-13 行
  保守定额常数已入 epoch fact

## 3. 恢复矩阵（spec §10.4）

- 结论：【待填——三轮零 flake 跑器结果】
- artifact：`scripts/r2-crash-matrix.sh`+`/tmp/r2-crash-matrix/results.jsonl`
- 诚实清单：t2_remembered_allow 负载 flake 裁决待定（PM 在案）；
  R2C-CRASH-MIDSTREAM 等注入点确定性论证在 crash_hooks.rs 注释

## 4. walkthrough（spec §10.6）

- 结论：【待填——PM 编排，受试者平台原生工程师，我全程回避】
- 我侧备料：spec↔code 状态词表逐字对齐已实证（六词一致）；
  glossary kernel 词表缺口清单已报 PM 协调（含双红判据噪声面预警）
- artifact：PM 批次档案

## 5. latency（spec §10.2）

- 结论：【待填——release 正式 artifact】
- artifact：`notes/r1-p5-latency-artifact.json`（release 重产后更新）+
  `/tmp/r2-latency-release.log`
- 覆盖：R1 六 kind+CommitStreamCheckpoint（高频进闸无豁免）+CancelTurn+
  ExpireLeaseScan（expire 负载 scan，spec §5 并入决议的测量解读）+
  streaming aggregate 单列+WAL/写放大
- 诚实清单：expire episodes startup scan 噪声 1/11/episode 在分布底部
  不污染 p95（report 内声明）；lease 过期墙钟等待是 workload 构造
  非断言同步

## 6. strangler 墙钟（spec §10.7）

- 结论：**PASS +2.9% ≤15%**——freeze warm 中位 3317s vs baseline 3335s
  （实为负增量）；kernel-split 111s→170s 为新增套件成本已分列
- artifact：`notes/r2-p6-strangler-artifact.md`+`/tmp/strangler-measure/`
  （master.log/results.jsonl/per-phase logs）
- 测量纪律：基线 5b674431 零 R2 迁移核证/双侧 pristine target 公平性
  自捕修正/同 toolchain/NI19 全程无干预

## §12 三假设证伪状态

1. **复杂度可控假设**：walkthrough 闸是执行机制——【待填双红判据结果】
2. **strangler 成本假设**：+2.9% 实证支持（≤15% 闸内）；kernel-split
   +59s 绝对成本存在但占比小——证伪方向未触发
3. **【第三假设待核 spec §12 原文——收口时补】**

## 分歧册（批次累计）

1. UI 排序键错位：PM 裁决接受为封口分歧——cosmetic-only/秒级限幅/
   交错面限定，R3 cursor 重构归口（msg_dd5e07ef8c81）
2. 同步等待 admission（P5a 登记分歧）
3. 项目级 union globs 宽方向（严格方向 fail-closed 登记）
4. GOV-PARALLEL permission_wait 单态代表（全枚举成本/价值失衡）
5. checkpoint 块边界触发器暂缓（codec diff 为零反向义务，已回问
   spec/PM 未决）
6. 【收口时核 memory 分歧册全件】

## 失败模式标本（10 件）

1-8.【前批次 8 件，memory 在案】
9. vacuous green 测试（时序敏感机制测试构造让被测态不可存活——
   exporter lag 初版；防御=变异验证/负向构造）
10. SQL schema 杜撰+unwrap_or 掩码反噬调试（测试编写先核 schema）

## commits 序列（R2 分支）

【收口时 git log 全列】
