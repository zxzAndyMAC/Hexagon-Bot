# W15-DAEMON-LIVE 本地验收

2026-12-14，分支 `w15/daemon-live-pty`。交付基线 `0528fbeb11b6c7b10ad323fcb7c3927ae8544979`，源码和测试 `91c6d5a72ec1341540dc5c010ad1e1495e9a658d`。证据单独提交。源码和测试的短路径相对 `crates/hex-daemon/`，最终清单相对仓库根，未推送或开 PR。

## 需求和方案取舍

用户要能看到首段输出，知道哪一个 Bot 换了引擎，取消后不再产生新请求。建群前需要可编辑的可信草稿。高吞吐终端在暂停读取时仍要能接收按键，重启时只能查看已经脱敏的历史。

依据 Z0-ARCH v1.2 §3.3、`.progress/decisions.md` D08、D20、D21 和 `crates/hex-agent/W15-LIVE.md`。本地调研索引为 bot-14 的 `research/w1r-parity-2026-12-14/MATRIX.md`。§3.1 记载 Orca 在 Hook 外以 OSC 7501 补充进度。§5.1、§6.1 和 §9.2 记载 T3 的单事务事件、回执与出站记录、64 KiB 输出窗和末跳解析密钥引用。这里沿用 Rust 专用线程、SQLite 单写者和受权平台封装，避免在 UDS 写锁或数据库事务内等模型和子进程。拉取式终端省去未确认帧队列，代价是消费者暂停读取时状态解析也会暂停。调研中的其他产品数据和 50 路输入延迟目标均未在本票复测。

## 入口与运行边界

- 普通启动保留离线演示，`--local-composer-v1` 保留私有 socketpair。受信 L2 启动器可选 `--live-v1` 或 `transport::serve_live(root, key, None)`。仍从私有管道读取 32 字节应用密钥。独立 AuthGate 校验 Keychain 权限后，从 Data Protection Keychain 引用 `920aff59-94aa-7de3-8340-c91e057fd913` 读预置策略。每项为 `id, model, api, verified_until_ms, endpoint, key, pool, composer`，其中 id 为 UUIDv7，api 为 chat、responses 或 anthropic，key 是密钥引用 UUID，pool 是唯一标识账号和池的 UUID，verified_until_ms 为受信预验证有效期，过期标 Unknown 并拒绝传输。没有可读策略时保留离线，错误策略拒绝加载。Run 及引用权限检查后在 bind 解析实际密钥，交给 hex-agent 固定 HTTPS 传输。桌面不接收密钥，也无 RPC 可配置策略、URL 或命令行。配置可用性与服务端实际鉴权结果分离。无生产策略写入 UI。
- `--loopback-v1` 只读数字回环地址和合成配置，固定夹具凭据。测试使用本地 TCP 对端发送 SSE，实际经过鉴权 UDS、SQLite、hex-agent 和 hex-telemetry。该通道无生产 Keychain 解析权，来源是 Fixture。未用真实账号、订阅、付费 API、外站或个人会话。未实测生产 TLS、Keychain 策略预置、真实厂商安装和 OpenAI Responses 的 daemon 全链路。
- `transport::serve_native` 是另一种 L2 装配。必须交入已鉴权 Session、一次性 Run 授权及 `NativeProfile`。启动及绑定时检查固定安装、路径和 Pin。另需 L2 注入 approved_version 和 probe，校验三段版本、Pin、协议、已认证、会话就绪及 30 秒内观测。未证明时标 Unknown。Codex exec 与 agy ACP 在独立空目录运行。测试构建隔离 HOME 下的受控二进制。每次启动只接受一个原生配置，未提供原生与 HTTP 混排入口。二者都受本机用户权限边界约束。公共协议未提供 HTTP 专用 ProtocolState，Direct 使用 BackendKind::DirectLlm 和流式能力，协议轴保留 Unknown。
- D20 复用现有脱敏错误码与诊断路径。原始头、端点、参数、密钥、模型原始错误不写入诊断。正文和思考分流累积检查 SecretRedactor 及本次凭据回显。已提交的短前缀无法撤回。未对任意分片、编码或跨通道变换证明完全无泄漏。

## 场景一　Turn、故障与计量

`SendMessage` 按 Bot、就绪槽位和已批准模型选路。专用线程调用 `TurnRuntime::open_live` 和 `LiveTurn::run_blocking`。回调只投影已归约效果，在线路径不再调用 FSM step。每个 Start 都在 live_grants 持久化，reserved、claimed、dispatched 依次比较并交换。指纹绑定请求、run、策略会话、会话与 Bot、尝试与代次、槽位、后端、模型、池、工作区代次及 backend_bindings 的身份和水位。bind 和最终取出发送前再检查，事务外执行 I/O。普通取消先登记停止意图，再通知同一 TurnCancel，排空后确认。工作区解绑单独关闭该代次的派发准入并排空。终态检查 reducer 完成效果，原生还要有 leader 退出码 0 及组空证明。取消回复使用 Unknown 清理状态，避免提前确认。在线手动 AbortAndHandoff 仅中止旧传输。原工作线程在同一个 TurnRuntime 归约 ManualSwitch，目标预留成功后答复。NextTurnOnly 按会话和 Bot 预选。

`turns/live/journal.rs` 与 `turns/handoff.rs` 在单次 BEGIN IMMEDIATE 内 CAS epoch、围住旧尝试、冻结带封印胶囊、保存目标身份，并写 canonical_events、command_receipts、outbox_effects 和 resume_checkpoints。提交后结束旧请求，确认清理、校验并渲染导入胶囊，Activate 时把 wire_imports_v1、BackendBinding 水位、切换通知、检查点和目标 live_start 放在同一事务。导入确认指 L2 校验和渲染胶囊并成功预留目标，远端随后才收到请求。新请求导入当前胶囊，不复用旧原生会话。Direct 的完成效果、结果、终态与关闭原子提交。原生协议终帧先落 draining，组空且退出成功才提交完成。重启关闭中断尝试，未决写或 draining 缺退出证明时暂停，等待人工核验。D21 旧 outbox CHECK 在升级事务中重建。

