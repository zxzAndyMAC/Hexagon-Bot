> 最新结果见 [W1W 定向复验](W1W-FOLLOWUP.md)，包含双订阅顺序复现、两轮 110 项全量测试及原离线首正文实测。[独立复核修订](W1W-RECHECK.md) 保留 6f5946cb 的结果。下方保留 ab052a40 当时的结果。

# W1W daemon verification

本节对应 `w1w/hex-daemon-wire`，基线 `68145423324c52725fcc557ab8819a5b51d9a645`，下方 W1A 保留历史口径。仅修改 hex-daemon，原锁文件与其他包不变。受控驱动只做本地内存计算，未使用真实账户、供应商、系统按键或原生 CUA。

## 桌面离线入口

1. 以私有临时 HOME 和其下的 `.hexagon/v2/run` 启动 `hex-daemon <run>`，cwd 设为此临时 HOME，stdin 私有管道交付一次性 32 字节随机应用密钥并关闭。客户端连接 `<run>/daemon.sock`，按 `tests/wire.rs::Peer::connect` 完成双向认证。每帧 4 字节大端长度加 JSON，最大 64 KiB。命令、查询按 request_id 关联。会话和流都允许同连接交错。
2. Ping → ProtocolInfo → CuaGlobalSnapshot → 用全新 UUIDv7 订阅 CuaGlobalStatus(None)，验证 Pong、ProtocolInfo、首帧和内层 epoch 一致。订阅首帧直接是 StreamEvent。空闲 count 为 0，不发 ACK。
3. 新库 ListBots 选择 Offline demo。CreateSession 传 DirectBot、Unbound 和空标题选项。LoadSession 后以新 ID 和 since_seq=None 订 SessionTimeline，再 SendMessage，附件和提及留空。另订 UsageMicroCard 看实时速率。文本 `/demo 429` 在只读字数工具返回后触发一次受控额度耗尽。观察 ToolEvent、Switchover、TextDelta、TurnCompleted 和递增 attempt_epoch。重复提交新消息是新 turn。手动切换用 ListFallbackChains 中另一个槽与当前 turn 和 Bot，取消用 CancelTurn。
4. StartComposeDraft 传 Group 与一句描述，订 ComposeDraft(None) 取 DraftDelta 和 DraftReady，编辑后用同一 draft_id ConfirmComposeDraft，start_session=true。向新会话发 `/demo 429` 时只有首 Bot 切换。确认完全相同的请求跨重启复用回执。离线 Composer 按输入构造带明确标签的模板，没有调用模型。`/demo estimate` 验证估算额度不会触发切换。`/demo unknown` 在隔离会话模拟未知写，阻止继续执行，重启也不重放。
5. 退订用 Unsubscribe。私有 Shutdown 控制帧返回 Ok，等待子进程退出 0。最小复测用下文环境运行 `nice -n 15 cargo test -p hex-daemon --test wire --locked -- --test-threads=6`。

## 冻结协议索引

按 `crates/hex-protocol/src/frames.rs` 逐项列出。路径从 `src/transport/wire/` 起，入口为 `Kernel::route` 和 AuthGate。测试名是 `tests/wire.rs` 的唯一过滤前缀。除明确标记的受控宿主外均用独立客户端和真实子进程。拒绝项仅证明拒绝契约。

| QueryRequest | 路径和结果 | 证据 |
| --- | --- | --- |
| ProtocolInfo | boot 事务递增 epoch，query 返回本实例版本 | authenticated_instance |
| ListSessions | sessions::query 搜索、排序、限量并投影 CUA | logical_workspace |
| LoadSession | sessions::query 分页账本和活动 turn，关联受管 CUA | load_subscribe、control_requires |
| ListBots | catalog::query 读取 Bot | editable_roster |
| GetBot | catalog::query 按 BotId 读 soul 修订 | editable_roster |
| ListGroups | catalog::query 读取群 | editable_roster |
| GetGroup | catalog::query 按 GroupId 读群 | editable_roster |
| ListFallbackChains | catalog::query 读有序槽 | editable_roster |
| QueryMemories | notes::query 授权、过滤、置顶、脱敏 | shared_worktree |
| ListBackends | backends 缓存状态和类型过滤 | backend_snapshots |
| GetUsageReport | usage::drain 和 usage 窗口聚合 | usage_tick、ledger_lock |
| ExportUsageReport | export_usage 生成 JSON 或 CSV | usage_tick |
| GetCuaRun | CuaSupervisor::global 按会话过滤 | idle_global、control_requires |
| CuaGlobalSnapshot | CuaSupervisor::global 受管状态 | idle_global、shortcut_rounds |
| DebugLogStatus | ../logs/files::status 按管理分区计数 | scoped_diagnostics、concurrent_rotation |

| CommandRequest | 路径和结果 | 证据 |
| --- | --- | --- |
| CreateSession | sessions::create 校验目标和逻辑分区，事务保存 | logical_workspace |
| BindWorkspace | sessions::change 校验空绑定并追加历史 | logical_workspace |
| SwitchWorkspace | sessions::change 替换已有绑定并追加历史 | logical_workspace |
| DetachWorkspace | sessions::change 退回 Unbound | logical_workspace |
| SendMessage | turns::apply → 核心 FSM → driver → 账本和流 | load_subscribe、quota_drains |
| CancelTurn | turns 检查 session 与 turn，取消并清理 | manual_switch |
| SwitchTurnBackend | turns 校验 Bot 和槽，下一轮或终止交接 | manual_switch |
| UpsertBot | catalog::save_bot 校验链和内容 | editable_roster |
| DeleteBot | catalog::command 检查引用再删除 | editable_roster |
| UpdateBotSoul | catalog::command 修订号栅栏 | editable_roster |
| PolishBotSoul | 本地整理与压缩，定制模型指令不可用 | editable_roster 仅压缩 |
| UpsertGroup | catalog::save_group 校验成员和路由 | editable_roster |
| DeleteGroup | catalog::command 检查引用再删除 | editable_roster |
| UpsertFallbackChain | catalog::save_chain 原子保存有序槽 | editable_roster |
| DeleteFallbackChain | catalog::command 检查引用再删除 | editable_roster |
| StartComposeDraft | compose::start → Offline::propose → 两条日志 | draft_replay |
| ConfirmComposeDraft | compose::confirm 原子创建和摘要去重 | draft_replay、quota_drains |
| UpsertMemory | notes::save 先检查内容再写 | shared_worktree、generated_secrets |
| SetMemoryPinned | notes::edit 和 save | shared_worktree |
| DeleteMemory | notes 写墓碑和 5000 ms 截止时间 | shared_worktree |
| UndoDeleteMemory | notes 校验墓碑、时间和作用域 | shared_worktree |
| ProbeAllBackends | inspect_agent → platform::inspect 刷新真实候选 | backend_snapshots |
| GuideBackend | 仅允许已校验的候选路径，Codex 计划与同连接确认，Keychain 登记说明，登录未接 | backend_snapshots 覆盖固定路径、计划、无效确认、登记提示和登录拒绝。无真实安装 |
| BindBackendCredential | 拒绝无宿主授权的 DTO，未接真实凭据绑定 | backend_snapshots 拒绝 |
| EmergencyStopCua | CuaSupervisor::stop 按范围冻结和报告 | idle_global、shortcut_rounds |
| ControlCuaRun | CuaSupervisor::control 接管、交回、终止 | control_requires 受控宿主 |
| AckCuaShortcutReady | Streams::ack → CuaSupervisor::register | shortcut_rounds、control_requires 受控宿主 |
| SetDebugLogging | ../logs/files::toggle 持久化并热切换 | scoped_diagnostics、persisted_toggle |
| ExportDebugBundle | ../logs/files::export 二次检查后输出 JSONL | scoped_diagnostics |
| ClearDebugLogs | ../logs/files::clear 校验分区和释放量 | scoped_diagnostics |

