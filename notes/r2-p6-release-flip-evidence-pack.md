# R2 发布翻转裁决证据包（spec §10.8）

> 本包只呈现事实与风险，不含「建议翻转/不建议翻转」的预设结论——
> 裁决权在 owner。每项：一句话结论+原始 artifact 指针+未覆盖/未证伪
> 面诚实清单。freeze 点：9c7254cb（权威全量腿锚；cc05bce 为纯 docs 登记件不触行为——见末节 commits 序列）。

> **QA-FAIL remediation 沿革（2026-12-14）**：QA 封口验收裁决 FAIL/NO-GO
> 三 blocker（B1 diff artifact forensic schema 未落地六项合同/B2 证据耐久化
> 缺失/B3 exporter enumeration 三类清单缺两件），PM 全接受派修复包。
> 修复锚：B1+B3=fc8406d、台账五件=56167645、crash 三轮 durable 重跑见 §3。
> **B2 证据耐久化新规**：/tmp 非 durable evidence——原始证据灭失件逐节
> 如实标注「raw 已灭失」；新规后闸门证据双写：小件入 repo notes/（SHA256
> 随文），大件入 /Volumes/HexagonBuildCache/r2-evidence/（路径+SHA256）。
> 台账全件：notes/r2-qa-remediation-ledger.md
> （sha256 d0f1ccd51dc4e23833c08605991fefa572f601c8b62b80ecd97ca6f98486caf4）。

## 1. parity（golden/对拍，spec §10.3）

- 结论：**PASS 权威全量腿零残余**——freeze 9c7254cb npm test 全形态：
  cargo workspace 25 result 行 **2609 passed/0 failed/9 ignored**、
  vitest 169 文件 **1429 passed/2 skipped**、swift **42/42**
  （/tmp/r2-authoritative-leg.log，2026-12-13 10:42 完结）。
  golden/对拍全件在此腿内逐名绿
- **归因账终局（预期残余=零兑现）**：t2_remembered_allow 机制级根因
  修复后转绿销案（标本 11）；mcp 四件同绿——迁移税撤除受益假说
  第二数据点，归因账改写「已机制级根因修复+观察销案」（首腿
  main pre-existing 名册归因归档不再适用新 HEAD）。批次回归零件
- artifact：`crates/hexagon-core/src/kernel/golden.rs`（orchestrating test
  单一控制流，905d981）+parity comparator artifact schema 机检同测试内。
  **raw 耐久状态**：/tmp/r2-authoritative-leg.log 已随 /tmp 灭失——权威腿
  数字以本包自述+批次 memory 存档为证（B2 新规立法动因之一，台账 §5 同族）
- 覆盖：case0 self-parity 结构强制（并行 harness 下 cross 永不先于
  case0 执行）/case1 approve/case2 deny/case3/case4 fingerprint
  fail-fast/usage+classifier 对拍空 diff/~~人为 mismatch 五字段非空~~
  **（B1 修订）人为 mismatch forensic 六项合同机检**
- **B1 remediation 升级面（fc8406d）**：diff artifact 落地 spec §3.5.2
  六项合同——schema id hexagon.r2-golden-diff/v1 机检钉死+first_mismatch
  _ordinal 显式+每 diff 双侧 provenance（durable rowid/event_seq extraction
  期捕获/extractor 推导诚实标三形状）；selfcheck 改钉正确合同面（历史：
  曾钉 §10.3 五字段面而 §3.5.2 六项从未机检——钉错合同面等于没有机检，
  即 QA 抓获点）；fingerprint fail-fast 消费点物理前置 orchestrated 首段
  （独立 #[test] 不保执行序的腐蚀通道关闭）。真实比较器输出样本：
  notes/r2-b1-golden-diff-artifact-sample.json（sha256 416c35acc27d6d0d721c
  05983ebc99d2851cb7157d2ad469a8392147762cad66；双写外盘 r2-evidence/）——
  取自负对照篡改 mismatch，覆盖非空 diff 全形状；**cassette fingerprint
  pin 同件落地（1519f285）**——parse_pinned 单一实现（pin 字面量/比对
  对象=Cassette fingerprint 即 canonical digest+协议版本）+fail-fast 消费点
  =矩阵行 cassette 构造点本体（三 pin 常量五消费点），负对照篡改实证
  construction point 即红
