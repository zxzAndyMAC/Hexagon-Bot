# R2-SPEC：internal substrate 切换实施规格

- 状态：实施规格候选 v1.10（diff artifact 六字段统一+crash 三连覆盖形状机列 manifest 裁决）
- 日期：2026-12-11
- 基线：main `5b674431f18cee865b80eedba652b2239330e409`；R1 实施证据 zxzAndyMAC/rearch-r1-impl @ `f852b61`
- 分支：`zxzAndyMAC/rearch-r2-spec`
- 作者口径：本规格不是 rearch-design §4.2 R2 行的复述，而是把「内部直连模型成为第一种 EffectWorker substrate、permission/usage/recovery 原生接入、默认路径走新内核+legacy fallback 保留一个发布窗口」落成可施工、可验收、可停止的实施规格。凡引用 R1 实证，锚定 notes/r1-final-conformance.md；凡引用 legacy 行为，锚定 main 源码行级事实。

### 变更记录

- v1.10（2026-12-13，QA 封口验收两歧义裁决）：(a) diff artifact 字段数统一为**六**——「五字段」是 first_mismatch_ordinal 补入后的陈旧计数笔误，实施者按六项严格侧施工正确，ordinal 是流序分叉的 forensic 锚（无它 provenance 不可定位），无字段可裁；(b) §10.4「R2 8 行」作废——版本演进中矩阵已 18 行，字面计数歧义是义务分解高风险；裁决为分类显式化+manifest 机列（row id→test name+gate class 机检双向对齐）。
- v1.9（2026-12-13，静窗面歧义 delta）：§6.2「零 pending legacy usage 行」未点名 image_dispatches——字面读者（实施者）漏镜像、推理读者（walkthrough 受试者）按 union 覆盖推出矛盾，两诚实读者两覆盖形状是 spec 缺陷的定义性证据。delta：静窗面明示为「全部 usage-bearing pending 行」原则+当前枚举（usage+image_dispatches）双写，并附新表归队纪律。实施侧 writer 镜像已修复（impl 9d681db）。
- v1.8（2026-12-12，混跑盲区裁决归口）：cap 作用域实证 per-project（`projects.usage_limit_cents`，全部会计查询 project_id 域）——跨项目混跑无洞（无共享预算可盲），项目内 flip-flop/在飞交错混跑是真洞但 **v1.4 已 spec 闭环**（§4.1 第二侵入面明文）；实施者发现的现状属实但性质是未实施不是设计缺口。真 spec 缺口在分包表未点名——delta：legacy 侧 additive union 读显式分配 R2-P5 remainder+验收矩阵行 R2C-MIXED-CAP。否决两个替代形态：迁移排序压缩混跑窗口（flip-back 是设计的安全阀，「混跑不发生」与 fallback 设计自相矛盾）、cap 分域（改变 owner 可见预算语义，v1.4 已否决同型）。风险论证：kernel 投影表 pre-epoch 为空故 pre-flip 行为逐位相同，爆炸半径有界。
- v1.7（2026-12-12，INV-FORMAL 攻击备忘录 2.1 时敏条 delta）：决策输入事实化原则入 §4.1——writer 用环境输入否决**或放行** decider 批，输入快照随批事实化；复审者行级实证 admission 通过侧零携带致 cap 违规形状「不该过的过了」原理性不可审计。实施节奏裁决：P5 批次末追加（改动自含+无生产事实污染窗口+插入打乱成本不对称），批次验收闸附 replay 重建测试防疲劳裁掉。
- v1.6（2026-12-11，R2-ACCEPT-1 前置裁决）：baseline/union live-read 双计裁决——采 refined (a)：union 加 epoch rowid 水线排除 pre-epoch 行（baseline 独占历史面），并以 epoch 静窗前置（import 事务原子要求零 pending usage 行）关闭 pre-epoch in-flight 行的 settle 漂移洞；(b) 否决（invert baseline 自然语义且同样绕不开分划问题）。epoch fact 新增 `epoch_usage_rowid_high_water`。
- v1.5（2026-12-11，R2-REV-DELTA2 收尾轮）：concern 幽灵预占裁决——terminalize 责任恒定归 kernel runtime（唯一合法写者），三层触发机制（drain 停止强制最终 scan/flip 残留维护扫描/owner 显式 reconcile 动作），owner 行动前幽灵全额计入 union 是有意保守方向+激励自愈合，staleness decay 否决；note——R2C-GOV-PARALLEL 断言升级为「kernel turn 任意非终态」并枚举持有态。
- v1.4（2026-12-11，R2-REV-DELTA 残余裁决）：残余一（治理 turn 身份两难）裁决——项目级运行时互斥**作废**，预算相干性正确解是统一账本而非 turn 互斥（会计 union 双源直读+writer 事务内权威复核消灭跨 runtime TOCTOU），互斥降级为 per-agent 串行；残余二（loser 的钱）——loser usage evidence 照常 settle 入账，rejected fact 仅约束状态机面；残余三——pre-13 无 reservation 行按保守定额计入；残余四——扫描闸 enumeration 形态含运行时组装查询 builder 面。
- v1.3（2026-12-11，R2-REV 修订闭环）：按复审报告 r2-spec-rev.md 三条 concern 段落级修订——C1：预算裂脑改为「运行时互斥常驻不变量+entry funnel 单点执行」（否决文档软化）；C2：budget baseline 方向修正（unknown 按 reservation 估计计入+baseline_cost_known flag+budget_uncertain 标记，否决下界坍缩）；C3：exporter 防混线冻结为 check-arch 式静态扫描闸（论证默认不可见方案在现有查询直读表结构下不成立）。强制 note 吸收：N3 分歧登记处、N5 walkthrough 双红确认+出题人独立、N6 WithUsage(Transport) 可重试集显式化；判断吸收：N1 写者纪律措辞+乱序警告、N4 cancelling 态 lease 收紧；N2 归口注记（PM 已裁 R2-P0 前置，无异议）。
- v1.2（2026-12-11）：PM 裁决吸收——两层拆分（机制就绪=工程验收对象/发布翻转=owner 保留线）确认采纳；补充裁决：发布翻转的裁决材料准备（owner 可裁决形态的证据包）入 R2 验收产出，但不预设翻转发生，落 §10.6 旁新增 §10.8。
- v1.1（2026-12-11）：吸收 R1 独立验收（PASS with concerns）三项规格级硬化输入——§3.5 新增：case0 self-parity 次序升级为单一 orchestrating test 结构强制（原测试名字典序+串行纪律在并行 harness 下可破）；comparator diff artifact 的 forensic provenance 从 R1 要求升级为 schema 机检；INV-A1 裁决为 lease decider 显式授权 witness（否决降措辞）。
- v1.0（2026-12-11）：初版。

## 0. 结论先行

R2 的核心裁决，一句话：**turn 级单主路由 + legacy 表转型为集成读模型 + 执行面直接复用 legacy Tool/provider 实现、毕业的是治理语义而非执行代码**。

三条结构性裁决：

1. **共存形态是路由，不是镜像。** 真实 provider 时代不存在 R1 式影子双跑——镜像真实模型调用等于双倍计费，物理上否决。每个 turn 在 admission 时刻唯一绑定 runtime owner（legacy 或 kernel），终身不变；`kernel_runtime_modes` 只决定**下一个** turn 的路由。in-flight turn 不随开关迁移。双写仅存在于一个方向：kernel 时代的事实经 projection exporter 写 legacy 形状的读模型行，供 UI 与跨切换上下文连续；反向（legacy 写 kernel 表）永不发生。
2. **毕业的是治理语义，执行复用 legacy。** fs_write/bash 等工具的执行实现是进程内 Rust 函数，重写它们是纯成本无收益；R2 不重写执行，而把 permission 判定、usage 账本、recovery 分类、effect 生命周期从 legacy 内联控制流毕业内核。non-graduated 工具在 kernel turn 中对模型呈现 typed unsupported 错误反馈——这是 owner 可见、文档明示的能力边界，不是隐藏降级。
3. **R1 的全部纪律原样继承**：pure decider/单 writer/同事务/commit latency 闸/append-only/崩溃不盲重放。R2 新增的全部复杂度必须过同一闸门——任何一面过不了，停止点关闭，回退裁决而非强行推进。

范围切割结论：R2 交付「真实 provider + fs 工具族 + 保守 bash + usage 原生账本 + cancel/lease expiry/stream checkpoint + 迁移 epoch + fallback 路由」的 kernel 模式，可在真实项目上逐项目开启；MCP/desktop/browser/ACP/hooks/search 仍 legacy-only，进 R4 视野。

## 1. 引言：R1 证据下的假设重估

rearch-design §12（原 §11 编号）假设一原文：事件内核的复杂度搬家是否值得——「工程师一次 walkthrough 能解释命令流」是成立条件。R1 证据下重新评估：

**已证实的部分**：commit latency 不仅达标而且余量 20 倍（release aggregate p95 0.479ms vs 闸 10ms，max 4.522ms 无长尾爆炸；notes/r1-p5-latency-artifact.json）。「单 writer+BEGIN IMMEDIATE 会成为新瓶颈」这一反方预言被证伪。golden parity 零豁免空 diff、crash 11/11、stale completion loser 机制在矩阵倒逼下抓出真实现 bug——显式状态机确实把隐式控制流的暗面逼到了明处。

**未证实、且 R2 必须正面计价的部分**：walkthrough 可解释性。R1 实施产出 kernel/ 模块 10,658 行（含测试与 fixture），其中 decider.rs/writer.rs/runtime.rs 是治理语义本体。诚实评估：(a) 复杂度确实是搬家不是消灭——R1 验收报告自己的措辞是「显式状态机使非法跃迁可机检」，从未声称行数减少；(b) walkthrough 测试从未被实施——没有任何一位未参与编写的工程师做过计时解释实验；(c) R2 引入真实 provider/stream/cancel/usage 后，命令种类约翻倍，可解释性风险单调上升。

因此本规格把 walkthrough 测试制度化为 R2 验收闸（§10.6）：一名未参与 R1/R2 编写的工程师，在只读 spec+decider.rs+writer.rs 的条件下，90 分钟内独立正确回答 8 个命令流追问（含 2 个对抗陷阱题）。答对 <7/8 即闸红——不是装饰性验收，而是「内核复杂度是否已越过了人能维护的边界」的证伪手段。若红，停止扩张、回头简化，这正是 rearch-design §2.1 裁决推理链第 4 条预留的收回通道。

**R1 验收依赖性声明**（纪律：不得假设 R1 验收必然全绿）：本规格撰写时独立验收在途。若验收出 blocker，本规格的修订吸收点在 §3（范围切割）与 §10（分包）——所有 R2 设计元素以 R1 机制的语义合同为输入，不以 R1 实现的具体行数为输入；机制级 blocker（如单 writer 或 pure decider 被推翻）会触发本规格重写而非修补，届时停止派工。

## 2. 输入事实与裁决边界

### 2.1 直接输入

