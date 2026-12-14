# W1B-DESKTOP 本机验证

2026-12-14，macOS 26.6.2 (25G83)，arm64，Rust 1.98.1。分支 `w1b/hex-desktop`，基点 `e35aeb872baedcda2e80633d4e4dcd0e03710acd`。D08 的本地配置将 target-dir 指向外盘 cargo-target，jobs 为 5。未清共享缓存。共享目录曾命中只有 Ping 的旧协议编译产物，以下运行用 CARGO_INCREMENTAL=0 使 Cargo 重新检查本工作区的 hex-protocol。系统未设置 CURL_CA_BUNDLE，使用系统 CA。DAG 用带 tomllib 的 Python 3.12.9。

## 重跑

从仓库根目录串行执行。以下命令中的 release 实物需已存在且与后端记录的哈希完全一致。

```sh
set -e
export CURL_CA_BUNDLE="${CURL_CA_BUNDLE:-/etc/ssl/cert.pem}"
export TMPDIR=/Volumes/HexagonBuildCache/tmp RUST_TEST_THREADS=6 CARGO_HTTP_CAINFO="$CURL_CA_BUNDLE"
export PATH="/Users/andyzheng/miniconda3/bin:$PATH" CARGO_INCREMENTAL=0
work=$(mktemp -d "$TMPDIR/dsk.XXXXXX")
export HEX_MOCK_TIMINGS="$work/mock" HEX_TIMINGS="$work/real" HEX_TEST_DAEMON="$work/hex-daemon"
nice -n 15 cargo fmt -p hex-desktop -- --check
nice -n 15 cargo build -p hex-desktop --locked
nice -n 15 cargo check --workspace --all-targets
nice -n 15 cargo clippy --workspace --all-targets -- -D warnings
nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings
nice -n 15 python3 scripts/check-workspace-dag.py
nice -n 15 cargo test -p hex-desktop -- --test-threads=6
nice -n 15 cargo tree --locked -p hex-desktop --edges normal,build,dev --prefix none | grep '^hex-' | sort -u
nice -n 15 cp -p /Volumes/HexagonBuildCache/cargo-target/release/hex-daemon "$HEX_TEST_DAEMON"
digest=c8c0a9ace9f80d0ca9940da27291215df5e714d0358bcedb779e518aabe7d117
test "$(nice -n 15 shasum -a 256 "$HEX_TEST_DAEMON" | cut -d' ' -f1)" = "$digest"
nice -n 15 cargo test -p hex-desktop real_sidecar -- --ignored --test-threads=6
cat "$HEX_MOCK_TIMINGS" "$HEX_TIMINGS"
HEX_BUNDLED_DAEMON_SHA256="$digest" nice -n 15 python3 crates/hex-desktop/tests/embedded.py
nice -n 15 cargo build -p hex-desktop --locked
unlink "$HEX_TEST_DAEMON"
unlink "$HEX_MOCK_TIMINGS"
unlink "$HEX_TIMINGS"
rmdir "$work"
```

初版 d12944d 的 format、build、check、两次 Clippy、DAG、默认测试和单独实物测试均退出 0。DAG 的 workspace policy 与 resolved graph 均 OK。依赖树中工作区成员只有 hex-desktop 和 hex-protocol。Cargo.lock 原有包版本无变化。默认离线 13 通过，0 失败，1 个实物测试隔离。实物单跑 1 通过。

## 初版实物与计时

用 git show 只读对照 `be6f1fac31fe71da74327d183d9a7182bbb9827a` 的 hex-daemon main、transport、auth、tests/daemon.rs、benches/daemon.py 和 VERIFICATION.md。上方 SHA-256 来自该验证记录，外盘已有 release 文件及私有副本测试前后匹配。没有重新链接。桌面测试使用 debug 客户端，每轮新建临时 HOME 和空存储。计时从并发获取两次 peer 前起，到完成创建目录、派生进程、密钥交付、握手、首个 Ping 校验且两次调用均返回为止。每轮验证只得到同一自有实例，第二宿主无权接管或关闭，错误密钥被拒，原宿主仍能 Ping。真实订阅和全局急停均为 Unsupported。Shutdown 获 Ok、Child 退出、socket 消失。客户端没有使用私有 Since。

| 采样 | 首样本 ms | 其余 9 次按顺序 ms | Ping N | P50 / P95 / P99 ms |
| --- | ---: | --- | ---: | --- |
| 候选副本第一次运行 | 142.086 | 45.375, 34.798, 33.223, 31.057, 37.804, 38.182, 31.218, 34.652, 34.769 | 1000 | 0.013792 / 0.024667 / 0.035334 |
| 最终复跑 | 99.247 | 31.524, 27.976, 31.385, 30.300, 30.847, 31.256, 31.403, 30.247, 31.399 | 1000 | 0.013459 / 0.019458 / 0.028375 |

