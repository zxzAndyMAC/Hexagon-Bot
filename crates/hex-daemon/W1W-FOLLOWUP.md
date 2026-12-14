# W1W-DAEMON 草稿失步与双订阅回归（1223b85f 后）

本轮在 `w1w/hex-daemon-wire` 修正了 `tests/wire.rs::generator_lost_framing_disables_adapter_for_queued_jobs` 对跨订阅顺序的错误假设。只改测试和验证记录。原始失败见下文离线首正文复验的首次全量记录，退出 101，wire 为 46/47。原客户端收到 queued 后立即返回，不能据此断定当时另一帧丢失或已投递。

## 契约及可控复现

- 冻结 [frames.rs](../hex-protocol/src/frames.rs) 的 StreamDeliveryMode、StreamTopic 和 ClientFrame::Subscribe 规定按日志连续回放，ComposeDraft 的主题包含 draft_id，游标属于各自订阅。[bot_group.rs](../hex-protocol/src/bot_group.rs) 的 DraftFailed 也携带该草稿的 seq。[streams.rs](src/transport/wire/streams.rs) 按 (topic, seq) 存储，每次 pump 取一条待处理订阅再放回队尾。两条独立日志都可以从 1 开始。没有跨主题全局排序保证。
- 在同一真实进程的合成宿主上保留旧的 current → queued 固定读取断言。用观察订阅等到 queued 的失败已提交，再用独立 UDS 从 None 先回放 queued，后回放 current。执行下方定向命令两次，均在第一帧得到 `queued / seq=1 / DraftFailed / inner seq=1 / BackendUnavailable`，退出 101。只调换回放顺序，原断言通过。该对照重现了错误预期，未模拟更改生产投递顺序。
- 最终夹具在宿主实际收到并核对 current 的请求后扣住应答，才发起 queued 并等到命令回执。两个实时订阅先通过协议查询与 Ping 屏障。用独立越界游标触发 ResyncRequired，核对两份已存在的日志头都为 0，宿主 socket 非阻塞窥读为 EAGAIN。[串行生成器](src/transport/wire/compose/generator.rs) 入队失败会在回执之前写入失败终态。因此注入 65537 字节长度头时，前者仍在等待，后者已入队且未派发。
- 实时接收按 subscription_id 从待收集合中移除唯一项，逐帧核对 epoch、draft_id、内外 seq 都为 1 及精确错误码 BackendUnavailable。未知、重复、缺失、串台、增量或成功均失败。宿主收到 EOF，之后新增第三个请求仍失败。三份日志头最终均为 1，原连接再次通过查询和 Ping。两条原日志在新认证连接上分别按正反顺序回放，借助 MSG_PEEK 确认第一帧已到达才订第二条，复用实时校验函数并断言实际顺序。未添加睡眠、重试或延长超时。

## 验证结果

沿用下文 D08 环境及相同的格式、Python、连续五轮和四门禁命令。定向命令如下。

```sh
nice -n 15 cargo test -p hex-daemon --test wire --locked -- generator_lost_framing --test-threads=6
```

最终夹具定向连续 10/10 通过，每次含一次实时双订阅及两种确定性回放。各次测试耗时 1.27、1.41、1.26、1.26、1.39、1.24、1.38、1.29、1.38、1.25 秒。禁增量 daemon 五轮均用六线程，首轮命中已有产物，未重编译生产代码。

| 六线程轮次 | 构建秒 | 测试秒 | 墙钟秒 | 通过数 | 退出码 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 0.09 | 5.74 | 5.87 | 24/24 | 0 |
| 2 | 0.10 | 5.02 | 5.17 | 24/24 | 0 |
| 3 | 0.10 | 5.14 | 5.28 | 24/24 | 0 |
| 4 | 0.10 | 5.23 | 5.36 | 24/24 | 0 |
| 5 | 0.10 | 5.28 | 5.42 | 24/24 | 0 |

定向 fmt 及 fixture rustfmt、Python 判定 4/4、workspace check、workspace clippy 和 DAG 均退出 0，墙钟分别为 0.17、0.03、0.05、0.86、0.70、0.32 秒。全量 `nice -n 15 cargo test -p hex-daemon --locked -- --test-threads=6` 连续两次均 110/110，含 wire 47/47，无忽略，退出 0，墙钟分别为 42.26、41.36 秒。