- rearch-design §2/§3/§4.2 R2 行：internal substrate 切换、legacy fallback 保留一个发布窗口、全回归墙/迁移/usage parity/recovery matrix 通过。
- R1-SPEC v1.2 + notes/r1-final-conformance.md：R1 机制的实证合同与未覆盖清单。
- R0-A：IPC 传输层主导（宿主 <1ms vs 往返 25-232ms）；wait_policy 注入为第一杠杆；measure.rs 已随 R1-P0 移植（KIND_KERNEL 词表扩展）。
- R0-D 不变量册：形态转换 24 条中 R2 触及部分逐条挂接（§11）。
- REV1 预警：strangler 期门禁墙钟不降反升——双路径并存期测试成本必须计价（§4.4）。
- legacy 现实接缝（main 实查）：`ProviderError::WithUsage` 使已收 usage 在传输失败后存活（provider.rs reliability 13）；`StreamDelta::Text/Thinking` 两型 + sink 返回 false 叫停的唯一反压通道（票 04）→ `ProviderError::Interrupted`；`model_failure.rs` MR-02/MR-06 有界瞬时重试——仅 `Transport` cause 可重试、时间窗内有界、wait policy 注入缝已存在；`usage.rs::request_with_admission` 的预算预占形状（price 表+tiktoken 估计+output limit+BEGIN IMMEDIATE 预占）；`ApprovalMode::Restricted/Assisted` 分层。

### 2.2 本规格裁决，不留待实现期自由发挥

1. turn 级路由与 turn ownership freeze 的精确语义（§4）。
2. 真实 provider substrate 的 worker/adapter 边界与 partial stream 分类（§3.1、§5.1）。
3. usage 原生账本形状（§3.2）与 in-turn 有界重试的 kernel 语义（§3.1.4）。
4. permission 毕业阶梯与破口防线（§3.3）。
5. stream/cancel/lease expiry 三面内核语义（§5）。
6. migration epoch 与历史 import 规则（§6）。
7. 0091+ schema 演进纪律（§7）。
8. golden parity 演进为协议级 mock server 的机制（§8）。
9. 分包与验收闸（§10）。

### 2.3 本规格明确不裁决

- UI/IPC 形态改版（R2 只保证 UI 经读模型不失明；UI 架构演进是 rearch-design 边缘面）。
- MCP/desktop/browser/ACP substrate 的内核语义（R4）。
- stage/PM/orchestra 治理编排上内核（R3）。
- async runtime 引入与否（rearch-design §2.5 已裁决 v1 不引 Tokio；R2 实测若撞线程扇出上限，作为独立裁决回报，不擅自引入）。

## 3. R2 范围精确切割

### 3.1 真实 provider substrate 进 EffectWorker

#### 3.1.1 adapter 边界

- kernel 内核永远只说 normalized 事实语言：`ChatResponse`/`ProviderError` 的 typed 分类，不见 HTTP/SSE/JSON 协议细节。
- 协议适配层整体位于 `ModelEffectWorker` 内部：复用 legacy `HttpProvider`+codec（Anthropic/OpenAI/Gemini）**原实现原行为**，不重写。worker 是 adapter 宿主；adapter 的每一行协议代码都不进内核 crate 的 decider/writer 可见面。
- `ChatRequest` 仍只有 `model_slot/messages/tools/search_route` 四面（REV1 机验）；R2 不新增隐藏字段。max_tokens/temperature 等若属 provider codec 内部常量，留在 adapter；若需 per-model 参数化，必须先进 frozen resolution 成为可审计事实——禁止 worker 从环境/配置文件偷读未冻结参数。
- 凭证解析（`MissingCredential/CredentialStore`）发生在 worker 侧 lease 之后；缺失即 typed completion observation，decider 归类 terminal failure，turn 进 terminal(failed) 而非静默卡住。credential 明文永不入 kernel facts——只有 typed error class。

#### 3.1.2 partial stream 与 WithUsage 分类

真实流与 scripted 的本质差异：响应不是原子 pop，连接可以死在任何字节偏移。分类规则（decider 纯函数，输入是 worker completion observation）：

| 观察 | 分类 | usage |
| --- | --- | --- |
| terminal `ChatResponse` 完整到达 | succeeded | settle 自 response.usage |
| `ProviderError` 且从未收到任何 SSE data 字节 | failed（typed failure_code） | settle 自 `WithUsage` evidence（有则）否则 unknown/零 |
| `ProviderError` 且已收到部分字节（stream 中途死） | failed（typed failure_code）+ partial checkpoint facts 已落 | settle 自 `WithUsage` evidence；`WithUsage` 缺席时 token/cost `NULL`+known flags false——**不得**因为「可能已计费」编造成有，也不得清零 |
| sink 叫停 `Interrupted` | interrupted（cancel 语义见 §5.2） | 同上 |

- `failure_code` 词表原样继承 legacy `model_failure.rs`：`quota/configuration/invalid_response/authentication/rate_limited/provider_unavailable/request_rejected/transport/missing_credential/credential_store/budget_unavailable/interrupted/deadline/provider_error`——这是 model-visible/UI remedy 的既有词汇，内核不新造同义词。
- 中途死的服务器侧已生成与否**不可知**这一事实不需要单独 outcome_unknown 分类——effect 的业务结局（没拿到可用响应）是确定的 failed；不可知的是供应商计费面，该不可知性由 usage known flags 承载，不由 effect outcome 承载。这是与 R1 crash-after-pop（进程死亡、结果彻底无人目击）的明确分界：那里 outcome_unknown 是因为没人知道 response 内容；这里 worker 活着目击了 transport death，失败本身是确定事实。

#### 3.1.3 模型请求的服务器侧幂等

真实 provider 无 idempotency key 通道（Anthropic/OpenAI chat 协议均无）。kernel 的 exactly-once 因此仍只靠 start witness+attempt lineage，不得伪装协议级去重。in-turn 有界重试（下条）与 recovery 显式 retry 都是**owner/legacy 政策知情承担的重发**，每次重发独立 reservation 独立计费事实——账本诚实优先于省钱幻觉。

#### 3.1.4 in-turn 有界瞬时重试（毕业 legacy MR-02/MR-06）

legacy `bounded_attempt` 语义移植为 decider 纯函数：

- 仅 `failure_code=transport`（即 `ProviderError::retryable()`，cause=Transport）触发 in-turn retry；其余 failure code 一律 terminal。
- retry = 同一 logical effect 下新 `attempt_no+1`（沿用 R1 attempt lineage 机制），**不是** recovery 语义、不需 owner 介入；上限继承 legacy 时间窗有界（window 常数随 frozen resolution 冻结进 turn，wait policy 注入缝保留——测试可用注入政策缩短，真实运行不睡长于窗）。
- 每个 attempt 独立 usage reservation；失败 attempt 按 §3.1.2 settle。
- 崩于 retry 窗口内按普通 crash 语义恢复——窗口墙钟不进持久事实，恢复后不补偿性重试（attempt 若已 started 则 outcome_unknown，未 started 则 re-dispatch 自然构成重试）。这条与 R1「outcome_unknown 不自动 retry」不冲突：crash recovery 盲重放仍禁止；in-turn retry 是 worker 活着时的 live 政策。
- **可重试集的显式化（R2-REV N6）**：机验确认 legacy `cause()` 对 `WithUsage`/`HttpStatus` 透传——`WithUsage(Transport)` 因此满足 `retryable()`，即**已携带 usage evidence 的 transport failure 仍在可重试集**。语义写死：此类重试产生的是第二次独立生成的响应（第一次可能已被供应商处理），财务上由独立 reservation+独立 settle 诚实入账（spec 账本诚实优先原则已覆盖）；这是 legacy 继承行为不是新破口，但 kernel 实现不得「优化」成不重试——那会与 legacy 产生行为分歧；也不得把带 usage evidence 的 failure 当 outcome_unknown 处理——worker 活着目击 transport death 是确定 failed（§3.1.2）。

### 3.2 usage 原生接入形状

R1 只有 reservation 骨架（estimate 允许 NULL）；R2 把 legacy `request_with_admission` 的完整语义毕业内核 UsageDecider：

1. **reserve**（lease transaction 同事务，沿用 R1 机制）：`estimated_prompt_tokens` 现在是真估计——tiktoken cl100k 对 canonical request input 编码 + output_token_limit 作为 completion 上界，与 legacy `reservation_input` 同一算法。算法本体必须是纯函数进 decider 可用面（tokenizer 是 deterministic pure，无 I/O，合规）；`reserved_mc` 由 frozen price 表计算，price 缺席时 `cost_known=false`/NULL 不编造。
2. **budget admission**：reserve 前 decider 检查预算投影（outstanding reservations + settled cost 对预算上限）；超预算即 typed `BudgetUnavailable`，effect 不 lease，turn 按 legacy 同语义进 terminal(failed, budget_unavailable) 或等待——**与 legacy 行为分歧点必须明示**：legacy 是请求边界即时拒绝；kernel 是 admission 决策。预算上限、price 表都属 frozen resolution；预算配置变更只影响下一 turn。**预算投影的完整定义（R2-REV-DELTA 残余一联动，R2-ACCEPT-1 双计修正）**：kernel 预算投影=epoch baseline+kernel 时代 facts+**accounting union 的 legacy 侧**（§4.1）——decider 从 snapshot 算 fast path，writer 在 BEGIN IMMEDIATE 事务内重读 live union 做权威复核后才写 reservation fact，跨 runtime cap 判定因此原子相干无重叠窗口。**决策输入事实化（v1.7 delta，replay 审计入场券）**：writer 复核所用的环境输入快照（spent/in_flight union 四元+cap 配置输入）必须随批事实化——rejection 侧既有载荷如此，**admission 通过侧同样强制**（v1.6 前缺口：cap 违规形状「不该过的过了」恰落无证据侧，且 legacy usage 行随时序 mutate 使决策时刻 union 状态事后不可重建）。原则形态：凡决策依赖事件 payload 之外的环境输入，输入快照随批事实化，否决与放行同律；凡新引入的环境依赖决策，实施评审以此句为闸。**双记分治（精确分划）**：union 的 legacy 侧查询必须带 epoch 水线——`rowid > epoch_usage_rowid_high_water AND NOT kernel-sourced`，pre-epoch 行由 baseline 独占、post-epoch 行由 union 独占、kernel 行由 kernel facts 独占，每行消费在任一 gate 恰好计一次（完整性不变量，SQL 审计+proptest 靶点）。epoch 静窗前置（§6）保证 pre-epoch 行在 import 时刻全部 terminal，baseline 因此对历史面是**终局性**数字——不存在「pre-epoch in-flight 行 settle 漂移两边都漏」的残余洞。**裁决推理链（公开）**：(1) 前提核实成立——v1.4/v1.5 的 union 定义确含 pre-epoch 行，与 baseline 叠加即双计，复审挖的是真未爆弹。(2) 候选 (b)（baseline 只 import outstanding 不含 settled 历史）否决：settled 历史是消费主体，baseline 只装 outstanding 等于把历史面也推给 union——union 照样要覆盖 pre-epoch 行，分划问题原样保留还 invert 了 baseline 的自然语义（时点终局快照），且 C2 已裁决的 unknown/reservation 方向规则在 outstanding-only baseline 下无处安放。(3) 裸 (a)（水线排除）有一个洞：pre-epoch 创建但 epoch 后才 settle 的 in-flight 行——baseline 快照只冻结了其 reservation 估计，union 按创建水线又排除它们，settle 漂移两边都漏；洞小（epoch 时刻在飞行屈指可数）但结构不干净。(4) 静窗前置把洞关死而不是接受它：pending 行生命周期是秒级模型 HTTP 而非小时级挂起，静窗频繁且每项目一生只等一次，代价与收益完全不成比例地偏向关闭。
3. **settle**：winner completion 同事务；usage 来源优先级 terminal response.usage > `WithUsage` evidence > unknown。unknown 永远 NULL+flags，不为 0。`observed_model` 与 slot 不符时 `model_conflict` flag 继承 legacy 词表。**loser 的钱（R2-REV-DELTA 残余二裁决）**：expiry 竞态/cancel 路径的 loser completion 若携带 `WithUsage` evidence，**照常 settle 入账**——settle 是金钱事实不是胜负名次；`effect_completion_rejected` 仅约束状态机面（不得覆盖 winner、不得复活 turn），不约束会计面。不入账=真实消费退出预算投影=超收方向，违反账本诚实中央原则。loser settle 在 loser rejection 的同事务或紧随的独立 command transaction 落 `usage_settled` fact（引用 loser attempt id，lineage 明示 loser 身份）；同一 attempt 至多一次 settle（winner 路径已 settle 的不会再成 loser——winner/loser 互斥由单 winner 不变量保证）。**与 N4 cancelling lease 收紧的交互写明**：收紧放大 loser 频率是刻意选择（owner 主动取消的体验优先），loser 入账兜底使放大不产生会计泄漏——频率升高的代价被如实记账而非隐藏，设计自洽。
4. **void**：维持 R1 纪律——只有证明未 start/未 I/O 的 attempt 可 void；任何 started attempt 的失败/unknown/abandon 都 settle explicit unknown。in-turn retry 的旧 attempt 是 failed-with-settlement 不是 void。
5. **不进入 R2**：`record_tools` 的 tool-output token heuristic（沿 R1 排除）、search outcome 记账、agent-reported usage 进硬账本（INV 纪律永禁）。验收报告只能声称 model request ledger parity。

