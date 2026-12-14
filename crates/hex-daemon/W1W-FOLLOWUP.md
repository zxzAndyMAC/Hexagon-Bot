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
| active_shortcut_expiry | 已确认许可过期后只读到 WouldBlock，无法得到可确认的新轮次 | 真实 2 秒到期，1 秒处同值重复 ACK 不续期。以虚拟时刻逐一验证下一次到期前 1 ns、恰好到期和空闲后 60 秒。每次活跃换轮必须用新 seq 重新确认。急停前已有许可，同连接收到 Draining 时已立即失权 |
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