单次启动 <100 ms 的目标有一次未达标，原因未拆分。每轮另开一条认证连接，连续 100 次从编码发出 Ping 前到解码校验 Pong 完成，排位取 ceil(N × q)。之前另一个开发中 debug 实物的首次副本曾为 1786 ms，第二次 95 ms，不并入候选统计。

## 初版离线反例

- Mock 使用临时 0700 目录、真实 macOS UDS 及独立服务端握手逻辑。100 次连接内 Ping P50 0.019500 ms，P99 0.109292 ms。保持慢命令未返回，同时让查询完成，再发 50 次急停。从创建请求前到 Mock 解码完整请求，含连接和握手，P50 0.107834 ms，P95 0.379417 ms，最大 0.447583 ms。未测物理按键至冻结。
- 验证通道饱和、错误类型和关联 ID、错误证明后零帧、超长或空帧、权限与链接、UID 不匹配判断、外部 socket 与锁、启动取消。真实同 UID 走系统调用，异 UID 用注入值测试判定。拒绝、未知字符串、超时及断线均不重发写请求。
- 两个 ID 独立恢复到 7 和 12，续订重复序号丢弃。默认取消不影响显式订阅。投递 2 失败仍从 1 续订。错误 ID 或载荷主题、永久拒绝都终止该流。

## 初版 macOS 桥接抽查

用仅本机回环的临时页面和独立标识，通过 TAURI_CONFIG 覆盖开发端口。将构建的 debug 桌面壳与已核验 release sidecar 并置在私有临时目录，HOME 和 CFFIXED_USER_HOME 指向其中的空目录。页面用 Tauri invoke 和事件监听依次调用状态、错路由 Ping、ListBots、全局急停、带 ID 的订阅与取消。两次启动均返回 connected、shortcut_registered=true，错路由 invalid_frame，查询与命令 unsupported，hex://server-frame 回传同 ID 的 unsupported 错误。仅观测到一个直接子进程 hex-daemon，两次均通过 NSRunningApplication 请求自有 PID 退出，退出 0，未留 socket。进程启动至页面上报状态为 3066 和 446 ms，含测试 HTTP 往返，不能作为正式 UI 首交互时延。

进程定向合成按键未观察到 Carbon 全局回调。未向其他应用或系统全局投键，未验证物理按键、后台焦点或真实冻结。正式 ui/dist、视觉首帧、发布签名和整机内存仍待集成。真实 Query、Command、Stream 成功路径与急停生效由 W1-WIRE 验收。本票需要复审的边界为原生快捷键、可信同目录可执行文件、私有管道和退出归属，无协议类型变更。

## 复核修复与新增证据

基于 `d12944d848fc8676724a226836e3a77540cb0c3d` 追加，未改协议、锁文件或打包凭证。上面的重跑命令包含新增的嵌入抽查。以下均为本次修复的结果。

| 最终门禁 | 退出码 | 结果 |
| --- | ---: | --- |
| cargo fmt、cargo build --locked | 0、0 | 仅 hex-desktop |
| cargo check --workspace --all-targets | 0 | 全工作区 |
| cargo clippy --workspace --all-targets -- -D warnings | 0 | 未压制告警 |
| 同一 Clippy 加 --locked | 0 | 锁定依赖 |
| python3 scripts/check-workspace-dag.py | 0 | workspace policy 与 resolved graph 均 OK，cargo tree 含 build/dev 也只有 hex-protocol 一个工作区依赖 |
| cargo test -p hex-desktop -- --test-threads=6 | 0 | 23 通过，0 失败，1 实物测试隔离 |
| real_sidecar 单跑 | 0 | 1 通过，含错误密钥拒绝、外部实例隔离、真实拒绝及退出回收 |
| tests/embedded.py | 0 | 两轮 WKWebView 退出 0，socket 均消失 |

### 反例与修复