`git diff --exit-code 96e29110 HEAD -- crates/hex-daemon/src crates/hex-daemon/Cargo.toml Cargo.lock crates/hex-daemon/benches/chat.py crates/hex-daemon/benches/daemon.py` 无差异。生产源码树均为 `4020c156215b8b363c2c17586004a6749c27d680`。未重新链接 release，复核原二进制 SHA-256 仍为 `8215ba1b64ecbdd53e44b33e8da9da9a4c53a102391cee6b74de7028599f9fc2`。下方 96e29110 的性能数据继续适用，包括正文 P95 5.097 ms、两种首启超标和部分 RSS 样本低于历史区间。此次未重测性能。

---

# W1W-DAEMON 离线聊天首正文复验（e60bce5d 后）

分支 `w1w/hex-daemon-wire`，基线 `68145423324c52725fcc557ab8819a5b51d9a645`，本轮从 `e60bce5dcc4bd3a617b088b71b5b523869b65145` 继续。源码与测试提交 `96e29110f90e720616e70684956bc33548770de1`。只调整离线聊天调度并新增真实 UDS 回归，下文保留旧版实测及可复测命令。

## 首正文与交互窗口

[架构约定](../../.progress/contracts/arch.md) 第 2 节规定模拟后端 TurnSend 到首 Delta 的 P95 小于 10 ms，标准轮次传输量至多 4,000 字节。这里分别测首事件和首条含工具结果的正文，以后者单独核对用户实际可读内容的延迟。沿用原 [chat.py](benches/chat.py) 和消息，不加占位事件或针对输入选路。

- 在真实 UDS 订阅后发出普通短消息。新用例 `offline_text_follows_committed_count_and_leaves_time_to_switch` 在旧实现读到首正文需 293.044583 ms，触发断言失败。调试版单次 100 ms 回归断言用来捕获原两处模拟等待。10 ms 的 P95 按 release 的完整 20 轮评估。
- 原有独立事务和先后顺序不变。初次调度从 100 ms 改为 1 ms。普通计数工具完成后，从 180 ms 改为再过 1 ms 触发生成。SpeedMeter 的逻辑时钟精度是毫秒，保留分开的真实刻度使工具时间独立、有效生成时长非零，未强行改写计量值。模拟额度耗尽的故障分支仍在工具后等待 180 ms，交接事务和节奏未改。
- 完成时刻不早于派发后 400 ms，也不早于正文后 120 ms，等待不计入已停止的生成计时。新用例核对 Committed 回执、正文中“2 words · 8 characters”及输出后 160 ms 仍能切换并完成，新代没有重复执行工具。原有正文后取消、手动切换、群聊隔离、429、用量及日志断言均保留。未增加第二条正文，现有流式节奏由工具、正文、完成事件体现。离线合成速率随计时缩短，不能用作供应商吞吐指标。
- 更正上轮“同连接急停”的范围。active_shortcut_expiry 的全局订阅与快捷键确认连接 p 一直在线，另一认证连接 c 发起急停并收到 Draining，随后许可立即失效。该测试没有证明由确认连接自身发送急停。本次没有改 CUA 代码。

## 本轮检查

环境、命令和顺序沿用下文“最终验收”及“Release 可复测步骤”，只将复测临时目录前缀换成 latency。macOS 26.6.2 (25G83)，M3 Pro，11 逻辑核，18 GiB，Rust/Cargo 1.98.1，Python 3.9.6，DAG 3.12.9。D08 外盘五任务构建，重任务串行，不清缓存。定向检查 10/10，退出 0。

```sh
nice -n 15 cargo test -p hex-daemon --test wire --locked -- offline_text_follows manual_import manual_switch interrupted_handoff live_card usage_tick simultaneous_rates quota_drains scoped_diagnostics live_speed --test-threads=6
```

