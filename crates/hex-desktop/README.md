# macOS 桌面壳

在可信应用目录中将 `hex-desktop` 与可执行的 `hex-daemon` 并置。壳不搜索 PATH，不从 UI 接收路径或启动参数。开发时先在可信的 `http://localhost:1420` 启动 UI，再运行 `cargo run -p hex-desktop`。生产构建须先提供 `ui/dist`，从可信发布清单导出构建变量 `HEX_BUNDLED_DAEMON_SHA256`（最终签名后的 sidecar 字节摘要），再用 `cargo build -p hex-desktop --release --features custom-protocol --locked` 内嵌产物。不可将连接开发服务器的构建分发给用户。打包和签名由集成阶段负责。嵌入模式要求 `.app/Contents/MacOS/hex-daemon`，校验构建时固定的 SHA-256，在启动前与写入密钥前复查文件身份。缺少摘要、替换文件或位置不符均拒绝。运行时同名环境变量无效。开发模式仅限非嵌入 debug 构建。

主窗使用 WKWebView，页面加载完成才显示。最小宽度 1080 来自交互规范的 240 + 480 + 360，最小高度取 640。菜单栏图标可恢复主窗。`⚠ ⇧⌘.` 提示本次运行出现过热键注册、释放、就绪回执异常或原生急停未获确认。使用 Carbon 单键组合注册，无全局按键监听。Tauri 能力限定本地主 WebView 的十二个自定义调用及事件监听、移除监听与拖动。导航、invoke、事件目标均校验主窗、主 WebView 和来源，嵌入模式只接受 `tauri://localhost`。

Wave 3 的权限边界、接入契约及实测范围见 [桌面验收](W3-DESKTOP-V3.md)。W15 新三通道契约、帧预算、急停压力和验证边界见 [W2A 桌面验收](W2A-DESKTOP.md)。W1W 验收与独立构建步骤见 [桌面定向复验](W1W-SCOPE-RECHECK.md)。[首轮交接](W1W-SCOPE.md) 保留为历史记录。

## 调用约定

使用 Tauri 2 的 `invoke` 和 `listen`。外层参数 camelCase，内部对象直接遵守 `packages/protocol-ts/src/bindings.ts` 的 snake_case。先监听主窗的 `hex://server-frame`，读取完整的 `event.payload: ServerFrame`，再订阅。

| 调用 | 结果 |
| --- | --- |
| `pick_and_bind_workspace()` | 只接受空参数。原生选择器取消返回 `{"status":"cancelled"}`，成功返回 `{"status":"bound","scope":WorkspaceScope}` |
| `hex_query({ frame })` | 完整的 Query ClientFrame → 同 request_id 的 QueryResult |
| `hex_command({ frame })` | 完整的 Command ClientFrame → 同 request_id 的 CommandAck |
| `hex_native_command({ frame })` | 仅原生录入、非本机委托的连接器完成和受保护 Needs You 意图。拒绝 JS 回执。返回原 ID 的 ServerFrame |
| `hex_confirm_backend_update({ requestId, planId, expectedPin })` | 仅本页已准备的可执行计划。原生确认后返回原 ID 的 ServerFrame |
| `hex_cli_status()`、`hex_install_cli()` | 无参，返回 `{ status: installed ⎮ available ⎮ blocked ⎮ unavailable }`。实际安装须原生确认 |
| `hex_enable_notifications()` | 无参，本次运行启用任务完成和 Needs You 通知，返回布尔值 |
| `hex_stream_subscribe({ topic?, sinceSeq?, subscriptionId? })` | 返回协议 ID 字符串，表示本地已安排订阅。后端事件与拒绝均异步投递 |
| `hex_stream_unsubscribe({ subscriptionId? })` | 返回 void。幂等，等待本地收发任务结束。在线时尽力发 Unsubscribe，未规定远端 ACK |
| `hex_connection_status()` | 按需 Ping，返回 `{ state, daemon_pid, daemon_instance_epoch, rtt_ms, shortcut_registered, shortcut_warning, error }`。connected 时 PID 经核验，disconnected 时 PID、代际与 RTT 为 null 并带 ProtocolError |
| `protocol_version()` | 本地协议版本，不能代替 Ping |

分流、传输及对应请求的远端错误以 `ProtocolError` reject。未通过 Tauri 参数反序列化的输入会先被框架拒绝。写请求只发送一次，丢失或不匹配的回执按 `unknown_side_effect_in_flight` 处理。后端明确的 `"Rejected"` 映射为 `unsupported`。私有生命周期和引导使用各自的响应类型。公开命令不接受私有回执。