- 诚实清单：真实供应商 smoke 附报告不门禁（spec 明示）——**执行状态：
  未执行诚实标**（环境无凭证仅 dead-probe 配置；spec 定位真人触发凭证
  自理；台账 §1 全记录）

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

## 3. 恢复矩阵（spec §10.4，v1.10 覆盖形状）

- 结论：**PASS 三轮零 flake**——crash-triple 10 行口径六模块超集三连全绿
- **覆盖形状（架构师 v1.10 重划）**：crash-triple 10 行=MIDSTREAM-DEATH/
  CRASH-MIDSTREAM/CANCEL-STREAM/EXPIRY-RACE/CLOCK-SKEW/EXPORTER-LAG/
  GHOST-RECONCILE/RUNTIME-STOP-SCAN/FLIPFLOP-BUDGET/LOSER-SETTLE
  （verdict 依赖竞态/崩溃窗口/进程生死时序者）；single-pass 8 行
  （CANCEL-PERMWAIT/EPOCH-INFLIGHT/AGENT-SERIAL/GOV-PARALLEL/EPOCH-QUIET/
  UNION-PARTITION/ADMIT-SNAPSHOT/MIXED-CAP）不受三连纪律约束。
  「R2 8 行」旧口径作废
- **义务分解机械化（v1.10 裁决纳入 remediation）**：机读 manifest
  `scripts/crash_matrix_manifest.json`（18 行 row id→test name+gate
  class）+双向对齐机检 `scripts/check-crash-manifest.sh`（spec 有行必有
  条目/manifest 有行必在 spec/class 一致/测试实存/triple 模块跑器全覆盖，
  漂移即红，挂 check-arch 随 npm run check）——机检首战抓获跑器超集
  漏 r2p2（LOSER-SETTLE 直接承载），牙实证删行即 RED
- **FLIPFLOP-BUDGET 归类裁定**：维持 crash-triple 不申请重归类——
  verdict 涉 flip drain/incarnation 切换+runtime 内部并发交错非纯确定性
  会计；覆盖现状诚实注记（coverage_note 入 manifest）：未注入显式
  kill/restart 编排，强化转化登记为候选
- **权威证据（QA-B2 重跑，durable）**：最终 HEAD 见末节锚定表——
  raw 直落 /Volumes/HexagonBuildCache/r2-evidence/crash-v110-final-*/
  （HEAD.txt+dirty-count+results.jsonl+per-round 日志+driver.log）
- 历史三度：95c7161/9d681db/1519f285 各 3/3——raw 前两度已随 /tmp
  灭失（B2 立法动因）；1519f285 度为 v1.9 旧口径五模块超集
- artifact：`scripts/r2-crash-matrix.sh`+manifest+机检器
- 诚实清单：t2 衰变已机制级根因修复（标本 11，非 flake 归因）；
  注入点确定性论证在 crash_hooks.rs 注释；cassette pin（1519f285）与
  D04 表名单源化（3e12bc13）均矩阵行测试面/生产面零容忍纪律内

## 4. walkthrough（spec §10.6）

- 结论：**PASS 8/8**（PM 编排闭环，评卷判词在群批次档案）——
  受试者平台原生工程师，我全程回避
- 键外溢出正向证据：受试者 Q8 答题产出 image_dispatches 静窗覆盖
  不对称发现——核验属实为真洞（writer 竞态复核未镜像），修复
  9d681db+双面回归同批。walkthrough 出题覆盖盲区的价值实证
- 我侧备料：spec↔code 状态词表逐字对齐已实证（六词一致）；
  glossary kernel 词表缺口清单已报 PM 协调（含双红判据噪声面预警）