| 禁增量六线程轮次 | 构建秒 | 测试秒 | 墙钟秒 | 通过数 | 退出码 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 重编译 hex-daemon | 5.81 | 6.12 | 12.93 | 24/24 | 0 |
| 2 热 | 0.10 | 4.93 | 5.07 | 24/24 | 0 |
| 3 热 | 0.11 | 4.97 | 5.13 | 24/24 | 0 |
| 4 热 | 0.09 | 4.95 | 5.09 | 24/24 | 0 |
| 5 热 | 0.11 | 4.96 | 5.12 | 24/24 | 0 |

五轮连续通过，保留依赖缓存，无预热或中途重试。四门禁结果如下，两轮之间没有代码、配置或断言改动。

| 检查 | 初次墙钟秒 / 退出码 | 完整重跑墙钟秒 / 退出码 |
| --- | --- | --- |
| fmt 和独立 fixture rustfmt | 0.17 / 0，0.02 / 0 | 0.39 / 0，0.03 / 0 |
| Python 判定 4/4 | 0.06 / 0 | 0.10 / 0 |
| workspace check | 1.74 / 0 | 0.77 / 0 |
| workspace clippy | 1.51 / 0 | 0.34 / 0 |
| DAG | 0.33 / 0 | 0.33 / 0 |
| daemon 全量 | 50.37 / 101，wire 46/47 后中止 | 42.47 / 0，110/110，0 忽略 |

**仍有一次跨订阅事件顺序失败。** 初次全量测试中，既有 generator_lost_framing_disables_adapter_for_queued_jobs 在期待 current 的首帧时先收到 queued 的 seq=1、DraftFailed、BackendUnavailable，未继续读取第二帧。该测试在同一条 UDS 上依次订阅两个不同草稿，要求按订阅先后收帧。streams.rs 将已轮询订阅移至队尾，协议按每条日志保证顺序。该次记录无法判定另一帧是否缺失。与 e60bce5d 比较，草稿、订阅实现及原测试无差异。本轮仅处理聊天首正文，不改该用例，不将重跑通过视为此风险已排除。重跑全量含 lib 1、auth 1、daemon 24、memory 7、platform 7、properties 4、store 11、wire 47、文档 8。

## 本轮 release 数据

[20 轮聊天原始样本](benches/w1w-latency-chat.json) 与[旧版样本](benches/w1w-followup-chat.json) 采用同一条已鉴权 UDS 测量路径。每轮新会话，订阅和 Ping 就绪后从实际 SendMessage 发出前计时，至独立订阅客户端解析完整事件。包含 IPC、真实工具计数、事务、调度和客户端解析，不含认证、建会话和渲染。按升序第 19 项计算 P95。脚本和进程均退出 0。

| 20 轮，单位 ms | 最小 | P50 | P95 | 最大 |
| --- | ---: | ---: | ---: | ---: |
| TurnStarted | 0.282667 | 1.129250 | 1.948292 | 2.056208 |
| ToolEvent | 1.798792 | 2.424042 | 3.566875 | 4.569916 |
| TextDelta | 3.219000 | 4.481792 | 5.097000 | 5.365791 |
| TurnCompleted | 402.133375 | 409.026333 | 413.269709 | 413.525625 |

首正文 P95 从 292.082291 ms 降至 5.097000 ms，20/20 均低于 10 ms。每轮四个时间线事件依次为 482、630、444 和 465–466 字节。加上 268 字节命令和 247 字节回执，双向总量 2536–2537 字节，含 4 字节长度前缀。未改协议、基准脚本或测量门槛。结论限于本机离线演练。

release 构建 23.32 秒，墙钟 23.35 秒，退出 0。源 `/Volumes/HexagonBuildCache/targets/w1w-daemon/release/hex-daemon` inode 1039539，首副本 `latency-PziglenA/hex-daemon` inode 1040733，各 7404192 字节。cmp 相同，源测前后、副本测前后、聊天测后 SHA-256 均为 `8215ba1b64ecbdd53e44b33e8da9da9a4c53a102391cee6b74de7028599f9fc2`。