- 缺省 topic 为 `{ kind: "usage_micro_card" }`。省略 ID 时生成 UUIDv7，未指定 ID 的用量微卡为唯一默认订阅。无参取消只影响该订阅。
- 其他主题建议显式分配独立 ID，包括 `backend_status`、`cua_status`（session_id 可为 null）、`cua_global_status`、`session_timeline` 和 `compose_draft`。匿名调用仅在同一主窗文档内按主题去重。同 ID 同主题且初始游标相同才返回原 ID，不重置游标。换主题或重设游标须先 await 取消。冲突、错 ID、错主题和错实体均拒绝。
- 在同一文档内，取消和同 ID 复用都会等待旧任务完成宿主投递，等待期间不锁住其他 ID。终止错误的投递以向可信主窗提交回调返回为界。同页已排队的事件仍可能稍后送达，重订请分配新 ID 并按 ID 过滤。
- 主窗换页自动撤销旧文档的全部 UI 订阅和监听，静默流无需等下一帧。新页立即可申请 12 个槽，旧连接异步退出期间同时打开的 UI 流连接仍限制为 12 条。宿主私有 CUA 观察持续运行。新页先 await 监听注册，再订阅。监听注册需读取当前文档标记，超时 3 秒会失败。脚本执行时核对标记，拦截跨文档复用回调编号的旧事件。
- 新主题 `browser_status { session_id }` 和 `pty_output { pty_session_id }` 须先挂监听。每条流只允许一个在途页面脚本，等待执行回调最多 3 秒。页面导航后请换新 ID。浏览器快照可跳号，PTY 日志内外序号一致，已有游标时只收连续新帧。PTY 截断、丢弃字节数和合并数量按服务端通知展示。两条流均无急停注册权。
- 数值游标（含 0）只收更大 seq，上限 2^53−1。初始 `sinceSeq: null` 不做本地过滤。时间线、草稿由后端全量回放接实时，全局 CUA 先推当前快照。时间线的流序号与 LoadSession 的条目序号分开，不能用后者充当流游标。每个 ID 独立推进游标。BrowserStatus 和 PtyOutput 在脚本执行回调成功后推进，其余流在 Tauri 成功提交事件后推进。
- 每代最多 5 条普通读和 5 条写，慢操作最多占用写池中的 3 条，另留后端引导、目录授权、主动取消、按需健康检查各一条。每条只允许一个在途请求。另有最多 12 条 UI 订阅、宿主观察和两条急停，运行上限 29，留出退出连接。宿主接纳至多 24 个并发查询，普通读在本代的 5 条连接上有界排队，`ListBackends` 只等本代引导连接。等候上限 3 秒，连接代失效立即退出，队列满或等候超时拒绝 `rate_limited`。空闲连接监听 EOF，不发心跳。
- `hex_query` 的 `list_bound_workspaces` 对应 `bound_workspaces`。通用 `hex_command` 拒绝 `bind_workspace_path` 与宿主专属 `ack_cua_shortcut_ready`。解绑用 `unbind_workspace { workspace_scope_id }`，只接受同 ID 的 `workspace_unbound`。主动取消用 `cancel_composer_draft { draft_id }`，只接受同 ID 的 `composer_draft_cancelled`。`Unsubscribe` 只退出订阅。

## 目录授权

主窗内容区是全局目录放置目标。macOS 适配器先按 AppKit 原始拖入项核对单一本地目录，目录与网页 URL 混合时不交给 Wry。先用 `listen('hex://workspace-bound', handler)` 注册，成功回调只有 `event.payload = { scope }`。投递只面向手势发生时已注册的同一页面和同一监听实例，在主线程复核来源、页面、连接和注册身份。选择器通过 Promise 返回，不重复推送。悬停、移出、文件、多项、页面换代、绑定失败均不发布。重复选择在途返回 `rate_limited`，失联、晚到结果或无法核实的写入按未知结果处理，应用重查名单，不重发原命令。拒绝携带路径的额外参数。选择器非目录为 `validation_failed`，绑定错误只保留错误码和固定文本。

原始路径仅用于本机选择与私有 UDS。Rust 对选中的目录用当前连接代和同一套接字上的 Pong 核对实例，生成 UUIDv7 请求，要求对应的 `WorkspaceBound`、非空标识、64 位十六进制摘要和无路径的展示名，再按 `ListBoundWorkspaces` 核对种类、标识与摘要。传递 daemon 原签发值。会话创建、绑定和切换引用已有工作区时再核对名单，仅转发匹配到的名单原值，丢弃页面提交的显示名等元数据。授权判定、目录解析、Git 同仓语义及竞态下的最终裁决归 daemon。