- **方法面诚实回写（QA 台账项）**：本节上文是我侧证据力边界——判词
  转述+键外发现闭环核验。spec §10.6 字面方法的逐字执行细目（实际
  计时/受试者阅读范围是否越出 spec+decider+writer 三件套/陷阱题审定
  记录）**不在我侧证据资产内**，属 PM 编排档案（答卷副本在评卷链，
  QA 裁决原文确认可补档）。原版措辞隐含 spec 字面方法已由我核证——
  超出证据力，本回写修正；逐字执行细节以 PM 答卷档案为准。

## 5. latency（spec §10.2）

- 结论：**PASS**——release aggregate n=1020 p95 1.832ms（闸 10ms，
  5 倍余量；R1 0.479ms→R2 1.832ms 的成本增长=command kind 翻倍+
  streaming checkpoint 真实计价）；三新 kind 全绿：checkpoint n=105
  p95 1.615ms（高频进闸无豁免）/cancel n=50 p95 0.635ms/expire scan
  n=70 p95 2.385ms；streaming aggregate checkpoint count share 10.0%/
  time share 7.9%
- artifact：`notes/r1-p5-latency-artifact.json`（release 正式版，83c7bf5；
  sha256 cae446a4606478568e696e7a7df8bf6cbd0b52974baec6a4a3a038bf3f219095）
  ——**raw 耐久状态**：/tmp/r2-latency-release.log 已灭失；p95 数字的
  机读证据=artifact json（含全 kind 全样本分列），harness 日志叙述面灭失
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
- artifact：`notes/r2-p6-strangler-artifact.md`（sha256 0247b1ecdbbed71c1ada0f0a
  979c3d7efcaca6c820ae47e22e802b7b2ec66a6f）——**raw 耐久状态**：
  /tmp/strangler-measure/ 全灭（master.log/results.jsonl/per-phase logs），
  截尾修正不可复核性已入诚实清单（台账 §5：修正方向保守偏大不利己，
  偏差方向不造福结论，但不可复核性本身如实披露）
- 测量纪律：基线 5b674431 零 R2 迁移核证/双侧 pristine target 公平性
  自捕修正/同 toolchain/NI19 全程无干预

## §12 三假设证伪状态

1. **假设 1（exporter 单向上泵撑上下文连续+谓词清单可控）：已证伪
   （成立方向）**——P5 集成矩阵全绿+indexer 混线真修。scanning 闸面
   **（QA-B3 remediation 后如实措辞）**：字面量扫描绿且 CI 化在跑；
   builder/动态面**原 freeze 时点未证**——本行原版措辞把三类清单写成
   已存在是 claim-preceding-artifact，QA 抓获正确。remediation fc8406d
   后三清单实物补齐：notes/r2-b3-exporter-anti-crosswire-enumeration.md
   （sha256 ffa7436788eb0d9c192144b2a8fb45cbe7bb4a3693cac3c7c3cf21e7
   c3185d3b；双写外盘）——78 字面量命中全枚举零 UNCLASSIFIED+
   builder/helper 5 件定义点审计（index.rs PENDING 谓词携带核验为真）+
   动态拼装人工审计名单 2 件可枚举小常数。spec 预警「清单漏一处即混线」
   由静态闸+enumeration 双兜底，降级路径未触发。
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
6. DIV-T2-1 activation 评估时点=批决策非执行前（fail-closed 方向，
   R2-ACCEPT-1 复审裁决定性为语义优越于 legacy 的修正非妥协，
   closed_by_accept_review）
7. 机器可读登记处全件：notes/r2p3-divergence-registry.json——
   entries 含 OBS-P4-1..5（四 solidify 一 deviate 均 spec 明文锚）
   +observations_not_divergences 面；T1 零分歧维持明示在案
8. 反向 union 空洞**非分歧已消解**：spec v1.8 §4.1 明文强制件，
   R2C-MIXED-CAP（23dba86a）legacy admission additive union 读落地

## 失败模式标本（11 件）