**公开回归** 在 `crates/hex-daemon/tests/wire/live.rs`。

- `authenticated_live_incremental_before_terminal_and_usage` 在发终帧前观察到思考和正文。 `confirmed_usage_during_generation_publishes_an_estimate_then_resets` 验证输出 3 更新到 4，速率标为估算，终态微卡回零。
- `real_quota_switch_commits_target_and_watermark` 覆盖 429 与 529 携带 insufficient_quota、两次尝试、旧代 fenced、四组匹配的事件和回执、成功导入水位。`switch_rollback_never_publishes_or_starts_target` 在 live_switch 出站写入处注入 ABORT，检查无旧代围栏、胶囊、导入、水位或切换出站残留，重启不启动目标。
- `quota_changes_only_one_group_lane_and_anthropic_usage_is_normalized` 只换一位成员，OpenAI 与 Anthropic 汇总输入 18、输出 9、缓存读 4。 `structured_overload_only_retries_on_same_attempt` 对 overloaded_error 等冷却后同 epoch 重试。 `partial_response_and_bare_throttle_never_fall_back_to_demo` 覆盖部分响应及裸 429。
- `cancel_before_headers_prevents_followup_and_clears_queue`、`cancel_successor_before_first_frame_does_not_restart`、`cancel_while_acp_initialize_is_silent_reaps_the_only_child` 覆盖头前、切换后首帧前和 ACP 握手。最后一项在 2 秒内验证唯一子进程消失。 `pinned_codex_and_acp_stream_from_real_children` 验证两个受控进程的实际管道。
- `live_tool_proposals_are_deduplicated_without_dispatch` 和 `native_unknown_write_blocks_replay_even_after_restart` 验证顺序与重启隔离。Direct 只允许登记已授权 count 提议，单个逻辑槽去重，未派发记 Rejected。原生缺可信回执记 OutcomeUnknown、暂停并阻断盲重放。LiveTurn 借用 runtime，commit 不重入 execute_once，没有生产 ToolPort 代发或终态补跑。

请求账本由 UsageProjector 按签名差额写入独立 `db/telemetry.sqlite`，以 attempt、request、accounting domain、sample 四元组去重。主库意图提交后异步排空，报告读取前补排，累计快照取最新值。允许已确认的迟到用量补账，旧代不能恢复可见流。Generation 使用单调时钟和供应商计数，缺计数时不以字符数替代。账号平面由受信 L2 收集器显式交给 `Telemetry::observe_subscription`，只接收 AppServer 或 StatusLine 只读样本，QuotaBook 按池读取 hard_skip，60 秒及重置时间限定有效期。`Telemetry::subscription` 和后端列表可读。无常驻个人订阅轮询，缺样本保留未知，429、529 或请求用量不生成余额，有有效样本时报告 primary_quota 及 UsageMicroCard 展示当前后端或空闲首选后端额度，过期清空。 `tests/subscription.rs::isolated_read_only_subscription_sample_is_idempotent_and_never_inferred` 覆盖样本去重、重开、跨账号拒绝、过期窗口，权限属性种子 `0x1500_2026`，32 例。

### 复核新增证据

下列名称省略 `tests/wire/live.rs` 中共同的 `review_` 前缀。

- `thinking_then_structured_quota_activates_successor_only` 验证思考后结构化耗尽仍可继续。普通传输错误、已送达部分正文及不明写均不按离线成功处理。
- `manual_switch_and_next_turn_return_with_visible_history` 在 A 思考时切到 B。重选 A 命中 core 的 AlreadyAttempted，冻结 RPC 映射 BackendUnavailable，A 无第二个请求。B 完成两轮后以新 TurnId 回 A，检查 A 收到两次回答而没有思考，提交前水位仍为 0，完成后水位等于会话头。core 按槽位索引判断，L2 路由按 backend_id 唯一并绑定一个模型，不创建同后台新槽或续跑轮次。`group_capsule_rebuild_never_imports_peer_messages` 复核群成员隔离。无状态重建包含工作区边界后本 Bot 的已提交问答，不含其他成员、工具回执和原始思考。完整可见历史超过 96 KiB 会显式失败，避免按截断结果推进水位。
- `second_start_failure_never_publishes_switch_or_watermark` 与 `manual_ack_waits_for_target_reservation` 注入第二次 live_start 失败，导入、水位、通知和目标请求均无，手动回复失败。`final_dispatch_rechecks_the_reserved_binding` 在领取后篡改绑定，实际发送被拒绝。`revoke_interrupts_silent_live_and_rebind_never_restarts_it`、`unbind_between_claim_and_dispatch_does_not_launch` 验证解绑能中止静默等待，领取后撤权再绑定仍零新派发。
- `completed_effect_closes_the_same_reservation_before_restart` 在持久完成后杀进程，重启只有一条完成记录，无重发。`restart_after_native_terminal_without_exit_proof_requires_review` 用隔离库构造已提交 draining 映像，两次重启仍拒绝新轮。`native_probe_must_match_version_and_confirm_a_session` 对照版本、会话、授权与时效。另见 `tests/resume.rs::review_old_nonempty_outbox_alone_requires_trial_and_rollback`，同版本已 Committed、保留 live_starts、仅旧 CHECK 的非空库先快照，健康门失败恢复，成功升级保留原回执。
- `authoritative_quota_is_scoped_and_expires_in_query_and_subscription` 对照无样本、其他账号池、主池 77.5% 和重置过期。`late_usage_after_successor_dispatch_is_fenced_and_attributed_once` 在后继收到请求后，经 L2 写权限调用 `Telemetry::reconcile_fenced` 两次提交同一个旧请求累计样本，原 Bot、原后端、原尝试补 7，后继 4，总计 11，无旧活跃状态。该接口依赖外部可信采样，断开的旧 SSE 不会自行继续读取。
- 缓存比例按 hex-core 的读缓存除以未缓存输入与读缓存之和，写缓存不进入分母。协议传 0.625 表示 5/8，显示 62.5%，零分母传 0。`unknown_billing_is_in_totals_and_exports_without_invented_subscription` 覆盖全未计价与混合演示已知零费用。KPI 和 series 包括所有已确认 token，归因行只含 DTO 能准确表达的计费类型。当前仅演示为确认零费用，线上请求没有可信价格。冻结数字金额只表示可确认部分之和，cost_source 为 Estimated，不能解读为线上免费。L2 保留完整请求，CSV 保留原列并追加 billing、usd，未知写 unknown_pricing 和空金额，JSON 保留报告及 unpriced 分行，usd 为 null。导出沿用同一查询时间范围，不含提示词。

