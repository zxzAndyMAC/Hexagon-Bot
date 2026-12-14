# W15-W2A 桌面三通道验收

分支 `w15/w2a-desktop`，基点 `0ff1b219f7f90d279bef63e63168cfea36ad1597`。初版 `29347ec8` 的 `crates/hex-desktop/src` 树为 `182a289ad4f78a6cfb94f39f36059b17eab1062d`。两次追加修复分别见「换页复核」与文末「失联与换页并发复核」，以最后一节的源码树、门禁与实测为准。冻结协议树为 `087e0e676b115a2838f85751ad89e0126c189435`。只改 L3 桌面，工作区内唯一依赖仍为 hex-protocol。未新增能力、命令入口、依赖或服务。

## 问题与取舍

- 冻结 [frames.rs](../hex-protocol/src/frames.rs) 新增 8 个查询、19 个命令、2 对主题和载荷。原桥接按通道发出请求，但新查询返回会被判错，新写会出现已发出却无法确认的情况。现在先穷举请求，今后漏审新变体会编译失败。沿用 [W1W 的独立连接](W1W-SCOPE-RECHECK.md)、[pair.rs](src/pair.rs) 回显核对、私有 CUA 观察及流代际屏障。
- 主窗来源、目录选择和拖入授权不变。通用命令仍拒绝 BindWorkspacePath 和 AckCuaShortcutReady，GuideBackend 的 StartPtyLogin 仍限原生消费者。D18 PTY 使用普通 Command 和独立 Stream，Express 是 `PtyInputLane::Express`，不会走私有 Guide、占用急停连接或获得额外授权。普通写都忙时可返回 RateLimited。Hook 计划和审批内容只是数据，许可、TOCTOU、工作区访问和执行结果归 daemon。
- 持续终端输出可能让异步脚本在页面积压。按锁定 Tauri 2.13.1 的 WebviewWindow::eval_with_callback 与 Wry 0.58.2 的 wkwebview::eval 实现，新流每个 ID 最多等待一个脚本回调。订阅任务异步等待，主线程无需等待 socket 或回执。限时 3 秒，失败或缺监听按投递失败处理，退役 ID 并尽力投递错误。只确认脚本同步执行返回，页面异步处理和绘制完成不在测量内。文末追加了跨文档脚本隔离，同页仍须按 ID 过滤。无新增空闲轮询或数据队列。
- 项目 typesafe-ai 的适用性结论是身份、枚举、字节、序号及错误传播均为精确规则。依照本票离线限制，仅核对本地技能、锁定源码和先例。未读取凭据、调用模型或运行外部业务。压力、序列化与路由都由代码验证。

## RPC 回归矩阵

[强类型用例](src/tests/wire_contract/w2a/rpc.rs) 的每行都经 Desktop::request、Lane、生产编解码与双向鉴权 Mock UDS。服务端比对完整请求，客户端比对完整回执。每行另测错通道、错操作、错请求 ID、错误帧混入订阅 ID、正确关联的 ProtocolError 全字段及恢复提示。每个写还在服务端解码后断开，检查代际作废、无重连重发。错读为 InvalidFrame，错写或写后失联为 UnknownSideEffectInFlight。明确的业务拒绝、未知结果字段、短写和恢复提示原样保留，壳不重试。

| QueryRequest | QueryResponse | 可比字段与反例 |
| --- | --- | --- |
| GetBrowserFrameSummary | BrowserFrameSummary | session_id 与可选 frame.frame_id.session_id，含无帧 |
| GetBrowserDiagnostics | BrowserDiagnostics | diagnostics.session_id，保留 limit 请求、诊断和非可信标签 |
| ListWorktrees | WorktreeList | 外层及每项 workspace_scope_id |
| FetchGitHubSummary | GitHubSummary | host + account_id、repository，保留缓存及配额。无 query、priority 回显 |
| ListMcpServers | McpServerList | 同时具名时核对 workspace_scope_id，允许全局条目 |
| ListSkills | SkillCatalog | Workspace、Bot 清单及 Bot 绑定核对指定过滤 ID，保留全局条目 |
| GetUpgradeStatus | UpgradeStatus | 无实体回显，含回滚原因与快照预检 |
| ListRecoveryCheckpoints | RecoveryCheckpointList | 无过滤参数回显，透传未知写检查点及队列计数 |