1-8.【前批次 8 件，memory 在案】
9. vacuous green 测试（时序敏感机制测试构造让被测态不可存活——
   exporter lag 初版；防御=变异验证/负向构造）
10. SQL schema 杜撰+unwrap_or 掩码反噬调试（测试编写先核 schema）
11. 小工作×高并行竞争放大链=decaying timing margin（t2 衰变根因：
    逐次工具执行重付全量迁移税 solo ~75ms→负载 p50 ~3.2s；负载只是
    压垮余量非根因）。连带 invariant 升格实物标本——「保险非同步
    机制」：轮询 SQL 状态证据本身即同步机制，fixed wall-clock 只能
    做挂死保险不能做行为界（5 处 wait helper 升格落地：r2p3×2+
    p0/p1/p2/r2p1 同族）。本件是批次最高价值捕获——测试暴露的
    真生产性能缺陷，非测试缺陷

## commits 序列（R2 分支）

main..HEAD 42 件全列（机生，逆序新→旧）：

```
30beffbe stall 保险模板件4合规：四处 wait helper 补事件时间线 dump 常设化
9d681dbb epoch 静窗 writer 复核补 image_dispatches 镜像——覆盖不对称真洞修复
95c71614 stall 保险同族升格：p0/p1/p2/r2p1 wait helper 去除 fixed wall-clock 行为界
8bb08ea8 t2 衰变根因修复：tool worker shim 改 shared-cache（除逐次全迁移税）+wait 改 stall 保险
b1ec9085 notes+scripts: §10.4 crash 矩阵三轮零 flake PASS+证据包填数
83c7bf54 notes: §10.2 latency 闸 release 正式 artifact——全 kind PASS
e56ea03e kernel: §10.2 latency 闸扩展——三新 kind+streaming aggregate+expire scan
c5a2b5f1 kernel+api: §9 AGENT-SERIAL/GOV-PARALLEL/FLIPFLOP-BUDGET 三闸+pricing evidence 真缺陷修复
905d9815 kernel: §10.3 golden orchestrating 结构强制+diff artifact schema 机检
576593aa docs: R2-P6 strangler 墙钟测量 artifact（§10.7 闸 PASS +2.9%）
c8c01bc3 test: R2C-EXPORTER-LAG vacuous green 修复——mid-drain 同构态击发三面幂等键
5b2b306a kernel+api: §10.5 对拍闸剩余分项+exporter lag 崩溃重放钉死
f1b52bf7 kernel+api: §10.5 prompt context-dependent 注入缺口闭合+canonical 对拍闸
8c0e9a7c kernel+api: fallback 幽灵预占三层 reconcile（spec §4.2）
b6f4b730 arch+usage+hooks: R2C 扫描闸落地+indexer 混线面真修（spec §4.3）
78fbcd4e kernel: exporter slice 4——events 翻译面（spec §4.3 UI 时间线连续）
8ad26c04 fix: faithful 0077 downgrade strip diffs against scratch schema
c68efd89 kernel: exporter slice 3——usage 翻译面（spec §4.3 会计展示连续）
3070a5bc kernel+usage: exporter slice 2——drain 线程隔离+会计排除谓词前置纪律
77458b54 kernel: R2-P5c exporter slice 1——messages 连续性承重墙（spec §4.3）
23dba86a usage: R2C-MIXED-CAP legacy admission additive union 读（spec v1.8 §4.1 第二侵入面）
7c03e415 kernel: R2C-ADMIT-SNAPSHOT 批次末追加项（spec v1.7 §307 行）
990f9c39 kernel: R2-P5b epoch 与历史 import（spec §6）
f38ae9e9 R2-P5a slice 2：legacy routing seam+per-agent 串行双向+runtime per-attempt agent widen
a243f6d7 R2-P5a slice 1：kernel 侧 internal_kernel 生产 mode widen
5211c207 R2-ACCEPT-2 三前置：scan tightening batch item 终态化+loader fail-loud+leased heartbeat 拒收
5676162a R2-P4 三大件：T3 bash 保守子集+cancel 五态状态机+lease expiry 时钟矩阵
9d0ce51c R2-P4 前置：wait_kernel_turn deadline 30s 根治+P4 三冻结点成文
133240be R2-FIX-1：验收复审两 concern 修复（witness 写面统一+scan settle 幽灵预占）
1284ca14 R2-P3 闭环：T2 writeguard capture/verify+read_activation+remember kernel 原生
ee31471e R2-P3 首段：T1 fs_read 毕业——IoProvider 分解+evidence 回放判定+10k 对拍空 diff
092c43d2 R2-P2 闭环：usage parity byte-equal 对拍 harness+writer BEGIN IMMEDIATE union 权威复核
05389754 R2-P2 核心：usage 原生——真 tiktoken reserve+budget admission+settle cost 链+loser 的钱
21cdbc84 R2-P2 冻结前裁决行：live unknown settle 计零+ budget_uncertain 可见性（legacy parity 有意）
8a78c971 R2-P1：真实 provider substrate+stream checkpoint+in-turn transport retry
d330efe5 R2-P0：INV-A1 witness 闸+cassette mock server+时钟缝+0091 词表地基
f852b615 R1-P5：latency 硬化+终审——commit p95 <10ms release 实测 + spec conformance 报告
63215527 R1-P4：崩溃/恢复矩阵——ScanRecovery/ResolveRecovery 全链路 + deterministic crash harness
8c043d33 R1-P3: golden parity harness — case0 self-parity control + cross-parity empty diff
a0746e08 test: R1-P2 tool batch + permission vertical slice
d0f63ead test: R1-P1 kernel writer/pure decider/text-only vertical slice
e5f63fe1 test: R1-P0 kernel shadow foundation — schema, canon, fixture tool, narrow seam
```
（列尾 f852b615..a0746e08 为 R1 前批次基座，同一分支线一并列出）