### 对 43259901 的九组复核

测试在 `tests/wire/live.rs`，表中省略共同的 `revision_` 前缀。所有授权、账号和请求均为隔离夹具。可重复运行 `nice -n 15 cargo test -p hex-daemon --test wire --test pty --locked --no-fail-fast -- revision_ review_ --test-threads=6`。

| 边界 | 可复验行为 |
|---|---|
| 1. 到期和绑定 | `queued_expiry_rechecked_at_dispatch` 用回环专属受控时钟和第二写者的 BEGIN IMMEDIATE 在已认领处停住，前置时间 98，期限 100。时钟在发起写队列调用前推进，第二写者在收到推进信号后提交，没有证明时钟变化时请求已经在写队列内。释放时 99 有一次 dispatched 和一次实际提交，100 与 101 均无，失败流没有完成或水位。策略指纹包含端点、凭据引用、协议、授权会话和有效期，更新 dispatched 在数据库事务内按当时时间复核。原生印记含 Pin 和版本。`review_final_dispatch_rechecks_the_reserved_binding` 验证写入已确认导入后外部篡改水位，失败事件不推进原导入回执，无目标传输 |
| 2. 撤销 | `unbind_before_and_after_admission` 测出队后关闭先赢，重绑后旧工作零连接。许可先赢时，绑定仍在，解绑不得提前完成，同工作区重绑拒绝，另一工作区可正常绑定和解绑。`closing_timeout_denies_new_work_until_retry` 测等待超过 2 秒返回失败，继续拒绝新工作，释放后可重试解绑和重绑。`queued_and_dequeued_drafts_never_send_after_unbind` 测在途与排队草稿均零请求。`acp_unbind_reaps_before_reply_without_followup_writes` 测受控进程读到一次 initialize，只有一次 dispatched 更新，解绑应答前进程已 ESRCH。没有对内核写系统调用逐次计数。排空与进程组回收分开验证 |
| 3. 首次派发前手切 | `manual_while_claimed_closes_unsent_reservation` 在 claimed 停住，旧预留关闭而无派发记录，原监听器无请求，目标恰一次。只有已派发的请求进入 fenced 补账 |
| 4. 原生排空 | `cancel_native_terminal_before_exit_is_not_a_cancellation` 用真实受控子进程在协议完成后推迟退出。draining 期间取消会唤醒排空，保留待核验终态，进程消失，重启拒绝重发 |
| 5. 历史 | `history_long_visible_range_or_explicit_refusal` 以连续 66 轮超过 128 条记录，含 5120、5120、8900 字节以上的三个回答，A 收到首、次、长答尾部和最后一条。`oversize_visible_history_never_advertises_success` 用四条各 26000 字节的合法记录越过容量，NextTurnOnly 返回 BackendUnavailable，无额外请求和目标绑定 |
| 6. 跨库补账 | `retire_every_retry_and_restore_missing_copy_without_erasing_cache` 在同一尝试先遇 529 过载再 429 耗尽，两条原始请求都可对账。移除独立库对应副本构造围栏已提交但复制未完成的重启映像，启动按原库 fenced 逐请求恢复。累计样本 99、100、100 依次接受、接受、去重，100 没有缓存字段，保留原桶。全会话输入 30、输出 16、缓存读 6、缓存写 2 |
| 7. 混合链 | `mixed_chain_rejects_unexecutable_demo_choice` 在线链普通发送与 NextTurnOnly 共用槽位资格，拒绝 demo 预选，随后两次普通发送都命中在线目标。演示使用显式指令 |
| 8. 忙连接额度 | `quota_expires_during_continuous_ping` 同一连接每 100 ms Ping，按单调时钟每 500 ms 复查，仍能收到剩余比例过期清空 |
| 9. 控制帧 | `tests/pty.rs::revision_invalid_double_escape_st_preserves_visible_suffix` 对每种块长验证 ESC ESC 和反斜杠，第二个 ESC 可结束已无效的 OSC，正文与后续状态保留 |

`turns/admission.rs` 在授权命令后按绑定代次保存 Closing，关闭该代次的新授权，锁外取消注册请求。每次领取有独立租约，派发前 current 与关闭在互斥区内竞争，授予后持有至同步调用返回，重试、换引擎和后续 ACP 写入再查准入。解绑等待时不占 SQLite 写线程、调度器或 UDS 写锁，最后按原代次比较并交换。超时不报成功，不恢复旧任务。回环专用 `serve_observed_loopback` 用于阻塞 Claimed、Dequeued 和 Admitted 三处，生产 Keychain、原生配置及公共 RPC 均不接收测试时钟。Admitted 屏障在 daemon 的 current 已获得许可、尚未返回处。上游 self.check 返回到实际 send 或 spawn 之间没有可注入点，不能据此声称在那条指令上停过。证据包括上述等价屏障以及实际 TCP 接受次数和受控进程生命周期。

## 场景二　Composer 与两项演示

`StartComposeDraft` 通过 AuthGate 后优先选择批准用于 Composer 的 Direct 路由。独立线程、长度 4 的等待队列和预先登记的取消令牌隔离模型生成。每份草稿有自己的请求、尝试和 2048 token 上限。live_grants 对 draft 设唯一索引。`review_claimed_draft_cannot_be_claimed_twice_or_reopened` 用 SQL 触发器模拟另一领取者赢得 CAS，后续领取失败，关闭重开不派发。用 `hex_agent::live::compose_blocking` 生成结构化 Bot 或群组。生成中只发空成员进度。**成员增量在整稿校验通过后发布**，每次提交前复查状态与工作区代次。只有 Ready、来源匹配、请求和模型身份匹配、内容检查通过才可发布。取消先持久化关闭意图再中断和排空，已确认用量仍归于原草稿。推荐权限为 ReadOnly，只有 ConfirmDraft 才能创建正式成员。

