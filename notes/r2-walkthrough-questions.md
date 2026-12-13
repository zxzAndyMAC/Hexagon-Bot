# R2 walkthrough 题目集 v2（出题人：系统架构师；v1 锐度认证全过，v2=认证两件处置项闭环）

- 日期：2026-12-12
- 依据：R2-SPEC v1.8 walkthrough 闸（90 分钟 8 题 <7/8 即红；出题人独立+双红确认制）
- 受试者假设可读的 artifact 全集：spec v1.8 + 分支代码+注释 + glossary + 批次记录 + **notes/inv-formal-arch.md（v1.1+，质量 3.0 范式文档——v2 处置项(1)裁决增列：Q6 的两层语料/构成声明规则唯一家在此，扩列而非稀释答案键，因 walkthrough 覆盖质量 3.0 范式本身是正确方向）**。**每题答案必须可从该集合导出——考的是 artifacts 的完备性不是受试者天赋**；某题若被受试者证为不可导出，题作废且记为 artifacts 缺陷（这是本闸的双重验收性质：受试者与文档同考）
- 三层结构：因果链题 Q1-Q3 / 反事实陷阱题 Q4-Q6 / 应急处置题 Q7-Q8
- 每题附「浅读者典型错答」——这是复审者认证锐度的靶面：陷阱若不能吸引只读表面的人，锐度不足

---

## Q1（因果链）：usage 事实流与 writer 覆写

**题**：一笔 model usage 从 turn admission 到 settled 的完整事实流是什么？逐段说出：reservation 何时何处写入、谁估计金额、settle 何时发生、为什么 decider 已经在 snapshot 上算过预算 fast path，writer 还必须在事务内做 union 权威覆写——少了覆写会破哪条具体不变量、破的方向是什么？

**答案要点**（artifacts 锚点：spec §3.2/§4.1 + writer.rs budget_union_recheck + usage_pure.rs）：reservation 随 lease 事务写入、估计=price 表+tiktoken+output limit 的预占上界；settle 正常路径随 winner completion 同事务；fast path 用 snapshot 是**陈旧读**——snapshot 装载后到 writer 事务提交间，另一 runtime（或同 runtime 另一 admission）可能已消费，decider 纯性禁止它读 live 态，故 writer 在 BEGIN IMMEDIATE 事务内重读 live union 复核后才写 reservation fact；kernel writer tx 与 legacy admission tx 在同一 SQLite 写锁串行，两侧查-写各自原子 ⇒ cap 边界无重叠窗口。少覆写=跨 runtime TOCTOU=cap 硬闸结构性失效=**超收方向**（钱）。
**浅读者典型错答**：「fast path 足够因为单进程单写者」——未识别跨 runtime 共存是设计内场景（混跑是 fallback 的固有形态不是异常）；或「覆写是性能优化」——颠倒因果。

## Q2（因果链）：统一账本的分划

**题**：R2 混跑期同一项目的账本由哪些物理部分组成？一笔 pre-epoch legacy 消费、一笔 post-epoch legacy 消费、一笔 kernel 消费，各自在 kernel admission 与 legacy admission 两个 gate 里分别经哪条路径被计入？为什么 exporter 翻译进 legacy 表的 kernel 行必须永远排除在 accounting union 之外——不排会发生什么？

**答案要点**（spec §3.2/§4.1/§6）：epoch baseline（pre-epoch terminal 行快照）+kernel facts+union live-read；epoch rowid 水线分划使每行消费在任一 gate 恰好计一次——pre-epoch 行 baseline 独占、post-epoch legacy 行 union 独占、kernel 行 kernel facts 独占；exporter 副本是 UI 显示连续性的翻译品，union 直读两物理源，副本入 union=**双计**=假拒绝终身化。legacy gate 则读本表全量（含 pre-epoch 原生行）+additive kernel 投影。
**浅读者典型错答**：「exporter 副本就是给会计用的」——把显示连续性误读为会计通道；或说不出水线分划的存在，以为 union 读全表（重新掉进 v1.6 已裁决的双计洞）。

## Q3（因果链）：挂起与预占的分离

