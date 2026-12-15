# W3-DESKTOP-V3 验收

只在本地独立工作树 `w3/desktop-v3` 开发。起点 `34b5dd8233a246ccec6015c95da1beb283a0e091`。按放行提交 `ab8342386042987157a49ca143457346574ba3c5` 重放本票改动，沿用集成方的 ring 0.17.14 和协议补丁。本票变更限于 `crates/hex-desktop`，不动清单、锁、其他包或 UI。新接口以架构条目 233 e2624、e2641、e2644、e2649 为准。

## 取舍与边界

- W3-RES-MAIN-MIGRATE 审计第 24–26、57–61 行说明旧版 59 预设和服务路由未进新壳。保留受管普通 run 参数和独立 composer，清环境后仅给固定 HOME、PATH，通过 stdin 引导。默认恢复授权服务的执行方为 daemon 的普通启动入口。桌面不读取凭据、不探测模型、不加互斥启动开关。
- W2-NATIVE-APPROVAL 要求原生动作与目标绑定。沿用 W2 的固定宿主、进程身份、双向认证、单代 socket 及原有 AppKit 桥。仅用强类型 DTO 和确定性校验，按 typesafe-ai 的适用性检查，不让模型判权、重建消息、解释回执或推断写入归属。
- 对照 [NSSecureTextField](https://developer.apple.com/documentation/appkit/nssecuretextfield) 和 [Keychain Services](https://developer.apple.com/documentation/security/keychain-services)。桌面在原生面板取 UTF-8 到可清零缓冲，关闭编辑并清空字段。AppKit 内部不可变字符串的物理擦除未获证明。仅 daemon Vault<Protected> 负责 Keychain，避免双进程各存一份。无 security 工具、明文 IPC、CLI 参数或日志路径。
- e2641 使用 [ring HKDF](https://docs.rs/ring/0.17.14/ring/hkdf/struct.Prk.html) 和 [ChaCha20-Poly1305](https://docs.rs/ring/0.17.14/ring/aead/struct.LessSafeKey.html)。专有请求复用受管认证连接，JSON 头及二进制体分别按 u32 BE 加长度。每次系统随机 nonce，AAD 绑定代次、回执 UUID 和挑战摘要。明文 1–4096 B，正文 29–4124 B。固定随机仅用于单测。
- 参照 [Apple 通知授权](https://developer.apple.com/documentation/usernotifications/asking-permission-to-use-notifications) 和 [通知代理](https://developer.apple.com/documentation/usernotifications/unusernotificationcenterdelegate?language=objc)。仅确认后申请本次启用，在接到已订阅任务完成或查询未解决 Needs You 时发固定文案。按任务或条目修订去重，最多记 256 项，初次回放也可能提醒。点击只激活主窗，不接受任意地址或执行动作。
- CLI 只信同包 `Contents/MacOS/hex` 与构建时 `HEX_BUNDLED_CLI_SHA256`。校验来源、文件模式、所有者和摘要，目标固定 `~/.local/bin/hex`。确认后在已打开目录描述符下复制和复核，macOS SDK 的 O_NOFOLLOW_ANY 与 renameatx_np(RENAME_EXCL) 防止跟链和覆写。目标冲突 blocked，缺源或缺摘要 unavailable，不提权。正式包归 W3-HEX-CLI-BUNDLE。
- 保留 CSP、静态 Shiki 零 Wasm 和浏览器 32 KiB 分块。本票无 UI 资源变更。非 macOS 不提供原生授权能力。

## 接入签名与证据定位

| 入口 | 校验与实现 |
| --- | --- |
| `hex_query({frame})`、`hex_command({frame})` | 按原 ID 返回 ServerFrame，明确匹配的远端错误以脱敏 ProtocolError reject。仅已写业务命令缺可信确认时返回未知结果，不自动重发。见 bridge.rs、pair.rs、v3.rs。 |
| `hex_stream_subscribe({topic?,sinceSeq?,subscriptionId?})`、`hex_stream_unsubscribe({subscriptionId?})` | streams.rs 对 service_events、model_selection(session_id)、quota_windows(backend_id)、keep_awake、backend_update(plan_id) 校验主题、代次、实体、游标。升级逐帧核 plan、backend、内外 seq 与末态。无权威计划时仅做流内一致性，不能据此审批。快照允许跳号，ResyncRequired 终止该 ID。 |
| `hex_native_command({frame})` | 限 BeginCredentialEnrollment、非本机委托 CompleteConnectorAuth、有证明要求的 ResolveNeedsYou。服务与连接器均先普通 Prepare，前端不得传密钥、连接器回执或审批回执。服务的 Begin 仅在私有 DepositCredential 返回 CredentialDeposited 后返回原非密确认，Create/Update 按需匹配本页同代登记的引用、目标与修订。无需新凭据的合法更新可走无回执。连接器本机委托走普通 Complete，由 daemon 核验。见 enrollment.rs。 |
| `hex_confirm_backend_update({requestId,planId,expectedPin})` | 仅本页同代已准备且 runnable 的有效计划。e2644 资源绑定 plan_id、backend_id、pin、display_command，决议绑定命令摘要。展示命令不执行。 |
| 审批共用规则 | approval.rs 单飞原生确认，取消为 user_cancelled，不可重试。复核页面、应用焦点代、Peer、时限。Hook 与恢复只走 ListNeedsYou 权威条目，前后核修订，直接命令两入口均拒。资源摘要是完整 entry，决议摘要是同一份 (decision,note)。纯空白转 None，非空原样，new_command_id 强制 None。私有 AttestHumanApproval 登记后注入一次性 ID。隐藏 fence、磁盘身份、候选命令及原子核销归 daemon。 |
| `hex_cli_status()`、`hex_install_cli()`、`hex_enable_notifications()` | 前两者返回 `{status}`，枚举 installed、available、blocked、unavailable。后者返回 bool。均无参，见 native.rs、native.m。 |
| D29-6/8 | 引用限定本会话 target_session_id、target_seq 和 240 字符摘录。IDE 显式 session_id 与 scope_id、相对路径、UTF-8 正文 ≤48 KiB、整帧 ≤64 KiB。精确核回执路径、长度、完整正文摘要。授权代次、文件系统隔离、CAS 及回滚 post_sha256 归 daemon，手动保存不附加 Agent 归属。 |

冻结 frames.rs 的 40 个 QueryRequest、78 个 CommandRequest、40 个 QueryResponse、72 个 CommandResponse 和 13 组主题及事件均核对桌面引用。请求通过穷尽匹配分派，私有命令只允许对应原生路径。该清点不意味着各业务均通过真实端到端验证。

运行连接上界按每代普通读 5、写 5（执行最多 3）、取消/目录/引导/状态各 1、UI 订阅 12、监控 1、急停 2，合计 29。私有通道复用引导槽，停机另留余量。执行满载仍可读、取消、写 PTY 和急停。TestService 和 FetchServiceModels 从同步 invoke 入口起共用各自的 20 秒截止时间，更新确认等执行请求保留独立回执预算，进度走单独订阅。人工阅读不占业务写超时。

## 受控与实物验证边界

- 受控 UDS 走真实双向认证、强类型编解码和桌面调用。对端为临时目录的替身，测试不会把合成证明交给真实 daemon。`src/tests/wire_contract/w2a/wave3.rs` 的 dual_windows_power_and_update_rpc、snapshot_scopes_and_unsubscribe、update_owner_first_frame_epoch_gap_and_resync 覆盖 5h/7d、KeepAwake、升级、首帧错后端、计划错配、错序、换代、退订与重同步。backend_confirmation_checks_pin_and_does_not_time_out_live_progress 覆盖错误 pin 和超过 3 秒仍可确认的独立进度流。services_and_model_selection_check_nested_owners 覆盖另两主题。
- all_29_authenticated_sockets_include_monitor_and_both_stops 同时持有 14 条认证 RPC、12 条订阅、1 条监控及两条独立急停，额外执行、私有、订阅和同源急停被拒。slow_execution_saturation_reserves_read_stop_cancel_and_pty 占满 3 个慢操作，验证读、取消、PTY、急停及延迟 Unauthorized/Conflict 不杀代。probe_deadline_counts_setup_and_only_sent_commands_are_unknown 通过回拨调度起点覆盖 20 秒总期限，超时关闭本次连接。
- frozen_host_proof_bytes 复算 6 组已过期强类型编码及 e2644 更新四元组。fixed_deposit_wire_and_boundaries 用桌面实际加密函数核 AAD 70 B、密文正文 37 B、全帧 SHA-256 `1ad92b847cdd55e6631884ef6a6bc4f1603d9dd6ced5862987f2ab17f69c6eb1`，篡改正文及标签均验签失败。`src/tests/wire_contract/w2a/enrollment.rs` 覆盖私有确认前无成功、取消、错绑、过期、畸形指纹、拒绝后挑战不可再取、跨页跨代、更新复用及连接器双路。
- approval_binds_normalized_decision_and_note_through_consumption 核 Hook、ConfirmResume、Abandon 的原生展示、承诺与发送值，含首尾空白非空备注及全空白。approval_rejects_wrong_kind_cancel_reload_and_changed_revision 与 native_allowlist_never_accepts_renderer_proofs_or_keys 覆盖决议错类、取消、换页、修订变更和页面伪造。旧 Hook、恢复命令仅保留线层配对测试。
- #232 e2697 覆盖 #233 的默认工作区初稿。bot_default_workspace_none_preserves_only_on_update 在同一连接上连测更新缺省或 null 与回包有值或无值的四种组合。只有更新 None 保留，显式值须一致，创建 None 不得返回 Some。RemoveProject 仅移书签，UnbindWorkspace 的事务清理归 daemon。
- 真实进程只在一次性 HOME 运行离线样本。managed_default_launch_uses_only_run_and_private_bootstrap 单独用本机受控进程核唯一 run 参数、环境隔离、stdin 引导。未捕获系统网络或钥匙串审计轨迹。实物启动、握手、Pings、空闲急停、回放重同步、composer、D20 等依据既有 8 项。
- **生产未闭环**。指定基点 daemon 的 main.rs 36–84 行普通启动无附加参数，transport/mod.rs 483–502、634–643 取空 Providers。telemetry_store/subscription.rs 26–54 仅收调用方输入，使用 pool 与本机时间，调用仅见测试。platform/guide.rs 102–130 仅支持显式版本与摘要的离线预览。未见普通启动真实权威双窗采样、签名后端发行目录、安装绑定、后端版本及协议探针。桌面核对的 Ping 和 ProtocolInfo 面向 daemon。新服务路由恢复、私有证明登记、Keychain 真实存取及消费仍须新版 daemon 并包复验。
- 原生桥已在 macOS 编译，测试只在临时目录放置合成 CLI 字节并核缺包、错 pin、链路与文件冲突。通知已测选择、去重及模拟主窗点击，见下方 #228 复验。未弹真实授权窗、未点击系统通知、未在签名包中手工录入、未操作真实钥匙串、未执行更新或 Hook、未安装用户 CLI、未请求外部模型。未构建 UI 或跑非 macOS 平台。

## 执行记录

D08 统一 nice -n 15，独占外盘 `/Volumes/HexagonBuildCache/targets/w3-desktop-v3`，外盘 tmp、5 个 Cargo 作业、6 个测试线程。忽略的 `.cargo/config.toml` 由共享 info/exclude 第 38 行排除，sccache 目录、30G 和 UDS 强制指定到外盘。Python 使用已有 3.13.14，依赖图检查离线执行。

| 命令（均在 nice -n 15 下） | 最终退出码 | 结果 |
| --- | --- | --- |
| `cargo check --workspace --all-targets --locked` | 0 | Cargo 3.02 s |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | Cargo 2.37 s |
| `python3 scripts/check-workspace-dag.py` | 0 | workspace policy OK，resolved graph OK |
| `cargo test -p hex-desktop --locked -- --test-threads=6` | 0 | 136 通过，0 失败，8 忽略，10.95 s。与起点逐名求差，原 113 全保留，新增 23 |
| `cargo build -p hex-daemon --locked` | 0 | 指定基点 debug 二进制，37.98 s |
| `cargo test -p hex-desktop --locked -- --ignored --test-threads=6` | 0 | 原 8 项逐名核对，两次 8/8，分别 10.67 s、5.54 s |
| `cargo fmt -p hex-desktop -- --check`、`git diff --check` | 0、0 | 无格式或空白差异 |
| `/usr/bin/clang -fobjc-arc -Wall -Werror -fsyntax-only native.m` | 0 | macOS 原生桥 |

### 失败、修正及测量

1. 起点常规测试 0，113 通过，8 忽略。开发阶段编译因内部文档注释位置与 SHA 类型处理退出 101，定向 Clippy 因不必要的 fold 退出 101，均已修正。整合前完整常规测试 0，124 通过。整合后第一轮 101，133 通过、1 失败，新增探测超时用例暴露未归还的租约会杀掉整代。限定为本次连接失败后复跑 0，134 通过。补 29 连接和默认工作区回归后为表中 136 项。
2. 起点 daemon 的实物入口首次 101，2 通过、6 启动失败，隔离重跑 0，8 通过。指定整合基点 daemon 的 SHA-256 为 `56966cfcc8b807811888c0cad0a627cade81e03c749c6bdafba0b88b9858dcf2`。用 0700 临时目录和同摘要副本实测。原启动总预算为 3 秒，整合后 8 项各轮通过数依次为 0、8、0、2，对应退出 101、0、101、101。另取新副本单跑 real_sidecar 首次 101，3.43 s，报 BackendUnavailable，未换二进制紧接着两轮 8 项均为 0，8/8。失败集中在启动、认证或首次 Ping，未证明具体 OS 根因。
3. 只把受管冷启动总预算独立为 10 秒（host.rs 的 COLD_START），不改变子进程引导、认证、Feed、普通 RPC 的 3 秒限制及急停的 200 ms 派发预算。受控启动夹具故意等 3.15 秒，核引导后才允许继续。修正后新副本首次 8/8，另一新副本首次单跑 real_sidecar 退出 0，10 次拉起中第 1 次就绪 1.042 s，随后全组 8/8。该调整增加了异常子进程迟迟不提供 socket 时的失败等待时间，未把实测作为稳定上限。
4. 最后一轮 real_sidecar 十次就绪 99.26–196.12 ms，握手后 `ps -o rss=` 采样子进程 17696–17824 KiB，1000 次 Ping 的 p50/p95/p99 为 21.5/35.5/58.291 µs。仅供本机外盘 debug 版参考，未测 WebView/正式包内存。
5. 内盘 `~/Library/Caches/Mozilla.sccache` 普通文件总字节数前后均为 3038830，增量 0 B。隔离目录和副本由测试结束钩子移除，无自有子进程残留，保留共享缓存与专用构建目录。没有推送。

## #228 双轴修复与复验

从 `5167ae9cde213d167cee931ef976b7e3f983d372` 追加，祖先仍为 `ab8342386042987157a49ca143457346574ba3c5`。按 typesafe-ai 复核适用性，授权、配对、语言选择和文案插值均由本地确定性代码完成。没有引入模型、依赖、配置开关或新跨端字段。

### 修前复现

保留原行为，仅开放入口时刻及测试夹具后，执行 `cargo test -p hex-desktop --locked recheck:: -- --test-threads=6` 退出 101，0 通过、6 失败，30.03 s。下表用例见 `src/tests/wire_contract/w2a/recheck.rs`。

| 修前反例 | 修正及复验范围 |
| --- | --- |
| `probe_deadline_includes_another_callers_cold_launch` 等待另一启动者时超过剩余预算 | main.rs:137、457 在同步调用入口记录 Instant，查询与命令共享相同传递规则。bridge.rs:24、332、444、465 由同一开始时刻和 PROBE_LIMIT 推出绝对截止时间。涵盖调度、准入、bound、managed 锁、启动、租用、认证和整帧读写。独立冷启动 10 s、认证 3 s、急停 200 ms 不变。 |
| `cancelled_checkout_preserves_authenticated_generation` 等待认证时取消导致 Peer 失效 | links.rs:104、142 在交接和认证前标记隔离，交接收方撤销仅回收该 socket。wire.rs:276、399 区分本地时限与实际传输失败。补测停放交接、持有中止、握手超时、错误证明、部分帧头。核对执行槽释放、未写不可用、已写命令未确认、同代订阅及读、取消、PTY、急停。 |
| `delayed_update_ack_does_not_retire_the_progress_subscription` 在 30 s 等待 ACK 到期后整代失效 | 同代权威计划被领取，持续 6 帧进度未冒充 ACK，超时只关闭本次连接并返回未知。随后第 7 帧、读控、急停及退订成功，计划不能二次领取。另测错计划、错后端、Conflict、Unauthorized、不重发及真实 EOF 断代。 |
| `missing_first_draft_delta_is_rejected` 接受了缺首帧的日志 | streams.rs:493 依协议 frames.rs:1112–1115 和 daemon 的 read_log，时间线和草稿从 since_seq 或 0 的下一号开始。已见序号去重，缺口终止，保留权威 ResyncRequired。覆盖首帧、续传、重复、间隙、SafeU64::MAX 和快照跳号。保留 PTY 无游标首帧语义。旧去重夹具从 0→12→13 调整为 0→1→2。 |
| `reply_must_precede_the_accepted_message` 接受自身和未来引用 | pair.rs:441 核目标会话、引用内容以及 target_seq 严格早于 user_entry_seq，与历史消息规则一致。 |
| `project_receipts_match_the_requested_bot` 接受显式默认 Bot 错配 | v3.rs:515–546 新增项目精确匹配含 None 的默认 Bot，更新的 Some 必须一致。更新缺省或 null 同为 None，允许服务端保留已有值或仍无值。基点协议仅携带可选值，未找到该版 daemon 的项目处理器，不能从该回包独立证明旧值。未改 #232 e2697 的 Bot 默认工作区、书签或解绑行为。 |

### 原生窗口和语言

- 修前 native.m 的主窗引用只在审批面板检查焦点时赋值。现由 main.rs 的主文档加载事件和 native.rs:68 在主线程按 main 标签、已加载状态和可信来源绑定。native.m:113、123 只接受应用前缀及规范 UUID 的默认通知点击，只匹配 AppKit 存活窗口的身份，忽略其他目标和面板。未就绪时合并待处理点击，可信重绑后恢复并聚焦，不接受 URL 或脚本。
- `src/tests/notification.m` 编译进单独的临时可执行文件，用模拟 NSApp、主窗和旁窗调用同一点击处理函数。覆盖无面板的冷启动点击、非法动作与标识、未就绪、重绑、恢复与重复聚焦。未创建真窗、未投递系统通知或弹权限框。此夹具不证明签名包的操作系统唤起行为。
- 对照 AGENTS.md 和 content.md 第 46 行，原生面板、按钮、凭据、审批决议、影响提示、CLI 及通知统一到 `src/native/text.rs` 的 native 键。按 macOS 首选语言选择 zh-CN、zh-TW、en、ja、es、pt、fr，未知回退 en。使用 i18next 命名占位符子集，单次插值，不读取页面文案或 localStorage。权威技术字段、路径、ID、指纹、命令及用户备注不翻译。显示缓冲不足时拒绝，不截短后批准。
- `every_key_has_seven_translations_with_identical_parameters` 检查所有键七语非空、参数逐一出现且无残留占位符。`preferred_language_and_literal_parameters` 核区域回退、Unicode、完整 SHA-256 及参数中伪占位符不会二次展开。未在实际 AppKit 面板测排版，也未做人译审校。

### 复验记录

沿用 D08 外盘目录与已排除的 .cargo 配置，nice -n 15、5 个构建任务、6 个测试线程、Cargo 离线。构建和复验串行执行，发现其他编译进程时延后重构建。门禁采用仓库既有版本，DAG 使用本机 Python 3.13.14。

- 修后定向 6/6 和扩展后 10/10 退出 0。首轮常规全量退出 101，147 通过、1 失败、8 忽略，新增并发冷启动夹具报 Elapsed。旧夹具有两个等待点，无法断言哪个到期。改为固定首个 Host::peer future 并在首次挂起时持锁，用同一运行时调度两条等待请求，消除对子进程文件信号的依赖。生产超时未放宽。首次重跑退出 0，148 通过、8 忽略，33.90 s。隔离 8 项退出 0，5.17 s。随后增强满槽准入与部分帧头反例，并统一显示技术字段。
- 增强后的第一次全量退出 101，147 通过、1 失败、8 忽略。既有 `cancel_during_bootstrap_reaps_only_owned_child` 在等待子进程标记文件时超过 3 s，未改基线测试及超时，单项连续 3 次退出 0（0.50、0.64、0.43 s），同代码全量重跑退出 0（148 通过、8 忽略，34.14 s）。资源调度脚本在其他编译进程启动时以 75 延后该轮实物入口，未把这轮算作实物通过。不能排除高负载下标记等待再次超时。

### #232 首发状态补核

`src/tests/wire_contract/w2a/recheck.rs:500` 的 `first_turn_and_new_peer_preserve_unknown_without_implicit_probes` 用同一桌面状态依次绑定两个独立的本地受管连接替身和一个远程服务场景。ListServices 保留 LocalNoKey 或 Stored，ListBackends 保留 Unknown 和协议给出的非 Ready 标志。已可读目录、已接受发送都不会引发桌面授权升级。逐条核收到的请求及已打开连接的剩余字节，检查无探测、重发或额外连接。远端拒绝仍返回 Unauthorized。仅由模拟 daemon 发出 BackendUpdated 的 NotRequired 与撤回到 Unknown。

对应 v3.rs:97、259–280，pair.rs:190–192，onboard.rs:134–159，streams.rs:572。宿主没有 Ready 前置条件，不判定本地服务豁免。精确推理绑定、成功终帧、失败撤回、远程授权均由 daemon 判定。受控换代不证明实物 daemon 重启后的状态持久性或真实推理成功。未改生产线路，未新增构建目标。

### 最终门禁和清理

| 命令 | 退出码 | 结果 |
| --- | ---: | --- |
| `cargo check --workspace --all-targets --locked` | 0 | 5.90 s |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | 3.08 s |
| `python3 scripts/check-workspace-dag.py` | 0 | workspace policy OK、resolved graph OK |
| `cargo test -p hex-desktop --locked -- --test-threads=6` | 0 | 149 通过、0 失败、8 忽略，33.61 s |
| `cargo test -p hex-desktop --locked -- --ignored --test-threads=6` | 0 | 8 通过、0 失败，7.77 s |
| `cargo fmt -p hex-desktop -- --check`、`git diff --check` | 0、0 | 无格式或空白差异 |
| `/usr/bin/clang -fobjc-arc -Wall -Werror -fsyntax-only native.m` | 0 | 在 src 目录执行 |
| `/usr/bin/clang -fobjc-arc -Wall -Werror -framework AppKit -framework UserNotifications tests/notification.m -o "$dir/click"` 及 `"$dir/click"` | 0、0 | 受控原生通知点击夹具 |

按测试全名和状态比对专用构建目录下 w3_tests.log、w3_real.log 与 fix_tests.log、fix_real.log。原 136 个常规用例及 8 个隔离实物入口均保留，新增 13 个常规用例，另有独立原生夹具。实物复用已核 SHA-256 的基点 daemon，摘要与上文相同。未重新构建 daemon，未使用真实外网、密钥、安装或高危操作。

内盘 Mozilla.sccache 普通文件总字节前后均为 3038830，增量 0 B。自有临时副本、点击夹具二进制和一次性 HOME 已清理，未见本票子进程残留。保留外盘构建目录、日志与共享缓存。修改范围仅 crates/hex-desktop，无清单、锁文件或其他包的修改。未推送。时间预算基于单调时钟和异步取消，不能抢占阻塞中的系统调用。独立 Standards 与 Spec 复验由协调方安排。

## #228 Standards 再复验

本轮从 `3803c5e442cadb73bb450a0a0748a94cc68570d4` 追加。固定祖先为 `ab8342386042987157a49ca143457346574ba3c5`。下文行号相对 `crates/hex-desktop/src`。依据 W2A-DESKTOP.md 第 140 行及 README.md 第 35、56 行检查清理时序、实际连接数和旧代失联。

### 先红后绿

先只加受控回归，运行 `cargo test -p hex-desktop --locked standards_ -- --test-threads=6` 退出 101，4 失败、2 通过，3.01 s。修正后同一命令退出 0，6/6，3.03 s。高水位和旧页用例均使用单线程运行时，在指定轮询之间不让出执行权。没有用睡眠猜测任务是否完成。

| 修前实际结果 | 修复位置及复验 |
| --- | --- |
| 旧页退订遇断管后 `m.peer.live()` 为假。活跃流 EOF 断代对照通过 | wire.rs:213、233、250 共用逐段写和每段代际复核。订阅写不在底层直接断代，streams.rs:378、390、423 在页面读锁内决定错误归属，不跨 I/O 持锁。原任务身份屏障保留。stream/navigation.rs:394、420 在旧投递悬挂时关闭旧对端，换页并同步接纳同 ID。旧清理退出后，新页正常收帧、读、取消、PTY、急停及退订。活跃 EOF 仍失联并退役该 ID。 |
| 监控 1、UI 流 12、RPC 14、双急停 2 已在途。取消停放连接的交接后，非阻塞监听端实际接到了第 30 条连接 | links.rs:21、58、163、203 由槽锁保护建连及在用期。停放时把槽的第二个所有权引用与 socket 一同传送，取消接收后先关闭描述符再释放该引用。空槽只有独占引用时才可建连，仍在交接就跳过或返回限流。没有增加连接、等待队列或轮询重试。wave3.rs:964 在旧任务运行前立即复借，必须同步限流且监听队列没有新连接，旧端 EOF 后重新认证回到 29，双急停均收到回执。recheck.rs:632 另测执行池满额、跳过占用槽和全容量归还。 |
| 审批私有回执在首字节前或正文内真实 EOF 后，Peer 仍存活。纯本地超时、取消和明确拒绝对照通过 | approval.rs:285 和 wire.rs:419 使用一次整帧期限，真实读错误交给当前 Peer，超时和拒绝分别处理。wave3.rs:1188–1268 覆盖首字节、半个头、部分正文、停在正文的本地截止、取消和 Rejected。检查无二次领取、无后续业务连接，错误仅返回固定诊断。enrollment.rs 测试夹具第 98、110 行另测认证后断开和密文登记后回执截断，核对合成标记不出现在明文帧或返回诊断，草稿不可复用。 |

表中测试文件位于 `tests/wire_contract/w2a`。读写测试使用临时 UDS 对端和合成材料。未触碰真实 Keychain，未执行升级、Hook、真实模型请求或系统通知。高水位证据来自受控连接及真实监听队列，未测正式签名包的系统级流量。

### 原生七语对账

核对 ui/package.json 的 i18n 命令和 ui/scripts/check-i18n.mjs 的 I18N_LOCALES_DIR 入口。脚本接受目录下七个语言名的 JSON，以 en 为参照，检查缺键、多键、空文本和占位符多重集。实测资源为 `native/text.rs`，SHA-256 `c417bd3e4f59011c2e477b92c27b7838698fcceeb22d4847e029f242258ab99c`。

- 在 D08 外盘新建临时目录。从 `messages!` 实际声明按顺序逐行读取键及参数，使用 Python `JSONDecoder.raw_decode` 消费完整字符串数组，要求分号、无剩余未解析行、键唯一、数量等于声明数且非零。按 Language 与资源声明顺序导出 zh-CN、zh-TW、en、ja、es、pt、fr 的 `{"native":{…}}`。逐项比对每种语言的占位符与 Rust 形参，未复制翻译或修改 UI。
- `I18N_LOCALES_DIR="$dir/locales" npm --prefix ui run i18n` 退出 0。每语 24 键共 168 个非空文本，每语 9 个参数化键共 37 个参数，七语合计 259 个参数。install 1、push 1、setup 1、hook 5、review 6、recovery 7、update 8、service 5、connector 3。另有 15 个无参键。Rust 侧原有七语和字面量插值测试仍运行。
- 只在临时 fr.json 把 native.install 的 path 换成 changed，再运行同一 Node 脚本退出 1，恰报 1 项参数不符。首次外围日志匹配误把摘要和键名当作同一行，校正匹配后重新导出复验，正例 0、反例 1、外围检查 0。临时资源和 npm 缓存已移除。此项证明原生资源键和参数一致性，不覆盖 UI 全量文案、人译质量或实际面板排版。

### 本轮门禁与清理记录

本轮均以 `nice -n 15` 启动，D08 既有配置及排除规则已核对，使用外盘专用目标目录、临时目录与共享 sccache。Cargo 离线，5 个构建任务，6 个测试线程，检查与测试串行运行。未重建 daemon。

| 命令 | 退出码 | 结果 |
| --- | ---: | --- |
| `cargo check --workspace --all-targets --locked` | 0 | 6.51 s |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | 5.79 s |
| `python3 scripts/check-workspace-dag.py` | 0 | workspace policy OK、resolved graph OK |
| `cargo test -p hex-desktop --locked -- --test-threads=6` | 101 → 0 | 首次 155 通过、1 失败、8 忽略，33.65 s。原代码复跑 156 通过、0 失败、8 忽略，33.87 s |
| `cargo test -p hex-desktop --locked managed_default_launch_uses_only_run_and_private_bootstrap -- --test-threads=6` | 0 | 两轮全量之间单独运行既有失败用例，1 通过，3.65 s |
| `cargo test -p hex-desktop --locked -- --ignored --test-threads=6` | 0 | 8 通过、0 失败，9.26 s。使用 0700 临时目录中已核摘要的独立 daemon 副本 |
| `cargo fmt -p hex-desktop -- --check` 与 `git diff --check` | 0、0 | 无格式或空白错误 |

首次全量的既有受管启动夹具报告 NotFound，未见预期的 checked 文件。未能从该错误判定失败发生在脚本启动、环境检查、等待还是文件写入。没有改变启动逻辑、测试时限或测试线程数，保留此间歇失败风险。原 149 项与 8 个实物入口按测试全名及状态逐项核对，均保留。新增 7 项，另扩充既有合成凭据登记用例。离线 daemon 的 SHA-256 为 `56966cfcc8b807811888c0cad0a627cade81e03c749c6bdafba0b88b9858dcf2`。

内盘 `~/Library/Caches/Mozilla.sccache` 普通文件字节合计前后均为 3038830，增量 0 B。临时资源、daemon 副本和测试 HOME 均已清理，未见自有测试子进程残留。保留外盘缓存及专用目标目录中的 std_*.log 证据。两次基准差异均限桌面包，未修改 Cargo 清单或锁文件、协议、UI 或脚本。仅本地提交，待两轴独立复验。

## #228 Spec 复验 · 换页与流错代

从 `51ea0b539d1c8a0df7a7ddda99d16af1dfb05962` 追加，累计基点 `ab8342386042987157a49ca143457346574ba3c5`。按 W2A-DESKTOP.md 第 140 行复查，旧版在接收成功后释放页读锁，随后调用能终止共享 Peer 的 `check_epoch`。此时换页已可完成且同 ID 可重新入表。清理时比较任务 ID 只能防止误删。

- 在 `src/tests/wire_contract/w2a/stream/navigation.rs:436–514` 使用受控 UDS 和仅测试启用的单次屏障。旧任务读完事件、通过第一次页检查后停在同一次 poll 内，另一线程换页并完成同 Peer 同 ID 新订阅登记，再释放旧任务。两个通道限定先后次序，无 sleep。超时只用于识别阻塞。
- 修前 `cargo test -p hex-desktop --locked page_epoch_ -- --test-threads=6` 退出 101。仅外层错误的 `page_epoch_reuse_before_outer_check`、仅 CUA 内层错误的 `page_epoch_reuse_before_cua_check` 均在第 484 行 `m.peer.live()` 失败，当前页先处理的对照通过。
- `src/streams.rs:396–406、500–505` 在原 watch 页读锁下复核文档并完成外层和 CUA 内层检查。换页写锁先完成则丢弃旧帧，检查先获锁则错代仍终止对应 Peer。锁序为页读锁到 Peer 结束信号，结束信号临界区不反向取页锁。未持页锁等待 I/O、投递、回调或获取订阅表。建连、退订和读取失败在第 428、434、487 行经相同保护处理，迟到删表仍核任务 ID。宿主私有 CUA 观察、Ping、RPC 和停放连接按各自连接代运行，未改其失联判定。
- 修后同命令退出 0，3 项通过。旧任务完成且旧投递通道无帧，新流收到有效快照，查询、取消、PTY 输入、急停逐一核对回执，正常退订。对照 `page_epoch_active_outer_and_cua_mismatch_retire_peer` 对两类错代均核实 BackendUnavailable、Peer 终止和 ID 退役。直接串行运行同一测试二进制 50 轮，每轮 `page_epoch_ --test-threads=6`，150 项次通过，未见挂起。

### 本轮串行验收

沿用 D08 排除与强制外盘配置，`nice -n 15`、Cargo 离线、构建 5 任务、测试 6 线程。逐项对比上一轮 std_tests.log 和 std_real.log 的测试全名及状态，保留原 156 项和 8 个实物入口。

| 命令 | 退出码 | 结果 |
| --- | ---: | --- |
| `cargo check --workspace --all-targets --locked` | 0 | 2.46 s |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | 3.54 s |
| `python3 scripts/check-workspace-dag.py` | 0 | workspace policy OK、resolved graph OK |
| `cargo test -p hex-desktop --locked -- --test-threads=6` | 0 | 159 通过，0 失败，8 忽略，34.14 s |
| `cargo test -p hex-desktop --locked -- --ignored --test-threads=6` | 0 | 8 通过，0 失败，7.69 s。外盘临时副本 SHA-256 与上轮一致，未重建 daemon |
| `cargo fmt -p hex-desktop -- --check`、`git diff --check` | 0、0 | 无格式或空白错误 |

本轮受管启动夹具通过，保留上轮 NotFound 间歇失败记录，未调整任何时限。并发反例在受控 UDS 中固定调度，未在正式签名应用的 WebView 中重现换页竞态。未发起真实模型请求或操作用户钥匙串。清理核对首次遍历共享临时目录时其他短时文件消失，find 退出 1，改为仅匹配本次临时目录前缀后核对通过。无自有临时副本或测试子进程残留。内盘 Mozilla.sccache 普通文件字节数前后均为 3038830，增量 0 B。保留外盘共享缓存和专用目标目录下的 epoch_*.log。累计 30 文件、本轮 3 文件均限桌面包，未改清单或锁文件。