| 帧或 StreamTopic | 路径和语义 | 证据 |
| --- | --- | --- |
| Ping、Shutdown、错误 | route、私有控制、malformed 和上限检查 | authenticated_instance、malformed_and |
| Subscribe、Unsubscribe | Streams::subscribe、pump、remove，慢读者隔离 | seeded_cross、load_subscribe |
| SessionTimeline | streams::read_log 持久追加，断档或越界终止 | load_subscribe、old_subscription |
| ComposeDraft | 同一追加日志，内外序号一致 | draft_replay |
| UsageMicroCard | Sub::snapshot 读取实时 tick | usage_tick、live_speed |
| BackendStatus | Sub::snapshot 每个后端一帧 | backend_snapshots |
| CuaStatus | Sub::snapshot 每个匹配的受管运行一帧 | control_requires 受控宿主 |
| CuaGlobalStatus | Sub::snapshot 全量首帧含零，变更才推送 | idle_global、shortcut_rounds |

## 隔离和恢复语义

- 同一私有 root 持锁，主库在事务中取当前毫秒与上次 epoch 加一的最大值，转为 SafeU64。删除数据库后没有永久代际证明。按主题独立编号，账本 head_seq 包含用户消息和工作区事件，不能作日志游标。首次 None 全量从 1 回放，再接实时。快照始终首发最新值，之后只发变化，CuaStatus 没有空载荷，空闲以 CuaGlobalStatus 为准。连接由 poll 和非阻塞唤醒对驱动，无定时心跳。单次最多取一条提交记录，不把慢客户端的积压复制到全局内存。断开的慢读者重新订阅。
- 日志取严格大于游标的下一条。超界、缺口或保留的旧代订阅标识配正游标会返回 ResyncRequired 并退役。保留最近 4096 个 ID 与 topic 的摘要。冻结 Subscribe 没有入站 epoch，换新 ID、超出保留范围或外部重置且游标仍合法时无法判断其来源。客户端应先对比 Pong，换代后重载快照并换 ID 加 None。同代失步则重载快照，用新 ID 和返回的 current_head_seq 续接。查询与订阅之间新增的日志仍在持久历史中。客户端按流序号去重，避免把重放文本再拼入已提交消息。
- CUA 宿主用独立持久双工连接，普通 UI 不应代理宿主命令。只有同连接全局订阅有待命轮次，request_id 内外都取 UUIDv7 字符串加 ASCII 冒号和十进制 seq。有效期 2 秒，ACK 不触发新帧。同值重复重放且不续期，异值拒绝。false、换轮、空闲、断线、过期、退订或代际不符都不能放行。同一轮复用标识只读。每次写还需检查许可，超时应以新 ID 重新订阅。协议共享本地应用认证，没有独立 UI 身份声明。实际可执行文件没有 OS 执行器。非空路径只经 serve_with_cua 和测试宿主走真实认证 UDS，未触碰系统快捷键。未发放的预约可 Stopped，已发放先 Draining，清理未知 Quarantined，零活跃 Rejected。无虚构的停止或替换 decision_prompt。
- 只读 Git 与临时 worktree 用 memory::WorkspaceScope::resolve 计算真实共同目录。公开 DTO 校验命名空间和摘要一致性，逻辑工作区只参与分区与上下文。handoff::workspace 仅保留摘要和固定标签。显示名不会解析为路径。backend_snapshots 同时在显示名指向的自建目录与 daemon cwd 放置启动计数文件，固定已签名的夹具后尝试覆盖后端，预期 BackendUnavailable、账本不变且两处均未执行。原生选目录及可信映射归 W1W-SCOPE。QueryMemories 没有 session_id，工作区编辑需要至少一个现存绑定，召回按具体会话、群与 Bot 过滤。墓碑立即退出召回，显式包含时只在撤销窗口内可见，未承诺物理擦除 WAL。
- 调度器在副本上调用 hex_core::SwitchoverFsm::step，写事务提交后发布。每个故障只送一次 DriverFailed。受控 QuotaTracker 精确硬限制才跳过，估算不会。CancelAttempt 与 PersistStartIntent 同步写入切换记录，下一 tick 验证交接身份和回执，旧同步驱动无遗留 I/O 后 CleanupConfirmed 再 Activate。真实子进程的 PGID 和清理屏障仍由原私有 Runtime 控制。迟到重复回执、不同摘要、不同 Bot 与替代 attempt 见 tests/daemon.rs 的 switchback_requires_context_receipt_and_matches_watermark 和原 properties.rs。未知写停在只读核对状态。无未知写的离线中断在重启时取消。普通聊天文本本身按产品语义持久化，诊断绝不记录正文。
- 对照 `271317d59d844239c2d8e8e1663356b5b117bee9` 的 W1A.md 与 quota_429_drains_before_next_slot_and_reuses_receipt。新增调度不调用并行版本的 TurnRuntime、OpenSpec、旧 Receipt、QuotaBook::view 或 telemetry 的 QuotaSnapshot。原 platform::PlatformError 仍包装 AgentError，原 store::is_authoritative 仅访问旧导出类型的 authoritative。未把并行分支编入本次门禁。以后接入自行推进故障的 TurnRuntime 时必须由其独占 DriverFailed。
- 生成计量由 SpeedMeter 提供，按总输出量乘 1000 除以总 active_generation_ms，工具和等待不计入分母。离线分词按空白估算，成本为本地零费用，额度为空，独立模拟额度不会计入消费。主库同一事务写计量意图，独立账本按 attempt 幂等入账，受锁时查询再排空。窗口覆盖 1 小时、24 小时、7 天、30 天。测试覆盖 1 小时、30 天、三种归因和两种导出。快照保留最近一次 tick。
- 安装轴查六个预定义本机名称，复用平台固定目录、签名、指纹检查。单凭安装不推断已登录或协议握手。不启动登录 shell，include_login_shell_path 不扩展查找。已确认候选可固定。Keychain 仅返回登记说明。PTY 与 OAuth 登录返回 Unsupported。实际 Codex 安装需要宿主预置且回执匹配，全程未安装。只有内置离线后端可接受公开聊天调度，其他链槽不可执行。未使用任意 argv、真实密钥、远程调用、原生 UI 或用户数据。
- D20 默认 `~/.hexagon/v2/logs/{global,workspaces/<scope>}`，独立测试根则取其下 logs。总上限 50 MiB，单段 8 MiB，跨分区至多七个受管段含当前文件，淘汰最旧段。目录和文件相对打开并拒绝链接，数据白名单序列化后经过 SecretRedactor，导出重新解析、拒绝未知字段、再次检查，失败回收不完整文件。导出在同级 exports，清理仅针对受管日志。关闭时跳过调试行构造，保留启动失败的枚举与阶段计时。HEX_DEBUG=1 仅覆盖本次冷启，显式切换写入偏好。未承诺识别任意未知秘密格式。

## 从反例到回归

先按单个 public RPC 或进程行为跑 `cargo test -p hex-daemon --test wire --locked -- <过滤前缀> --test-threads=6`。下表记录实际开发红灯，各项实现后定向转绿，最终结果统一见下文。

| 首个失败或反例 | 变化及回归 |
| --- | --- |
| authenticated_instance 缺失关联 ID，editable_roster 的 ListFallbackChains 与 logical_workspace 的 CreateSession 返回 Unsupported | 真实解码和同连接路由，WAL 存储、重新打开、并发身份栅栏 |
| shared_worktree 未绑定时仅收到 Unsupported，generated_secrets 缩减到 sk- 和 0A0A | 校验绑定再写，SecretRedactor 加本地严格检查。固定种子 291718 共 40 例 |
| draft_replay 与 load_subscribe 订阅不可用，old_subscription 重启后收到旧记录 | 日志与业务同提交，持久摘要识别代际。seeded_cross 固定 0x00d2_0429 共 32 例，含慢读者、额外连接和退订 |
| quota_drains 群请求 ValidationFailed，manual_switch 不可用，uncertain_fixture 意外终止 | 核心按 Bot 路由，单次 429、切换清理、未知写重启阻断 |
| usage_tick 不可用，live_speed 收到时已结束，ledger_lock 约 4 秒后 WouldBlock | 先发布生成中计量，再结束。独立账本异步幂等入账，持锁时聊天仍能完成 |
| backend_snapshots 不可用，malformed_and 收到旧 Rejected | 签名夹具与真实探测，保留畸形公开请求的合法关联 ID |
| idle_global 不可用，shortcut_rounds 最初缺宿主接缝 E0432，control_requires 不可用 | 加入受控宿主接缝和四态，另覆盖预览到订阅间活动、同代两轮、错误代际、拒绝、过期、断连 |
| scoped_diagnostics 不可用，persisted_toggle 重开后 enabled=false | D20 落盘、导出和原子切换，持久化偏好。concurrent_rotation 预置七个分区合计恰好 50 MiB，六连接并发，覆盖重开、软硬链接 |
| 强化后 3/3 失败。退订重用同 ID 的 ACK 被接受，LoadSession 的 active_cua 缺失，草稿无用 rationale 标记出现在文件 | 同轮签发去重、加入实时投影、确认请求只保存摘要，三项复跑通过 |
| 旧 Python 客户端把非零 epoch 判为 invalid response | 检查 SafeU64 范围和同一进程全程一致性，仍核对完整 Pong |