**题**：一个 kernel turn 在 permission_wait 挂起三小时。这期间它持有哪些资源、不持有哪些？为什么这个区分使「幽灵预占」的问题量级有界？治理 turn（orchestra/stage）在此期间能否开工、为什么？

**答案要点**（spec §4.1/§4.2 + R2C-GOV-PARALLEL）：permission_wait 时 write effect 未 lease、model effect 已 settle——**不持有 outstanding reservation**；持有的是 per-agent 所有权（funnel 串行）与 turn 事实状态。幽灵预占只来自 runtime 死亡瞬间 started/leased 的 effect，故量级有界。治理 turn 不被拒——v1.4 残余一裁决后互斥已降级 per-agent，项目级互斥作废（范畴错误：cap enforcing 在 admission 记账而非 turn 存活）；挂起类全枚举（permission_wait/tool_batch_active/model_effect_active/recovery_wait/cancelling）治理均不被拒。
**浅读者典型错答**：「挂起的 turn 占着预算/ worker」——把状态存活误读为资源持有，这正是 v1.3 犯过并作废的错；答不出治理 turn 是 legacy-only 且不被拒者，说明没读懂残余一裁决。

## Q4（反事实陷阱）：epoch 的效果

**判断正误**：「epoch import 完成后，该项目的 legacy 路径不再写 usage 行。」

**正确答案：错**，且至少两层错（spec §4.1/§6）：(a) owner 可随时 flip 回 legacy——flip 后新 turn legacy-routed 照写 usage 行，这正是 union live-read 必须带 epoch 水线而非「epoch 后无 legacy 行」的原因；(b) exporter 会把 kernel 来源 usage 翻译成 legacy 形状的行写入 legacy 表（display-only，凭标记排除出会计）。若受试者只知 (a) 不知 (b) 或反之，算半对——锐度认证时复审者裁定半对计分规则。
**浅读者典型错答**：判「正确」——把 epoch 当单向不可逆迁移，没读懂 fallback 是设计内常态。

**计分规则（复审者裁定 2026-12-12，认证批注）**：正误判断错=0 分无谈判。判断对的前提下两层不对称计分——**(a) flip-back 是及格必要条件，(b) exporter 翻译行单独不构成及格**：字面命题说的是「legacy 路径」写行，exporter 是 kernel 侧机械写 legacy 形状行不是 legacy 路径，仅答 (b) 者在逻辑上并未反驳命题本身；且本题核心靶面是 fallback 可逆性（设计内常态非异常迁移），漏 (a) 即漏靶心。裁定矩阵：判断对+(a)=过；(a)+(b)=满分范例；判断对仅 (b)=不过；判断错=0 无论述。

## Q5（反事实陷阱，v2 正极性重铸）：lease expiry 的证据语义

**判断正误**：「lease 过期后，worker 已 start 的 effect 仍然可能已经成功执行了。」

**正确答案：对**（spec §4.3/§5 + R1 crash 矩阵纪律）：expiry 是「worker 可能死了」的证据，对 effect 本身的发生与否**零信息量**——已 start 的 effect 超时后只能落 outcome_unknown 显式入账（不是零不是成功），唯证明未 start/未发生 I/O 者才可 void；正因「可能已成功」，盲重放写类副作用是 INV-B9 明令禁止的形状（发送后结果未知不得假设未执行，先 reconcile 再出恢复卡）。
**浅读者典型错答**：判「错」——lease=分布式锁的简化心智（过期=未生效=安全重试），未吸收 unknown 永不坍缩的方向纪律；v2 重铸后本题成为正极性陷阱，浅读者的最省力误读路径不变、模式泄漏消除。
**v2 重铸注记**（认证处置项(2)：Q4-Q6 全「错」极性失衡）——同一语义靶心（expiry 证据语义）翻面为正极性陈述：内容锚点、artifacts 可导出性、 discriminate 能力三样不变，全「错」模式泄漏通道关闭；选 Q5 翻面而非 Q4/Q6 因为 expiry 语义天然双极可述（「可能已成功」与「不可盲重放」是同一证据事实的两面），翻面零内容折损。

## Q6（反事实陷阱）：审计全绿的含义