| 测量 | n | 最小 | P50 | P95 | P99 | 最大 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 新链接首启 ms | 1 | 506.434083 | 506.434083 | 506.434083 | 506.434083 | 506.434083 |
| 热启 ms | 29 | 8.135458 | 8.746583 | 9.488958 | 10.965417 | 10.965417 |
| 首副本启动 ms | 1 | 272.073917 | 272.073917 | 272.073917 | 272.073917 | 272.073917 |
| 源已鉴权 Ping ms | 10000 | 0.011667 | 0.015500 | 0.039625 | 0.060917 | 0.164125 |
| 副本已鉴权 Ping ms | 1000 | 0.011834 | 0.013125 | 0.018250 | 0.025458 | 0.157625 |
| 源空闲 RSS 十进制 MB | 480 | 7.782400 | 7.782400 | 10.371072 | 10.371072 | 10.371072 |

- [源启动与空闲样本](benches/w1w-latency-release.json) 基准退出 1，墙钟 180.93 秒，30 个子进程均退出 0。未预热，1/30 就绪超过 100 ms。空闲 60 秒后每 250 ms 测一次 RSS，有 281 点低于历史区间下限 10 MB，按原规则失败。
- [首副本样本](benches/w1w-latency-copy.json) 基准退出 1，墙钟 0.36 秒，子进程退出 0。首次就绪超过 100 ms。10.452992 MB 的单点未等待空闲。两次 Ping 均通过。
- 新链接及副本首次观察到 stdin 读空已过 501.986625 和 266.876375 ms，之后至完成认证分别耗时 4.447458 和 5.197542 ms。包含系统调度及采样延迟，无法据此单独归因。此次只改运行期回复，冷启动仍未达标。
- 已按 inode 和摘要核对并回收私有首副本、门禁输出与临时目录，保留常规 release 及三组原始样本。未运行实际供应商、登录或 CUA 操作。

---

# W1W-DAEMON 定向复验（6f5946cb 后）

工作区 `/Users/andyzheng/orca/workspaces/hexagon/w1w-daemon-wire`，分支 `w1w/hex-daemon-wire`，固定基线 `68145423324c52725fcc557ab8819a5b51d9a645`。本轮从 `6f5946cb1001ae594dc607b1017d6858c8b9ef80` 继续，源码与回归提交 `1e09edaae545741b6421a54066bfff8f09cc506a`。只改 `crates/hex-daemon`。以下结论更新[上轮报告](W1W-RECHECK.md)中同主题的条目，旧样本和门禁事故仍按当次提交保留。

## 定向复验入口

在下述 D08 环境从工作区根运行 `nice -n 15 cargo test -p hex-daemon --test wire --locked -- <前缀> --test-threads=6`。以下均以独立客户端使用真实认证 UDS 和冻结协议。PTY 和生成器使用隔离子进程，CUA 由进程内受控宿主驱动，未验证实机快捷键、实际登录、在线模型或新版桌面。

| 前缀 | 修正前实测 | 最终断言 |
| --- | --- | --- |
| pinned_host_only、pinned_host_version | 固定命令成功后，PATH 独有版本回读 Missing，双版本回读 Ambiguous 且只剩默认目录项 | 未显式探测的额外来源被拒，探测至固定之间替换为另一签名文件也被拒。固定后 ListBackends 与 BackendStatus 的路径和指纹一致，授权绑定后能启动合成 PTY。跨重启和默认探测保持原选择。替换后列表、已挂接快照与登录均失效 |
| late_generator_after_bad_delta、late_generator_after_timeout | A 的敏感增量被拒或真实等待 15 秒后超时，A 的迟到帧使 B 首帧变为 DraftFailed / Conflict | A 各自返回 SecretRedactionBlocked 或 BackendUnavailable，不回显合成标记。B 已被生成器接收后再发 A.delta 和 A.ready，B 仍按序收到自己的增量和完成，A 不再追加 |
| generator_lost_framing | 65537 字节长度头后首请求没有按通道失败返回，不能安全重用 | 当前与排队任务都收到 BackendUnavailable，适配器读到 EOF，独立应用连接可继续 Ping |
| idle_cua_subscriptions、idle_global | 空闲的有效会话订阅收到 NotFound 并被移除 | 同一会话订阅及无过滤订阅先静默，再连续接收两轮运行，分别见到 Completed 和 Aborted。未知会话保留关联 NotFound 断言，空闲全局有权威零快照 |
| active_shortcut_expiry | 已确认许可过期后只读到 WouldBlock，无法得到可确认的新轮次 | 真实 2 秒到期，1 秒处同值重复 ACK 不续期。以虚拟时刻逐一验证下一次到期前 1 ns、恰好到期和空闲后 60 秒。每次活跃换轮必须用新 seq 重新确认。急停前已有许可，确认连接保持在线，另一认证连接发送急停并收到 Draining，许可立即失效 |
| export_checks | 上轮已拦截，原断言只确认发生错误 | 合成高熵 UUID 通过行结构检查，导出明确返回 SecretRedactionBlocked，导出目录无残留 |

