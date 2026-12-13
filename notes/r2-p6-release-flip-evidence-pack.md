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

- 结论：**PASS 三轮零 flake**——五模块超集三连全绿（72 测试/轮：
  p4=15/r2p4=19/r2p1=6/r2p5=17/seam=15）；覆盖自查修正捕获：R2 8
  mandatory 行承载分布四文件（EXPORTER-LAG=r2p5/EPOCH-INFLIGHT=
  seam/MIDSTREAM 两=r2p1/CANCEL+EXPIRY+CLOCK 四=r2p4），初版跑器
  漏两文件已修
- artifact：`scripts/r2-crash-matrix.sh`+`/tmp/r2-crash-matrix2/results.jsonl`
  （三轮全 pass）+per-round logs 同目录
- 诚实清单：t2_remembered_allow 负载 flake 裁决待定（PM 在案）；
  R2C-CRASH-MIDSTREAM 等注入点确定性论证在 crash_hooks.rs 注释

## 4. walkthrough（spec §10.6）

- 结论：【待填——PM 编排，受试者平台原生工程师，我全程回避】
- 我侧备料：spec↔code 状态词表逐字对齐已实证（六词一致）；
  glossary kernel 词表缺口清单已报 PM 协调（含双红判据噪声面预警）
- artifact：PM 批次档案

## 5. latency（spec §10.2）

- 结论：**PASS**——release aggregate n=1020 p95 1.832ms（闸 10ms，
  5 倍余量；R1 0.479ms→R2 1.832ms 的成本增长=command kind 翻倍+
  streaming checkpoint 真实计价）；三新 kind 全绿：checkpoint n=105
  p95 1.615ms（高频进闸无豁免）/cancel n=50 p95 0.635ms/expire scan
  n=70 p95 2.385ms；streaming aggregate checkpoint count share 10.0%/
  time share 7.9%
- artifact：`notes/r1-p5-latency-artifact.json`（release 正式版，
  83c7bf5）+`/tmp/r2-latency-release.log`
- 覆盖：R1 六 kind+CommitStreamCheckpoint（高频进闸无豁免）+CancelTurn+
  ExpireLeaseScan（expire 负载 scan，spec §5 并入决议的测量解读）+
  streaming aggregate 单列+WAL/写放大
- 诚实清单：expire episodes startup scan 噪声 1/11/episode 在分布底部
  不污染 p95（report 内声明）；lease 过期墙钟等待是 workload 构造
  非断言同步；max 长尾存在（MarkEffectStarted max 27.1ms/LeaseEffect
  13.2ms）——闸是 p95 不是 max，artifact 全列无隐藏

## 6. strangler 墙钟（spec §10.7）

- 结论：**PASS +2.9% ≤15%**——freeze warm 中位 3317s vs baseline 3335s
  （实为负增量）；kernel-split 111s→170s 为新增套件成本已分列
- artifact：`notes/r2-p6-strangler-artifact.md`+`/tmp/strangler-measure/`
  （master.log/results.jsonl/per-phase logs）
- 测量纪律：基线 5b674431 零 R2 迁移核证/双侧 pristine target 公平性
  自捕修正/同 toolchain/NI19 全程无干预

## §12 三假设证伪状态

1. **假设 1（exporter 单向上泵撑上下文连续+谓词清单可控）：已证伪
   （成立方向）**——P5 集成矩阵全绿+扫描闸 enumeration 机检 CI 化
   （builder 调用点+字面量两类清单，动态拼装人工审计零残余）+indexer
   混线真修。spec 预警「清单漏一处即混线」由静态闸兜底，降级路径
   未触发。
2. **假设 2（usage/budget admission 语义与 legacy 请求边界等价）：
   证伪触发设计修正，修正后闭环**——原假设不成立（时序并发面不
   等价），spec 级回改为统一账本（union+per-agent 串行）；修正后
   语义由 MIXED-CAP/waterline/admit-snapshot/FLIPFLOP-BUDGET 四行
   钉死。**P6 新证据**：pricing evidence 失明真缺陷的抓获证明
   hardening 期仍在该假设修正面的余震区——测试驱动真实消费是
   唯一可信验证方式，投影行构造不够。
3. **假设 3（bash 保守 ask-only 是 owner 可接受过渡代价）：未证伪，
   不可实验室证伪（spec 原文）**——dogfood 计划待 owner 排期：
   kernel mode 真实项目一周审批密度监测。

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