### 进程首次 Start

协调端提供的 `int-w1w-agent-diag.md` 在未改基线六线程冷编译首轮为 21/22。cleanup_barrier_survives_retry_rebind_and_reopen_until_confirmed 初次 Start 非 Ok，当时无阶段数据，无法反推原因。本地未复现该原断言的同一失败。以下只对实测反例归因。

- 从隔离临时 HOME 启动真实二进制，真实 UDS、签名夹具、LocalUser Start 和并行另一客户端 Ping。最初让子进程读到 initialize 后等待 2100 ms，旧 2 秒单段预算两次 Rejected，分别 2.136149542 和 2.141379667 秒。带诊断重跑 2.134352708 秒，initialize / timeout，内部 2133536 µs。累计 marks_us 为 `[0,11941,11997,12008,12265,17408,17411,17644,2133535,0,0,0]`。先前步骤已通过，含签名复查、授权消费与 spawn。该例不支持 TTL 或 PGID 失败的解释。耗时包括失败后的子进程清理。早退探针另有一次超时，不能据此认定历史失败就是早退。
- 同期 CARGO_INCREMENTAL=0 六线程全组曾 20/24，6.65 秒，涉及 bound_agent_is_restarted、import_failure、managed_group_restore 及新增受控延迟。给旧断言附加安全诊断后重跑 23/24，4.87 秒，仅新增受控延迟失败。仅裁剪符号仍为 23/24，5.17 秒。原三项当时没有阶段数据。
- 每个测试二进制只编译一次夹具，私有目录写独立 inode，不预跑。Start 从 dispatch 起算至 initialize 共享 2700 ms 上限，包含 recheck 与 spawn，给 3 秒客户端留清理和回包余量。后续恢复仍有原有独立时限。授权 TTL、签名、身份和 PGID 屏障保持原值，无重试。首轮 24/24，编译 4.36 秒，测试 5.19 秒。
- 后续重链一轮 23/24，编译 7.05 秒，测试 5.94 秒，墙钟 13.85 秒，退出 101。只有新增延迟用例失败。2.815665292 秒返回 Rejected，initialize / timeout，累计 `[2,16573,16730,16760,17024,23662,23663,23883,2814946,0,0,0]` µs。固定睡眠叠加了未受控的首执行耗时。最终由客户端从请求发出起持有 2250 ms 的文件屏障，放行前检查 Start 尚未结束，放行后仍断言 Ok 和总计小于 3 秒。另保留 4500 ms 真超时、早退 EOF、失去执行权限的 recheck / denied 负例。进程请求仍返回原 Rejected。
- 诊断由运行中的 Runtime::dispatch 记录。marks_us 顺序为 policy、workspace、barrier、grant、import、recheck、consume、spawn、initialize、protocol、restore、commit。保留枚举阶段、白名单失败类别、仅数字时长和标识，不输出原始流、环境、路径、命令行或正文。诊断写失败不改变业务结果。

## 最终门禁

源提交 `ac23569fa4d91fc782d85f0b9e4f5d0d1786828c`。macOS 26.6.2 (25G83)，Apple M3 Pro arm64，11 逻辑核，18 GiB 内存，rustc 与 cargo 1.98.1，系统 Python 3.9.6，DAG 使用现有 Python 3.12。工作区本地未提交配置为五个构建任务、指定 sccache 与外盘专用 target，未清共享缓存。串行从仓库根执行。

```sh
export TMPDIR=/Volumes/HexagonBuildCache/tmp RUST_TEST_THREADS=6
export SCCACHE_DIR=/Volumes/HexagonBuildCache/sccache
export SCCACHE_SERVER_UDS="$TMPDIR/hex-sccache.sock" CARGO_NET_OFFLINE=true
if [ -n "$CURL_CA_BUNDLE" ]; then export CARGO_HTTP_CAINFO="$CURL_CA_BUNDLE"; fi
(
  export CARGO_INCREMENTAL=0
  for round in 1 2 3 4 5; do
    nice -n 15 cargo test -p hex-daemon --test daemon --locked -- --test-threads=6 || exit 1
  done
)
nice -n 15 cargo fmt -p hex-daemon -- --check
nice -n 15 rustfmt --edition 2024 --check crates/hex-daemon/tests/fixture/agent.rs
nice -n 15 python3 -B crates/hex-daemon/benches/test_daemon.py
nice -n 15 cargo check --workspace --all-targets --locked
nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings
PATH="/Users/andyzheng/miniconda3/bin:$PATH" nice -n 15 python3 scripts/check-workspace-dag.py
nice -n 15 cargo test -p hex-daemon --locked -- --test-threads=6
```

两组连续五轮均为每轮原 22 加新增 2 项，全部退出 0。A 组首轮重编译测试目标，不是清缓存的工作区全冷编译。A 后仅给另一个 wire 集成测试文件增加权限、GetCuaRun 和 GuideBackend 断言并格式化，B 组最终重跑时 daemon 测试目标已热。每轮均在新进程中编译和启动独立测试夹具。秒数依次为 Cargo 构建、测试、墙钟。

| 轮 | A 组 24/24 | B 组 24/24 | 每组退出码 |
| --- | --- | --- | --- |
| 1 | 1.83 / 6.50 / 9.07 | 0.19 / 5.05 / 5.29 | 0 |
| 2 | 0.16 / 5.09 / 5.30 | 0.10 / 4.99 / 5.14 | 0 |
| 3 | 0.10 / 5.59 / 5.75 | 0.10 / 4.96 / 5.11 | 0 |
| 4 | 0.12 / 5.05 / 5.23 | 0.11 / 4.93 / 5.07 | 0 |
| 5 | 0.10 / 5.17 / 5.32 | 0.11 / 4.97 / 5.11 | 0 |

| 最终检查 | 退出码 | 墙钟秒 | 结果 |
| --- | --- | --- | --- |
| cargo fmt 与独立 fixture rustfmt | 0、0 | 0.16、0.02 | 通过 |
| Python 基准判定 | 0 | 0.05 | 4/4 |
| workspace check | 0 | 0.84 | 全目标通过 |
| workspace clippy | 0 | 0.57 | 全目标通过，警告视为错误 |
| DAG | 0 | 0.38 | workspace policy OK，resolved graph OK |
| daemon 全量 | 0 | 19.34 | 86/86，0 忽略。lib 1、auth 1、daemon 24、memory 7、platform 7、properties 4、store 11、wire 23、文档 8。保留原 61，新增 25 |

## 桌面独立证据，仅限开发样本

单独引用 `git show 78d8dfe0dee641c41ab1afb0391233406ec2c494:crates/hex-desktop/VERIFICATION.md | sed -n '5,61p'`。桌面对早期 debug 开发样本 SHA-256 `e6d6ff4bbe4c517549780b0d0c266ddc3a7f20c3780c1cba3b057deab006e9dd` 的 4 项隔离实物测试通过。末轮 10 次启动为 19.649–323.713 ms，3/10 超过 100 ms。已验证空闲首帧和零活跃 Rejected、聊天与草稿。D20 仅限临时夹具和回显分区 ID，未证明可信目录授权或完整脱敏效果。活跃 S:seq、Draining、Stopped 和 Quarantined 在本票仅按本地受控驱动报告，桌面此处仅 Mock。该结果不外推至下文最终 release。桌面确认独立副本摘要后已核对源样本 inode 869715 和摘要，仅回收指定 sample 目录的文件与空目录。

## 性能实测

以源提交 `ac23569fa4d91fc782d85f0b9e4f5d0d1786828c` 在上述环境执行 release 构建，24.58 秒，退出 0。未预热，未清系统缓存，未改系统保护，测量包括新链接后的第一轮。每轮使用不同的私有临时 HOME、cwd、run 和一次性应用密钥。计时从 Popen 前到验证服务端证明完成。RSS 取 ps 的 KiB 乘 1024 再除以 10⁶。Python 客户端只在最后一次连接中逐个请求 Ping，含 JSON 序列化和解析。分位数采用最近秩。重复实验请使用新的输出路径，采样器拒绝覆盖。原始数组在本目录的 benches 下。

