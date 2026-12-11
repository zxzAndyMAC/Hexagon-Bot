# R2-P2 裁决行：live unknown settle 在 accounting union 的计入规则

冻结时机：R2-P2 设计冻结前（任务书硬义务，delta3 advisory 残余）。裁决人：实施者提案，随 P2 交付报 PM/复审。

## 裁决

**kernel 时代 live explicit-unknown settle（started attempt 终局但 usage 证据零到场——crash outcome_unknown/abandon/部分失败路径）在 accounting union 中计入零：reservation 在 settle 时刻释放，row 以 cost_known=false 终局。这是有意 legacy parity，不是疏漏。同时 `usage_settled` fact 强制携带 `budget_uncertain` 标记（复用 C2 baseline 同机制），使 live unknown 在审查面可见。**

## 推理链（公开）

1. **union 相干性是决定性约束**。§4.1 统一账本裁决的核心不变量：同一笔财务事件无论由哪侧 runtime 服务，在 union 里计入必须相同——否则 cap enforcement 变成 runtime-dependent，owner 可见预算语义跨边界分裂（这正是 v1.3 互斥设计被否决的同一类错误）。legacy 实证（usage.rs:210 `mark_request_unknown`：reserved_mc=0/cost_known=0；spent_mc 全表 SUM(cost_millicents)、in_flight 仅 pending——unknown 行两侧都计零）：live unknown 计零是 legacy 现行语义。kernel 任何更保守的计入都直接制造 cross-runtime 不对称，否决。
2. **INV-B9 张力显式承认**。计零是下界坍缩方向（低估消费→超收方向），与 INV-B9 字面冲突。接受理由有三：(a) reservation 估计是被 output_limit 主导的上界——crash/失败路径真实消费远小于它，永久按 reservation 计入等于每次崩溃自我制造幽灵债（量级远大于 §4.2 幽灵预占场景，因为那是事故这是常态路径）；(b) 零证据行的真实消费原则上不可知——任何非零数字都是编造精度，INV-B9 防的是「把未知当有利方向压账」的会计造假，而计零+flag 是「诚实宣告无知并显式可见」，造假与宣告的区别就在审查面可见性，这正是 budget_uncertain 标记的义务来源；(c) 缓解激励自洽——owner 看到 uncertain 标记与未知行数可主动 reconcile/adjust，与 §4.2 幽灵预占「假拒绝驱动 reconcile」同构自愈设计。
3. **与 C2 baseline 非对称不是矛盾**。epoch baseline 的历史 unknown 按 reservation 计入而 live unknown 计零，方向相反但各自成立：baseline 是封闭账本的一次性导入，无 parity 约束（legacy 侧不存在可对的 live 行，全部坍缩进一条 baseline fact），保守方向自由选择且代价有界（owner 一次性调 cap）；live 行受 union parity 硬约束，且 recurrent——保守计入会无界累积，计零的低估也有界于真实 crash 频率（真实消费部分确实有 prompt 证据时走 partial settle 不是 unknown——真正的零证据 unknown 只覆盖 evidence 全灭路径）。两规则的作用域不重叠。
4. **与幽灵预占的边界写死**：未 terminalize 的 pending 行（ghost）照常全额计入（它们可能真在花钱）；explicit unknown 是已 terminalize 的诚实无知宣告，计零+flag。计入方向的分界线=是否 terminalize，不引入第三态。

## 机检锚点（P2 验收）

- usage parity 对拍：同场景 legacy/kernel 的 unknown 行形状 byte-equal（cost_known/reserved 释放/flags）。
- proptest：explicit-unknown settle 后 union 投影中该行计入为零且 budget_uncertain 标记在场——两性质绑定不断言其一。
- settle 优先链（response.usage > WithUsage evidence > unknown）的 unknown 分支永不可达 cost=0 编造路径：cost_known=false 时 cost_millicents 必须 NULL 不是 0。
