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

运行连接上界按每代普通读 5、写 5（执行最多 3）、取消/目录/引导/状态各 1、UI 订阅 12、监控 1、急停 2，合计 29。私有通道复用引导槽，停机另留余量。执行满载仍可读、取消、写 PTY 和急停。TestService 和 FetchServiceModels 从调度起 20 秒，更新确认等执行请求保留独立回执预算，进度走单独订阅。人工阅读不占业务写超时。

## 受控与实物验证边界

- 受控 UDS 走真实双向认证、强类型编解码和桌面调用。对端为临时目录的替身，测试不会把合成证明交给真实 daemon。`src/tests/wire_contract/w2a/wave3.rs` 的 dual_windows_power_and_update_rpc、snapshot_scopes_and_unsubscribe、update_owner_first_frame_epoch_gap_and_resync 覆盖 5h/7d、KeepAwake、升级、首帧错后端、计划错配、错序、换代、退订与重同步。backend_confirmation_checks_pin_and_does_not_time_out_live_progress 覆盖错误 pin 和超过 3 秒仍可确认的独立进度流。services_and_model_selection_check_nested_owners 覆盖另两主题。
- all_29_authenticated_sockets_include_monitor_and_both_stops 同时持有 14 条认证 RPC、12 条订阅、1 条监控及两条独立急停，额外执行、私有、订阅和同源急停被拒。slow_execution_saturation_reserves_read_stop_cancel_and_pty 占满 3 个慢操作，验证读、取消、PTY、急停及延迟 Unauthorized/Conflict 不杀代。probe_deadline_counts_setup_and_only_sent_commands_are_unknown 通过回拨调度起点覆盖 20 秒总期限，超时关闭本次连接。
- frozen_host_proof_bytes 复算 6 组已过期强类型编码及 e2644 更新四元组。fixed_deposit_wire_and_boundaries 用桌面实际加密函数核 AAD 70 B、密文正文 37 B、全帧 SHA-256 `1ad92b847cdd55e6631884ef6a6bc4f1603d9dd6ced5862987f2ab17f69c6eb1`，篡改正文及标签均验签失败。`src/tests/wire_contract/w2a/enrollment.rs` 覆盖私有确认前无成功、取消、错绑、过期、畸形指纹、拒绝后挑战不可再取、跨页跨代、更新复用及连接器双路。
- approval_binds_normalized_decision_and_note_through_consumption 核 Hook、ConfirmResume、Abandon 的原生展示、承诺与发送值，含首尾空白非空备注及全空白。approval_rejects_wrong_kind_cancel_reload_and_changed_revision 与 native_allowlist_never_accepts_renderer_proofs_or_keys 覆盖决议错类、取消、换页、修订变更和页面伪造。旧 Hook、恢复命令仅保留线层配对测试。
- #232 e2697 覆盖 #233 的默认工作区初稿。bot_default_workspace_none_preserves_only_on_update 在同一连接上连测更新缺省或 null 与回包有值或无值的四种组合。只有更新 None 保留，显式值须一致，创建 None 不得返回 Some。RemoveProject 仅移书签，UnbindWorkspace 的事务清理归 daemon。
- 真实进程只在一次性 HOME 运行离线样本。managed_default_launch_uses_only_run_and_private_bootstrap 单独用本机受控进程核唯一 run 参数、环境隔离、stdin 引导。未捕获系统网络或钥匙串审计轨迹。实物启动、握手、Pings、空闲急停、回放重同步、composer、D20 等依据既有 8 项。
- **生产未闭环**。指定基点 daemon 的 main.rs 36–84 行普通启动无附加参数，transport/mod.rs 483–502、634–643 取空 Providers。telemetry_store/subscription.rs 26–54 仅收调用方输入，使用 pool 与本机时间，调用仅见测试。platform/guide.rs 102–130 仅支持显式版本与摘要的离线预览。未见普通启动真实权威双窗采样、签名后端发行目录、安装绑定、后端版本及协议探针。桌面核对的 Ping 和 ProtocolInfo 面向 daemon。新服务路由恢复、私有证明登记、Keychain 真实存取及消费仍须新版 daemon 并包复验。
- 原生桥已在 macOS 编译，测试只在临时目录放置合成 CLI 字节并核缺包、错 pin、链路与文件冲突。通知仅测选择与去重。未弹真实授权窗、未点击系统通知、未在签名包中手工录入、未操作真实钥匙串、未执行更新或 Hook、未安装用户 CLI、未请求外部模型。未构建 UI 或跑非 macOS 平台。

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