```sh
target=/Volumes/HexagonBuildCache/targets/w1w-daemon
bin="$target/release/hex-daemon"
out=$(mktemp -d "$target/verification-XXXXXXXX")
nice -n 15 cargo build -p hex-daemon --release --locked
nice -n 15 shasum -a 256 "$bin"
HEX_BENCH_RAW="$out/w1w-release.json" nice -n 15 python3 -B crates/hex-daemon/benches/daemon.py "$bin"
echo "$?"
nice -n 15 shasum -a 256 "$bin"
nice -n 15 cp -n "$bin" "$out/hex-daemon"
cmp "$bin" "$out/hex-daemon"
nice -n 15 shasum -a 256 "$out/hex-daemon"
HEX_BENCH_RAW="$out/w1w-copy.json" nice -n 15 python3 -B crates/hex-daemon/benches/daemon.py "$out/hex-daemon" 1 1000 0 1
echo "$?"
nice -n 15 shasum -a 256 "$out/hex-daemon" "$bin"
```

初步定位样本 `w1w-preliminary.json` 为并行打开两个数据库之前的未提交开发构建，实物标识为测前后 SHA-256 `22723eec5b5c413d9647b8266aaeddd01d577a8c706e4a9146dfae617d566a0d`，同一 release 路径，参数 `3 3 0 1`，退出 1，子进程均 0。启动 477.147292、8.826334、8.237042 ms。首轮至管道已读 472.536083 ms，观察后余 4.611209 ms。仅用于定位，未当作最终结果。

最终产物 `/Volumes/HexagonBuildCache/targets/w1w-daemon/release/hex-daemon` inode 923145，副本在同一 target 的 `verification-R1BSGfxD/hex-daemon` inode 925888。均为 7120352 字节。源测前、源测后、复制后副本、运行后副本和最终源的 SHA-256 五次一致，均为 `991157c4014e95852fc8876c4157234a3925ac31d836cd21011ba71bb04020a0`，cmp 退出 0。副本仅用于此测量。

| 项目 | n | 最小 | P50 | P95 | P99 | 最大 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 新链接第一次就绪 ms | 1 | 571.796666 | 571.796666 | 571.796666 | 571.796666 | 571.796666 |
| 源后续热启 ms | 29 | 7.354958 | 8.463875 | 10.264084 | 18.408791 | 18.408791 |
| 同摘要复制后第一次就绪 ms | 1 | 271.858084 | 271.858084 | 271.858084 | 271.858084 | 271.858084 |
| 源已鉴权 Ping ms | 10000 | 0.012291 | 0.016500 | 0.021083 | 0.039334 | 0.351167 |
| 副本已鉴权 Ping ms | 1000 | 0.012875 | 0.014083 | 0.021667 | 0.034167 | 0.151209 |
| 源空闲 RSS MB | 480 | 7.651328 | 7.667712 | 7.667712 | 7.667712 | 7.667712 |

- `benches/w1w-release.json` 按启动顺序记录 30 轮，首样保留。空闲 60 秒后每 250 ms 采样，共 480 点。就绪 1/30 超过 100 ms，Ping P99 通过，RSS 低于历史 10–25 MB 区间，未填充。基准退出 1，30 个子进程均为 0。原始文件 SHA-256 `448259ae107ac9398e0a7c67f485938bbeb133d09a33f9ebbb9625ea698fb81f`。
- `benches/w1w-copy.json` 只取副本首次，基准退出 1，子进程退出 0。就绪超标，Ping 通过。附带的 10.272768 MB 单点没有等待空闲，不并入 RSS 结论。原始文件 SHA-256 `da63d1e07e9c45f53daadc44634a12f3fbd8bbeea3d7f526915b008963ba1a18`。
- 新链接和副本从启动到第一次观察 stdin 管道被读空分别为 566.914750 和 266.911334 ms，之后至认证完成分别 4.881916 和 4.946750 ms。观察使用 FIONREAD 只看字节数，包括进程调度、进入 main 和观察延迟，不能据此单独归因于签名检查或某项系统机制。可控路径已将独立账本和主库并行打开，后端探测延迟至请求。29 次热启在管道已读后 P50 为 2.858708 ms，最大 12.288208 ms。现有数据未证实新链接或复制后的首次启动达标。
- 另用相同 release 在隔离 HOME 中由独立 Python 客户端双向鉴权，依次订阅 UsageMicroCard、CuaGlobalStatus、BackendStatus、CuaStatus(None)，初始帧数依次 1、1、8、0。Ping 栅栏后用 select 连续观测 5.004736917 秒，各秒额外帧数 `[0,0,0,0,0]`，Shutdown 和子进程退出均正常。仅为空闲无变化场景。

# W1A daemon verification

Base commit `5b2ada02907931683a6c543953a0c22d8d03bb48` on macOS 26.6.2
(25G83), Apple M3 Pro arm64, 11 logical CPUs, 18 GiB RAM. Rust 1.98.1.
Only the daemon crate and the required lockfile delta are versioned.
The local Cargo configuration uses the mounted HexagonBuildCache target
and five build jobs. The environment's CURL_CA_BUNDLE was unset, so the
system CA bundle was used. No TLS checks were disabled. The DAG command selects installed Python 3.12.9 because system Python 3.9.6 lacks tomllib.

## Reproduction from workspace root

```sh
export CURL_CA_BUNDLE="${CURL_CA_BUNDLE:-/etc/ssl/cert.pem}"
export TMPDIR=/Volumes/HexagonBuildCache/tmp RUST_TEST_THREADS=6 CARGO_HTTP_CAINFO="$CURL_CA_BUNDLE"
nice -n 15 cargo fmt -p hex-daemon -- --check
nice -n 15 rustfmt --edition 2024 --check crates/hex-daemon/tests/fixture/agent.rs
nice -n 15 python3 -B crates/hex-daemon/benches/test_daemon.py
nice -n 15 cargo check --workspace --all-targets
nice -n 15 cargo clippy --workspace --all-targets -- -D warnings
nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings
PATH="/Users/andyzheng/miniconda3/bin:$PATH" nice -n 15 python3 scripts/check-workspace-dag.py
nice -n 15 cargo test -p hex-daemon -- --test-threads=6
nice -n 15 cargo build -p hex-daemon --release --locked
bin=/Volumes/HexagonBuildCache/cargo-target/release/hex-daemon
shasum -a 256 "$bin"
result=0
nice -n 15 python3 -B crates/hex-daemon/benches/daemon.py "$bin" || result=$?
shasum -a 256 "$bin"
echo "benchmark exit $result"
```

## First candidate be6f1fac · historical test-first evidence

| Seam | First observed failure | Retained check after correction |
| --- | --- | --- |
| Store | E0433 for Store and Target | Reopen and read seq 2 and 3 only |
| UDS | Startup error through macOS /tmp symlink, then a retained descriptor held failed clients open | Canonical parent with SQLite NOFOLLOW on the file, explicit socket shutdown, failed proof and successful retry |
| Mutual authentication | A fabricated success byte authenticated a fake server | Fresh client nonce and verified server MAC |
| Large catch-up | UnexpectedEof after five 14,000-byte events | Byte-bounded pages, consecutive cursor, Ping still works |
| Chain exhaustion | Old attempt still appended after the last slot | Fence and release in one commit |
| Cancellation | A new turn could open with an unresolved old intent | Block until matching reconciliation |
| Crash | Child returned 101 without the injected stop | Test-only SQLite commit hook exits 77 before commit, reopening exposes only the old generation. Real daemon SIGKILL after acknowledged commit exposes only the new one |
| Physical separation | Telemetry accepted a renamed conversation file | Separate application IDs validated on reopen |
| Redaction | Shrunk input PAſSPhRASE, then a punctuation-split synthetic high entropy word | Unicode case folding and whole graphical word checks, stored regression seed |
| Process group | Normal test child exited by TERM (15) | Explicit TERM-resistant fixture exits by KILL (9) while its peer still answers |