## durable 证据锚定表（QA-B2 新规后全件）

| 证据 | 位置 | SHA256 |
|---|---|---|
| crash 三轮 results.jsonl（v1.10 口径最终 HEAD 3e12bc13，dirty=0） | /Volumes/HexagonBuildCache/r2-evidence/crash-v110-final-20261213T223045Z/ | 0c16a73a00a65efc3d08ffddef1d072b6be5699f98e4ec6e835073be68bf7a64 |
| crash 三轮 results.jsonl（v1.9 旧口径 HEAD 1519f285，历史参考） | /Volumes/HexagonBuildCache/r2-evidence/crash-rerun-final-20261213T221408Z/ | d229e709cdb29f2a7b55af32c40c7c8e124971bf5a0e9a2145b7d321a65b64b3 |
| golden diff artifact 真实样本 | notes/r2-b1-golden-diff-artifact-sample.json（双写外盘 r2-evidence/） | 416c35acc27d6d0d721c05983ebc99d2851cb7157d2ad469a8392147762cad66 |
| exporter 防混线三类清单 | notes/r2-b3-exporter-anti-crosswire-enumeration.md（双写外盘 b3-enumeration/） | ffa7436788eb0d9c192144b2a8fb45cbe7bb4a3693cac3c7c3cf21e7c3185d3b |
| QA 台账补项五件 | notes/r2-qa-remediation-ledger.md | d0f1ccd51dc4e23833c08605991fefa572f601c8b62b80ecd97ca6f98486caf4 |
| latency release artifact json | notes/r1-p5-latency-artifact.json | cae446a4606478568e696e7a7df8bf6cbd0b52974baec6a4a3a038bf3f219095 |
| strangler 分析终稿 | notes/r2-p6-strangler-artifact.md | 0247b1ecdbbed71c1ada0f0a979c3d7efcaca6c820ae47e22e802b7b2ec66a6f |

灭失诚实清单（/tmp 非 durable 的历史代价）：权威全量腿日志/strangler raw
jsonl+per-leg 日志/latency harness 日志/历史两度 crash raw——逐节已标注，
重跑补齐的仅此表 durable 件；walkthrough 答卷在 PM 评卷链可补档。