| CommandRequest | CommandResponse | 可比字段与边界 |
| --- | --- | --- |
| OpenBrowserSession | BrowserSessionOpened | session_id 与明确指定的 viewport |
| CloseBrowserSession | BrowserSessionClosed | session_id，保留 state 和 cleanup |
| NavigateBrowser | BrowserNavigated | session_id，已知结果的 SetViewport 核对 viewport。五种导航动作均透传 |
| CaptureBrowserFrame | BrowserFrameCaptured | frame_id.session_id，仅摘要 |
| AnnotateBrowserElement | BrowserElementAnnotated | 完整 FrameId、annotation 的 document_epoch 和 frame_seq，必须保留人工确认 |
| DispatchBrowserInput | BrowserInputDispatched | Click、InsertText、Scroll 核对 session_id 与完整 FrameId。与批注一样，跨会话句柄发送前拒绝 |
| CreateManagedWorktree | WorktreeCreated | ManagedWorktree、workspace_scope_id、branch_name、account_scope |
| SwitchWorktreeBranch | WorktreeSwitched | worktree_id、branch_name |
| ReclaimManagedWorktree | WorktreeReclaimed | worktree_id，四种 stage，结果未知也原样传递 |
| PrepareScmHookPlan | ScmHookPlanPrepared | worktree_id、action 和 hooks_enabled_by_user |
| ExecuteApprovedScmHook | ScmHookExecuted | ExecutedApproved 核对 plan_id 和摘要，PendingHumanApproval 还对工作树、开关、逐项文件身份。六类结果均保留，无身份的结果不推断成功 |
| ControlMcpServer | McpServerUpdated | server_id，保留脱敏引用。复核覆盖 Enable、Disable、Wake、Reclaim |
| BindBotSkill | BotSkillBindingUpdated | Bot 目标、skill_name、enabled、内容摘要及引用，绑定无工作区回显 |
| UnbindBotSkill | BotSkillBindingUpdated | Bot 目标、skill_name、停用状态 |
| StartPtySession | PtySessionStarted | 可选 session_id、workspace_scope_id 和尺寸，pty_session_id 为新签发 |
| WritePtyInput | PtyInputAccepted | pty_session_id、lane、accepted_bytes 不超过原始 UTF-8 字节数。短写不补发 |
| ResizePtySession | PtySessionResized | pty_session_id 与 cols、rows |
| TerminatePtySession | PtySessionTerminated | pty_session_id，保留 cleanup |
| ResolveRecoveryCheckpoint | RecoveryCheckpointResolved | 原 command_id、action_id、applied_decision，覆盖 ConfirmResume 和 Abandon。按协议测试，new_command_id 无回显 |

## 流与恢复

[流用例](src/tests/wire_contract/w2a/stream.rs) 同时覆盖以下两行。每条连接均校验订阅 ID、主题、初始 since_seq、事件 daemon_instance_epoch。先剔除重复和倒序的有效旧帧，投递成功后推进该 ID 游标。空初始游标允许服务端给出第一帧。

| StreamTopic | StreamPayload | 所属实体与顺序 |
| --- | --- | --- |
| BrowserStatus | BrowserStatus | 快照可跳号。核对事件 session_id 和 latest_frame.frame_id.session_id。与 CuaGlobalStatus 的权威活动计数隔离 |
| PtyOutput | PtyOutput | 追加日志。OutputChunk、Exited 核对 pty_session_id，Osc7501 核对 event.pty_session_id。内外 seq 相等，已有游标时必须连续。缺口报 InvalidFrame，不自造 head。保留 dropped_bytes、truncated、coalesced_chunks 和退出结果 |