1. 原先同 request_id 可错配结果。现在对照 frames.rs 逐个配对操作与结果，只比较可回显的实体与范围。ListBots 收 GroupList、异会话 GetCuaRun、DeleteBot 收 GroupDeleted 或异 ID BotDeleted、旧会话 CancelTurn、旧运行 CUA 控制和过期急停回执均被拒绝。错读为 InvalidFrame，已发写入的未知或错配结果为 UnknownSideEffectInFlight，明确拒绝保留错误。拒绝、断线、未知回执和超时都不重放。
2. 原先握手 EOF 被当成证明错误。现在断线重新建立连接并全程双向认证，测试中断在收到客户端证明后，重连只续订到已投递的 42。完整错误 MAC 立即拒绝且不发请求。错误密钥时真实服务端可直接关连接，EOF 本身不证明身份。终止标记在错误投递前可见，测试阻塞旧任务的错误回调并立即用同 ID 新订阅，后者仍可独立取消。匿名按主窗和主题幂等，变更初始游标冲突，未知主题由强类型反序列化拒绝。最多 12 条流，每条串行读一帧并同步提交，不另建无界宿主队列。第 13 条被拒，投递失败不前移游标。JS 消费确认不在当前契约内。
3. 原先急停可等待启动锁。现在原生回调首行取时间，捕获已验证实例，按钮、原生键各自预留一个名额。异步排队、连接、握手和完整写入共享 200 ms 预算，超时立即停止继续写入并告警。慢命令保持未完成时，50 次注入 Pressed 和 Released 经过与原生回调相同的 on_key、调度与握手，到 Mock 解码完帧，P50 / P95 / 最大值为 0.267750 / 0.471958 / 0.771333 ms。额外 60 ms 握手延迟计入预算，未收到第二帧。阻塞握手用尽预算后无业务帧，已超时调度不连接，未就绪按键不会迟发给新实例。Mock 连接内 100 次 Ping P50 / P99 为 0.044792 / 0.089083 ms。
4. 原先自定义入口与随包二进制缺少显式约束。新增本地能力清单与主窗来源检查，导航和事件发送也复用相同条件。托盘和页面加载共用就绪判断。开发端口、嵌入 scheme、错误端口、错误标签、外部域名及凭据 URL 均有单测。嵌入和发布模式只认应用目录内、与编译期可信摘要匹配的实物，校验类型、属主、权限、路径、SHA-256，并在启动前后检查文件身份。测试缺 pin、内容替换、目录不符与链接均被拒。
5. 发现启动轮询有固定的 2 ms 休眠，已调为请求 100 µs，实际精度受 Tokio 与调度影响。没有提前结束计时，也没有清系统缓存。新采样如下。

### 同口径实物复测

仍使用上方 be6f1fac 的 release 候选和同一 SHA-256，副本为新复制、非新链接。每次新建 HOME 和空存储，从首次并发获取 peer 前到两次均返回且首个认证 Ping 验证完成。每组 10 次，首个样本保留。各轮另测 100 次连接内 Ping，合计每组 1,000 次。

| 轮次 | 首次 ms | 后续 9 次 ms（采集顺序） | Ping P50 / P95 / P99 ms |
| --- | ---: | --- | --- |
| 新副本 | 635.778 | 44.373, 51.893, 46.718, 47.386, 46.965, 47.291, 37.614, 37.421, 44.336 | 0.013667 / 0.022208 / 0.031292 |
| 最终复跑 | 168.981 | 94.201, 45.839, 46.229, 43.739, 38.248, 46.217, 44.802, 44.526, 26.473 | 0.013584 / 0.021375 / 0.031292 |

| 首样本分段 ms | 目录与预检 | spawn | 交付密钥至 socket 可用 | 连接与双向证明 | 首个 Ping |
| --- | ---: | ---: | ---: | ---: | ---: |
| 新副本 | 0.416 | 1.530 | 625.865 | 1.716 | 6.077 |
| 最终复跑 | 0.167 | 0.652 | 167.860 | 0.143 | 0.120 |

总时间另含锁获取、发布 peer 等少量开销。原 142.086 ms 首样本及本次两轮首样本均超 100 ms。等待阶段占本次两轮首样本的 98% 以上，其中包含系统装载、后端初始化、轮询与调度，未进一步归因。上述客户端为 debug 测试程序，嵌入发布的摘要计算没有混入此口径。

### 嵌入抽查与未证边界

独立脚本只在临时目录产生页面与应用布局，使用 debug + custom-protocol 和真实 WKWebView。临时 TAURI_CONFIG 更改页面目录与应用标识，为本机随机端口的结果收集器加一条 connect-src。主窗实际调用协议版本、状态、订阅、取消、急停。合法实物就绪后组合键注册成功，真实订阅事件和急停明确 unsupported，未知主题被拒。尝试跨源导航未到达收集器，原页面仍可调用本地命令。第二轮以同名、同属主的另一可执行文件替换副本，返回 unauthorized，未注册快捷键。未改正式签名，未用正式 UI。发布管线须为最终签名实物提供可信摘要，正式签名包及系统级装载验证仍需集成验收。

**全局活动契约仍有缺口。** 当前协议没有包含全部 CUA 运行的权威初始快照、代际、同步屏障和开始前确认。CuaEmergencyStopAck 也不回显 session_id。不能把单个运行 Idle、流失联或拒绝当作全局空闲。当前在自有 daemon 鉴权并通过 Ping 后注册，确认 Child 退出或宿主退出后释放，受管进程内空闲时仍可能占键。建议通过 W1-WIRE 提供全局活动代际和启动前注册确认，见 README。物理组合键、真实冻结、正式 UI 和真实后端三通道成功仍未验证。