The property suite uses fixed RNG seed `0x8295_2026_1214`, shrinking and
[the retained failure seed](tests/properties.proptest-regressions).
512 authority cases, 512 marker/time cases and 32 sequences against
real SQLite exercise stable action identity, late usage and stale writes.
The signed Rust fixture has no real credentials or vendor calls.
Tests never install software, log in or query a real Keychain item.
The platform tests use an isolated temporary home. The binary tests use
short-lived directories under /tmp for the macOS Unix socket path bound.
Build intermediates use the external cache. No cache purge is needed.

## First candidate be6f1fac · historical process benchmark

The release executable was linked immediately before measurement on the
external build volume. The SHA-256 at launch was
`c8c0a9ace9f80d0ca9940da27291215df5e714d0358bcedb779e518aabe7d117`.
Each cold sample starts before Popen with a fresh run directory and both
empty stores. It ends after the Python client checks the daemon's proof.
It includes process creation, key delivery, migrations, connect and handshake.
The connect retry sleep is 100 microseconds. No OS cache reset and no
post-hoc filtering. Ping uses the final authenticated connection with a
single outstanding request, no warmup and full encode, I/O, decode and
response validation. Nearest rank uses ceil(q × n), including the first
sample. RSS samples come from ps for the daemon PID only after 60 seconds
of inactivity, every 250 ms for 120 seconds. Units are decimal MB from
KiB × 1024 / 1,000,000. No client, desktop, browser or physical footprint
is counted. This run measures the requested daemon workload only.

| Metric | N | Min | P50 | P95 | P99 | Max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Process to authenticated readiness, ms | 30 | 9.8416 | 11.5829 | 12.4817 | 482.2483 | 482.2483 |
| Ping, ms | 10000 | 0.0122 | 0.0163 | 0.0209 | 0.0261 | 0.1064 |
| Idle RSS, MB | 480 | 6.5372 | 6.6028 | 6.6191 | 6.6191 | 6.6191 |

The executable hash was identical after all samples. All 30 reached
readiness, all 10,000 replies validated. The strict per-launch bound was
missed once, on the first launch of the freshly linked executable.
The evidence does not separate OS launch overhead from daemon work.
The Ping P99 passes. Idle memory is below the specified 10–25 MB band.
No memory was added to hit a lower bound. No observations were removed.

Cold measurements in acquisition order, milliseconds

```text
482.248334 10.218291 12.223209 10.219834 10.824916 11.231500
10.968750 9.841625 11.393417 12.010416 11.805417 11.974750
11.582875 11.141333 10.077917 10.595667 10.600375 12.032458
10.876334 11.731000 10.960125 11.956250 11.731541 11.776292
12.472083 12.481750 11.097083 11.637875 12.117041 11.765333
```

Earlier development smoke runs used different builds and shorter idle
windows. An initial optimized smoke run also had a slow first process
(591.6343 ms, five total launches, minimum 10.0992 ms). It is not
pooled with the final series. This is not a comparison against another
product or a measurement of a cold OS boot.

## First candidate be6f1fac · historical local gates

Measured with /usr/bin/time -p, wall seconds including lock waits. Commands
above were run in sequence. All exited 0.

| Gate | Coverage or output | Seconds |
| --- | --- | ---: |
| Targeted Cargo formatting | hex-daemon only | 0.44 |
| Standalone rustfmt | tests/fixture/agent.rs | 0.02 |
| Workspace check | 8 packages, all targets | 19.72 |
| Workspace Clippy | 8 packages, all targets, warnings denied | 13.33 |
| Workspace Clippy locked | Same gate with locked resolution | 0.54 |
| Workspace DAG | workspace policy OK, resolved graph OK | 2.72 |
| Package tests | 34 passed, zero failed, ignored or filtered | 15.18 |

The test count includes 1 precommit crash test, 1 authority test, 9
daemon process tests, 4 memory tests, 5 platform tests, 3 properties,
9 store tests and 2 compile-fail doctests. The binary unit target has zero
additional tests. The fixed property case counts are not counted as
individual Cargo tests.

## First-launch investigation before changes

The original 482.248334 ms is an external total. That run did not record
internal timestamps. The following measurements isolate plausible contributors
without assigning invented durations to the original launch.

The source was `be6f1fac31fe71da74327d183d9a7182bbb9827a`. The previously
run release retained its recorded SHA-256 throughout. The diagnostic builds
and run directories were private to the mounted build volume. In contrast,
the external release benchmark creates fresh run directories under /tmp.
Directory storage costs in these two series need not match.

To repeat the diagnostic, use a private 0700 directory under TMPDIR. Extract
the daemon sources with git archive at the above commit. Use the matching
release dependencies and link the temporary probes serially with
`nice -n 15 rustc --edition=2024 -C opt-level=3 -C embed-bitcode=no`,
`-L dependency=/Volumes/HexagonBuildCache/cargo-target/release/deps` and
the matching --extern paths. Embed a different inert build marker with
`std::hint::black_box(env!("HX_BUILD_MARK"))` per new link. Use five matched
pairs of the daemon and a minimal executable whose only other work is to
capture and print its entry timestamp. No cache resets, protection changes,
machine restarts or discarded first runs.

Record parent time.time_ns and Rust SystemTime nanoseconds since UNIX_EPOCH.
Buffer timestamps at main entry, after stdin, immediately before Store::open,
after each store, after listener setup, before peer preparation and before
challenge write. Print only numeric timings after the handshake. Record parent
Popen entry and return and completion of server proof verification. Parent
monotonic totals differed from wall-clock totals by at most 0.009 ms. Use
the same 32-byte stdin pipe and 100 µs connect retry as the benchmark.
Follow each first link with three alternating runs on fresh directories and
three restarts with populated stores. Run each minimal control three times.
All 77 daemon processes across these experiments verified Pong, Open and
Since, a synthetic memory write and FTS lookup, deduplicated telemetry,
Shutdown, exit and socket removal. The 15 minimal controls had no stores.

First process of each new instrumented daemon, milliseconds. Pre-main
includes Popen. Post-main includes everything from main entry to verified
handshake. Overall is independently measured by the parent.

| Run | Popen | Return to main | Pre-main | stdin | Dir, lock, gate | Store | Telemetry | Listen | Accept | Peer prep | Challenge to proof | Post-main | Overall |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 3.868 | 574.219 | 578.087 | .057 | .224 | 110.529 | 8.233 | .097 | .087 | .013 | .065 | 119.305 | 697.384 |
| 2 | 1.975 | 595.282 | 597.257 | .051 | .219 | 27.823 | 7.855 | .149 | .028 | .012 | .105 | 36.242 | 633.492 |
| 3 | 1.971 | 572.557 | 574.528 | .048 | .206 | 24.394 | 6.239 | .091 | .055 | .011 | .072 | 31.116 | 605.637 |
| 4 | 2.725 | 594.653 | 597.378 | .066 | .237 | 35.679 | 3.868 | .109 | .049 | .012 | .068 | 40.088 | 637.459 |
| 5 | 2.942 | 695.640 | 698.582 | .052 | .255 | 111.432 | 38.526 | .133 | .062 | .009 | .181 | 150.650 | 849.224 |

| Population in ms | N | Min | Median | Max |
| --- | ---: | ---: | ---: | ---: |
| First process per probe link | 5 | 605.637 | 637.459 | 849.224 |
| Of which pre-main | 5 | 574.528 | 597.257 | 698.582 |
| Of which post-main | 5 | 31.116 | 40.088 | 150.650 |
| Same probes, new directories | 15 | 28.741 | 34.945 | 56.747 |
| Same probes, populated directories | 15 | 25.122 | 28.458 | 34.839 |
| Minimal program, repeat pre-main | 10 | 2.464 | 3.099 | 3.994 |
| Previously executed unmodified release, new directories | 11 | 28.243 | 38.370 | 64.368 |
| Same unmodified release, populated directories | 10 | 25.616 | 30.193 | 32.402 |

Minimal programs on first launch took 464.372, 457.602, 455.443, 463.229
and 1706.130 ms before main. The daemon's repeated pre-main medians were
4.737 ms on fresh directories and 4.890 ms on populated ones. On first
launch, 82–95% elapsed before daemon main. Main cannot remove that delay.
These measurements do not identify a specific OS component. Measure a
signed, notarized distribution separately on first use, including any
copy step appropriate to the desktop. Do not substitute a reused executable
for a new first launch.