## UI 事件与恢复

协议通知仍是可信主窗的 `hex://server-frame`。页面先监听再订阅，用独立 ID 过滤已在 WebView 排队的旧帧。主动取消等待宿主屏障，正常关闭和主动退订不发失联通知。

| 收到的帧 | UI 处理 |
| --- | --- |
| `stream_event` | 同时匹配当前订阅 ID 与 `daemon_instance_epoch`。全局 CUA 还要核对快照的 `instance_epoch`。同实例重连也必须换订阅 ID |
| `resync_required` | 仅 daemon 能给出此帧。保留原 ID、reason、current_head_seq，结束该订阅。UI 同步权威状态、分配新 ID，以该 head 续订 |
| `error`，旧 subscription_id、空 request_id、`backend_unavailable` | 本地意外断连或代际失效，每个仍活跃的 ID 通知一次。清掉整代旧 ID、游标和授权假设。连接恢复后重新查询快照、换新 ID、传 `sinceSeq: null`。不合成后端 head |
| `error`，空 subscription_id、宿主 request_id、`cua_unsupported` | 热键不可用或确认异常。提醒用户，保留按钮途径。释放不确定时不要推断系统已归还按键 |
| 原生急停的 `command_ack` 或 `error` | 检查结果与作用域。页面按钮由 `hex_command` Promise 返回，不重复发令 |

重同步、失联、远端 `backend_unavailable` 和宿主投递失败都会让对应 ID 在当前宿主内永久退役。任务在终止投递返回后按任务身份移除活跃项，无须等下次订阅。单流远端错误和投递失败不会关停其他流。投递失败时错误通知本身也可能无法送达，UI 重建订阅时应换新 ID。普通退订与其他终止性拒绝仍遵循原有按 ID 屏障。宿主只自动恢复内部全局观察，受管子进程仍在时复用其私有身份，每次重连都建立新连接、重新双向鉴权、重核代际。失联即取消旧代任务。没有写请求重放。

## 宿主热键与急停

1. 私有 UDS 依次 Ping、Query CuaGlobalSnapshot、Query ProtocolInfo，再用新 UUIDv7 字符串 S 订阅 CuaGlobalStatus，since_seq 为 None。预览查询不触发注册。校验 Pong、ProtocolInfo、事件外层与快照内层代际。原子挂接后的首帧必须包含最新状态，含空闲。缺失、超时、错配均不发布就绪。
2. 只按宿主专用流的 `active_run_count > 0` 在 AppKit 主线程注册 Shift+Cmd+.，不依赖 WebView、焦点或单会话的 CuaStatus。只处理递增 seq。持续活跃复用同一系统注册，每个新活动请求重新确认。内外请求 ID 均为 `S:seq`，序号用无前导零的十进制。注册失败回 `registered=false` 并告警。ACK 与快照事件共用这条双工连接，校验外层 ID 和 CuaShortcutAcked 的代际、ID、布尔值。页面无权发送 AckCuaShortcutReady。
3. 空闲只注销，不发 ACK。空闲、失联、换代和进程退出立即使旧回调无效并安排注销，不等未决 ACK。注销失败后停用后续注册并告警，避免把库内记录消失误判为系统已释放。状态接口的 `shortcut_registered` 表示本地当前有效的注册，`shortcut_warning` 保留本次运行内的异常。
4. 状态查询和原生回调可同时读取注册绑定。按键捕获当时的连接和连续活跃期，每段非阻塞写入前都在同一临界区核对有效性。等待握手或回执时如转为空闲，即使同代再次活跃，也不能迟发旧指令或采信过期回执。
5. 原生回调起 200 ms 内完成调度、认证和写入，另等最多 3 秒回执。急停不冷启、不排普通队列。全局请求的 session_id 为空，scope 为 `local_cua_and_browser_write_leases`。会话请求必须匹配 session_id 和 `session_only`。核对关联后按原帧传递全部结果。仅 `stopped` 可在对应范围确认已停。`draining`、`quarantined`、`rejected`、超时、拒绝和失联均不能。冻结耗时与清理结果分别查看，写完一帧不证明已冻结。

## D20

`DebugLogStatus` 走查询通道，`SetDebugLogging`、`ExportDebugBundle`、`ClearDebugLogs` 走命令通道。核对请求 ID、响应类型、开关回显和导出脱敏标记。壳不读写日志、不派生目录哈希。实物测试仅在隔离 HOME 中用两个自建目录走宿主绑定，按 daemon 签发的 ID 验证定向导出、清理、解绑和失权。