`Store::draft_origin` 要求草稿范围 Read 授权。main.sqlite 中 Draft 与 ModelGenerated 或 Fixture 的 backend_id、attempt_id 一并保存。未授权模板为 OfflineTemplate，单独记录原因。旧记录为 Unknown，私有 socketpair 为 PrivateProposal。来源判定不读文案和 ready_backend_count。无在线授权时明确显示离线模板，已经请求模型后的错误会失败。

- `model_draft_stream_source_and_accounting` 先拆包再完成，断言 Fixture、只读和用量。 `malformed_draft_never_releases_member_or_private_text` 保持私有正文不可见。 `group_draft_validated_members_and_cancel_are_serialized` 并发取消 12 人草稿，依持久化顺序检查唯一取消头、无后续事件和无自动落正式 Bot。
- `partial_duplicate_usage_then_cancelled_draft_is_billed_once` 收到重复样本后取消两次，输入 8、输出 3、缓存读 5，重启输出仍为 3。 `cancel_before_headers_prevents_followup_and_clears_queue` 覆盖排队和在途。 `offline_origin_survives_restart`、`composer_opt_out_stays_offline_and_does_not_replace_future_authorization`、`old_draft_and_outbox_upgrade_without_fabricating_a_provider` 覆盖拒绝、后续放行、重启以及旧 schema。

### QA 可复现步骤

1. 在隔离离线启动中建立鉴权 UDS 连接，分别发 StartComposeDraft，preferred_kind 和 preferred_backend_id 留空。提示词用 “Create a group of three Bots for software development” 和 “创建一个群组，包含产品经理、开发和测试三位成员”。订阅 ComposeDraft 并等 DraftReady。两次均为 Group、3 个唯一 temp_id、群成员顺序与 Bot 对应，后一次依次为产品经理、开发、测试。确认前 ListBots 不变。 `demo::offline_group_counts_and_roles_follow_requested_order` 另测大小写、数字、中文量词、仅角色列表、单 Bot、“一个群组”默认 2 人和 16 人上限。模板为有限词法规则，授权在线的文本生成交给模型。
2. 在直接对话中发 `/demo code`，顺序拼接 TextDelta。期望助手消息精确为下列五行，LoadSession 和重启重放一致。带额外参数的 `/demo code extra` 在离线走普通消息。 `/demo 429` 仍触发离线切换。 `demo::code_demo_streams_rust_fence_and_replays_verbatim` 和 `live::demo_with_live_override_never_contacts_provider` 核验回放及在线链下无模型连接。演示仍可产生本地估算，无模型付费请求。高亮和复制由桌面 QA 验收。

~~~~text
```rust
fn main() {
    println!("Hello, Hexagon!");
}
```
~~~~

## 场景三　终端

`pty::Terminal::open` 消费 Run 授权，复用 nix openpty 和 RunRef，在独立进程组用 `/bin/sh /dev/stdin` 保持普通后代同组。关闭回显，清空环境，仅保留系统 PATH 和空提示符。按需拉取最多 65533 字节并为跨块 UTF-8 预留 3 字节。24×80 固定视口输出脏行，支持基础光标、擦除和滚动。Input 直接非阻塞写，单次最多 512 字节，部分写报告不确定。不会自动重放用户输入。没有实现完整 VT 仿真、宽字符列宽和独立控制会话。脱组后代、故意改变进程组的程序不在组空证明内。

`Decoder` 支持 BEL/ST、4096 字节帧限、字段和 Base64 UTF-8 校验、控制符与 BiDi 清洗。7501 仅产生不可信提示，状态在内存按 id 合并，32 槽，每 500 ms 最多读一次。探针在非规范模式且关闭回显时同 PTY 回复，每秒最多一次，避免把控制回复写入 shell 命令行。为了兼容能独立发出命令结束标记的 shell，本实现将 `OSC 133;D;<0..255>` 作为独立的可选输入。依据是本票需要展示命令完成提示，冻结的 7501 没有命令级数字字段。此规则只在 Decoder 产生不可信的 Finished 提示，不安装 shell Hook，不为未上报的程序推断命令状态。`split_status_probe_exit_and_invalid_controls` 验证数字 17、越界 999、未终止帧。7501 done 和 error 没有数值语义，进程真实退出码取 wait。无命令级可信数值回执。以上内容不进入 Prompt、Trigger 或审批。

`RestoredReadonly::load` 只接受同 id 的 Read 权限。普通终端用独立写线程和容量 1 的队列，每 500 ms 尝试保存，停止时刷新。逐行跨块脱敏，过长、损坏或敏感行丢弃。终端尾部库 `terminal.sqlite` 与主事件流分离，每份最多 64 KiB 和 1024 行，全局最多 64 份，约 4 MiB 文本上限，SQLite 页和日志另计。恢复只读纯文本，空 VT 状态，无输入日志或进程恢复。Guide 登录继续使用原临时 PTY，不写尾部库。

`tests/pty.rs` 的 `real_pty_backpressure_express_keys_exit_and_restart` 验证大于 160000 字节输出、按键、退出码 12、关闭后句柄拒写和重启尾部。 `cancelled_or_disconnected_pty_reaps_term_resistant_descendant` 验证停止和 Drop 后后代 ESRCH。 `raw_probe_replies_once_and_tail_rejects_cross_block_secrets` 对连续两个探针按十六进制逐字节验证完整应答和额外字节数为 0，并验证跨块脱敏。 `review_osc_invalid_escape_recovers_and_limits_whole_frames` 验证坏帧 ESC 后 BEL、可见正文、后续好帧以及 BEL 和 ST 结尾的整帧 4096 与 4097 字节。其余五项覆盖拆包、粘包、无效字段、超限、截断、回环、自激和 UTF-8 脏行，进度属性种子 `0x7501_2026`，128 例。

