# macOS 桌面壳

在可信应用目录中将 `hex-desktop` 与可执行的 `hex-daemon` 并置。壳不搜索 PATH，不从 UI 接收路径或启动参数。开发时先在可信的 `http://localhost:1420` 启动 UI，再运行 `cargo run -p hex-desktop`。生产构建须先提供 `ui/dist`，从可信发布清单导出构建变量 `HEX_BUNDLED_DAEMON_SHA256`（最终签名后的 sidecar 字节摘要），再用 `cargo build -p hex-desktop --release --features custom-protocol --locked` 内嵌产物。不可将连接开发服务器的构建分发给用户。打包和签名由集成阶段负责。嵌入模式要求 `.app/Contents/MacOS/hex-daemon`，校验构建时固定的 SHA-256，在启动前与写入密钥前复查文件身份。缺少摘要、替换文件或位置不符均拒绝。运行时同名环境变量无效。开发模式仅限非嵌入 debug 构建。

主窗使用 WKWebView，页面加载完成才显示。最小宽度 1080 来自交互规范的 240 + 480 + 360，最小高度取 640。菜单栏图标可恢复主窗。`⚠ ⇧⌘.` 表示注册失败或急停未获确认。使用 Carbon 单键组合注册，无全局按键监听。Tauri 能力限定本地主 WebView 的六个自定义调用及事件监听、移除监听与拖动。导航、invoke、事件目标均校验主窗、主 WebView 和来源，嵌入模式只接受 `tauri://localhost`。

## 调用约定

使用 Tauri 2 的 `invoke` 和 `listen`。外层参数 camelCase，内部对象直接遵守 `packages/protocol-ts/src/bindings.ts` 的 snake_case。先监听主窗的 `hex://server-frame`，读取完整的 `event.payload: ServerFrame`，再订阅。

| 调用 | 结果 |
| --- | --- |
| `hex_query({ frame })` | 完整的 Query ClientFrame → 同 request_id 的 QueryResult |
| `hex_command({ frame })` | 完整的 Command ClientFrame → 同 request_id 的 CommandAck |
| `hex_stream_subscribe({ topic?, sinceSeq?, subscriptionId? })` | 返回协议 ID 字符串，表示本地已安排订阅。后端事件与拒绝均异步投递 |
| `hex_stream_unsubscribe({ subscriptionId? })` | 返回 void。幂等，等待本地收发任务结束。在线时尽力发 Unsubscribe，未规定远端 ACK |
| `hex_connection_status()` | 按需 Ping，返回 `{ state, daemon_pid, rtt_ms, shortcut_registered, shortcut_warning, error }`。connected 时 PID 经核验，disconnected 时 PID 与 RTT 为 null 并带 ProtocolError |
| `protocol_version()` | 本地协议版本，不能代替 Ping |

分流、传输及对应请求的远端错误以 `ProtocolError` reject。未通过 Tauri 参数反序列化的输入会先被框架拒绝。写请求只发送一次，丢失或不匹配的回执按 `unknown_side_effect_in_flight` 处理。后端明确的 `"Rejected"` 映射为 `unsupported`。仅生命周期允许 `"Shutdown"` 和 `"Ok"`。不把私有查询当作协议订阅。

- 缺省 topic 为 `{ kind: "usage_micro_card" }`。省略 ID 时生成 UUIDv7，未指定 ID 的用量微卡为唯一默认订阅。无参取消只影响该订阅。
- 其他主题建议显式分配独立 ID，包括 `backend_status`、`cua_status`（session_id 可为 null）、`session_timeline` 和 `compose_draft`。匿名调用按主窗和主题去重。同 ID 同主题且初始游标相同才返回原 ID，不重置游标。换主题或重设游标须先 await 取消。冲突、错 ID、错主题和错实体均拒绝。
- 取消和同 ID 复用都会等待旧任务完成宿主投递，等待期间不锁住其他 ID。终止错误的投递以 Tauri 的 `emit_to` 返回为界。已进入 WebView 队列的事件仍可能稍后送达，宿主不会等待 JS 回调。需要在 UI 隔离新旧事件时，每次重订分配新 ID 并按 ID 过滤。
- 缺省或 null 游标从实时尾部开始，数值（含 0）只收更大 seq，最大值 2^53−1。每个 ID 在 Tauri 成功提交事件后推进自身游标。没有 JS 消费 ACK。断线在 50、100、200、400、800、1600 ms 后续订，成功投递后重置退避。永久拒绝转为带 subscription_id 的 Error 并停止。
- Shift+Cmd+. 由宿主单独处理。UI 不重复发令。按钮可走 command。原生快捷键发送 `EmergencyStopCua { session_id: None }`，回执或错误通过同一事件名投递。必须检查 CuaEmergencyStopped 的状态、耗时与清理结果。分派不能证明冻结已生效。
- W1A 限制 32 个连接。每次调用独占连接，读和普通写各 8 个名额，原生急停和按钮急停各保留 1 个，订阅最多 12 个。饱和直接返回 rate_limited。无空闲探活或桥接进程。

## 急停保障与待补契约

从原生回调入口起计 200 ms，包含异步调度、重新握手和完整帧写入。按下时只读取已通过鉴权和 Ping 的实例快照，不启动服务，不加入普通写队列。超预算停止写入、返回错误并显示菜单栏警示。写入完成后最多另等 3 秒回执。仅接受相同 request_id 的 CuaEmergencyStopped 且状态为 PausedForDecision。现有回执没有 session_id，针对单个会话时不能独立证明回执所指会话，不能推断全局所有运行都已冻结。

当前保守策略为受管实例就绪后注册 Shift+Cmd+.，确认自有 Child 退出或宿主退出后释放。短暂失联继续保留，不依赖 UI。代价是 daemon 在运行而 CUA 空闲时仍会占用该组合键。GetCuaRun 只查单个会话，CuaStatus 和 SessionSummary 都未提供完整全局活动集和同步屏障。单条 Idle 或断线不足以判定空闲。建议 W1-WIRE 增加受认证的全局活动快照、实例代际与顺序号，以及首次执行前的宿主注册确认。届时可在确认全局为空后释放，重连先同步，注册失败时阻止开始新操作。

## 选择与边界

依据仓内 arch、spec、qa-inv、parity-cua 和 D05/D10/D17。沿用 Wave 0 验证过的 WKWebView 路径，避免空闲 Chromium。Orca / T3 Code 对标材料将输入延迟、焦点、空闲资源作为实测项，此处没有同机竞品结论。单连接排队会让慢写阻塞查询和急停，断线盲重发会重复副作用。独立连接付出每次双向握手的开销，换取隔离。高危能力不会随订阅自动恢复。

只管理宿主启动的 Child。运行目录为 `~/.hexagon/v2/run`，0700，daemon.sock 为 0600。拒绝非属主、链接、异常类型、错误 UID/PID 和错误证明。Tokio 1.54.2 在 Darwin 通过 getpeereid 和 LOCAL_PEEREPID 实现 peer_cred。每次启动用独立私有管道向子进程 stdin 写入 32 字节随机密钥，主机内存中的长期副本退出时清零。每次连接校验双向 HMAC-SHA256，校验通过后才使用 1–65536 字节、u32 大端前缀的 JSON。没有共享密钥发现机制，外部实例不可接管。只有已持有的 Child 会收到认证退出请求或超时后的强制回收。残留 socket 仅由 daemon 持锁回收。