- 同一批测试分别覆盖慢投递、回调失败、取消时未完成回调、Unsubscribe、错主题和实体、远端 BrowserUnavailable / RateLimited。当前端无能力消费时，终止通知本身也可能不可达。
- daemon 的 ResyncRequired 按原 ID、reason 和 current_head_seq 交付一次，合并写入的下一帧隔离。退役旧 ID，用新 ID 和 head 续订。分别由两条流触发 EOF 与错误代际，另一条流留未完成回调和在途尾帧。两条流各收到一次 BackendUnavailable，经 Host 重鉴权、Ping、预览和首个 CUA 快照后换 ID、清游标。已有同代重连用例继续生效。
- 前端先监听 hex://server-frame，再显式订阅。换代时重新查权威状态，禁止自动重放不明写。PTY 缺失历史的补救需 daemon 支持，冻结接口没有终端屏幕快照查询。后台 BrowserStatus 和 OSC 文本均不触发授权、注册或急停。

## 整帧预算

[budget.rs](src/tests/wire_contract/w2a/budget.rs) 使用紧凑 serde_json，实测 UTF-8 字节。上限仍为 65,536 字节 JSON，外加 4 字节大端长度。混合字段重复汉字、emoji、NUL、ESC、CR、LF、双引号和反斜线，补 ASCII 到边界。下列“空字段整帧”包括 ID、标签、其他字段和空串引号。每行空字段整帧加转义内容恰好 65,536，连前缀 65,540。再添一个 ASCII 字节得到 65,537，编码拒绝。固定短 ID 的实测不能作为通用数据上限。

| 变体与字段 | 空字段整帧 | 原始字段 | 转义内容 | 超限处置 |
| --- | ---: | ---: | ---: | --- |
| WritePtyInput.data | 118 | 31,510 | 65,418 | InvalidFrame，不发前缀，同连接能继续发送合法帧 |
| BrowserDiagnostics.console[0].text | 312 | 31,414 | 65,224 | InvalidFrame，弃用 RPC 连接代 |
| ScmHookExecuted.OutcomeUnknown.detail | 124 | 31,504 | 65,412 | 已发写，UnknownSideEffectInFlight |
| PtyOutput.OutputChunk.data | 295 | 31,417 | 65,241 | InvalidFrame，结束该流 |
| BrowserStatus.reason | 535 | 31,303 | 65,001 | InvalidFrame，结束该流 |

- 上述 PTY 帧去掉通知改为 null 得 65,480，带 4,096 字节丢弃、截断为真和合并 6 块的通知多 56 字节。高频测试同样逐帧核对通知。daemon 应以完整编码计量，预留 ID、时间戳、游标和通知。冻结 [streams.rs](../hex-daemon/src/transport/wire/streams.rs) 现有日志写入另有 payload 小于 64,512 的约束，不能据壳的边界推断后端准入。超限时由后端明确限载并返回可识别错误或协议规定的通知。UI 对大输入预检并呈现短写和未知结果，避免静默补写。壳不拆帧、不改上限、不丢弃部分内容后谎报成功。
- [BrowserFrameSummary](../hex-protocol/src/cua_browser.rs) 明禁 generic wire 传 PNG 像素，只有 png_byte_len。该值为 0 / 84,210 / 9,007,199,254,740,991 时，BrowserFrameCaptured 的 JSON 实测 378 / 382 / 393 字节，BrowserFrameSummary 为 411 / 415 / 426，BrowserStatus 为 538 / 542 / 553。各自再加 4 得传输字节。冻结契约无法交付图像，前端不能用摘要还原截图。
- 离线编码成本对照只在内存中测独立 JSON 值，未伪造像素字段或送入 UDS。仓内 icon.png 原始 7,345 字节，base64 为 9,796，带 JSON 引号 9,798，十进制数组 24,305。等长模拟 84,210 字节全 255 时分别是 112,280、112,282、336,841，尚未加任何封套即超限。base64 长度为 4 × ceil(n/3)，数组随字节值变化。可在仓库根复算。

```python
import base64, json, pathlib
for data in (pathlib.Path("crates/hex-desktop/icons/icon.png").read_bytes(), bytes([255])*84210):
    b64 = base64.b64encode(data).decode("ascii")
    print(len(data), len(b64), len(json.dumps(b64).encode()),
          len(json.dumps(list(data), separators=(",", ":")).encode()))
```

## 急停与只读