usage parity 验收定义：同一 cassette/golden 场景下 legacy/kernel 的 request ledger 逐行对拍——reserved/estimated/settled/unknown flags/attempt lineage，token 估计算法同一实现所以 byte-equal 是合理要求；价格表缺失场景的 unknownness 形状对拍。

### 3.3 permission 毕业路径

#### 3.3.1 毕业阶梯

| tier | 工具面 | 毕业内容 | 破口防线 |
| --- | --- | --- | --- |
| T1 | `fs_read` 全项目面 | 路径 canonicalize/symlink 逃逸/sensitive 词表/ownership 的窄判定毕业为 decider 纯函数 | proptest 对抗路径构造；与 legacy classifier 对拍 10k 随机用例 diff 为空 |
| T2 | `fs_write`/`fs_patch` | read-before-write activation evidence chain + writeguard manifest 语义的内核化 + `dont_escape_project` | 见 3.3.2 |
| T3 | `bash` | 保守子集：全部 foreground bash 一律 `RiskClass::Exec` 走 permission ask；执行复用 legacy seatbelt/bwrap funnel（sessions::sh_command 原路径）；**不毕业** shell-like 分类器、opaque 复合命令判定、safety net 豁免、background/持久 session | 见 3.3.3 |

明确不毕业（kernel turn 中 typed unsupported）：MCP 全部、desktop、browser、ACP、`fs_write` 系之外的 artifact write、search/websearch、hooks、skill 触发面。模型在 kernel turn 调用它们时收到 canonical `is_error=true` unsupported 反馈（固定文案模板，typed class `unsupported_in_r2`），turn 继续——模型可改用已毕业工具或说明做不到。这是 kernel mode 的显式能力边界，写进 feature flag 的 owner-facing 说明，不是隐藏行为。

#### 3.3.2 T2 毕业设计：activation evidence 与 writeguard 的内核化

这是 permission 毕业最硬的一环，legacy 语义链（main 实查 `writeguard.rs`）：capture 在授权前快照 target manifest（path/resolved/digest 三元组+排序去重），verify 在执行前同一 host lock 下重算比对，manifest 漂移即 WriteConflict fail-closed；注释纪律自述「false rejection 花一次重读，false acceptance 覆盖未审 owner 编辑」。内核化设计：

1. **activation fact**：`fs_read` 的 winner completion 同时写 `read_activation` fact（path canonical+digest+byte_len+read attempt id）。fs_write 的 permission 判定要求 target 存在未过期 activation——「过期」语义继承 legacy：同 path 在 activation 之后无任何 write completion（kernel 或外部不可知者）。
2. **manifest evidence 外置采集**：writeguard 的 digest 计算是文件 I/O，不能进 decider。capture/verify 两个时点都由 **worker/harness 在 command 外采集 evidence 作 payload 提交**（同 R1 ConfigureKernel evidence 模式）：`RequestPermission` 流程中 dispatcher 先派一个 read-only manifest-capture 子任务——它是 tool effect 的一部分不是独立 effect，evidence 进 `permission_requested` payload；winner 执行前 worker 重算 digest 作 verify evidence 附在 completion observation。decider 纯比对 expected vs actual；漂移即 typed `WriteConflict` 失败分类，execution 不发生。
3. **host write lock**：repository.lock 的 flock 协调是进程内执行细节，worker 复用 legacy `repository_lock_for_root` 原函数——它是执行面不是判定面，毕业豁免。跨进程 writer fencing 仍不声称（R1 继承）。
4. **外部编辑不可知**：owner 在 capture→verify 窗口外用编辑器改文件，kernel 与 legacy 一样只能靠 verify digest 漂移检测——语义等价，不需要超 legacy 保证。
5. 对拍靶点：构造 capture 后 owner 编辑/不编辑两路，legacy/kernel 的 WriteConflict/成功分支对拍；digest 算法、targets JSON 形状、排序去重 byte-exact。

「毕业即破口」总防线：每一 tier 的 classifier 与 legacy 实现跑**同一对抗用例库**（proptest 种子共享+10k 随机输入对拍 diff 为空）；凡 legacy 判定依赖 kernel 尚未建模的事实面（如 approval mode 的 Assisted 细分、remember shape 匹配、ownership glob），该输入域直接 fail-closed 到 ask 或 unsupported，绝不猜。毕业定义写在验收报告：不是「工具能跑」，是「该 tier 的不变量对拍全绿」。

**分歧登记处（R2-REV N3，认识论防线）**：对拍 oracle 是 legacy classifier 本身——若 legacy 对某输入域的判定本身错误（过宽），parity 空 diff 会把错误当真理固化进内核，对拍全绿还会给它颁发证书（REV7 已在 fusion 面抓出此类 legacy 词表盲区，非理论风险）。因此：对拍开发与运行期间发现的每处 legacy 可疑判定必须进**分歧登记处**（divergence registry，机器可读文件随包演进），逐条裁决「固化（legacy 有意行为，parity 保持）/修正并有意分歧（kernel 偏离 legacy 且登记理由+owner 可见）」；验收报告列登记处全表，空表也要明示「零分歧发现」。parity 是回归证据不是真理来源——对拍全绿证明的是一致不是正确。

#### 3.3.3 T3 bash 保守子集

- 分类：一律 `risk_exec_default_ask`——不移植 shell-like/只读启发式。后果是 kernel mode 下 bash 审批密度高于 legacy Assisted mode，这是明示的保守代价，owner 在 flag 说明中可见；分类器毕业留给后续（它是独立判定面，按 D12 需 proptest 属性测试先行）。
- 执行：worker 复用 legacy sandbox funnel——命令唯一出口仍经 seatbelt/bwrap wrap、网络默认关闭、Unavailable fail-closed。sandbox 是执行面豁免（同 flock），但 sandbox profile 输入、exit code/stdout/stderr 的 canonical 化进 completion observation 必须内核化词表。
- 进程死亡不可判定性：bash effect started 后进程崩溃，child 可能已脱离——outcome_unknown 一律，不得因为「shell 像只读」自动重试（R1 继承，rearch-design §4.1 词）。confirm_observed 对 bash unsupported（无通用 reconcile evidence）；owner 只有 retry/abandon。
- background/持久 terminal session 不进 R2——它们是独立生命周期面，kernel turn 中 unsupported。

#### 3.3.4 permission resolution 语义扩展

R2 毕业 scope：`approve_once`/`deny`（R1 继承）+ `remember_shape`。remember 写入 **kernel 原生** permission rule facts（kernel 自己的事实表，规则匹配是 decider 纯函数）；migration epoch 时 legacy rules 一次性 import（§6）。共存期 legacy turn 用 legacy rules、kernel turn 用 kernel rules+import 快照——两套规则在 epoch 后分叉是**有意语义**，必须在 flag 说明中告诉 owner：kernel 时代 remember 的规则不回写 legacy（切回 legacy 后那些 remember 不存在）。这是双写纪律下唯一诚实的形状；反向同步会制造循环一致性问题，明确否决。

### 3.4 明确排除面（R2 不做）

| 排除 | 理由 | 去哪 |
| --- | --- | --- |
| MCP/desktop/browser/ACP substrate | 各需独立 effect 协议设计（session 态/像素不可证/半响应） | R4 |
| stage/PM/orchestra/reviewer | 治理编排上内核是独立阶段 | R3；reviewer 在内核 turn 继续缺席（同 R1 隔离纪律——kernel mode 没有 reviewer，这是与 legacy 的明示语义差，写进 flag 说明） |
| hooks/skills/compression/steering/search | 额外模型调用与副作用面 | 后续独立批次 |
| background bash/持久 session | 独立生命周期 | 后续 |
| UI 架构改版 | 边缘面 | rearch-design 边缘演进 |
| 多项目并行 writer 分离 | R2 单项目内核先行；全局 scheduler 是 R3 面 | R3 |

reviewer 缺席需要一句加重：legacy reviewer 是安全判定面，kernel mode 下它的缺席意味着 ask 全部直达 owner。这在 Restricted 模式等价（reviewer 本就不是 owner 批准的替代），但 owner 必须知情——flag 说明显式列出「kernel mode 当前无 reviewer 预审」。

### 3.5 R1 验收硬化项吸收（R1 独立验收 PASS with concerns 的规格级输入）