## 关键边界

**发现与固定。** 先用 ProbeAllBackends(true) 明确选择启动宿主给出的搜索范围。PinBinaryPath 只能精确匹配本次发现缓存中的规范路径，复查该项原先观察到的 Pin。Pin 包含设备、inode、路径和内容摘要，且绑定 Agent、profile 和 adapter。继续使用平台层的权限、严格签名和身份检查。原有 platform/discovery.rs 已按完整 Pin 查找，缺口在调用方丢失搜索范围，因此只在 wire 层保存选择及来源开关。历史选择缺字段时按默认目录处理。重启后的受信启动环境若无法匹配原身份，不会自动改用其他版本。默认探测仍不为未选择的后端扩大搜索范围。没有运行 shell，也没有执行 DTO 指定的路径。

List、首次订阅、公开登录与引用绑定重新核对已固定项，显式探测刷新整个目录。保留未变化项的时间戳以免列表查询触发重复推送。已订阅端观察到的文件失效由上述复查触发，没有新增后台文件监控。固定不产生启动权限。启动受控 PTY 仍需同一认证宿主连接完成 Inspect 和 Bind，实际执行时重复校验。签名有效只表示文件通过校验，不证明发布者身份。所有夹具只位于临时 HOME。

**草稿。** 本地适配器依然串行，最多 4 个排队项。每个响应的 15 秒预算含分片与丢弃旧帧的时间。只记未收终帧的 ID 与截止时刻，失败后保留 15 秒窗口，终帧立即清除。未结 ID 达 8 个时拒绝派发并停用，每个新任务最多丢弃 128 个旧帧，正常生成也至多 128 帧，每帧最多 64 KiB。已退役帧仅检查信封，不将内容写入草稿。无法关联、边界丢失、部分帧读取失败或越限时关闭宿主通道，当前、排队和后续生成安全失败。需受信启动器重新建立通道，不会静默回退到模板。

**CUA。** 依据 hex-protocol 的 frames.rs，CuaStatus 的过滤字段是可选 session_id，CuaUpdated 载荷要求真实运行。有效空闲会话及 None 均保持挂接，不伪造 run，GetCuaRun 可查询 None，全局 CuaGlobalStatus 独立推送零首帧。对照 `git show 78d8dfe0:crates/hex-desktop/src/monitor.rs` 的 324–348 行，桌面只响应增加的 seq。服务端把已确认快捷键的到期时刻合并进现有 poll 等待。仍有待命或已领用的运行时，到期清除所有者并推进轮次。S:seq 与当前实例、订阅及认证连接绑定，过期至新确认之间始终禁止执行。重复回执不刷新期限。无 ACK 或 registered=false 不会自动放行或触发重试循环。清理中、隔离及空闲状态本身不触发续期。虚拟时间仅用于向前检查撤销条件，不能延长任何许可。既有真实权限判断仍读单调时钟。

**D20。** .progress/decisions.md 点名 `tracing_subscriber::reload::Handle`，冻结 Cargo.lock 没有 tracing-subscriber。保持锁文件不变，沿用 AtomicBool 提供本地 JSONL 调试开关的等价热切行为，不提供通用 tracing 订阅器重载。logs/mod.rs 启动读取持久偏好与 HEX_DEBUG=1，wire/mod.rs 在构造请求计时和日志前读取开关，turns/mod.rs 跳过关闭状态下的额外查询，logs/files.rs 在持锁写入前再次检查并以 Release 发布状态。定向入口 persisted_toggle、scoped_diagnostics、export_checks。此处依据控制流及行为测试说明关闭态开销，未单测每次原子读取的 CPU 耗时。