`only_authoritative_cua_arms_shortcut_under_pty_pressure` 先确认单独 BrowserStatus Ready 不注册、不发急停，再由私有 CuaGlobalStatus 的 0→1 触发注册和 ACK，浏览器 Closed 不注销，1→0 才注销。注销后 BrowserStatus 再次 Ready 仍无动作。

冻结源码普通测试窗口中，5 条普通写连接同时等回执，第 6 个普通写被限流，一条 BrowserStatus 等待消费。32 轮各 16 个 PTY 帧，逐个检查 8,192 字节内容及通知，共 512 帧、4 MiB 原始输出，混合负载区间 153.078 ms。每轮并发一次急停和一次 BrowserDiagnostics。以下用最近秩，单位微秒。

| 路径 | 样本 | p50 | p95 | 最大 |
| --- | ---: | ---: | ---: | ---: |
| Shift+Cmd+. 回调注入到 Mock 解码完成 | 32 | 641 | 839 | 1,236 |
| 复用只读连接的请求到收到响应 | 32 | 392 | 506 | 903 |

每次急停走独立新连接和双向证明，逐笔断言低于 200 ms。测试替身覆盖注册动作、回调入口、调度、连接、UDS、解码与回执关联。未实际按键、冻结进程或验证 WKWebView、JS 消费及真实终端吞吐。观测不足以承诺实机尾延迟。

## 初版构建与证据（29347ec8）

2026-12-14，macOS，rustc / cargo 1.98.1。构建和测试均以 nice 15、`TMPDIR=/Volumes/HexagonBuildCache/tmp`、`RUST_TEST_THREADS=6`、Cargo 离线模式运行。工作区本地 `.cargo/config.toml` 已用 git check-ignore 复核，SHA-256 为 `5093c2a69b20feccd66c9facb25338969751a85f0e970c829ee7f55821d4ffe5`，不提交。

- D08 配置和进程核对结果为 target-dir `/Volumes/HexagonBuildCache/targets/w15-w2a-desktop`，jobs 5，实际 Cargo 子进程为 `/Users/andyzheng/.local/bin/sccache`。强制 SCCACHE_DIR 为 `/Volumes/HexagonBuildCache/sccache`，SCCACHE_CACHE_SIZE 为 30G，SCCACHE_SERVER_UDS 为 `/Volumes/HexagonBuildCache/tmp/hex-sccache.sock`。未操作共享服务。内盘 `~/Library/Caches/Mozilla.sccache` 构建前后都存在，均 12 文件、3,038,830 字节，增量 0 文件、0 字节，仅统计该目录内文件长度。
- 本机原始日志位于 `/Volumes/HexagonBuildCache/tmp/w15-w2a-desktop-997f/`。基线 `baseline.log` 63 通过、8 忽略，退出 0，91.572 秒。按测试全名比对，63 项均在终验通过，旧 8 项与隔离实跑名单相等。新增 15 项。首次边界测试 `budget.log` 退出 101，Mock 在超限前缀后继续写正文遇到 EPIPE。现先对实际超限整帧做编码和长度断言，接收端发前缀验证立即拒绝、RPC 连接关闭与错误分类。`budget2.log`、`w2a.log` 和终验均通过。
- 基点 daemon 树 `c68b0dd492c90e6cee58d6cff01ee3edce28080e`。构建前后及运行后源码与冻结版本一致。debug 源二进制 inode 1774005，私有副本 inode 1816031，链接数各 1，36,964,856 字节，复制前、复制后及测试后 SHA-256 均为 `f5805b0c061d91f62efa6ccc4926cb3dbcb4fdb356f3d0da6a53cb2b7d7289ac`。HEX_TEST_DAEMON 只指向独立 0700 目录中的 0700 副本。测试外层使用临时 HOME，Host 每用例用独立短路径临时 HOME 和新库，重启仅复用本用例目录。已清理私有副本、临时 HOME 和自有进程，保留构建缓存。
- 旧 8 项覆盖 real_sidecar、聊天回放和重同步、组草稿跨重启、D20、模板取消、双工取消、托管探测和会话切换、签名 true 的原生私有引导。仅使用本地夹具。未启动真实模型、Chromium、Git、Hook 或 D18 终端。新接口仅在 Mock UDS 验证，未证明冻结 daemon 或其他在途分支已接通新功能。