1. **case0 self-parity 次序必须是结构强制，不是纪律约定。** R1 实现靠测试名字典序+串行纪律，并行 harness 下 cross-parity 可与 case0 并发执行——控制组红时 cross-parity 结果不可解释却已被消费。R2 裁决：**单一 orchestrating test**——case0 与全部 cross-parity 用例在同一个测试进程的控制流内串行编排，case0 非空 diff 时 orchestrator 直接 fail 且不执行任何 cross-parity（不是 skip 标记而是根本不跑）；harness 内部并行化只允许发生在 case0 绿之后的 cross-parity 之间。被否决的替代：显式 harness barrier——barrier 仍是可误用的约定（新用例忘挂 barrier 即破），orchestrating test 把依赖关系编码进控制流本身，误用在结构上不可能。
2. **comparator diff artifact 的 forensic provenance 机检化。** R1-SPEC §5.4 原要求（第一处 mismatch 的 JSON path、双边 normalized value、原始出处表/行或 event seq、artifact 落 test temp dir）在 R1 实现只兑现了红绿正确而 provenance 不足。R2 裁决：diff artifact 输出为 schema 化 JSON（`hexagon.r2-golden-diff/v1`：`json_path`、`legacy_value`、`kernel_value`、`legacy_provenance{table,rowid或event_seq}`、`kernel_provenance{table,rowid或event_seq}`、`first_mismatch_ordinal`），且 harness 带 artifact schema 自验测试——人为制造一个 mismatch，断言 artifact 六字段全非空。红绿有效但 forensic 不足的 comparator 在派工节奏下必然退化成「看 diff 猜原因」，豁免清单腐蚀通道（R1-REV concern 1 的论证）由此进入。
3. **INV-A1 裁决：lease decider 显式授权 witness，否决降措辞。** R1 实现的 lease decider 实际接受 `kernel_effects.state=pending` 作为可 lease 条件，授权前置是由状态机上游不变式隐含保证的——终审措辞「lease decider 只读 effect_authorized 投影」过度精确。裁决不降措辞而升实现，理由：INV-A1 是内核中央安全不变量，必须在**最后一道闸**（lease 决策点）自我执行，而不是依赖上游状态机正确性的传递论证——状态机不变式是证据，闸本身是执行；两者的事故半径不同（上游一个 bug 在隐含方案下直接击穿授权前置，在显式 witness 方案下被 lease 闸接住 fail-closed）。成本微不足道：snapshot 本已携带投影，lease decider 对 permissioned effect 独立核验 `effect_authorized` fact 存在且 event seq < lease seq 是纯函数几行。R2 全部 permissioned effect（T2/T3 毕业面）按此执行；R1-SPEC §8.1 继承的 proptest 靶点措辞同步硬化为「lease seq 前必须存在匹配 effect_authorized seq」的**独立查询**而非状态推断。R1 实现的对应修正是 implementation conformance follow-up——PM 已裁决归口：**排入 R2-P0 前置，写入 R2-P0 任务书首行**（同一内核代码单作者连续性；shadow 实现即将被 R2 演进，单独维护线是虚耗）。R2-REV N2 指出该修正不得悬空——归口裁决已闭环此项，spec 作者无异议，注记即可。

## 4. legacy fallback 共存形态（R2 最难设计题）

### 4.1 切换闸：turn 级单主路由

- `kernel_runtime_modes` 词表扩展：`off`/`shadow_fixture`（R1 保留，仍 test-only）/`internal_kernel`。row absent=off 继承 INV-A11。
- **路由粒度=turn**：SubmitTurn 等效入口在 admission 时刻读 mode 决定 owner runtime；turn 终身绑定，mid-turn 切开关只影响下一 turn（turn ownership freeze）。kernel 内部这自然成立（frozen resolution）；legacy 侧需要一条等价的 entry-point 分流——这是 R2 对 legacy 唯一的侵入式改动面，必须 additive：分流函数读 mode，internal_kernel 时构造 kernel runtime 路径，否则原路。不得重构 legacy turn 本体。
- **预算相干性=统一账本，不是 turn 互斥（R2-REV-DELTA 残余一裁决，v1.3 项目级互斥设计作废）**。裁决推理链公开：(1) v1.3 的互斥把 turn 存活当冲突单位是范畴错误——legacy 多 agent 本来就在同一项目并行跑多 turn（多 agent 编排是 hexagon 核心产品形态），票 12 cap 从来不是 enforcing 在 turn 互斥上而是 enforcing 在 admission 记账上；项目级互斥使 kernel 用户 turn 在 permission_wait 挂起数小时期间全部治理 turn typed 拒绝——治理编排 R2 永远 legacy-only，多 agent 项目的 kernel 模式因此运维不可行，这比裂脑更致命因为它否定产品形态本身。(2) 豁免治理 turn 同样不可接受——裂脑经治理通道常态成立，不需 owner flip-flop。两种读法都破证明前提错了：该拆的不是 turn 类而是**问题本身**。(3) 治理与用户 turn 的预算归属在 legacy 就是同一项目账本同一 cap（机验：`request_with_admission` 全仓唯一调用点 turn.rs:580，orchestra/stage/PM 全走同一闸）——分开核算会改变 owner 可见的预算语义，不是 R2 该夹带的产品裁决。因此正确解是**统一记账**：accounting union =（legacy usage 表**epoch 水线后**非 kernel 来源行）∪（kernel usage 投影行），两侧 admission gate 都读这个 union——kernel 侧由 writer 读自身投影+只读跨读 legacy usage 表（R1「只读静态配置」纪律在 R2 的显式扩展，限会计面，验收报告声明）；legacy 侧 `request_with_admission` 预算计算 additive 增加 kernel 投影只读 union（第二处侵入面扩展，仍 additive）。**防双计纪律**：exporter 翻译进 legacy 表的 kernel 来源 usage 行只服务 UI 显示连续性，**永远不进 accounting union**——会计查询按标记排除之。(4) 跨 runtime TOCTOU 的严肃关闭：decider 从 snapshot 算预算（fast path），但**writer 在 BEGIN IMMEDIATE 事务内做权威复核**——重读 live union 验证 cap 不变式后才写 reservation fact；这与 R1 事务内版本复核同构，不违 decider 纯性（复核是 writer 行为）。kernel writer tx 与 legacy admission tx 在同一 SQLite 写锁上串行，两侧「查-写」各自原子 ⇒ 跨 runtime admitting 在 cap 边界无重叠窗口。(5) 为什么这不被 C1 复审对 union 的否决覆盖：当时否决的是「legacy operational 读 kernel 行作操作对象」的反向通道；会计 union 是只读观察，kernel 行永不成为 legacy 状态机的操作对象（那是 C3 扫描闸防的事）——机验实证 `recover_requests` 这类 operational scan 存在误分类通道（无锁文件+reserved=0 → mark unknown），kernel 行必须凭标记排除，扫描闸正是 enforcement。(6) export lag 不影响会计严格性：union 直读两物理源不经过 exporter 翻译。
- **per-agent 串行（互斥的正确粒度）**：项目级互斥作废后唯一真实的跨 runtime 冲突是同一 agent 在两侧各起一个 turn。funnel 收缩为 per-agent 检查：kernel-routed admission 要求该 agent 无 in-flight legacy activation/turn，反之亦然，违者 typed `inflight_turn_exists`；permission_wait 中挂起的 turn 仍持有该 agent（与 legacy activation 纪律一致——挂起不释放所有权）。per-agent 串行对单实例进程内 funnel 的锁与检查与 v1.3 同机制，只是粒度从项目降到 agent。flip-flop 不再产生互斥拒绝：账本统一后任意交错都相干，turn ownership freeze 不变。
- 项目级 flag 就是 `kernel_runtime_modes` 本身（per-project keyed）；不设会话级/全局级第二开关——多开关的路由歧义（项目 on+会话 off 谁赢）是 complexity trap，单源真相。
- runtime 生命周期：kernel runtime per-project 懒起，首个 kernel-routed turn admission 时启动；项目关闭或 fallback 后 runtime 可停，但 in-flight kernel turn 必须 drain 或按 crash 语义恢复——停 runtime 不等于杀 turn，turn 事实在 SQLite，重启后 ScanRecovery 继续。
- 「默认路径走新内核」的操作化（rearch-design §4.2 R2 验收口径）：必须区分两层——(a) **机制就绪**是 R2 验收对象：mode 切到 internal_kernel 的项目其全部新 turn 默认走 kernel，legacy 仅作 fallback 存在；这是 per-project 的默认翻转，验收闸全绿即算机制达成。(b) **发布翻转**是 owner 产品裁决：全项目/新项目的默认 mode 从 off 改为 internal_kernel，属于发布窗口决策，本规格不预设其结果——但 R2 交付物必须包含使该翻翻转成为可能的全套机制与证据（P6 终审 conformance 报告就是供该裁决的输入）。一个发布窗口内 fallback 保留的含义：任何项目随时可切回 off 且语义连续（§6 回退不可逆点：无）。

### 4.2 fallback 触发条件

1. **owner 手动**：随时可切回 off——这是「保留一个发布窗口」的产品裁决落地。
2. **kernel runtime admission 失败**（runtime init 失败/configure precondition 失败）：turn 不进 kernel，typed rejection surfacing 给 owner；**不自动 silent fallback**——自动改路由会把内核故障藏进 legacy 成功里，测量与信任双造假。owner 看到明确错误后自行决定切回。
3. **kernel turn 失败不传染**：单个 kernel turn terminal(failed) 不触发路由变化；只有 owner 显式动作改路由。
4. 明确的非目标：自动健康检测自动 fallback。理由：健康判据本身是未裁决产品语义，且自动切换在 in-flight 差异场景制造不可预期行为。一个发布窗口内靠 owner 手动+错误显式化足够。
5. **幽灵预占（R2-REV-DELTA2 concern 裁决）**：场景——fallback 后 owner 永不再开 kernel runtime 是完全合法结局，但 runtime 死亡瞬间 started/leased effect 的 outstanding reservation 无人 terminalize（drain/ScanRecovery/ExpireLeaseScan 都要 runtime 活着）；union 记账前这只污染 kernel 自己视图，union 后**永久膨胀 legacy admission 消费额**——owner 回到纯 legacy 世界背着永远还不清的幽灵预占，假拒绝跟随项目终身。裁决链：
   - **terminalize 责任恒定归 kernel runtime**——它是 kernel facts 唯一合法写者，任何让 legacy 侧直接改 kernel 投影或假装事实变质的方案都否决；staleness decay 具体否决理由：事实不随墙钟变质，预占行要么真花了钱要么没花，时间不能证明方向（与复审者事实洁癖一致）。
   - **证据形态**：与正常恢复完全同构的 ScanRecovery 分类事实——started 无 winner → outcome_unknown+explicit unknown settle；leased 未 start → supersede+usage_voided（start witness 缺席+worker 契约，证据充分）。幽灵场景没有任何新语义，缺的只是触发。
   - **三层触发机制**：(a) 自然层——kernel in-flight drain 到零后 runtime 停止流程**强制执行最终 ScanRecovery** 再退出，并写 `kernel_runtime_stopped` fact（这是 runtime 死活的最强证据形态，也是会计展示面区分活跃/残留的依据）；(b) flip 层——owner 切 off 时若 kernel in-flight 已空（纯残留场景），flip 流程自动做一次 boot-scan-shutdown 维护扫描，一次性 terminalize 残留；in-flight 非空则不做（turn 终身 kernel-owned 继续跑，runtime 本来就要活着服务它们）；(c) owner 显式层——legacy 侧 budget/usage 面提供「reconcile kernel residues」维护动作：按需 boot kernel runtime 跑 ScanRecovery 后关闭——**不需要翻 mode、不产生新 turn、不改变路由**，是维护操作不是 routing 变更；这是 owner 永不回归场景下的最终责任出口。
   - **owner 行动前的计入方向**：幽灵预占在 union 里**照常全额计入**——这是有意选择不是疏漏：放松计入是超收方向（钱），全额计入的代价是假拒绝（烦）——且假拒绝正是驱动 owner 做 reconcile 的激励，设计自愈合。对应义务：会计展示面必须把幽灵残留与活跃预占**分开显示**（kernel runtime 状态+pending 时长+reconcile 入口同屏），使烦恼可诊断而不是糊涂账——展示是缓解，计入方向不变。
   - 范围收窄说明：permission_wait/recovery_wait 中冻结的 turn 本身不持有 outstanding reservation（write effect 未 lease、model effect 已 settle），幽灵只来自 runtime 死亡瞬间 started/leased 的 effect——这限制了问题量级，也使 reconcile 扫描的分类表无需新增行。