A sixth linked probe included timestamps around actor creation and
Markdown sync_all. Of 658.710 ms total, 616.338 preceded main. Main Store
took 39.201 ms including 6.067 for the actor and 32.828 for sync_all.
Telemetry took 2.640 ms and the handshake took 0.085 ms. On ten fresh
directories the medians were 34.578 total, 25.435 Store, 3.659 actor and
21.491 sync_all. Ten populated restarts gave 26.875, 20.892, 0.594 and
19.005 ms respectively. This motivated skipping empty absent or identical
private Markdown projections after validation. Changed projections retain
sync_all. Both SQLite actors still use FULL durability.

The local ps manual specifies 1024-byte RSS units. The original 6384–6464
KiB corresponds to 6.537216–6.619136 decimal MB or 6.234375–6.3125 MiB.
On the eleventh new directory for the unmodified executable, RSS after
10,000 Pings was 8608 KiB. After 60 seconds idle, 480 samples 250 ms apart
spanned 119.773 seconds and ranged from 4352 to 4368 KiB, median 4368.
That is 4.456448–4.472832 MB or 4.25–4.265625 MiB. After synthetic writes
it was 7696 KiB. RSS varies with residency even at full readiness. The
server opens and migrates both stores and validates memory before binding.
No memory padding was used. The probes and private directories were removed.

## Review fixes · source 43bc8ca69c8b6bdf31a756058052cc1880400a54

| Review area | Reproduction before fix | Retained evidence |
| --- | --- | --- |
| Context restoration | Switchback lacked the fixture's import marker and refusal yielded no suspended fence | Real ACP fixture checks visible messages and receipt history. Wrong watermarks, refusal and missing capability leave writes blocked. Peer text and repeated action IDs are excluded |
| Inspection and credentials | Discovery axes were null and the synthetic server composition was missing. Rebinding with a live handle succeeded | The synthetic UDS client verifies identity, private pipe delivery, capabilities, denied cross-session access, denied rebind and revocation |
| Termination | Detached child survived despite a blanket Confirmed result | Separate group and overall status, leader exit, repeated stop and a short-lived detached fixture that finishes independently |
| Memory | A poisoned historical body reached Markdown and a query returned it | Startup, search, replacement, failed projection and undo revalidate before exposure |
| Batched streams | Interleaving two bots produced UnexpectedEof. Synchronous Delta later timed out with WouldBlock | One real connection exercises interleaving, Ping, switch barriers, EOF and synchronous acknowledgements |
| Performance | No executable pass/fail predicate | Two Python tests run in the Rust suite, covering equality, overshoot, empty and invalid input and nearest rank |
| Identity and schedules | Missing nominal identities. A shrinking schedule reduced peer cursor drift to [(0,0),(0,0)] with actual 6 versus expected 5 | SQL and JSON ingress checks, two E0308 examples and three E0277 RunRef examples. Per-bot watermarks survive virtual ticks, stale writes and delayed accounting |
| Shared fixtures | Duplicate build functions in platform and daemon tests | Both use tests/common/mod.rs. The synthetic child has no real credentials, installations or vendor logins |

The four property tests use fixed seed `0x8295_2026_1214` with 512, 512,
32 and 32 cases respectively, plus retained regressions. The last schedule
is sorted by virtual ticks and uses no wall-clock sleeps. Physical Keychain
entitlements, real provider restore support and end-user installation remain
untested. An ordinary process group cannot establish that every detached
descendant or shared service has exited.

## Historical review candidate 43bc8ca6 · release benchmark and desktop reproduction

The release was freshly linked from clean source
`43bc8ca69c8b6bdf31a756058052cc1880400a54` in
`/Users/andyzheng/orca/workspaces/hexagon/w1a-daemon-impl` on branch
`w1a/hex-daemon`. Build wall time was 5.37 seconds. The measured executable
was `/Volumes/HexagonBuildCache/cargo-target/release/hex-daemon`.
This shared path can be overwritten. Check its digest immediately before
and after use and distinguish copied or rebuilt binaries in any comparison.
The commands at the top reproduce the build and benchmark. Running the
benchmark again on an existing file does not reproduce its first execution.
The readiness endpoint here is verified server proof. A desktop measurement
through the first Pong includes additional work.

The same external procedure and units as the historical release were used.
No warmup, cache reset or dropped first observation. The client validated
each Ping response on the thirtieth connection. The first process took
1.697584 ms in Popen, 483.209833 ms until connect after Popen returned,
and 0.110500 ms from connect to verified proof. That middle interval
includes stdin delivery, loader and runtime work, database opening, socket
startup and retry delay. Its components are not independently timed on
this unmodified release. See the instrumented first-candidate runs above.

| Metric | N | Min | P50 | P95 | P99 | Max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Process to authenticated readiness, ms | 30 | 5.9987 | 6.4568 | 9.3850 | 485.0179 | 485.0179 |
| Popen, ms | 30 | 0.8607 | 1.0499 | 1.3865 | 1.6976 | 1.6976 |
| Popen return to connect, ms | 30 | 5.0151 | 5.3355 | 7.8125 | 483.2098 | 483.2098 |
| Connect to verified handshake, ms | 30 | 0.0649 | 0.0767 | 0.1318 | 0.2700 | 0.2700 |
| Authenticated Ping, ms | 10000 | 0.0112 | 0.0143 | 0.0200 | 0.0238 | 0.0917 |
| Idle RSS, decimal MB | 480 | 4.4564 | 4.5548 | 6.6028 | 6.6028 | 6.6028 |

SHA-256 immediately before and after the run was identical,
`5b5a77f425c261b4728fb3f0b265015471231187530652b918de7e0f3259691e`.
All 30 launches reached verified readiness and shut down. One exceeded
the strict per-launch limit of 100 ms. The other 29 were below 10 ms.
Ping P99 passed the strict 1 ms threshold. Idle RSS was below the
specified 10–25 MB interval throughout. No artificial allocation was
made. The benchmark exited **1** after 180.79 seconds because the
readiness gate failed. RSS is independently marked OUTSIDE.

Cold observations in acquisition order, milliseconds

```text
485.017917 6.852584 6.838750 6.451291 6.128292 6.748833
6.169709 6.305500 7.135334 6.340708 6.117291 6.456750
6.860584 6.079459 7.793541 7.003625 6.723042 6.660625
6.871917 6.076291 5.998667 6.239917 6.903875 6.517667
9.385042 6.283167 6.883417 6.189083 6.272875 6.304250
```

## Historical review candidate 43bc8ca6 · local gates

The complete rerun used the commands above, on the unchanged release
source commit with documentation edits only. All of these gates exited
zero. The separate release performance failure remains as reported above.
Times are /usr/bin/time -p wall seconds including shared target lock waits.

| Gate | Coverage or output | Seconds |
| --- | --- | ---: |
| Targeted Cargo formatting | hex-daemon only | 0.12 |
| Standalone rustfmt | tests/fixture/agent.rs | 0.02 |
| Workspace check | 8 packages, all targets | 0.48 |
| Workspace Clippy | 8 packages, all targets, warnings denied | 2.38 |
| Workspace Clippy locked | Same gate with locked resolution | 0.21 |
| Workspace DAG | workspace policy OK, resolved graph OK | 0.35 |
| Package tests | 52 passed, zero failed, ignored or filtered | 11.31 |

The breakdown is 1 library crash test, 1 auth test, 16 daemon tests,
6 memory tests, 7 platform tests, 4 properties, 10 store tests and
7 compile-fail doctests. Two Python threshold tests run inside one
daemon test. The standalone binary test target has zero additional tests.

On the first gate run the formatting, check, Clippy, locked Clippy and DAG
steps passed in 0.31, 0.02, 5.09, 1.90, 0.27 and 0.39 seconds respectively.
The package run exited 101 after 11.77 seconds. The test
`temporary_guide_is_connection_private_and_has_no_transcript` reported
`Stopped`. The isolated rerun passed in 1.62 seconds and the complete
16-test daemon target passed in 2.41 seconds before the full rerun above.
No timeout, assertion or source code was changed between those runs.
The intermittent failure was not independently attributed.
After the suite no matching daemon or fixture processes remained.
The measured shared executable still had the same digest.

## Follow-up after f7a4714b · review index