| 命令 | 退出码 | 秒 | 结果与日志 |
| --- | ---: | ---: | --- |
| `nice -n 15 cargo build -p hex-daemon --bin hex-daemon --locked` | 0 | 47.091 | 冻结基点，build.log |
| `nice -n 15 cargo test -p hex-desktop --locked w2a -- --test-threads=6` | 0 | 7.335 | 15 通过，71 过滤，w2a.log |
| `nice -n 15 cargo check --workspace --all-targets --locked` | 0 | 25.422 | 工作区全部目标，check.log |
| `nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | 11.524 | 无警告，clippy.log |
| `nice -n 15 python3 scripts/check-workspace-dag.py` | 1 | 0.045 | 首次系统 Python 3.9.6 缺 tomllib，dag.log |
| 同一 DAG 命令，PATH 前置 `$HOME/miniconda3/bin` | 0 | 0.307 | 已装 Python 3.12.9，workspace policy OK、resolved graph OK，dag312.log |
| `nice -n 15 cargo test -p hex-desktop --locked -- --test-threads=6` | 0 | 4.140 | 78 通过、0 失败、8 忽略，test.log |
| `nice -n 15 cargo test -p hex-desktop --locked -- --ignored --test-threads=6` | 0 | 1.958 | 8 通过、0 失败、78 过滤，isolated-final.log |
| `nice -n 15 cargo fmt -p hex-desktop -- --check` | 0 | 0.116 | fmt.log |

重测时可将 `HEX_W2A_REPORT_DIR` 指向已有的私有证据目录，再运行表中的 w2a 定向命令。输出 frames.txt、summary.txt 和 pressure.txt。运行实进程前须独立核验 daemon 副本。未改根清单、锁文件、协议、后端、UI 或其他 crate。

## 换页复核

2026-12-14，在 `29347ec80dd72d14a08d54025e4846ed5f373438` 上追加修复。该版 `git rev-parse d16c5e5f:crates/hex-desktop/src` 为 `01e644271e0eeca5743701e73e8bece3c7845a4f`。原实现换页只清监听，静默流留在活动表，同主题匿名重订会取回旧页 ID，满 12 条会拒绝新页。

- 可信 invoke 入口在异步调度前捕获宿主页代。页面参数不能覆盖它。主窗导航回调同步递增代号、唤醒 UI 任务并清除至多 64 条监听，主线程不等 UDS、WebView 回执或任务退出。首次共享 Host 启动仍可完成，入表前及每次同 ID 等待后重新核对页代。旧页的取消请求也必须匹配页代。
- 所有 UI 主题和终止投递均绑定文档。换页唤醒等待读取、鉴权、连接许可或脚本回执的任务。已订阅的连接尽力写 Unsubscribe，最多等 150 ms，随后关闭。无新调用也会收回静默流。新页首个请求只摘下旧表，立即可分配 12 个槽。新旧任务共用 12 个连接许可，接纳成功与后端收帧之间仍有异步建连。旧任务只按任务身份清理，宿主私有 CUA Feed 不在表中。
- 同文档监听共享由该文档生成的四个随机 u32。注册异步读取标记，最多并发 64 个、限时 3 秒，换页唤醒等待者，登记时再次核对页代。排队脚本执行时核对文档标记，即使旧标记读取脚本延迟，也只能读到实际执行窗口的标记。标记不参与授权。可信来源、事件白名单、私有 ACK 和 Guide 边界不变。

### 回归与后端对接

[新增 7 项](src/tests/wire_contract/w2a/stream/navigation.rs) 用双向鉴权 Mock UDS、显式等待点及脚本夹具验证，未用固定休眠推断任务完成。

| 用例前缀 | 断言 |
| --- | --- |
| silent_anonymous | BrowserStatus、PtyOutput 各自在静默换页前同主题去重，换页后立即返回不同匿名 ID 并实际收帧。旧连接收到取消并 EOF。私有 CUA 观察继续处理活动到空闲 |
| full_registry | 混合 12 条静默流，第 13 条被限流。换页后立即建立 12 条新 ID，逐条收帧。再次换页且无新调用，12 条均取消并关闭 |
| old_invokes | Host 启动中、首次轮询前的旧订阅及旧取消均无法干扰新页 |
| navigation_during_server_proof | 两主题在服务端证明待回时换页，旧连接无 Subscribe，当前 Peer 保持可用 |
| queued_tail | 回执未完成、错 epoch 尾帧、取消等待者、同 ID 等待者和迟到清理，均不能删除新页同 ID 流或断开共享 Peer |
| stream_invoke_arguments | 既有 camelCase、可空参数、最大安全整数、未知主题、越界游标及错误载荷，宿主页代不能由参数指定 |
| reused_callback | 旧监听晚注册和旧受众被拒绝。用 [Node VM](tests/navigation.mjs) 执行实际生成的脚本，两个窗口复用回调 17，旧帧在新窗口标记生成前后均无投递，当前帧正常送达 |

[RPC 测试](src/tests/wire_contract/w2a/rpc.rs) 内扩展 ControlMcpServer 的四个动作，每个都核对完整请求、同 server_id 成功、错身份、错通道、错操作、拒绝和写后断线。回执未回显动作，不据示例推断状态机。冻结 [协议测试](../hex-protocol/src/tests.rs) 是单帧序列化样例，以下两对不能直接当成成对成功回执。生产 [配对规则](src/pair.rs) 保持严格，两个反例均返回 UnknownSideEffectInFlight，禁止重放。

| 冻结行号与请求 | 后端应返回的 CommandAck | 已验证拒绝 |
| --- | --- | --- |
| 1344、1457–1469，SwitchWorktreeBranch | request_id 原样（示例 c-wt-switch），WorktreeSwitched.worktree.worktree_id 等于请求 ID 对应的 worktree_id，branch_name 为请求值 `w15/w2a-proto-v2` | 复用旧摘要中的 `w15/w2a-proto` |
| 1524–1554，PrepareScmHookPlan | request_id 原样（示例 c-hook-plan），ScmHookPlanPrepared.plan 中 worktree_id 相同、hooks_enabled_by_user 为 true、action 完整回显 `WorktreeSetup { setup_label: "setup.sh" }` | `Push { remote: "origin" }` 计划即使 ID 相同也拒绝 |

### 复核终验与测量边界

本票指定四门禁中 check 和 Clippy 覆盖全工作区全部目标，DAG 核对工作区。两次 cargo test 仅运行 hex-desktop。未运行 `.progress/INDEX.md` 第 14 行的全工作区测试或 UI 门禁。按测试全名比对，初始 63 项、初版 78 项均在本次 85 项内，原 8 项实进程名单一致。实进程仍限初版列出的离线范围。新接口和换页并发使用 Mock，JS 用独立上下文和确定性随机数替身，未启动真实 WKWebView、模拟物理按键或冻结进程。

| 命令 | 退出码 | 秒 | 结果与日志 |
| --- | ---: | ---: | --- |
| `nice -n 15 cargo check --workspace --all-targets --locked` | 0 | 3.845 | 全目标通过，check.log |
| `nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | 3.259 | 无警告，clippy.log |
| `nice -n 15 python3 scripts/check-workspace-dag.py` | 0 | 0.345 | Python 3.12.9，workspace policy OK、resolved graph OK，dag.log |
| `nice -n 15 cargo test -p hex-desktop --locked -- --test-threads=6` | 0 | 11.320 | 85 通过、0 失败、8 忽略，test.log |
| `nice -n 15 cargo fmt -p hex-desktop -- --check` | 0 | 0.146 | fmt.log |
| `nice -n 15 node crates/hex-desktop/tests/navigation.mjs` | 0 | 0.078 | 脚本执行断言通过，js-final.log |
| `nice -n 15 cargo build -p hex-daemon --bin hex-daemon --locked` | 0 | 6.126 | 冻结 daemon，build.log |
| `nice -n 15 cargo test -p hex-desktop --locked -- --ignored --test-threads=6` | 0 | 2.964 | 私有副本 8 通过、0 失败、85 过滤，isolated-final.log |