### 4.3 双写期一致性责任：projection exporter

唯一双写方向：kernel facts → legacy 形状读模型行。设计：

- **exporter 写 legacy `messages`/`events` 等 UI/上下文消费表**，行内容 faithful 复刻 legacy 形状，append-only，标记 kernel 来源（来源列或可判别 id 前缀——具体列在 P5 设计冻结，原则是不改 legacy schema 语义、可过滤）。
- 用途有二，缺一不可：(a) UI 连续性——UI 现读 legacy 表，kernel turn 期间不失明；(b) **上下文连续性**——切回 legacy 后下一个 legacy turn 从 legacy messages 组建上下文，kernel 时代的对话必须在场，否则切回即失忆。这条决定 exporter 不是 nice-to-have 而是路由架构的承重墙。
- **对 R1「kernel 永不写 legacy runtime tables」纪律的显式修订**：该纪律是 shadow 时代的正确形状（影子无权触碰真相）；R2 kernel 成为 runtime owner 后，legacy 表转型为集成读模型，exporter 写它们是**有意架构演进**而非纪律破坏。不变的是方向纪律（永不反向）与 operational 隔离（legacy operational 逻辑不操作 kernel 来源行）。此修订必须在验收报告显著位置声明，因为它是 R1 反向义务登记表的实质变更。
- 单向纪律：kernel 永不读 exporter 写的行（kernel 有自己的 normalized facts）；legacy operational 逻辑（resume/recovery/actions 状态机）**不得**把 kernel 来源行当操作对象——kernel turn 的 recovery 只归 kernel ScanRecovery。防混线机制（R2-REV C3 裁决，冻结为机检闸）：**check-arch 式静态扫描闸**——scripts/check-arch 同族检查扫 legacy operational 写/状态机路径的全部 SQL 命中点，凡未携带 kernel 来源排除谓词且未挂行内豁免标签（写明理由）即红；初始清单逐点列进验收，新增 legacy operational 查询（legacy 还有一个发布窗口的维护寿命）漏谓词时扫描闸变红——枚举完整性由机检背书而非人工记忆。被否决的替代：判别标记反转为默认不可见——legacy operational 查询直读物理表，不存在查询拦截层，「默认不可见」在不改写同一批查询点的前提下结构性不可能，改写成本与枚举面相同还多一层间接；故扫描闸是唯一诚实选项，方向仍是 fail-closed（漏谓词即红不是即放行）。**enumeration 形态（R2-REV-DELTA 残余四）**：扫描覆盖不止 SQL 字面量——运行时组装查询的 builder/helper 面（查询构造函数、动态 WHERE 拼接、表名参数化 helper）必须在 enumeration 内：P5 冻结时产出 builder 调用点清单+字面量命中点清单两类，builder 的谓词携带性在 builder 定义点审计（一处带过则全部调用点带过），无法用静态形态判定的动态拼装路径一律转人工审计名单且数量必须为零或可枚举小常数。
- 一致性责任切分：exporter 是 kernel commit 的 postcommit 消费者（同事务写 outbox 行，异步翻译落 legacy 表）。崩溃只可能丢 postcommit 翻译不丢 kernel 事实——恢复时 exporter 从 kernel events 重放补齐（投影永远可重建，rearch-design 词表纪律）。legacy 表出现而 kernel 表缺席的行在 kernel 时代不可能发生（方向不可逆）。
- 写者纪律（R2-REV N1 措辞修正）：互斥不变量（§4.1）使两 runtime 的 turn 不重叠，但 exporter 的 postcommit 翻译是异步的——flip-back 后 exporter 补齐写入可与新 legacy turn 写入并行落同表。这在机械上安全（WAL 序列化、两批行属不同 turn 互不干扰），但**行进入序不等于因果序**：exporter lag/重放补齐的行以乱序进入，rowid/时间序可与因果序倒置。消费方（UI 时间线、上下文组装）必须以行内时间戳/因果键排序，不得依赖 rowid 序——P5 验收含 UI 排序键假设审计。

### 4.4 REV1 strangler 墙钟预警的分包计价

REV1 预警原文精神：strangler 期门禁墙钟不降反升。R2 计价：

- golden/crash/parity 测试在双路径并存期确实双倍运行面——但 **R2 新增 kernel 测试不进 legacy 套件**，legacy 现有套件不扩；增量集中在 kernel 套件与对拍 harness。
- 预算线：R2 结束时 `npm test` 总墙钟增长 ≤15%（相对 R1 合并后基线，同机测量），超线即停止点——迫使分包选择共享 fixture/并行化而非堆测试时长。measure.rs 墙钟锚进验收报告。
- walkthrough 闸（§10.6）与墙钟预算是同一枚硬币两面：strangler 成本不只 CI 分钟，还有人的理解成本。

## 5. stream/cancel/lease expiry 三面内核语义

### 5.1 stream checkpoint（MISS-REC-04 中间段毕业）

- 纪律继承：token delta 永不入 durable log；ephemeral bus 负责「人马上看见」。
- durable coarse checkpoint 三触发取先到（rearch-design §2.5）：稳定语义段边界（content block 完成）/累计约 4KB 未 checkpoint 文本/距上次 checkpoint 约 1s。终态必须落（R1 已有）。
- checkpoint 内容：block ordinal、text 累计 canonical bytes、thinking 文本分离、wall_ms。tool_use 增量不进 checkpoint/delta（legacy 纪律：拼装正确性归折叠器，UI 不见 partial tool_call）。
- worker 是 checkpoint 唯一来源：worker 在 stream 循环内按触发器发 `CommitStreamCheckpoint` command；此 command 高频——必须进 low lane、批量合并（writer 单事务可合并多个 pending checkpoint 为一 command batch，heartbeat 式无 domain event 的 projection 例外不适用：checkpoint 是业务事实必须落 `kernel_stream_checkpoints`+event）。写放大控制：4KB/1s 触发器保证上界约每秒一条；latency gate 扩展监测此 kind。
- 崩溃恢复语义：restart 后 partial checkpoints 是「已观察到哪」的证据，供 UI/owner 展示与 recovery 决策参考；**不构成** continuation 输入——模型请求不可断点续传，outcome 分类仍按 §3.1.2。checkpoint 的恢复价值是取证与透明，不是节省 token。
- Thinking delta 同样落 checkpoint（分字段）；citations/images 等 opaque block 面在 R2 若出现（模型自然返回），按终态 normalized content 落 base message fact，delta/checkpoint 只覆盖 text/thinking 两型。

### 5.2 cancel 内核语义（新语义，无 legacy oracle 不声称 parity）

- command `CancelTurn`，high lane（与 ResolvePermission 同级），actor owner。payload：turn_id、reason 可选。
- decider 纯状态机：
  - `model_effect_active`：写 cancel intent fact + turn 置 `cancelling`；worker 侧唯一反压通道是 StreamSink 返回 false（legacy 票 04 接缝）→ `ProviderError::Interrupted` 作为 completion observation 回灌 → terminal interrupted + usage settle。worker 不回 ack（死亡/未 lease）则走 lease expiry 路径，expiry 分类后 terminal interrupted——**cancel 不等 worker 死透才生效**：cancel intent 一旦 commit，后续任何 completion winner 都不能把 turn 复活为 succeeded，loser completion 照 R1 explicit rejected 纪律。**cancelling 态 lease 收紧（R2-REV N4 吸收）**：cancel 是 owner 主动作，死 worker 路径若等模型 lease 分钟级 expiry，体验劣于被动 stall——turn 进入 cancelling 后 in-flight effect 的 heartbeat 期望收紧为单独常数（P4 冻结，建议量级 10-15s）：heartbeat 缺席超时即按 expiry 分类，不等原 lease 全长。语义不变（expiry 仍是证据不是未发生证明、不自动重试），只是 terminal 延迟上界收敛；该常数随 frozen resolution 可测，fake clock 矩阵覆盖。
  - `permission_wait`：cancel 直接 terminal interrupted；pending permission 置 cancelled 终态不再可决；tail 本就没 prepare，无占位需求。
  - `tool_batch_active`：已 started tool effect 不可撤销——cancel 写 intent，在途 effect 跑完 winner/loser 照常入账，但后续 ordinal 不再 lease、不再发下一轮 model intent；全部在途 terminal 后 turn interrupted。未 started 的全部 not_started。bash 子进程 kill 语义：worker 收到 cancel notice 后可 SIGTERM 进程组（执行面细节），但 kernel 不把 kill 当事实证据——outcome 仍按 completion observation 分类。
  - `recovery_wait`：cancel 直接 terminal interrupted；open recovery item 转 resolved(cancelled)——owner 不再需要决策。
  - `terminal`：幂等返回原 receipt（command idempotency 纪律）。
- 明确不声称与 legacy cancel 行为 parity（legacy 无可对照 oracle，R1 裁决继承）；这是 kernel-mode 新语义，truthfulness 验收：事实链完整、无幻觉成功、usage 不丢。
- CancelTurn 不杀线程：worker 线程 death 唯一权威证据是 completion/heartbeat 缺席+lease expiry（rearch-design §2.3.1 纪律原样）。

### 5.3 lease expiry 时钟矩阵