**协议缺口**　通用 PTY、草稿来源和程序状态仅在 L2 提供。后续 DTO 需 DraftOrigin、PtySnapshotGet、含 seq 与不可信标记的 ProgramStatusUpdated，以及需要显式权威性时的 authoritative。现有前端仅使用冻结协议已有的 Turn、草稿、用量流和登录向导。

## TDD、定位与历史记录

隔离预检使用授权的 `5c0ef24ca716337c816d7d403553517b1937a8f0` 只读归档。相对初始 `4debe0dc` 只有 hex-agent 变化，锁和清单相同，叠放 daemon 后核对一致。正式基线放行后收回预检副本，原工作区快进到 0528fbeb。下表记录首败与修复，时间为秒，退出码 101 表示 Cargo 编译或测试失败，0 表示通过。没有保留原始计时的探索项只记观察。

| 阶段 | 失败与定位 | 修复及复跑 |
|---|---|---|
| 前期 | 缺少 Decoder、Terminal 和 DraftOrigin。交互式 shell 后台作业脱离原进程组，停止后后代仍在 | 脚本模式保留进程组，回收后只观测组空。分离草稿来源和模板 |
| 归档预检 | live 16/18，101。过载没有等到 Tick，新增用例误把流序号 4 当会话头 | 由 reducer 冷却期限驱动 Tick。保留四条事件断言，会话头核对 2。live 18/18 4.94，PTY 7/7 0.59，订阅 1/1 0.10，演示 2/2 3.15，Clippy 9.48，均 0 |
| QA | 两种群组输入生成 1 人、缺代码围栏。在线 override 演示返回 BackendUnavailable，101，2.02 | 数量词与角色规则、独立演示分支。override 复跑 0，3.49 |
| 正式工作区早期 | SQLite 不支持直接读取 u64，101，1.84 | 有符号整数读取。5/5，0，9.54。其他定向 21/21，0，18.50。候选 7+2+95，0，83.65 |
| d376a5fd | 包格式 0，0.46。check 0，40.70。Clippy 101，13.95，新增测试 unwrap_err | 显式匹配 WouldBlock，保留原断言。系统 Python 3.9 无 tomllib，DAG 改用本机 Python 3.12.9 |
| a43d0cd9 | 包格式 0，0.26。check 0，1.69。Clippy 0，2.15。DAG 0，0.39。全包 236/236，0，147.96。禁增量第一轮 24/24，0，33.82，测试 7.29。第二轮 23/24，101，8.67，测试 7.83 | 下文保留原时序。修订版同一用例隔离复跑 1/1，0，11.37，测试 1.42，正式连续轮次重新从 1 起算 |
| 需求和规范复核 | 思考后耗尽、解绑、目标启动回滚、命中率、OSC 五项均红，101，14.29 | 五项通过，0，16.55 |
| 切换、旧库和费用 | 手动切换 Conflict、旧表未快照、未计价被归为订阅，101，7.98。跨轮水位 0 对 7，101，5.87 | 手动和升级 2/2，0，13.49。完成时确认胶囊水位。费用、账号配额、手动及群聊见后续回归 |
| 额度 | 2/3，101，15.58。单测 0/1，101，4.27。跨连接新建表未刷新 | 显式读取 SQLite schema，3/3，0，12.63 |
| 预留与终态 | 领取、绑定、持久完成缺失，0/3，101，7.40 | 引入 live_grants，直接请求归约完成同事务。3/3，0，11.86 |
| 版本与授权 | Pin 单独误报，3/4，101，6.21 | 探测证据与最终派发复核，5/5，0，15.38 |
| 迟到计量 | 缺补账入口，101，2.02 | 授权后按冻结归属入独立账本，2/2，0，11.65。定向综合 2+1+36，0，19.37 |
| 切换答复 | 人工拒绝第二次预留仍回复成功，3/4，101，8.68 | 延至 Activate 后答复，含同轮拒绝、群聊和计费共 4/4，0，12.68 |
| 重启和静态检查 | 原生 draining 被判取消，1/2，101，5.19。队列枚举过大，Clippy 101，5.33 | 缺退出证明转人工核验，2/2，0，9.55。命令装箱，包 Clippy 0，4.03 |

历史第二轮在 `tests/daemon.rs:1078` 的 `cleanup_barrier_survives_retry_rebind_and_reopen_until_confirmed` 首次 Start 被拒，entry markers 为 Ok(0)，phase 为 initialize，failure 为 timeout。原日志的 `elapsed_us=2823592`，`marks_us=[6,68544,70484,70507,72143,93723,93727,97124,2823590,0,0,0]`。进入初始化至错误采样约 2.73 秒，尚未见夹具入口标记。证据只能定位到这一阶段，无法断言具体调度原因。该用例、初始化路径、断言和时限未改。复现命令为 `CARGO_INCREMENTAL=0 nice -n 15 cargo test -p hex-daemon --test daemon --locked cleanup_barrier_survives_retry_rebind_and_reopen_until_confirmed -- --test-threads=6`。

### 第二轮复核记录

`432599016049567a22e306e1473c8ae1e19be8b7` 的包格式 0.27、check 3.74、Clippy 3.17、DAG 0.40、全包 253/253 用时 139.14，退出码均 0。连续五轮各 24/24，退出码均 0，real 依次 6.91、6.05、7.20、5.97、6.55，测试时间 6.35、5.77、7.02、5.80、6.36。附加全仓格式退出 1，0.85。以下修订重新验收，不沿用该候选结果。

- 四项首败为混合链预选、第二次回答后丢首条、连续 Ping 不过期及坏 OSC 吞正文。0/4，101，13.14。复跑 4/4，0，15.80。
- 旧尝试两个请求只能恢复一条，原生排空收到 TurnCancelAck。1/3，101，7.36。复跑 3/3，0，12.30。仅 claimed 的旧请求也由同一修复结清，单独屏障首次执行已通过。
- 注入入口缺失，101，2.57。加回环观察后，排队到期仍发起请求，解绑先删绑定。3/5，101，15.67。修复后 5/5，0，16.08。
- 超时后仍接收新草稿。容量用例首次以 52000 字节单条越过既有 32768 字节时间线限制，尚未触发总量检验。2/4，101，7.40。补关闭期间的入口拒绝，容量用例用四条合法记录维持总长 104000。4/4，0，13.42。复核综合 2+28，0，14.29，包级 Clippy 0，4.21。