- 保持 D08、TMPDIR、线程数、nice 和离线设置。忽略配置的 SHA-256、target-dir、jobs 5、wrapper `/Users/andyzheng/.local/bin/sccache` 及三个强制变量同初版。内盘 Mozilla.sccache 前后均存在，12 文件、3,038,830 字节，增量均为 0。未调整共享服务。
- 从冻结源码重新构建，daemon 源树前后同初版。重建前缓存二进制为初版摘要，重建后产物摘要有变化。新产物 inode 1860423，独立 0700 副本 inode 1860811，均为单链接、36,964,856 字节。复制前的重建产物、复制后和实跑后两文件 SHA-256 均为 `e70fa866c97b34131489981040edf5a982b18eef325f7e356e600672be389778`，cmp 相同。HEX_TEST_DAEMON 仅指向副本，临时 HOME、短运行目录及新库隔离。已核清自有进程，删除该副本及临时 HOME。
- frames.txt、summary.txt 与初版逐字节一致。相同负载 512 × 8,192 字节，138.533 ms，回调注入至 Mock 解码 32 次，最近秩 p50 / p95 / 最大为 595 / 678 / 681 微秒。并发只读 32 次为 369 / 408 / 410 微秒。无实机尾延迟承诺。前端仍需按 ID 过滤和重订，后端仍需控制 UTF-8 JSON 整帧上限并提供丢失后的权威恢复信息。
- 原始证据位于 `/Volumes/HexagonBuildCache/tmp/w15-w2a-desktop-6a69/`，evidence.sha256 的 SHA-256 为 `d028c5e909404a0e1819e8c37fcfb280ba43ab890770fd869b1f602ce121d51e`。中间定向编译 targeted3.log 退出 101，Tauri handler 推断缺少类型，显式指定 Wry 后 targeted4.log 退出 0、22 项通过。复现脚本测试时先把 HEX_W2A_REPORT_DIR 指向新建私有目录，运行上表普通测试生成 navigation.json，再用相同环境运行 Node 命令。