## 最终验收

macOS 26.6.2 (25G83)，arm64 Apple M3 Pro，11 逻辑核，18 GiB，Rust/Cargo 1.98.1，系统 Python 3.9.6，DAG 用 Python 3.12.9。D08 工作区独有配置沿用外盘目标、sccache 与 5 个构建任务。各重任务串行，不清共享缓存。五轮开始时重编译 hex-daemon，保留依赖缓存，未预热或重试。历史冷编译首轮 21/22 与诊断见[原验证记录](VERIFICATION.md)。

```sh
export RUST_TEST_THREADS=6 TMPDIR=/Volumes/HexagonBuildCache/tmp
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

| 六线程轮次 | 构建秒 | 测试秒 | 墙钟秒 | 通过数 | 退出码 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 重编译 | 9.05 | 5.38 | 15.20 | 24/24 | 0 |
| 2 热 | 0.17 | 5.05 | 5.26 | 24/24 | 0 |
| 3 热 | 0.10 | 6.09 | 6.22 | 24/24 | 0 |
| 4 热 | 0.11 | 6.40 | 6.55 | 24/24 | 0 |
| 5 热 | 0.08 | 5.38 | 5.49 | 24/24 | 0 |

| 检查 | 墙钟秒 | 退出码 | 结果 |
| --- | ---: | ---: | --- |
| fmt 与独立夹具 rustfmt | 0.19、0.03 | 0、0 | 通过 |
| Python 基准判定 | 0.05 | 0 | 4/4 |
| workspace check | 2.86 | 0 | 全目标 |
| workspace clippy | 2.35 | 0 | 全目标，零警告 |
| DAG | 0.36 | 0 | workspace policy OK，resolved graph OK |
| daemon 全量 | 59.85 | 0 | 109/109，0 忽略。lib 1、auth 1、daemon 24、memory 7、platform 7、properties 4、store 11、wire 46、文档 8 |

原 61 项及此前 41 项均执行，新增 7 项。上轮有效空闲会话的 NotFound 预期与本票要求冲突，本轮改为验证有效会话静默挂接并可见后续真实运行。原关联错误码断言保留给未知会话。D20 的一般失败断言收紧为精确错误码。

## Release 可复测步骤

```sh
d=crates/hex-daemon
target=/Volumes/HexagonBuildCache/targets/w1w-daemon
bin="$target/release/hex-daemon"
out=$(mktemp -d "$target/followup-XXXXXXXX")
nice -n 15 cargo build -p hex-daemon --release --locked
nice -n 15 shasum -a 256 "$bin"
HEX_BENCH_RAW="$out/release.json" nice -n 15 python3 -B "$d/benches/daemon.py" "$bin"
echo "$?"
nice -n 15 shasum -a 256 "$bin"
nice -n 15 cp -n "$bin" "$out/hex-daemon"
cmp "$bin" "$out/hex-daemon"
nice -n 15 shasum -a 256 "$out/hex-daemon"
HEX_BENCH_RAW="$out/copy.json" nice -n 15 python3 -B "$d/benches/daemon.py" "$out/hex-daemon" 1 1000 0 1
echo "$?"
nice -n 15 shasum -a 256 "$out/hex-daemon" "$bin"
nice -n 15 python3 -B "$d/benches/chat.py" "$bin" > "$out/chat.json"
nice -n 15 shasum -a 256 "$bin"
```

构建 28.56 秒，墙钟 28.60 秒，退出 0。源文件 `/Volumes/HexagonBuildCache/targets/w1w-daemon/release/hex-daemon` inode 1030894，副本 `followup-oJLhxPgz/hex-daemon` inode 1032812，各 7404192 字节，cmp 一致。源测前、源测后、副本测前、副本测后及聊天测后摘要均为 `913da661e4358a8ec19c48267df94e12c27e1c39bab404c82815c57de54d71d5`。各次启动都使用新的临时 HOME、工作目录和私有握手。时间从启动前至验证服务端证明，保留首样，按最邻近秩取百分位。

| 测量 | n | 最小 | P50 | P95 | P99 | 最大 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 源新链接首次就绪 ms | 1 | 580.808666 | 580.808666 | 580.808666 | 580.808666 | 580.808666 |
| 后续热启 ms | 29 | 9.461625 | 11.733875 | 18.553125 | 27.221834 | 27.221834 |
| 同一二进制首副本就绪 ms | 1 | 267.452583 | 267.452583 | 267.452583 | 267.452583 | 267.452583 |
| 源已鉴权 Ping ms | 10000 | 0.012875 | 0.014708 | 0.039209 | 0.061667 | 0.578042 |
| 副本已鉴权 Ping ms | 1000 | 0.013000 | 0.013958 | 0.020833 | 0.044334 | 0.145542 |
| 源空闲 RSS 十进制 MB | 480 | 7.749632 | 7.766016 | 10.469376 | 10.469376 | 10.469376 |

- [新链接及热启样本](benches/w1w-followup-release.json) 的 30 个子进程均退出 0。基准退出 1，墙钟 181.21 秒。就绪 1/30 超过 100 ms，Ping P99 低于 1 ms。最后一个进程空闲 60 秒后每 250 ms 采样，344/480 个点低于历史区间 10–25 MB，按原判定失败。
- [首副本样本](benches/w1w-followup-copy.json) 的一个子进程退出 0。基准退出 1，墙钟 0.37 秒。首次就绪超时，Ping 达标。RSS 10.420224 MB 是未等待空闲的单点。
- 首次观察 stdin 读空分别已过 573.493916、262.768000 ms，其后至双向认证分别耗时 7.314750、4.684583 ms。热启后段 P50 为 4.375584 ms。观测包含调度与 FIONREAD 轮询延迟，无法单独归因到代码签名或某一系统服务。未关闭保护、预热或更改门限。两种首启均未达成目标。

## 真实聊天流与字节

[脚本](benches/chat.py) 和 [20 轮原始样本](benches/w1w-followup-chat.json) 使用同一 release，脚本和进程均退出 0。一个进程内每轮创建新直聊会话，使用默认离线 Bot、Unbound 和无附件的合成短消息。独立连接先订 SessionTimeline(None)，用 Ping 确认已挂接。另一条新鉴权连接发送真实 SendMessage。用 monotonic_ns 从发送已编码命令前量至完整读取并解析相应 StreamEvent，不把读取命令回执排在首帧之前。逐轮校验实例、订阅、会话、轮次、内外 seq 和 MessageAccepted 关联。只保留事件类型、时间和字节数。

| 事件 | n | 最小 ms | P50 ms | P95 ms | 最大 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| 首条 SessionDelta / TurnStarted | 20 | 0.242959 | 1.185375 | 1.902334 | 2.286416 |
| 首个可见 TextDelta | 20 | 285.099250 | 288.581459 | 292.082291 | 296.887584 |
| TurnCompleted | 20 | 408.611667 | 413.701458 | 416.097334 | 424.498792 |

20 轮各有 TurnStarted、ToolEvent、TextDelta、TurnCompleted 四帧。时间线每轮 2034 字节，单帧范围 444–630 字节。加命令 268 字节与回执 247 字节后每轮双向共 2549 字节。所有大小含每帧 4 字节长度头，排除进程启动、认证、建会话、预订阅、Ping、其他主题和桌面渲染。离线驱动在 turns/mod.rs 首次调度等待 100 ms，在 turns/driver.rs 工具后等待 180 ms，输出后等待 120 ms。首事件不能当作首文本，未测供应商生成或 UI 首绘。前票 1.180 ms 是草稿实验的 P95，未纳入本表。

## 资源与范围

回收前已核对专属临时目录、inode、摘要和采样文件，已移除本轮首副本、临时门禁输出及 followup-oJLhxPgz 目录。测试和基准使用自建临时 HOME，退出后未发现本次 daemon 或夹具进程残留。保留常规 release 与已提交的三组原始数据。复核前后的源码差异只涉及 daemon 连接调度、后端发现、草稿适配器、CUA、订阅和对应 UDS 测试。没有改动协议、桌面、UI、依赖锁、共享服务或 Git 配置。