- 语义继承 R1/rearch-design：expiry 是「worker 可能死了」的证据不是「effect 没发生」的证据；分类不对称性保持。
- R1 只立了字段没做矩阵，原因是无可控假时钟。R2 裁决：**runtime 时钟抽象**——lease liveness 判定全部经 `kernel::clock` 接缝（生产=CLOCK_REALTIME wall ms，测试=fake clock injection），时钟在 runtime/dispatcher 边界不进 decider（decider 纯性不破：scan command 的 scan_wall_ms 由 caller 盖）。
- `ExpireLeaseScan`（并入 ScanRecovery 或独立 command，P4 冻结）：分类表——leased+expired+heartbeat 超时+无 started witness ⇒ supersede+re-dispatch（安全，start 前无 I/O 契约）；started+expired+heartbeat 超时 ⇒ outcome_unknown（不自动 retry，R1 继承）；heartbeat 在窗内 ⇒ 不动，lease 延展纪律沿用 R1 heartbeat 词表。
-  mandatory 时钟矩阵（P4）：fake clock 注入——(a) heartbeat 断续后 expiry 分类时点精确；(b) 墙钟回跳（NTP 修正模拟）：expiry 判定必须单调稳健——判定依据 `last_heartbeat_wall_ms+lease_duration` 比较只用 scan 时刻快照，回跳最多造成不 expire（保守方向正确），前跳造成过早 expire 但 start-witness 契约保底；(c) expiry 与 completion winner 竞态：同事务 version 复核决定胜负，loser explicit fact。
- lease_duration_ms 是 runtime config 不是 per-effect 参数（R1 继承）；不同 substrate 不同 lease 时长（模型分钟级 vs bash 秒级）的需求若出现，以 frozen resolution per-effect-kind 配置进 P4 设计，不临时拉。

## 6. 迁移路径：epoch 与历史 import

1. **kernel epoch 定义**：项目首次 internal_kernel-routed turn 的 admission 即该项目的 epoch 事件。epoch 是事实不是配置——写 `kernel_epoch_committed` 类 fact（或 ConfigureKernel 变体，P5 冻结词表）。
2. **一次性 projection import**（epoch 同事务或紧随的独立 command，单事务原子）。**epoch 静窗前置（R2-ACCEPT-1 裁决）**：import 事务内原子检查项目**零 pending usage-bearing 行**——v1.9 明示：静窗面=原则（一切携带 usage 证据的 pending 行，凡其 post-epoch settle 会漂移进任何会计/证据面的都必须 terminal 于 epoch 前）+当前枚举（`usage` 表 pending 行与 `image_dispatches` 中 timing_key 非空的 pending 行）双写；**新表归队纪律**：未来新增任何 usage-bearing 表，静窗面枚举与 decider/writer 两侧检查必须同 PR 归队——两侧覆盖形状逐表一致本身是可机检不变量（本次不对称正是 decider 覆盖 image 而 writer 未镜像的两侧分叉）。有则 typed `epoch_quiet_window_required` 拒绝、不产生半 import，funnel/owner 稍后重试。可行性论证：pending 行只活在真实模型 HTTP 在飞期间（秒级），permission_wait 挂起不持有 pending usage 行（write 未 lease、model 已 settle）——静窗频繁出现且每项目一生只等一次；BEGIN IMMEDIATE 与 legacy admission tx 同锁串行使 check-and-import 无竞态。收益：pre-epoch 行在 import 时刻全部 terminal，baseline 成为历史面的终局数字，union 水线分划无漂移洞（§3.2）。病理行退路：zombie pending（lock 证据不可读、`recover_requests` 的 retain 分支）会阻塞静窗——**不做 silent workaround**（kernel 永不改 legacy 行），typed 错误须指明阻塞行，owner 处置路径是跑一次 legacy admission 触发 recover 清扫或人工介入；这是可见的稀有支持场景而非隐藏语义。epoch fact 携带 `epoch_usage_rowid_high_water`（import 时刻 usage 表 max rowid）——union 水线分划的持久证据；rowid 对 append-mostly usage 表单调（settle 是原地 UPDATE 不影响创建序），时间戳不作分划依据（墙钟不可靠）。
   - legacy `messages` 的会话历史 import 为 kernel base conversation facts——**形状是 normalized projection 不是伪造事件**（rearch-design §3.2：不把旧事件伪装成新粒度事件）。import 标记 `epoch_import` provenance，dynamic tail 当然不在其中。materialize 首个 kernel request 时 context 连续。
   - legacy permission rules 一次性 import 进 kernel rule facts（标记 import provenance）；此后两系分叉（§3.3.4）。
   - usage 历史**不 import** 进 kernel ledger——预算投影的基线如何处理是真实设计题：裁决=epoch 时项目预算消费基线快照为 `budget_baseline_mc` fact，kernel 预算投影=baseline+kernel 时代 settled/reserved；legacy 时代 usage 行不进 kernel 表但进基线数字。**unknown 历史的方向纪律（R2-REV C2 修订）**：按已 settle 口径计入会把 unknown 坍缩为下界——低估消费、高估余额、超收方向，违反 INV-B9「unknown 永远不得在数值上被当作零或有利方向坍缩」。修订后规则：baseline fact 携带 `baseline_cost_known` flag 与 `unknown_count`；凡历史含 unknown usage 的行，其计入额为该行的 **reservation 估计值**（`reserved_mc` 是宿主自己事前算出的预占上界，用它是证据优先于猜测），不是 settled 下界；全部 known 才 known=true。方向论证：reservation 估计计入偏保守方向（可能高估消费→false rejection，代价是 owner 调一次预算），下界坍缩是超收方向（代价是钱）——INV-B9 的不对称纪律选前者。`baseline_cost_known=false` 时 admission 语义写死：**照常放行**（不因历史不可知而永久锁死项目），但 turn facts 必须落 `budget_uncertain` 标记使不确定性在审查面可见；若 owner 配置了硬 cap 且基线按 reservation 计入后已超 cap，则照超 cap 语义拒绝——保守方向一刀切。**pre-13 历史行退路（R2-REV-DELTA 残余三）**：机验实证 reliability 13 之前的古老 usage 行 `reserved_mc=0`——按 reservation 计入对它们恰好坍缩回下界零。退路裁决：无 reservation 的 unknown 行按**保守定额**计入——定额常数在 epoch import 时冻结（建议量纲：当前 price 表下 max output token 档位的名义成本；price 缺失时用规格冻结的绝对上限常数），方向仍是高估型保守；不做逐行考古式重估——古老行的精度不可恢复，假精确不如诚实的保守定额，且定额常数进 epoch fact 可审计。
   - 不 import：events/tool_actions/pending_questions/activation ledger/writeguard manifests——它们是 legacy runtime operational 历史，kernel 从无操作需要。in-flight legacy turn 在 epoch 时必须已 terminal（见下）。
3. **共存并发语义（R2-REV-DELTA 残余一修订，v1.3 项目级互斥随之作废）**：项目级并发回正到 legacy 原形态——多 agent 多 turn 跨 runtime 并行是合法且必须的（治理 turn legacy-only 与用户 kernel turn 并存是 steady-state 不是过渡态）；预算相干由 §4.1 统一账本+writer 事务内权威复核保证，不靠互斥。跨 runtime 仅保留 per-agent 串行（§4.1）：同一 agent 不得两侧并发 turn。kernel turn 在 flight 终身 kernel-owned 至 terminal 不变；fallback 切回后新 legacy turn 无需等待 kernel turn drain——只要不同 agent 即可并行，同 agent 等串行释放。flag 说明写明的是 per-agent 等待语义而非项目级。
4. **切换身份**：turn id 跨 runtime 唯一性——kernel turn_id 有 `ktr_` 前缀天然可判别；legacy 行与 kernel 行在读模型共存时靠 exporter 来源标记区分（§4.3）。
5. **回退不可逆点**：无。fallback 后 kernel facts 原样保留（append-only 不擦除），再切回 kernel 时 ScanRecovery+投影重建即可继续——这要求 kernel runtime 对 epoch 重复进出自幂等（mode 切换不重置 epoch）。

## 7. schema 演进纪律（0091+）

- 迁移序号：0091 起归 R2（0090 属 R1，0080–0083 仍 fusion 保留）。每包一个迁移文件，序号在分包派工时冻结防碰撞。
- 演进纪律：只允许 additive——新表/新列（nullable 或带 default）/新词表值。R1 表结构的语义（UNIQUE/CHECK/trigger）不削弱；若必须变更，停止点回改本规格。
- 预期新增（设计冻结在对应包）：`kernel_permission_rules`（T 级毕业）、`kernel_stream_checkpoints` 扩展列或中间段词表、epoch/budget baseline facts 表或词表扩展、cancel 相关词表值（state CHECK 扩展——`cancelling` 等）。state 词表扩展是 CHECK constraint 变更，SQLite 中必须表重建或新表替代——这是 R2 schema 最敏感点：**裁决=新词表值用新列/新表表达，不重建 R1 表**（表重建在 append-only trigger 下是大手术）。设计冻结时优先考虑 additive 列表达状态细分。
- canonical JSON/digest/id 派生纪律全继承 R1 §4.2/§4.3。新 command/event kind 进集中词表登记+schema_version 纪律。

## 8. golden parity 在真实 provider 形态下的演进

scripted fingerprint 的继任者：**协议级 cassette mock server**。

1. 机制：本地 HTTP server 实现 Anthropic/OpenAI 两协议的 wire 形状（SSE streaming 按字节脚本播放），response cassette 是版本化声明式文件（headers/event 序/字节块/块间边界/可注入的截断点）。fingerprint=cassette canonical digest+协议版本+codec 版本。legacy 与 kernel 的真实 adapter 都走真 HTTP/SSE 代码路径打 mock——被测面因此包含 codec/折叠器/错误分类全链，而非 scripted 的内存结构。
2. 崩溃注入升级：cassette 可声明「第 N 字节后 TCP reset」——deterministic mid-stream death，倒逼 §3.1.2 partial 分类与 WithUsage settle 的对拍。进程级 crash 矩阵叠加协议级故障注入，两维正交。
3. 对拍语义继承 R1：canonical semantic fact stream、self-parity 控制组先行（case 0 纪律继承——legacy-vs-legacy 两跑 cassette 重放 diff 必须空——且按 §3.5.1 升级为单一 orchestrating test 结构强制）、豁免清单初始为空、diff 处置流程不变（diff artifact 按 §3.5.2 schema 化 forensic provenance）。streaming 时代的漂移面新增：checkpoint 的分段边界（4KB/1s 触发依赖墙钟）——裁决：checkpoint 触发在 golden harness 用 deterministic 注入（fake clock+固定字节序），分段边界 byte-exact 对拍；1s 触发器在 harness 中被 fake clock 控制为确定性。墙钟自由的运行环境不进 byte-exact 面。
4. 真实供应商 smoke：cassette parity 之外，每协议一条真实供应商 smoke（真人触发、非门禁、凭证自理）——证明 adapter 对真实服务的假设（SSE 形状/usage 位置/error 形状）不是 cassette 自证循环。结果进验收报告，不进 CI 门禁。
5. usage parity 对拍（§3.2）与 permission classifier 对拍（§3.3.2）复用同一 harness 基础设施。