## 失联与换页并发复核

2026-12-14，在 `d16c5e5ff3d5179fe8073bc278fa71ffb12f2f6d` 上追加修复。终验 `git rev-parse HEAD:crates/hex-desktop/src` 为 `1e5bada8f14f83495f66db9f0de8d56981de8d79`。本次只改 [streams.rs](src/streams.rs)、[navigation.rs](src/tests/wire_contract/w2a/stream/navigation.rs) 和本报告。

旧实现中，连接已失联又收到换页信号时，订阅任务优先处理取消并返回 Done。若任务先移除自己，旧 ID 漏退役。若新页先摘表，同一 ID 则被退役。现在两处都在注册表锁内调用 Registry::finish，核对原连接已经记录的 End::Lost 与终态。换页可阻止旧错误跨页投递，已经失联的 ID 仍在宿主内永久退役。正常取消与 Shutdown 不产生失联。旧任务只有仍拥有该 ID 时才能移除和退役，健康连接摘表后才发生的失联不会追溯影响替代流。

### 可复现顺序

每项分别覆盖 BrowserStatus、PtyOutput。单线程 Tokio 上按实际任务完成信号设屏障，不用睡眠或仅依赖通道关闭。先通过鉴权 UDS 打开游标为 91 的静默流。前两项不让出执行权，连续执行 `peer.end(End::Lost)` 和 `navigate()`，向同一 Host 注入相同 epoch 的新 Mock Peer，在新连接上重新鉴权。实际 Host 重连及首个 CUA 快照仍由原 epoch_or_eof 用例覆盖。

| 新增用例 | 关键断言 |
| --- | --- |
| lost_before_navigation_task_cleans_first | 等旧任务完成登记表更新再更换 Peer。修复前重订返回 Ok(SubscriptionId("lost"))，修复后返回 Conflict |
| lost_before_navigation_page_detaches_first | 同一次轮询内由新页尝试旧 ID 并申请新 ID，随后才允许旧任务清理。修复前后均拒绝旧 ID |
| loss_after_detach_cannot_retire_a_reused_id | 健康连接先摘表，旧连接随后失联，旧任务清理前已用同 ID 注册替代流。替代流可收帧、正常取消，且可在同页再用同 ID 收帧 |