**判断正误**：「R2-P6 证据包含『审计全绿』，因此可以声明这些不变量在真实使用中没有违规。」

**正确答案：错/不足**（INV-FORMAL v1.1 §4 吸收条，批次记录可视）：审计是检测不是预防；「全绿」的证据强度=重放语料的对抗覆盖率——语料必须两层（生产真实史+对抗合成史），缺层的 audited 不得入证据包；且语料库构成必须在 status 声明中给出。合格表述是「在声明的语料构成上未检出违规」。
**浅读者典型错答**：判「正确」——把测试绿/审计绿当普遍真理，正是 vacuous-green 家族的认识论盲区。

## Q7（应急处置）：幽灵预占致假拒绝

**场景**：owner 反馈某项目翻回 legacy 后持续收到 budget 拒绝，但该项目近期实际消费远低于 cap。给出诊断路径与恢复路径，要求具体到动作名。

**答案要点**（spec §4.2 幽灵预占段）：诊断——usage/budget 展示面必须把幽灵与活跃预占分开显示（runtime 状态+pending 时长+reconcile 入口同屏）；若见 kernel runtime 已死而 outstanding kernel reservation 残留，即幽灵预占膨胀 union 消费额。恢复——owner 显式「reconcile kernel residues」维护动作：boot kernel runtime 跑 ScanRecovery 后关闭，**不翻 mode、不产生新 turn、不改路由**；分类证据形态与正常恢复同构（started→outcome_unknown+explicit unknown settle；未 start→supersede+usage_voided）。staleness decay（等时间自动消失）不是合法答案——事实不随墙钟变质。
**浅读者典型错答**：「等几天 lease 过期自动释放」/「手动删行」——前者不懂三无触发都要 runtime 活着，后者违反事实纯度（kernel facts 唯一合法写者是 kernel runtime）。

## Q8（应急处置）：epoch 静窗阻塞

**场景**：某项目首次翻 internal_kernel，epoch import 连续多次被拒 `epoch_quiet_window_required`，重试一小时仍失败。可能原因分层是什么？每层如何确认与处置？

**答案要点**（spec §6 静窗段）：正常层——项目模型 HTTP 确实密集在飞（秒级 pending），静窗概率低但重试终能命中；若长期不中则疑病理层——zombie pending 行（crash 后 lock 证据不可读、recover_requests 的 retain 分支）永久占 pending。确认：typed 错误须指明阻塞行（spec 强制），查该行 lock 证据。处置：先跑一次 legacy admission 触发 recover 清扫；仍存者人工介入（owner support 场景）；**kernel 永不改 legacy 行**——任何「让 kernel 代为清理」的提议都是错误答案。
**浅读者典型错答**：「多等一会就好」——对僵尸层无效且无诊断意识；或「改代码强制 import」——破坏分划终局性，水线分治的漂移洞由此重开。

---

## 出题人附注（给复审者认证用）

1. 八题的分布刻意压在三处承重墙：钱（Q1/Q2/Q7）、事实纯度与恢复（Q5/Q7/Q8）、认识论纪律（Q4/Q6）——受试者若只读懂代码机制而读不懂方向纪律（超收/假拒绝、unknown 不坍缩、事实不随墙钟变质），会在 Q5/Q6/Q7 连环失手，这正是设计意图：walkthrough 验的是设计哲学的吸收不是模块的背诵。
2. 双红确认制提醒：出题人（我）与受试者无交流通道；复审者认证重点是 Q4-Q6 陷阱的「浅读者典型错答」是否确实是最省力误读路径——若某题连浅读者都骗不过，该题无区分度应要求换题。
3. 半对计分：Q4 两层错只答出一层是否算过——复审者已裁定不对称计分并批注题面（v1 认证闭环）。
4. v2 处置：题头 artifact 集增列 inv-formal-arch.md（Q6 可导出性修复，复审者建议的扩列方案裁定采纳——备选「答案键删具体规则」否决：那会把 enforceable 的两层语料规则稀释成纯认识论口号，恰好丢掉该题唯一有操作牙齿的部分）；Q5 正极性重铸（模式泄漏通道关闭）。