## 9. 崩溃/恢复矩阵 R2 扩展

R1 11 行矩阵全继承（它们在 kernel 机制上仍然必须绿——回归不 retired）。R2 新增 mandatory：

| ID | 场景 | 必过断言 |
| --- | --- | --- |
| R2C-MIDSTREAM-DEATH | cassette 声明 mid-stream reset；worker 活着目击 | failed 分类+WithUsage settle 正确；partial checkpoint 全在场；in-turn retry 仅限 transport 类且窗口有界 |
| R2C-CRASH-MIDSTREAM | 进程死于 stream 中段（已落 n 条 checkpoint） | outcome_unknown、不自动重发；checkpoints 可取证展示；owner retry/abandon 语义同 R1 |
| R2C-CANCEL-STREAM | cancel intent commit 后 stream 中段 | sink 叫停→Interrupted→terminal+usage settle；后续 completion 不能复活 turn |
| R2C-CANCEL-PERMWAIT | permission_wait 中 cancel | permission 终态 cancelled；turn interrupted；不可再决 |
| R2C-EXPIRY-RACE | fake clock expiry 与 winner completion 竞态 | 单 winner；loser explicit fact；无双 lease 执行 |
| R2C-CLOCK-SKEW | 墙钟回跳/前跳注入 | 回跳不造成误 expire；前跳过早 expire 因 start-witness 契约无外部副作用重复 |
| R2C-EPOCH-INFLIGHT | in-flight legacy turn 存在时 kernel-routed admission（含首次 epoch 与 re-entry） | typed `inflight_turn_exists` rejection，无半 admission 状态 |
| R2C-EXPORTER-LAG | exporter 崩溃于 kernel commit 后翻译前 | 重启重放补齐；legacy 读模型行不重不漏（idempotent 翻译） |
| R2C-AGENT-SERIAL | 同一 agent 的 kernel turn 在飞（含 permission_wait 挂起）时提交该 agent 的 legacy turn | funnel typed `inflight_turn_exists` 拒绝；**不同 agent 的 legacy turn 同期可正常 admission**（项目级并发合法化断言）；agent 串行释放后 admission 成功 |
| R2C-GOV-PARALLEL | kernel 用户 turn **任意非终态**（permission_wait/tool_batch_active/model_effect_active/recovery_wait/cancelling 全持有态枚举）期间治理 turn（PM/stage/dispatch）持续运行 | 治理 turn 不被拒绝（steady-state 合法性）；两侧 admission 的 accounting union 一致（无双计无漏计，exported copies 不入 union 的查询审计） |
| R2C-FLIPFLOP-BUDGET | off→kernel→off→kernel flip-flop 并发消费 | 任意交错下两侧 cap 判定基于同一 union；writer 事务内权威复核与 legacy admission tx 序列化无重叠窗口；cap 语义不软化 |
| R2C-LOSER-SETTLE | expiry/cancel 竞态 loser 携 WithUsage evidence 到达 | loser usage 照常 settle 入账（引用 loser attempt id、lineage 明示）；状态机面 rejected 不复活；同 attempt 至多一次 settle |
| R2C-GHOST-RECONCILE | runtime 死亡后 owner 切 off 永不回归；残留 outstanding reservation | reconcile 维护动作 boot-scan-shutdown 后：started 残留 outcome_unknown+explicit unknown settle、未 start 残留 voided；union 消费额随事实 terminalize 收敛；全程无 mode 变更无新 turn |
| R2C-RUNTIME-STOP-SCAN | kernel in-flight drain 到零触发 runtime 停止 | 停止流程强制最终 ScanRecovery 先于退出；`kernel_runtime_stopped` fact 落账；停止后无 outstanding kernel reservation 处于可 terminalize 而未分类状态 |
| R2C-EPOCH-QUIET | epoch import 时存在 pending legacy usage 行 | typed `epoch_quiet_window_required` 拒绝，无半 import；静窗后重试成功；水线前后行在 union/baseline 的双侧查询审计恰好计一次 |
| R2C-UNION-PARTITION | pre/post-epoch legacy 行+kernel 行混合消费 | 两侧 gate 的 accounting 查询对同一消费行恰好计一次（无双计无漏计）；zombie pending 阻塞静窗时 typed 错误指明阻塞行 |
| R2C-ADMIT-SNAPSHOT | admission 通过（含 cap 边界擦过）与 rejection 两侧 | 两侧批事实均携带 union 输入快照；仅凭事实流（无 live 表）可重建 admission 决策输入并重判同结论——replay 重建测试，缺失即批次不绿 |
| R2C-MIXED-CAP | 项目内 flip-flop：kernel 消费后切回 legacy 起新 turn，cap 余额被 kernel 侧消耗逼近边界 | legacy admission 看见 kernel 投影消费——cap 边界处 legacy typed 拒绝而非超收放行；反向（legacy 消费后 kernel admission）对称已证；pre-epoch 项目 legacy 行为与 main 逐位相同（空表 SUM=0 回归） |

矩阵纪律继承 R1：subprocess 真重启、barrier/marker 禁 sleep、instrumentation 与业务事实分离。

## 10. 分包建议与验收闸

### 10.1 包划分

| 包 | 内容 | 停止点/验收 |
| --- | --- | --- |
| R2-P0 | 0091 schema 地基、cassette mock server harness、measure/时钟抽象接缝、epoch 词表 | mock server 能回放两协议 cassette；fake clock 注入缝实证；legacy 行为零变化（纯 additive） |
| R2-P1 | 真实 provider substrate：ModelEffectWorker 宿主 adapter、streaming checkpoint 全触发器、WithUsage/partial 分类、in-turn transport retry | text-only turn 对 cassette 全链绿；MIDSTREAM-DEATH/CRASH-MIDSTREAM 矩阵行绿；checkpoint 写放大在 latency 监测内 |
| R2-P2 | usage 原生：tiktoken reserve、budget admission、settle 优先链、void 纪律 | usage parity 对拍空 diff；budget_unavailable 路径 typed；proptest unknown 不为零 |
| R2-P3 | permission T1+T2 毕业：fs_read 全面、fs_write/fs_patch activation+writeguard 内核化、remember kernel 原生 | classifier 10k 对拍空 diff；WriteConflict 两路对拍；unsupported 工具反馈 typed |
| R2-P4 | T3 bash 保守子集+cancel+lease expiry 时钟矩阵 | bash ask-only 路径、sandbox funnel 复用实证；cancel 全状态机矩阵；时钟矩阵 6 行绿 |
| R2-P5 | epoch/迁移/exporter/fallback 路由集成+**legacy 侧 additive union 读（v1.8 显式归口）** | epoch import 对拍（context 连续）；exporter lag 恢复；切回 legacy 后上下文无失忆；inflight rejection；R2C-MIXED-CAP 绿 |
| R2-P6 | 硬化：latency 闸扩展、walkthrough 验收、strangler 墙钟核算、终审 conformance | 见 10.2–10.6 全闸 |

依赖：P0→P1→(P2 可与 P1 末段并行开头但 settle 依赖 P1 completion 语义)→P3→P4→P5→P6。P3/P4 对 decider 是共享写入热点——串行纪律继承 R1 REV 裁决，不并行。

### 10.2 commit latency 闸扩展

继承 R1 闸（p95<10ms nearest-rank，同 measure.rs 接缝），新增受测 kind：CommitStreamCheckpoint（高频，单独列报）、CancelTurn、ExpireLeaseScan；checkpoint 在 streaming workload 下的 aggregate 影响必须单列——允许 checkpoint kind 自身进闸，不得用「它高频所以不算」豁免。WAL/写放大报告继承 R1 格式。

### 10.3 golden/parity 闸

case0 self-parity→cross-parity 按 §3.5.1 单一 orchestrating test 结构强制；diff artifact 按 §3.5.2 schema 机检（人为 mismatch 六字段全非空）；cassette fingerprint mismatch fail-fast；usage/classifier 对拍空 diff。真实供应商 smoke 结果附报告但不门禁。

### 10.4 crash/recovery 闸

R1 11 行回归+R2 mandatory 行全绿；**覆盖形状按 gate class 分解（v1.10 裁决——「R2 8 行」字面计数作废）**：

- **crash-triple 类（三连零 flake 纪律，10 行）**：verdict 依赖竞态/崩溃窗口/进程生命周期的正确解析，单次绿可以是运气故须三轮——R2C-MIDSTREAM-DEATH、R2C-CRASH-MIDSTREAM、R2C-CANCEL-STREAM、R2C-EXPIRY-RACE、R2C-CLOCK-SKEW、R2C-EXPORTER-LAG、R2C-GHOST-RECONCILE、R2C-RUNTIME-STOP-SCAN、R2C-FLIPFLOP-BUDGET、R2C-LOSER-SETTLE。
- **single-pass 类（单次门禁，8 行）**：确定性状态机/会计审计/replay 重建，一次绿即全证据（harness 正确前提下）——R2C-CANCEL-PERMWAIT、R2C-EPOCH-INFLIGHT、R2C-AGENT-SERIAL、R2C-GOV-PARALLEL、R2C-EPOCH-QUIET、R2C-UNION-PARTITION、R2C-ADMIT-SNAPSHOT、R2C-MIXED-CAP。
- **判类原则（未来新增行的归类依据）**：行的 verdict 是否依赖竞态/崩溃窗口/进程生死时序的正确解析——是则 crash-triple，否则 single-pass；拿不准按 crash-triple 计（保守方向：多跑的代价是墙钟，漏跑的代价是 flake 掩盖真 bug）。
- **manifest 机列（QA 建议采纳）**：矩阵实现须携带机读 manifest（row id→implementing test name+gate class），CI 机检双向对齐——spec 每个 R2C id 必有 manifest 条目，manifest 每行必有 spec 行；漂移即红。这是义务分解的机械化，防「spec 加了行实施不知道/测试改了名义务悬空」。

### 10.5 fallback/迁移闸

epoch import 后首个 kernel turn 的 materialized context 与 legacy 同历史构建的 context canonical-equal（对拍）；exporter 行 faithful 抽查；切回 legacy 后 legacy turn 能看到 kernel 时代消息（上下文连续实证）；kernel 来源行不被 legacy operational 路径操作的 SQL 谓词清单审计。

### 10.6 walkthrough 闸（复杂度证伪）

未参与编写的工程师一名，90 分钟只读 spec+decider/writer/runtime，回答 8 题（例：ResolvePermission 从 command 到 effect lease 的完整事务链；checkpoint 为何不心跳式例外；cancel 在 permwait 的全部 writes；陷阱题如「stale completion 在哪一层被拒」）。<7/8 闸红，停止扩张回简化——这是 §1 假设重估的执行机制，不得因档期跳过。**出题纪律与噪声防护（R2-REV N5）**：(a) 题目由 spec 作者出、由未参与内核实现的复审角色审定陷阱锋利度——内核实现者不得出题（知道自己设计暗面在哪会 unconsciously 避开，题目失真方向是偏简单）；(b) 单红不触发简化裁决——先转「定向文档/结构修补」轻处置并由第二名独立受试复测；双红才启动停止扩张回简化。单样本噪声（受试者状态）不得触发 major 行动，但双红的证据强度足以支撑裁决。