Tested source `a008d422137e077cde1ac6791cd8807721104436` directly follows
`f7a4714b8eef2ebca3c3cf59948d04cf2e106413` on `w1a/hex-daemon`. Source
paths below are relative to crates/hex-daemon. All fixtures use synthetic
inputs. The public desktop mutual proof, Ping/Pong and Shutdown are unchanged.
Private daemon messages are confined to this crate.

| Behavior | Public regression and observed failure | Implementation and verified result |
| --- | --- | --- |
| Reconnect at an already acknowledged cursor | tests/daemon.rs 520, 640, 682 and tests/fixture/agent.rs. The strengthened agent rejected the same-generation restore after a successful switchback | src/store/switch.rs 260 and src/transport/runtime.rs 115. Fresh processes invalidate an earlier native binding and fence writes before launch. The fixture checks the exact action UUID, all 32 digest bytes, previous identity, digest cursor 4, visible messages at 2 and 4, import cursor 5 and disabled effects. A deliberate mismatch clears native eligibility and blocks new intent. Retry carries a second completed receipt even without a cursor advance. Duplicate intent and peer context are rejected |
| Unconfirmed group | tests/daemon.rs 973. With confirmation withheld the old retry returned no pending fence and bypassed cleanup | src/store/switch.rs 44 and 233, src/transport/runtime.rs 115 and 210. The managed transition records a durable session/bot barrier in the same transaction. A trusted host check can only add restrictions to the real group existence check. The fixture recorded one initial start and zero successor launches through retry, rebind and daemon reopen. Releasing the check allowed exactly one successor. Persisted group numbers never authorize signalling |
| Revocation | tests/daemon.rs 722. A racing second save succeeded while deletion was blocked. A repeated successful revoke initially lost the report. A denied credential start also left the turn unable to record an intent | src/platform/secrets.rs 149, src/transport/onboarding.rs 187 and src/transport/mod.rs 717. Bind succeeds for the second client before grant denial. Keychain deletion failure is injected via a synthetic store, and cancellation failure via a temporary trigger only in the isolated test database. The tests observe results over UDS. Each consumer stops even after cancellation failure. Retry resumes incomplete work and a completed duplicate returns its own prior report. A delayed owner cannot delete a replacement |
| Batch identity | tests/daemon.rs 1065. An immediate oversize rejection was returned to a different bot's synchronous request | src/transport/mod.rs 169, 202, 227 and 290. Per-connection Delta ordinals and the full fence identify committed and rejected submissions. The valid batch survives overflow. Ping, switch barriers and EOF tests still pass |
| Backend role | tests/daemon.rs 1052. UUIDv4 was accepted by binding messages | src/ids.rs, src/platform/discovery.rs and src/transport. Profile, pins, selection, accounts, login and credential commands use BackendId. E0308 rejects binding a BotId. JSON still carries a UUID string |
| Multi-bot scheduling | tests/properties.rs 118. Additional coverage passed without a production change | Two turns reuse the same action ID with distinct digests. The virtual schedule checks receipt replay, mismatch rejection, capsule separation, stale writes, per-bot cursors and late billing. The four shrinking properties retain the fixed seed documented above |
| Inspection and target state | tests/daemon.rs 195 and 722. Observation time and target readiness were absent | src/platform/discovery.rs 88 and 170, src/transport/runtime.rs 43. The result now includes Unix milliseconds, reason and candidate source categories. Codesign does not establish publisher identity. Initialization establishes ACP only. Auth stays unknown and targetReady and publisherVerified stay false |
| Stop and guide | tests/platform.rs 119, 195, 237 and tests/daemon.rs 195, 295. The former stop result lacked a reason. A controlled split broke the single-read marker check | src/platform/process.rs 115, 140 and 237, src/transport/onboarding.rs 50 and 133. Unsupported protocol cancellation has no process side effect. Stop records EOF, leader status, group and overall cleanup separately. GuideReport exposes the retained stop result. Pending only represents poll timeout. The negative access checks require Denied |
| Workspace recall | tests/memory.rs 200. The added isolation case passed on existing code | Two real directories use the same bot, separate sessions and distinct workspace scopes. After reopen, neither unfiltered nor FTS recall includes peer content. Cross-domain supersession fails. Only an explicitly saved global preference appears in both views on a second reopen |
| Measurement policy | benches/test_daemon.py initially failed with TypeError and ImportError. A zero-sample CLI invocation exits 1 | benches/daemon.py checks each unrounded RSS sample against the inclusive decimal MB interval. Invalid or missing input fails. Readiness, Ping P99 and RSS all contribute to the exit status |

The PTY fixture withholds output through the full two-second client deadline,
then releases a marker in two writes. The same connection reads it without
a transcript. The platform test covers a zero deadline, EOF after stop and
a failed write to the closed terminal. The two tests ran five consecutive
times with wall times 5.10, 3.78, 3.77, 3.76 and 3.72 seconds. All ten
test executions passed. The earlier intermittent Stopped had conflated poll
errors and timeout. Its particular cause cannot be recovered from that result.
No earlier timeout or test threshold was increased.

```sh
# Use the same exported environment as in the reproduction section.
for i in 1 2 3 4 5
do
  nice -n 15 cargo test --locked -p hex-daemon --test daemon --test platform -- temporary_guide explicit_guide --test-threads=6 || break
done
```

No real account, Keychain item, login, installation, remote provider,
vendor target session or protocol cancellation was exercised. The synthetic
import adapter makes no claim of vendor support. The revocation retry record
survives client disconnect in the daemon, with a fresh authorized matching
pin required for delete-only recovery. It is not persisted across daemon
loss. Unobservable detached descendants and shared services remain outside
the owned PGID proof. The additional confirmation test withholds evidence
using a host restriction, without signalling an unrelated group.

### Final local gates on a008d422

All commands used the environment at the top and ran serially. Wall
times include lock waits. Each command in this table exited 0.

| Gate | Coverage | Seconds |
| --- | --- | ---: |
| Cargo format check | hex-daemon only | 0.12 |
| Standalone rustfmt check | tests/fixture/agent.rs | 0.02 |
| Python benchmark decision suite | 4 passed | 0.08 |
| Workspace check | 8 packages, all targets | 2.45 |
| Workspace Clippy | All targets with warnings denied | 1.88 |
| Workspace Clippy locked | Same with locked resolution | 0.23 |
| DAG | workspace policy OK, resolved graph OK | 0.33 |
| Package tests | 57 passed, zero failed, ignored or filtered | 17.07 |

The test count includes 1 crash, 1 authentication, 19 daemon, 7 memory,
7 platform, 4 property, 10 store and 8 compile-fail tests. The Python
decision suite also runs inside a single daemon test.

### Measured executable and external process benchmark

The clean source was `a008d422137e077cde1ac6791cd8807721104436` in
`/Users/andyzheng/orca/workspaces/hexagon/w1a-daemon-impl`.
The fresh locked optimized release build took 4.17 seconds. The exact
file was `/Volumes/HexagonBuildCache/cargo-target/release/hex-daemon`.
Check its SHA-256 before using a shared path. A rebuild, copy or subsequent
execution can change launch conditions. The commands at the top include
the exact invocation and before/after checks. The macOS host, 30 fresh
directories, authenticated readiness, 10,000 sequential Pings, nearest
rank and 60-second idle period followed by 480 RSS observations at 250 ms
intervals follow the historical procedure. There was no warmup, cache
reset, post-hoc filtering or memory padding.

| Metric | N | Min | P50 | P95 | P99 | Max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Process to verified readiness, ms | 30 | 6.2977 | 7.1434 | 12.1085 | 480.4278 | 480.4278 |
| Popen, ms | 30 | 0.8867 | 1.1369 | 2.0771 | 2.2314 | 2.2314 |
| Popen return to connect, ms | 30 | 5.2883 | 5.9031 | 9.8175 | 478.3283 | 478.3283 |
| Connect to verified proof, ms | 30 | 0.0784 | 0.0978 | 0.1496 | 0.2140 | 0.2140 |
| Ping, ms | 10000 | 0.0125 | 0.0153 | 0.0203 | 0.0234 | 0.0927 |
| Idle RSS, decimal MB | 480 | 6.6683 | 6.7338 | 6.7338 | 6.7338 | 6.7338 |