### 显式取消和历史速度

`turns/admission.rs` 按 turn 或 draft 的独立 ID 记录停止意图，身份和会话先校验。即使没有绑定工作区也注册请求。预留、原子认领和每次发送检查关闭状态。命令线程通知已登记的同一 TurnCancel，等已经取得提交许可的外层调用返回，再提交取消终态并回复。等待在 SQLite 写者和调度器之外。条件变量等待限 2 秒，RPC 还包含排队、事务和应答时间。超时不报成功，保留拒绝新派发的标记，允许重试。已进入原生 draining 的请求继续按待核验处理。

- `final_explicit_cancellation_waits_for_held_permit` 覆盖 Turn 和草稿各有无工作区，有绑定的同时解绑。Admitted 屏障位于 acquire 成功后、current 最后的令牌和时效复核前。Stopping 到达后暂停 200 ms，检查许可尚未释放时无成功答复、状态仍为 dispatched、没有持久取消事件，解除屏障后无 TCP 首发。并发解绑可能先提交取消，迟到的 Turn 取消可返回旧轮失效。草稿取消幂等。
- `final_explicit_timeout_retains_a_retryable_stop` 检查超时无确认、释放后重试成功。`final_explicit_stop_never_interrupts_another_member_or_later_turn` 检查停止单个群成员，另一成员完成，下轮不受旧 ID 影响。没有将 current 返回、令牌置位或运行时的 100 ms 关闭等待视作排空。未直接暂停上游已经成功返回 current 后的那条指令。
- `revision_retire_every_retry_and_restore_missing_copy_without_erasing_cache` 等待实际 TextDelta 后再结算，活动期 t 大于零。A 的两个迟到样本使总输出从 4 变为 16，原速度仍为 4000/t，终态实时速率为零。独立的 speed_output 保留原活动窗口的分子，旧行无该字段时以当时活动窗口的输出读取。再把纯迟账移到另一时间桶和删除 B 的新字段，核对重启后曲线无额外零点。费用及 token 系列仍含迟账。
- `revision_history_long_visible_range_or_explicit_refusal` 预先建立 A 的原绑定，确认前水位 2，重建成功后 136。超限用例同时检查新目标和已有绑定，原水位保持 8。

首败 0/3，101，7.84 秒。实测提前应答、未超时拒绝及 80 毫秒活动期的 200 对 50 tok/s。速度定向 2/2，0，12.24。取消等 8/8，0，14.26。综合 2+34，0，14.16。额外跨桶反例首败 0/1，101，10.87，出现 [0.0, 48.19277108433735]，修复后 5/5，0，9.63。包 Clippy 0，3.10。

### 两次历史并发超时对照

`cd226d264a972e9586d898d14375d0a1051f36d2` 的附加全仓格式 1，0.92。包格式、check、Clippy、DAG、全包均 0，用时 0.51、6.74、6.69、0.65、199.45，全包 267/267。禁增量第一轮 24/24，0，15.58，测试 5.92。第二轮 23/24，101，7.43，测试 7.06。两次失败均在同一条禁增量命令的第二轮。以下单跑是保留断言和时限的诊断，运行在各自后续修订的源码上，均 23 filtered out，不算正式轮次。

| 历史候选 | 并发 | 首个 Start 与入口标记 | 失败阶段 | elapsed_us | Spawn 结束至错误采样 μs | 诊断单跑 real / 测试秒 |
|---|---|---|---|---:|---:|---|
| a43d0cd9 | 24 例，6 线程 | Rejected，Ok(0) | initialize timeout | 2823592 | 2726466 | 11.37 / 1.42，1/1，0 |
| cd226d26 | 24 例，6 线程 | Rejected，Ok(0) | initialize timeout | 2810951 | 2793695 | 11.47 / 1.47，1/1，0 |

第二次原始时序为 `marks_us=[4,11766,11829,11840,12087,17049,17052,17254,2810949,0,0,0]`。两批还运行 `concurrent_cold_start_has_bounded_initialize_budget` 和 `dispatch_failure_distinguishes_timeout_eof_and_recheck`，两项均通过。测试输出只给完成顺序，不能证明具体进程同时运行的区间。

定位依据为 `src/platform/startup.rs`、`src/transport/runtime.rs`、`tests/common/mod.rs` 和 `tests/fixture/agent.rs`。一次测试二进制共享编译的夹具内容，每个 HOME 重新写入独立可执行文件，无预热。生产初始化总预算 2700 ms，覆盖重查和启动。两次 Spawn 标记分别已到 97124 和 17254 μs，协议检查、恢复与提交均未到达。错误采样还可能包含失败清理耗时，阶段差值不能直接当作纯读取时间。入口文件仍为零字节，未观察到夹具写入首标记。现有数据无法进一步区分冷启动、系统调度和入口前等待，未据此调整生产时限、授权、测试并发或启动夹具。后续变更只涉及另一个脱组子进程的完成标记。

### a6ad816f 验收和测试判据复核

`a6ad816f2a6a50ac1ea6b1e71127d8265f4d5325` 全仓格式退出 1，0.75 秒，基线 20 个文件 107 段。包格式、check、Clippy、DAG 和全包均退出 0，分别为 0.31、6.13、3.28、0.35、156.57 秒，全包 270/270。禁增量五次各 24/24，均退出 0。real 依次为 15.21、5.99、5.84、5.82、5.82 秒，测试时间 5.86、5.63、5.68、5.66、5.66 秒。该候选的取消事件零条断言存在漏检，以下改正并完整重验。

ddd4d514 相对 a6ad816f 只改 `crates/hex-daemon/tests/wire/live.rs`。可复验命令为 `nice -n 15 cargo test -p hex-daemon --test wire --locked -- final_explicit revision_retire --test-threads=6`。先在旧版 `final_explicit_cancellation_waits_for_held_permit` 的已取消正例中，紧接 UDS 回放 TurnStarted、TurnCancelled 之后复用持证期的 LIKE 查询，期望 1。实际为 0，0/1，退出 101，6.77 秒。序列化标签为 turn_cancelled，Rust 名称 TurnCancelled 匹配不到。UserCancelled 还可能误匹配错误文案。