### 10.7 strangler 墙钟预算

`npm test` 总墙钟增长 ≤15%（同机 R1 合并后基线）；kernel 套件与 legacy 套件时长分列报告。

### 10.8 发布翻转裁决证据包（PM 裁决补充）

R2 验收产出必须包含一份 owner 可裁决形态的发布翻转证据包：parity/usage 对账/恢复矩阵/walkthrough/latency/strangler 墙钟六项结果汇总，每项给一句话结论+原始 artifact 指针+未覆盖/未证伪面的诚实清单（含 §12 三假设的证伪状态）。证据包只呈现事实与风险，不含「建议翻转/不建议翻转」的预设结论——裁决权在 owner，证据包的角色是让裁决可在一屏内做出。不产出证据包=P6 闸不完整；产出但翻转未发生不算 R2 失败（机制就绪才是验收对象）。

## 11. 反向义务登记表

| R2 决策 | 依赖证据/不变量 | 回核义务 |
| --- | --- | --- |
| turn 级单主路由不镜像 | 真实 provider 双倍计费物理否决；R1 影子纪律仅限 scripted | 路由审计：任意时点每 turn 单 owner 的 SQL 断言 |
| turn ownership freeze | rearch-design 恢复纪律；in-flight 迁移的不可判定性 | mid-turn 切开关测试：in-flight 不受影响、下一 turn 新路由 |
| exporter 是承重墙非装饰 | 上下文连续性（切回 legacy 不失忆）+UI 不失明 | 10.5 闸全项；exporter lag 崩溃行 R2C-EXPORTER-LAG |
| 不 silent auto-fallback | 测量/信任诚实——故障藏进 legacy 成功是双造假 | admission 失败 typed surfacing 测试 |
| adapter 复用 legacy codec 不重写 | 边缘演进面裁决（rearch-design §4.1）；重写纯成本 | codec diff 为零的依赖审计；wire 行为 cassette 对拍 |
| worker 外采集 digest/manifest evidence | R1 ConfigureKernel evidence 模式实证；decider 纯性 | decider proptest 无 I/O 继承；evidence 缺失 typed rejection |
| failure_code 词表继承不新造 | model_failure.rs MR 词表是 UI remedy 既有资产 | 词表 1:1 映射审计 |
| in-turn transport retry 是 live 政策非 recovery | legacy bounded_attempt 实测行为；R1 crash 不盲重放边界 | 分类矩阵：crash-recovery 零自动 retry+live transport 有界 retry 两路并存测试 |
| checkpoint 三触发器+终态必落 | rearch-design §2.5；token delta 禁落库 R1 实证 | 写放大监测+checkpoint golden 对拍 |
| cancel 不声称 legacy parity | R1 裁决（legacy 无 oracle）继承 | 验收报告措辞审计：只写 truthfulness 不写 parity |
| bash 保守 ask-only 不毕业分类器 | 分类器是独立判定面 D12；毕业即破口防线 | kernel mode 审批密度差异写进 flag 说明的文案审计 |
| reviewer/kernel mode 缺席明示 | R1 隔离实证 reviewer 消耗 provider 调用；治理面属 R3 | flag owner-facing 说明含此句的验收 |
| usage estimate 真计算+预算投影 | legacy request_with_admission 实测形状；INV-B5/B9 | usage parity 空 diff；unknown=NULL proptest |
| permission rules 分叉不回写 | 双向同步循环一致性否决；单向纪律统一性 | 文档/flag 说明审计+分叉行为测试 |
| 状态词表扩展不重建 R1 表 | append-only trigger 下表重建是大手术；additive 纪律 | 迁移 additive 机检（R1 schema 测试继承） |
| walkthrough 闸制度化 | §1 假设重估：复杂度未证伪即扩张是赌博 | P6 验收报告含实验记录（人选/计时/得分） |
| case0 单一 orchestrating test 结构强制 | R1 独立验收 concern：字典序+串行纪律在并行 harness 可破 | orchestrator 控制流审计：case0 红时 cross-parity 根本未执行的测试证据 |
| diff artifact forensic provenance schema | R1-SPEC §5.4 要求+R1 验收发现兑现不足；R1-REV concern 1 豁免腐蚀通道论证 | artifact schema 自验测试（人为 mismatch 六字段非空） |
| INV-A1 lease 显式授权 witness | R1 验收 concern：状态推断是传递论证不是闸；INV-A1 中央安全不变量 | lease decider 独立核验 effect_authorized seq<lease seq 的 proptest；人为绕过状态机的攻击用例 fail-closed |
| 墙钟 ≤15% 预算 | REV1 strangler 预警 | measure.rs 同机对比进报告 |
| 预算相干=统一账本非 turn 互斥 | R2-REV-DELTA 残余一：互斥是范畴错误——cap enforcing 在 admission 记账不在 turn 存活；多 agent 并行是产品形态不是边缘场景 | R2C-AGENT-SERIAL/GOV-PARALLEL/FLIPFLOP-BUDGET 三行；writer 事务内复核代码审计；union 防双计查询审计 |
| per-agent 串行替代项目级互斥 | 残余一推理链：唯一真实跨 runtime 冲突是同 agent 双侧并发；permission_wait 挂起仍持有 agent 与 legacy activation 纪律一致 | funnel per-agent 检查测试；挂起持有语义断言 |
| loser usage 照常 settle 入账 | R2-REV-DELTA 残余二：settle 是金钱事实不是胜负名次；不入账=超收方向违反账本诚实中央原则；N4 交互自洽性 | R2C-LOSER-SETTLE 行；同 attempt 单 settle proptest |
| pre-13 无 reservation 行保守定额 | R2-REV-DELTA 残余三：reserved_mc=0 坍缩回下界；假精确不如诚实保守定额 | epoch import 对拍含 pre-13 fixture 行；定额常数入 epoch fact 审计 |
| 扫描闸含 query builder enumeration | R2-REV-DELTA 残余四：运行时组装查询绕过字面量扫描 | P5 builder 清单产出；动态拼装人工审计名单零或可数 |
| 幽灵预占 terminalize 归 kernel runtime+三层触发 | R2-REV-DELTA2 concern：union 记账固有负债；staleness decay 违事实洁癖否决；drain 停止/flip/owner reconcile 三层全覆盖 | R2C-GHOST-RECONCILE/RUNTIME-STOP-SCAN 两行；reconcile 动作不改路由的断言 |
| 幽灵全额计入+展示面分离 | 残余二方向纪律延伸：放松计入是超收方向，假拒绝是 reconcile 激励（自愈合）；但烦恼必须可诊断 | usage UI 面幽灵/活跃分离展示审计；计入方向 proptest |
| epoch 水线分治+静窗前置 | R2-ACCEPT-1：baseline/union 双计是承重墙上的未爆弹；静窗可行性=pending 行秒级生命周期+每项目一次 | R2C-EPOCH-QUIET/UNION-PARTITION 两行；恰好计一次 SQL 审计+proptest |
| baseline unknown 按 reservation 计入+known flag | R2-REV C2；INV-B9 不对称纪律——false rejection 花 owner 一次调整，低估超收花钱 | baseline 构造对拍；budget_uncertain 标记落账测试；硬 cap 保守一刀切路径测试 |
| exporter 防混线静态扫描闸 | R2-REV C3：opt-in 枚举漏一条即破口且 legacy 维护期持续腐蚀；默认不可见方案结构不可能（无查询拦截层） | check-arch 式扫描闸 CI 红绿实证；人为新增漏谓词查询必红 |
| 消费方因果键排序不依赖 rowid | R2-REV N1：exporter lag 使行进入序≠因果序 | P5 UI 排序键假设审计 |
| 分歧登记处 | R2-REV N3：parity oracle 是 legacy 本身，bug 化石是认识论风险；parity 证明一致不证明正确 | 验收报告列登记处全表（含空表明示）；至少一次「修正并有意分歧」演练流程 |
| cancelling 态 lease 收紧常数 | R2-REV N4：cancel 是 owner 主动作，分钟级等待劣于被动 stall | fake clock 矩阵覆盖收紧常数；语义不变断言（不自动重试） |
| walkthrough 出题人独立+双红确认 | R2-REV N5：作者出题 unconsciously 偏简；单样本噪声不得触发 major 行动 | P6 验收报告含出题/审定/受试三方身份与两轮记录 |
| WithUsage(Transport) 在可重试集显式化 | R2-REV N6 机验：cause() 透传使带 usage evidence 的 transport failure 可重试；独立生成独立入账 | legacy/kernel retry 行为对拍含带 usage 的 transport 场景 |

## 12. 最可能错的三个假设与证伪手段

1. **假设：exporter 单向上泵能撑起上下文连续， legacy operational 谓词排除清单可控。** 证伪：P5 集成矩阵+谓词审计。最可能错处不是 exporter 本身，而是 legacy 消费面里散落在各处的 SQL/reader 把 kernel 行当成本 runtime 事实——清单漏一处即混线。若审计发现消费面不可枚举（读取点过多过散），停止点：降级方案是 kernel mode 期限定新项目/空历史项目 dogfood，把 exporter 从承重墙降级为 UI-only，路由架构随之缩scope——必须在派工前明示此降级路径存在。
2. **假设：usage/budget 的 admission 决策语义与 legacy 请求边界语义足够等价，parity 可谈。** 证伪：usage 对拍。legacy 的预占发生在请求边界的即时计算，kernel 在 lease transaction——时序差异使并发 in-flight 场景（多 turn 并行同项目）的预算语义可能实质分歧。若对拍暴露分歧不是 drift 而是语义级，必须回改规格做 owner 裁决，不得豁免。
3. **假设：bash 保守 ask-only 是 owner 可接受的过渡代价。** 证伪：dogfood——kernel mode 在真实项目用一周，审批密度若高到 owner 直接关开关，T3 保守子集的产品假设即证伪，分类器毕业优先级必须重排。这条无法实验室证伪，写进验收报告的 dogfood 计划。

## 13. 非目标重申

R2 的成功不是「默认全部项目切 kernel」，而是证明：

- 内部直连 substrate 在真实 provider/真实工具面上的治理语义（permission/usage/recovery/cancel/stream）能以 kernel 形态成立；
- fallback 架构使切换可逆、上下文连续、故障不隐藏；
- 全部 R1 纪律在复杂度翻倍后仍然成立（latency/parity/crash/walkthrough）。

R2 结束时「默认路径走新内核」达到机制就绪（per-project 默认翻转验收全绿、fallback 一个发布窗口内随时可逆）；是否做全量发布翻转是 owner 裁决，输入是 P6 conformance+dogfood 证据——本规格不预设该裁决结果，但规格的成功标准要求该裁决在证据上可做。