前两种顺序均断言旧投递队列无错误、旧连接 EOF、清理后再次重订旧 ID 仍被拒。新 ID 的 Subscribe 游标为空，首个收到的事件为新 ID 的 seq 1。此前的 12 槽回收、私有 CUA 监视、脚本执行隔离及在途竞态断言全部保留。

### 命令与实测

| 命令 | 退出码 | 秒 | 结果与日志 |
| --- | ---: | ---: | --- |
| `nice -n 15 cargo test -p hex-desktop --locked lost_before_navigation -- --test-threads=6` | 101 | 8.267 | 仅加用例和观测屏障，任务先清失败，摘表先行通过，red.log |
| 同上，修复后 | 0 | 7.629 | 两项通过，green.log |
| `nice -n 15 cargo test -p hex-desktop --locked w2a::stream::navigation -- --test-threads=6` | 0 | 8.922 | 全部 10 项通过，navigation.log |
| 在桌面包目录用上行产出的测试二进制执行 `w2a::stream::navigation --test-threads=6`，nice 15，串行 50 轮 | 0 | 1.393 | 500 次通过，repeat.log |
| `nice -n 15 cargo check --workspace --all-targets --locked` | 0 | 4.890 | 工作区全部目标，check.log |
| `nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | 4.251 | 工作区全部目标，无警告，clippy.log |
| `nice -n 15 python3 scripts/check-workspace-dag.py` | 0 | 0.549 | workspace policy OK、resolved graph OK，dag.log |
| `nice -n 15 cargo test -p hex-desktop --locked -- --test-threads=6` | 0 | 4.042 | 88 通过、0 失败、8 忽略，test.log |
| `nice -n 15 cargo fmt -p hex-desktop -- --check` | 0 | 0.163 | fmt.log |
| `nice -n 15 node crates/hex-desktop/tests/navigation.mjs` | 0 | 0.065 | 实际生成脚本的 VM 断言通过，js-final.log |
| `nice -n 15 cargo build -p hex-daemon --bin hex-daemon --locked` | 0 | 0.273 | 冻结 daemon，build.log |
| `nice -n 15 cargo test -p hex-desktop --locked -- --ignored --test-threads=6` | 0 | 3.199 | 独立副本 8 通过、0 失败、88 过滤，isolated-final.log |

- 普通测试的混合负载窗口为 197.093 ms，512 × 8,192 字节。最近秩 p50 / p95 / 最大值，回调注入到 Mock 解码 32 次为 714 / 1,716 / 2,103 微秒，并发只读 32 次为 439 / 1,025 / 1,834 微秒。frames.txt、summary.txt、navigation.json 与 d16c5e5f 的证据逐字节相同。按全名比对，63、78、85 项历次普通用例都保留，8 项实进程名单一致。
- 沿用上文 D08 的本地忽略配置及摘要、外盘 target 和 TMPDIR、jobs 5、`/Users/andyzheng/.local/bin/sccache` 与三个强制变量。全程 nice 15、RUST_TEST_THREADS=6、Cargo 离线。内盘 Mozilla.sccache 构建前后均存在，12 文件、3,038,830 字节，增量 0。共享服务与构建缓存保留。
- daemon 源码树仍为 `c68b0dd492c90e6cee58d6cff01ee3edce28080e`。源产物在构建前后、实跑后及私有副本在实跑前后的 SHA-256 均为 `e70fa866c97b34131489981040edf5a982b18eef325f7e356e600672be389778`。源 inode 1874342，副本 inode 1874345，链接数各 1，各 36,964,856 字节，实跑前后 cmp 相同。仅向 HEX_TEST_DAEMON 提供 0700 私有副本，临时 HOME、短运行目录和新库隔离。自有进程已退出，副本和临时 HOME 已删除。
- 原始证据位于 `/Volumes/HexagonBuildCache/tmp/w15-w2a-desktop-a0b0/`，evidence.sha256 的 SHA-256 为 `df8f5c23a51c4d8e944b8827e83c1f52748b3b08a667e05e118c5eb4ed4cadcf`。测试限桌面包，未运行全工作区测试或 UI 门禁。新增接口限离线 Mock UDS，脚本限 Node VM。未实测 WKWebView、物理按键或进程冻结。