- `cancelled_events` 按目标 StreamTopic 读取 wire_log，解析每个 StreamPayload。Turn 要求 SessionDelta 的 delta 为 TurnCancelled，session_id 和 turn_id 都相等。草稿要求 ComposeDraft 的 event 为 DraftFailed，draft_id 相等且 error.code 为 UserCancelled。非法 JSON 或 SQL 错误会使测试失败。
- 有无绑定的 Turn 与草稿共四组，绑定时同步竞争解绑。持证 0，释放并等待双方结束后 1，同 ID 重复取消后仍 1。保留 dispatched、无提前 ACK、结束后 closed 和零 TCP 连接断言。应答核对相同 ID 的 TurnCancelAck 与 Unknown 清理状态或 ComposerDraftCancelled。只有绑定 Turn 和解绑竞争时额外允许 NotFound。重复 Turn 必为 NotFound，重复草稿仍回复相同取消确认。
- 无绑定 Turn 与草稿都覆盖超时。Stopping 已到达、dispatched 保留、没有持久取消、RPC 耗时至少 2 秒且返回 Internal。冻结错误映射未区分 Timeout 与其他内部错误，测试结合屏障、时长和状态判断。释放后重试和重复请求均保持唯一终态。首次三项复跑 3/3，退出 0，10.42 秒。
- `final_explicit_acp_cancel_after_initialize_waits_for_driver_exit` 使用真实隔离 agy 夹具。首个 current 已返回，子进程已启动并回答 initialize。下一次出队前暂停 readiness，原租约仍在。确认同一 Turn 的 Closing 后继续持有 200 ms，无应答、无持久终态。放行后只一条取消，重复取消未增加，宿主 dispatched 更新始终一次。单项 1/1，退出 0，6.41 秒。这里测后续派发边界，不计内核写入次数。
- 分桶后按一小时查询，series 总输出 16，末桶 B 为 4。重启核对后另为 A 一笔预置 200 ms 和活动输出 6，再经授权补到 9 并重送同一样本。总量 19，实时 0，两个速度点仍为 30 和 4000/t。已有活动时长由测试库预置。综合 5/5，退出 0，9.82 秒。包 Clippy 退出 0，1.56 秒。加严 ACP 持证观察后冻结版定向复跑 5/5，退出 0，7.80 秒。

### 脱组夹具的完成标记竞态

`ddd4d514a099ec38a40d96c571999b41b688b3de` 的附加全仓格式退出 1，0.77 秒，基线差异相同。包格式、check、Clippy、DAG 退出 0，分别为 0.25、1.78、1.21、0.40 秒。全包第一个失败在 `tests/platform.rs:255` 的 `detached_descendant_is_not_killed_or_reported_as_fully_cleaned`，平台组 6/7，测试时间 2.28 秒。全包至此通过 62 项、失败 1 项，退出 101，30.33 秒，未进入五轮。此前该次全包中的 daemon 24/24，包含 cleanup_barrier。

- 原断言读到 `[]`，期望 `[100,111,110,101]`。读者等待 separate-finished 存在后立刻读取。夹具的 separate 分支用 fs::write 先创建该文件，再写入 done。两步之间可读到空文件。
- 隔离复验沿用 `tests/common/mod.rs` 的 rustc 参数，在 D08 专属目录编译 `tests/fixture/agent.rs`。连续十次分别在独立空目录中以清空环境的子进程运行该二进制，唯一参数为 `separate`，只设置隔离 HOME 和外盘 TMPDIR。观察进程从启动后 375 ms 起，至多等到 3 秒，紧密检查终名存在，首见即读，再等子进程退出后重读。夹具原有启动后 400 ms 延时不变。原版 7/10 首次为空，退出 101，5.42 秒。十次子进程都正常退出 0，退出后全为 done。该最小复验无需 daemon 停止进程或第二个写者即可触发。出现比例仅代表这组放大竞态的观察。
- `91c6d5a72ec1341540dc5c010ad1e1495e9a658d` 相对上一版只改 `tests/fixture/agent.rs` 的 separate 分支。该分支位于初始化入口标记之前，仅在命令行指定 separate 时执行。同目录先写完整 separate-pending 后 rename 到终名。复验空读 0/10，退出 0，5.57 秒。原 `nice -n 15 cargo test -p hex-daemon --test platform --locked -- --test-threads=6` 通过 7/7，退出 0，3.43 秒。保留原 10 ms 轮询、3 秒期限、字节断言、退出状态和清理断言。生产代码相对 a6ad816f 无变化。以下结果在该修订上从头取得。


## 冻结版验收

原工作区执行，时间取 `/usr/bin/time -p` 的 real。D08 检查外盘挂载在 `/Volumes/HexagonBuildCache`，`.git/info/exclude` 第 38 行排除本地 `.cargo/config.toml`。专属目标为外盘 `targets/w15-daemon-live-pty`，5 个构建任务，sccache 目录和 UDS 均在指定外盘。全程导出 `TMPDIR=/Volumes/HexagonBuildCache/tmp` 和 `RUST_TEST_THREADS=6`。新增夹具使用该目录，原有测试自行指定的短路径 `/tmp` 临时 HOME（如 tests/daemon.rs 和 tests/wire.rs）保持基线行为，不用作构建或缓存目录。DAG 在 PATH 首位使用本机 miniconda3 的 Python 3.12.9。