## 选择与边界

依据仓内 arch、spec、qa-inv、parity-cua 和 D05/D10/D17。沿用 Wave 0 验证过的 WKWebView 路径，避免空闲 Chromium。Orca / T3 Code 对标材料将输入延迟、焦点、空闲资源作为实测项，此处没有同机竞品结论。单连接排队会让慢写阻塞查询和急停，断线盲重发会重复副作用。按用途隔离并复用已鉴权连接，断开或取消未完成的交换时丢弃该代。[Raycast 快捷键设置](https://manual.raycast.com/settings) 和 [Electron 全局快捷键接口](https://www.electronjs.org/docs/latest/api/global-shortcut) 说明跨焦点操作和系统占键冲突是两个独立问题。这里按全局活动短时占键，冲突时保留用户绑定，避免常驻挤占组合键。高危能力不会随订阅自动恢复。

只管理宿主启动的 Child。清空继承环境后只显式设置核验过的 HOME 及固定规则构造的绝对 PATH，首个参数传入同一目录下的运行路径。运行目录为 `~/.hexagon/v2/run`，0700，daemon.sock 为 0600。拒绝非属主、链接、异常类型、错误 UID/PID 和错误证明。Tokio 1.54.2 在 Darwin 通过 getpeereid 和 LOCAL_PEEREPID 实现 peer_cred。每次启动经独立私有管道或双工 socketpair 向子进程 stdin 写入 32 字节随机密钥，主机内存中的长期副本退出时清零。每次连接校验双向 HMAC-SHA256，校验通过后才使用 1–65536 字节、u32 大端前缀的 JSON。没有共享密钥发现机制，外部实例不可接管。只有已持有的 Child 会收到认证退出请求或超时后的强制回收。残留 socket 仅由 daemon 持锁回收。

## 引导与草稿

- `ProbeAllBackends.include_login_shell_path` 原样传递。true 可使用受管 PATH，来源为系统目录、Homebrew、已核验 HOME 下的常见 CLI 安装目录和 nvm、fnm 版本目录。拒绝相对路径与含 PATH 分隔符的 HOME，不加载 shell、用户脚本或继承进程 PATH。探测成功只代表发现候选。
- `ListBackends`、原生 `StartPtyLogin`、`OpenKeychainPrompt`、`BindBackendCredential` 复用专属连接。生产页面没有受信 PTY 消费者，通用命令在发送前对 `StartPtyLogin` 返回 `unsupported`。Rust 调用 `onboard::login` 须提供原生消费者，显式登录前重新查询，私有 `Inspect/Bind` 只采用匹配原 profile、CLI 类型、签名指纹的唯一候选。原生 `Guide` 仅在原连接收发 1–4096 字节的临时内容与关闭请求，不开放 JS 命令。轮询待续、EOF、描述符错误 `internal` 和拒绝 `unauthorized` 分开处理。消费结束、调用方取消或 5 分钟超时后由宿主发送 `CloseGuide`。半帧中断或关闭未确认时废弃整代连接，断代后的在途写入按未知结果处理。若总超时时写帧已开始发送且未获有效回执，仍返回 `unknown_side_effect_in_flight`。daemon 的私有 WriteGuide 对短写与拒绝均回 Rejected，不能据此推断零字节已写入，宿主不自动重发。PTY 引用只表示已打开。没有交互终端界面、系统凭据登记、OAuth 实现或预置安装包。仅核对已有私有 Enrollment 引用和指纹，转交 daemon 裁决。登录、安装、登记均不根据退出码或探测状态推断成功。
- 生产壳沿用普通受管 run 握手，默认服务路由由 daemon 恢复。独立 composer 的 `provider` 为 `None`，不带 `--local-composer-v1`。受控测试仅在 Rust 侧注入异步提供方，双工通道不开放到页面。启动时 stdin 继承 socketpair 子端，先发送 32 字节密钥再发四字节大端长度和 JSON `{"type":"ready","version":1,"offline_fallback":true}`。Job 为 `{draft_id,kind,prompt}`，提案只含成员 name/soul、rationale、可选 title。每帧上限 64 KiB，每任务最多 128 帧，生成等候每次 12 秒，传输写限 3 秒。取消命令经独立 UDS，收到匹配的私有 cancel 即释放生成任务并回 cancelled。已终止任务不重复回。失步关闭适配端，在途失败，后续可由 daemon 降级。只有显式 `ConfirmComposeDraft` 才可提交，不从 rationale、后端数量或 ready 推断模型来源。