SHA-256 before and after the benchmark was identical,
`c30163b1520096d68bb3727932b9dcd0aabf50f040423c66f40a7ccfa3286af3`.
All 30 launches reached authenticated readiness and shut down. The process
benchmark exited **1** after 180.76 seconds. The first launch exceeded
100 ms, the other 29 met the bound, Ping P99 passed and all RSS samples
were below 10 MB. Both the readiness and RSS gates failed independently.
The client and fixture temporary directories were scoped to their runs.
A final process check found no matching test daemon or fixture.

The first sample took 1.958125 ms in Popen, 478.328334 ms from return
to connect and 0.141291 ms for the verified handshake. The middle interval
includes OS startup and daemon initialization. Only the earlier temporary
probes measured main entry. Their results cannot attribute individual
components of this launch. All 30 observations in order, in milliseconds

```text
480.427750 6.810792 6.297709 7.494791 7.082666 6.871875
7.204625 7.114916 7.298250 7.351209 7.143375 7.197833
6.547625 6.784333 7.839542 12.108500 9.646625 7.881333
8.174584 6.971542 6.685292 6.885458 7.366209 7.451291
7.004916 7.209500 7.106000 6.854542 6.825500 8.661416
```

## Follow-up after 604bc19f · cancellation, batch ownership and quotas

The locked release was built from clean commit
`72deb7ea54fe103659aadb9b97e5c7e0e8fb3f34` on `w1a/hex-daemon`, directly
after `604bc19f387a5bfd031b2fd81f26bdfa378d6ecf`. Paths in the review index
are relative to crates/hex-daemon. The procedure at the top still applies.

### Regression index

| Public behavior | Initial failure | Fix and retained evidence |
| --- | --- | --- |
| Revoke after independent cancellation | tests/daemon.rs 1096. After an injected cancellation write failure, another authenticated client cancelled the original attempt and began a new turn. Revoke still returned pending=true | src/store/mod.rs 284 and src/transport/onboarding.rs 243. The writer checks the session, turn, bot, epoch, attempt and backend, both cancelled statuses and the attempt fence in one immediate transaction. Proven cancellation produces no second event. An independent switch, even followed by cancelling the successor, does not prove the old cancellation. The successor accepts a write, and the unproven account stays unavailable. Ordinary Cancel retains its stale check |
| Mixed synchronous and async Delta | tests/daemon.rs 1171 and 1199. With a shared successful commit, the first async acknowledgement contained ordinal 3 instead of 1. A stale rejection also lost the pending ordinals and returned the peer fence | src/transport/mod.rs 240. Only the requested ordinal is removed. Other members retain the fence, result and order in the bounded client queue. The successful case requires exactly one event with both text fragments at seq 2. The interleaved case checks both peer and stale memberships, including two noncontiguous ordinals per fence |
| Same-batch rejection | tests/daemon.rs 1241 adds a deterministic negative control | An isolated SQLite trigger rejects only the joined text. A split would commit the synchronous fragment and fail the test. The synchronous call receives rejection, ordinal 1 remains available through batch_ack, and the next acknowledgement is ordinal 3. Only the marker appears in the event stream |
| Local quota data | tests/store.rs 256 initially failed with E0609 and E0308 against the placeholder provider snapshot | src/telemetry_store.rs 34 and 97. Telemetry::latest returns StoredQuota with account UUID, remaining units, source and the local exact-source flag. The test reopens the ledger, checks two accounts, zero and u32::MAX, all three sources, a later estimate and a missing account. No provider scope or window is fabricated |

The cancellation and batch cases use actual authenticated Unix sockets.
Only synthetic credentials and private test stores are involved. The
fault triggers inject failures. All assertions about cancellation, writes
and acknowledgements observe public responses. The four targeted tests
passed three successive runs in 3.41, 1.79 and 1.70 wall seconds.

```sh
# Use the exported environment from the top of this file.
nice -n 15 cargo test --locked -p hex-daemon --test daemon -- legacy_delta_consumes rejected_mixed_batch rejection_of_a_joined synthetic_keychain --test-threads=6
nice -n 15 cargo test --locked -p hex-daemon --test store -- latest_quota late_usage
```

### Integration with 22863387cb48

Read-only comparison used git show at
`22863387cb48676dfb72b969770d192e5cb274a5`. No combined build, rebase or
merge was performed. During integration keep that revision's entire
`crates/hex-daemon/src/lib.rs` codec module at lines 14–34, including
the imports at 15–17 and the Unsupported response at 27–31. Keep this
branch's external module declarations. The incoming ClientFrame in
`crates/hex-protocol/src/frames.rs` lines 362–382 adds Query, Command,
Subscribe and Unsubscribe. Taking the old Ping-only match wholesale
would be non-exhaustive. The codec block on this branch remains identical
to the original 5b2ada02 block. No additional protocol is implemented.
The new `crates/hex-telemetry/src/quota.rs` lines 64–82 lack provider_id
and remaining_units. The stored projection no longer constructs that type.
The original store::is_authoritative function still reads the authoritative
field common to both versions. StoredQuota only describes a local observation.
It does not grant permission to enforce a provider quota.

### Local gates on 72deb7ea

All checks below exited 0. Wall seconds include lock waits.

| Command | Result | Seconds |
| --- | --- | ---: |
| Targeted cargo fmt check | hex-daemon | 0.10 |
| Standalone rustfmt check | tests/fixture/agent.rs | 0.03 |
| Python benchmark decision tests | 4 passed | 0.11 |
| Workspace check | 8 packages, all targets | 1.55 |
| Workspace Clippy | All targets, warnings denied | 1.41 |
| Workspace Clippy locked | Same with locked resolution | 0.21 |
| Workspace DAG | workspace policy OK, resolved graph OK | 0.38 |
| Package tests | 61 passed, zero failed, ignored or filtered | 16.31 |

Cargo counts 1 crash, 1 auth, 22 daemon, 7 memory, 7 platform, 4 property,
11 store and 8 compile-fail tests. The Python suite also runs inside one
daemon test.

### Release benchmark on 72deb7ea

The workspace was `/Users/andyzheng/orca/workspaces/hexagon/w1a-daemon-impl`.
The fresh release build took 4.50 seconds. The measured binary was
`/Volumes/HexagonBuildCache/cargo-target/release/hex-daemon`. This path
is shared and mutable. Use the commands at the top to check the digest.
The same Mac, environment, empty run directories, authenticated proof
endpoint, nearest-rank calculation and idle sampling procedure were used.
No launch was discarded. The first process took 1.265833 ms in Popen,
462.335792 ms between Popen return and connection, and 0.133875 ms to
verify the server proof. The middle interval includes OS and application
work. This release did not instrument main entry.

| Metric | N | Min | P50 | P95 | P99 | Max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Process to verified readiness, ms | 30 | 6.5988 | 6.9048 | 18.9105 | 463.7355 | 463.7355 |
| Popen, ms | 30 | 0.9608 | 1.1302 | 2.6931 | 5.0474 | 5.0474 |
| Popen return to connect, ms | 30 | 5.4272 | 5.7256 | 15.7545 | 462.3358 | 462.3358 |
| Connect to verified proof, ms | 30 | 0.0772 | 0.0906 | 0.2205 | 2.1192 | 2.1192 |
| Authenticated Ping, ms | 10000 | 0.0116 | 0.0153 | 0.0206 | 0.0254 | 0.1020 |
| Idle RSS, decimal MB | 480 | 6.6355 | 6.6355 | 6.6519 | 6.6519 | 6.6519 |

The SHA-256 before and after measurement was
`e579633bc7fa8a9c6d5591a85803604a9b0a5644ac1fcc63c10270b07a414e3e`.
The benchmark exited **1** in 180.82 seconds. All 30 processes reached
readiness and exited after Shutdown. The first exceeded 100 ms and the
other 29 passed. Ping P99 was below 1 ms. Every RSS sample fell below
10 MB, outside the 10–25 MB range. No padding was added. Temporary
directories were scoped to their runs. The final process check found no
matching daemon or fixture.

External readiness observations in acquisition order, milliseconds

```text
463.735500 6.682667 6.763833 6.893125 6.930292 6.942041
7.013375 6.808541 6.770125 6.889417 6.717041 6.598833
6.754417 6.637000 18.910541 18.141208 15.894750 13.819166
7.995625 7.961458 8.009625 8.167709 7.351250 6.904792
6.752875 6.861416 6.927083 6.832708 7.503750 6.830417
```