| 命令 | 退出码 | 秒 | 输出要点 |
|---|---:|---:|---|
| `nice -n 15 cargo fmt -p hex-daemon -- --check` | 0 | 0.28 | 无格式差异 |
| `nice -n 15 cargo check --workspace --all-targets --locked` | 0 | 0.80 | Finished dev |
| `nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | 0.35 | Finished dev，无警告 |
| `nice -n 15 python3 scripts/check-workspace-dag.py` | 0 | 0.36 | workspace policy OK，resolved graph OK |
| `nice -n 15 cargo test -p hex-daemon --locked -- --test-threads=6` | 0 | 104.07 | 271 通过，失败 0，忽略 0 |

按 cargo 的顶层结果统计，排除重复打印的夹具子进程。原 203 项未删除或弱化。新增 68 项含两个隔离进程的子入口，不能把这些入口单独视为业务场景。各组通过数为 lib 8、main 0、auth 1、daemon 24、github 2、mcp 14、memory 7、platform 7、properties 4、pty 9、resume 11、scm 14、skills 1、store 11、subscription 2、upgrade 20、wire 128、文档 8。

额外 `nice -n 15 cargo fmt --all -- --check` 退出 1，0.90 秒。首候选亦为 1，0.70 秒。20 个文件共 107 处，逐个核对基线 Git 对象、源码提交对象和工作区 hash-object 一致。以下尾数为各文件差异段数。未改动这些文件。

```text
crates/hex-core/src/auth.rs 1
crates/hex-core/src/autonomy_hooks.rs 5
crates/hex-core/src/fallback.rs 3
crates/hex-core/src/harness_primitives.rs 6
crates/hex-core/src/hash.rs 2
crates/hex-core/src/id.rs 3
crates/hex-core/src/lib.rs 8
crates/hex-core/src/memory.rs 11
crates/hex-core/src/prompt_trigger.rs 4
crates/hex-core/src/scm_worktree.rs 12
crates/hex-core/src/session.rs 7
crates/hex-core/src/switchover.rs 9
crates/hex-core/src/telemetry.rs 8
crates/hex-core/src/upgrade_recovery.rs 1
crates/hex-core/tests/agent_vectors.rs 11
crates/hex-core/tests/model_regressions.rs 3
crates/hex-protocol/src/backend_telemetry.rs 3
crates/hex-protocol/src/primitives.rs 1
crates/hex-protocol/src/test_json.rs 3
crates/hex-protocol/src/tests.rs 6
confirmed 20 107
```

连续五次原命令为 `CARGO_INCREMENTAL=0 nice -n 15 cargo test -p hex-daemon --test daemon --locked -- --test-threads=6`。轮次间未改代码、编译配置或测试时限。

| 轮次 | 退出码 | 通过 | 失败 | 忽略 | real 秒 | 测试秒 |
|---|---:|---:|---:|---:|---:|---:|
| 1 | 0 | 24 | 0 | 0 | 7.53 | 7.06 |
| 2 | 0 | 24 | 0 | 0 | 7.62 | 6.57 |
| 3 | 0 | 24 | 0 | 0 | 6.49 | 6.07 |
| 4 | 0 | 24 | 0 | 0 | 6.27 | 5.79 |
| 5 | 0 | 24 | 0 | 0 | 6.10 | 5.69 |

五轮均包含 `cleanup_barrier_survives_retry_rebind_and_reopen_until_confirmed`，该项在最终全包及五轮中共通过 6 次。历史两次超时原因仍未证实。

## 相对基线的文件清单

按 `git diff --name-status 0528fbeb11b6c7b10ad323fcb7c3927ae8544979 HEAD` 核验。M 为修改，A 为新增。未改任何清单、锁文件或其他包。源码和测试合计 39 个文件，另有本证据文件。

```text
M	crates/hex-daemon/src/lib.rs
M	crates/hex-daemon/src/main.rs
M	crates/hex-daemon/src/platform/process.rs
A	crates/hex-daemon/src/pty/decode.rs
A	crates/hex-daemon/src/pty/mod.rs
A	crates/hex-daemon/src/pty/screen.rs
M	crates/hex-daemon/src/telemetry_store.rs
A	crates/hex-daemon/src/telemetry_store/subscription.rs
M	crates/hex-daemon/src/transport/mod.rs
M	crates/hex-daemon/src/transport/wire/backends.rs
M	crates/hex-daemon/src/transport/wire/compose.rs
M	crates/hex-daemon/src/transport/wire/compose/generator.rs
A	crates/hex-daemon/src/transport/wire/compose/online.rs
A	crates/hex-daemon/src/transport/wire/compose/template.rs
M	crates/hex-daemon/src/transport/wire/mod.rs
M	crates/hex-daemon/src/transport/wire/streams.rs
A	crates/hex-daemon/src/transport/wire/turns/admission.rs
M	crates/hex-daemon/src/transport/wire/turns/driver.rs
M	crates/hex-daemon/src/transport/wire/turns/handoff.rs
A	crates/hex-daemon/src/transport/wire/turns/live/grant.rs
A	crates/hex-daemon/src/transport/wire/turns/live/journal.rs
A	crates/hex-daemon/src/transport/wire/turns/live/manual.rs
A	crates/hex-daemon/src/transport/wire/turns/live/mod.rs
A	crates/hex-daemon/src/transport/wire/turns/live/port.rs
A	crates/hex-daemon/src/transport/wire/turns/live/project.rs
A	crates/hex-daemon/src/transport/wire/turns/live/tool.rs
M	crates/hex-daemon/src/transport/wire/turns/mod.rs
A	crates/hex-daemon/src/transport/wire/turns/providers.rs
M	crates/hex-daemon/src/transport/wire/usage.rs
M	crates/hex-daemon/src/upgrade/mod.rs
M	crates/hex-daemon/src/upgrade/resume.rs
M	crates/hex-daemon/tests/fixture/agent.rs
A	crates/hex-daemon/tests/fixture/live.rs
A	crates/hex-daemon/tests/pty.rs
M	crates/hex-daemon/tests/resume.rs
A	crates/hex-daemon/tests/subscription.rs
M	crates/hex-daemon/tests/wire.rs
A	crates/hex-daemon/tests/wire/demo.rs
A	crates/hex-daemon/tests/wire/live.rs
A	crates/hex-daemon/W15-DAEMON-LIVE.md
```

本地交付保留忽略的 D08 私有配置与专属目标产物。预检归档已收回。测试根目录按用例销毁，夹具进程由用例回收。未触碰共享缓存和服务。
