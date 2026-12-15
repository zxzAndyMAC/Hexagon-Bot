# W32A-DESKTOP #261 R8 提交前验收

## 基线和结论

本地工作树 `/Users/andyzheng/orca/workspaces/hexagon/w32a-desktop`，分支 `w32a/desktop`。从 `fb66df04b017d1eec2b63ec91f9f008213177b03` 建分支。保全 37 个工作中文件后核祖先，上游只涉及协议 3 文件及 TS 2 文件，按指定 SHA 快进至唯一验收基点 `30e42ef42ae8a2fb7e564a4b1947a2f3342d0c26`。前后 37 个摘要一致。只改本包，保留 `#![forbid(unsafe_code)]`、CSP、文件权限、清单、锁文件及 8 包 DAG。没有提交或推送。

**交付边界**　宿主接线、认证模拟对端、隔离旧能力实物和签名应用分别验收。基点 `crates/hex-daemon/src/transport/mod.rs` 87、142 行私有枚举缺少媒体和目标解析，新增审批未完成后端核销。`transport/wire/mod.rs` 499–520 行明确返回 Unsupported，含媒体读回、设置、头像、会话权限、工具审批、MCP 和技能等。缺证明、非预期应答或断链均不能产生成功结果。P2 仍须接入私有帧、读写归属、审批复验与持久化。前端须接以下订阅、落点和调用，没有改 UI。发布产物另见 W32A-RELEASE-PLIST。

## 选型依据

- 按 AGENTS、.progress、设计规范、W3 桌面边界、协议源和架构终裁 `w32a-p1-p2-host-media-ruling.md` 核过调用者、导出、配置、原生桥和夹具。核对 [typesafe-ai 索引](https://docs.typesafe.ai/llms.txt) 后确认这里没有模型抽取任务。权限、作用域、路径和协议均用声明类型与系统证明判定。
- Wry 的文件列表丢失混合 URL 信息，原始拖放广播还会携带父路径。选择 [NSOpenPanel](https://developer.apple.com/documentation/appkit/nsopenpanel/canchoosedirectories?language=objc) 与 AppKit 原始粘贴板，代价是依赖 macOS 适配器和 Wry 类守卫。媒体用一份限制大小的不可变字节计算 Begin 所需摘要，避免预读后重开文件。单张图片峰值需容纳 20 MiB 加分块开销。
- Finder 启动的 GUI 会遗漏用户 CLI。[VS Code FAQ](https://code.visualstudio.com/docs/supporting/faq) 记录登录 Shell 环境解析及超时问题。保留受信基线，仅追加合格目录。慢脚本、混杂输出和未知 Shell 牺牲覆盖率并回退。对照 [Apple AX 查询](https://developer.apple.com/documentation/applicationservices/1459186-axisprocesstrustedwithoptions?changes=_6) 与 [SMAppService](https://developer.apple.com/documentation/servicemanagement/smappservice/register%28%29) 及本地 SDK，授权与登录项只接受原生确认。
- 分类参考 [GitHub Desktop 编辑器](https://github.com/desktop/desktop/blob/development/app/src/lib/editors/darwin.ts)、[终端](https://github.com/desktop/desktop/blob/development/app/src/lib/shells/darwin.ts) 和 [Ghostty 工程](https://github.com/ghostty-org/ghostty/blob/main/macos/Ghostty.xcodeproj/project.pbxproj)，本机另查 Cursor 与 Terminal 包元数据。编辑器映射为 cursor → com.todesktop.230313mzl4w4u92、zed → dev.zed.Zed、vscode → com.microsoft.VSCode，终端为 ghostty → com.mitchellh.ghostty、iterm2 → com.googlecode.iterm2、terminal → com.apple.Terminal。严格区分大小写。Set 未知值拒绝，Clear 清除。终端偏好仅校验映射，没有新建执行接口或代理配置。

## UI 和 P2 对接

顶层参数 camelCase，内部 DTO 和事件 snake_case，零参数只收空对象。所有入口限制可信 main 主文档。原生文案取系统语言，技术字段保持原值。

```ts
type Picked = { attachment_token: AttachmentToken, asset_kind: AttachmentKind,
  display_name: string, mime_type: string, byte_len: SafeU64 }
type Rejection = { index: number, message: string, code: "unsupported" | "too_large" |
  "too_many" | "duplicate" | "session_required" | "stage_failed" }
type Batch = { session_id: SessionId | null, items: Picked[], rejected: Rejection[] }
type FileArgs = {sessionId: SessionId, scopeId: WorkspaceScopeId, relPath: string}
type Kind = "accessibility" | "screen_recording" | "microphone" |
  "notifications" | "automation" | "camera"
type Row = {kind: Kind, purpose: string, status: "granted" | "denied" |
  "not_determined" | "needs_restart" | "unavailable"}
type Nav = {target_kind:"session",target_id:SessionId} |
  {target_kind:"needs_you",target_id:NeedsYouEntryId}
type Empty = Record<string, never>
type MediaBatchStarted = {batch_id:string}
type ShellPathReport = {
  status: "pending" | "loaded" | "timeout" | "busy" |
    "unsupported_shell" | "invalid_output" | "probe_failed"
  directory_count: number
}
interface Invoke {
  hex_cancel_media_batch(args:{batchId:string}):Promise<void>
  hex_shell_path_status(args:Empty):Promise<ShellPathReport>
  pick_composer_attachments(args:{sessionId:SessionId}):Promise<Batch>
  paste_composer_image(args:{sessionId:SessionId}):Promise<Batch>
  pick_avatar_image(args:Empty):Promise<Picked>
  reveal_in_finder(args:FileArgs):Promise<void>
  open_with(args:FileArgs):Promise<void>
  hex_system_permissions_status(args:Empty):Promise<Row[]>
  hex_request_system_permission(args:{kind:Kind}):Promise<Row>
  hex_open_system_permission_settings(args:{kind:Kind}):Promise<void>
  hex_notification_context(args:{sessionId:SessionId|null,muteTurn?:boolean,muteNeedsYou?:boolean}):Promise<void>
  hex_events_ready(args:Empty):Promise<void>
  hex_native_command(args:{frame:ClientFrame}):Promise<ServerFrame>
}
```

- D38 先 listen `hex://attachments` 收 Batch、`hex://navigate` 收 Nav，再幂等调用 `hex_events_ready({})`。支持 `hex://workspace-bound` 收 `{scope:WorkspaceScope}`。以真实坐标命中最近的 `[data-hex-drop]`，composer 取 `data-hex-session-id`，workspace 只允许单个目录。先吞默认导航，拒外链、非本地和混入非法 URL。合法本地批次按零基序号报拒因，路径去重，缺会话不缓存、不签发。单次原生输入上限 128 项。输入框单目录也只做只读快照。粘贴须明确原生确认。头像单选 PNG、JPEG、WebP、GIF。新选择器取消为不可重试 user_cancelled。
- 批次开始前订阅可选事件 `listen<MediaBatchStarted>("hex://media-batch-started", ({payload}) => …)`。选择、粘贴或拖入接受输入后在暂存前发出。取消调用 `invoke<void>("hex_cancel_media_batch",{batchId:payload.batch_id})`。只用本次 UUIDv7，不暴露 upload_id。与完成互斥，成功表示宿主已接纳取消，当前在途回包到帧边界再清理。原选择或粘贴返回不可重试 `user_cancelled`，拖入不发布结果。换页、换代、错误或已结束的 ID、重放返回 `unauthorized`，无在线连接为 `backend_unavailable`，缺字段、错类型或多字段为 `invalid_frame`。已完成项由 P2 按 TTL 回收。
- 设置调用 `invoke<ShellPathReport>("hex_shell_path_status", {})`，非空对象或非对象返回 `invalid_frame`。初始 pending 值为 0，loaded 表示成功合并，timeout、busy、unsupported_shell、invalid_output、probe_failed 分别表示超时、工作位占用、账户或 Shell 不适用、输出格式错误、其他探测失败。回退时计数为实际采用的搜索目录数，不返回目录名或环境值。
- 同一认证私有连接串行 BeginMedia(purpose, session_id, asset_kind, display_name, mime_type, byte_len, sha256) → MediaStarted(upload_id)，AppendMedia(upload_id, offset, data_base64) → MediaProgress(upload_id, next_offset)，FinishMedia(upload_id) → MediaStaged(attachment_token, purpose, asset_kind, sha256, byte_len, ttl_secs)。失败时在完整帧边界尽力 AbortMedia(upload_id) → Ok，半帧或断链丢连接。块 1–32768 B，编码含前缀 ≤52 KiB，沿用 W3 64 KiB 消息上限。Finish 核源摘要和长度，不取头像转码或预览摘要。未完成槽断链回收和已完成未核销 token 的过期清扫由 P2 执行，Abort 不能撤销已签发 token。
- AvatarUpload 无会话、图片 ≤2 MiB。ComposerAttachment 复核真实未归档会话，图片 ≤20 MiB、文档 ≤10 MiB，拒空，每消息 ≤20 项且图片 ≤10。目录 `application/json`，先父后子、相对路径、深 6、500 文件、512 条、含截断标志 ≤32768 B。根不入表，跳过敏感名、噪声、链接，不读文件内容。`src` 与 `src/main.rs` 向量按声明顺序编码 109 B，SHA-256 为 `acd8275e2296c7da8bdad9b92184db753d1b273b3d7ac711e204df3005925249`。本机 Peer 逐代隔离、逐页核销，TTL 1–300 s。P2 必须绑定 owner_app、epoch、会话、用途和源校验值。新附件发送仅给 attachment_tokens，拒入站 StagedAsset，保留协议既有旧类型。回读核主体、域、偏移、Base64 和结束位。时间线单项紧凑编码 ≤32 KiB，资产摘要 <1 KiB。
- D29 私有 ResolveWorkspaceTarget(session_id,scope_id,rel_path) → WorkspaceTargetResolved(canonical_path,dev,ino,is_dir)。P2 核绑定代次和授权根。宿主仅内部使用规范路径，复查身份和应用，禁穿越、链接、可执行文件与危险后缀，工作线程复核 fstat、F_GETPATH 与文件引用，持有文件至 AppKit 派发。编辑仅用固定目录和 Bundle ID，未设置时选系统 TextEdit。NSWorkspace 派发不证明目标应用已成功加载文件。
- 五类审批由 `approval/review.rs` 按终裁四节计算强类型元组。工具两个视图统一 ResolveToolApproval，拒用 ResolveNeedsYou 结算。ApprovedSession 恒审，ApprovedOnce 查未处理项。AddMcpServer、CreateSkill 恒审并查对应域。会话提至 WorkspaceAuto 或 FullAutonomy 查 LoadSession。设置查完整 AppSettings 并用其摘要代替 rev，patch 规范编码。提升默认自治至 ≥L2、关闭 Hook 哈希校验、防投毒或群循环熔断，放宽或移除日月硬上限、调高步数均须回执。spend_guardrails 外层缺省保留，内层上限变 None 是移除。拒伪造回执和通用绕过，原生确认后重查，30 秒内一次核销，技术详情超过 4095 B 拒绝。未确认写入不自动重试。
- D41 明确设置 launch_at_login 也须走原生入口。确认后仅在权威设置回执一致时调用 macOS 13+ SMAppService 并读回状态。登记失败明确报错，daemon 设置可能已写入，不能据此推断系统登录项已生效。启动不自动补注册。close_to_tray 与声音随有效快照更新。托盘复用紧急停止，连接就绪及进入托盘时刷新运行会话与待办摘要。已失联时上次摘要可能滞后。PATH 探测使用账户指定的系统 zsh/bash、清环境、交互登录、有界输出、1.5 s 外层超时和进程组回收。仅记录状态与目录数。
- D42 沿用显式本次通知授权。点击只恢复可信主窗和派发 Nav，冷启动合并等待，复核会话未归档或待办仍存在，失效仅聚焦。静音上下文换页清空，无授权能力。只在应用激活且 main 为主窗和键窗、会话相同时抑制同会话横幅。按轮次或待办 ID 与修订去重。仅未过滤、未解决的权威快照按 ID 去重并替换 Dock 与托盘共用计数，0 清空。

## 包和权限边界

唯一说明源为 `crates/hex-desktop/Info.plist` 5–12 行，四键 NSMicrophoneUsageDescription、NSCameraUsageDescription、NSAppleEventsUsageDescription、NSScreenCaptureUsageDescription 均中英非空。`tauri.conf.json` 29–30 行关联 bundle.macOS.infoPlist，保持 active=false。本地 tauri-codegen 2.8.1 的 src/context.rs 284–326 行按 macOS、dev、非测试条件读取同目录 Info.plist 并嵌入。本轮 `metadata.log` 记录四份 debug/build/hex-desktop-*/out 产物的四键逐值一致。

`src/permissions.m` 17–40、92–124 行从 NSBundle.mainBundle 检查真实包、目标键与权限类型。Automation 仅 Finder，无法判定为 unavailable。查询零申请，显式申请先确认。离线 `src/tests/permissions.m` 93–112 行逐键模拟缺失或空白，派发计数均为 0。未请求真实系统权限。

**W32A-RELEASE-PLIST** 负责发布链。`scripts/release/build-macos-app.sh` 413–440 行单独生成 Contents/Info.plist，472–478 行构建 custom-protocol，并未合入上述说明。`scripts/release/verify-macos-release.sh` 146–186 行仅核既有结构与键。应在实际签名应用 `$APP_PATH/Contents/Info.plist` 检查四键与唯一源一致。本票未改脚本、未签名打包、未验证成包效果。

## R2 逐项复核

复核基点与工作树见上。首版外盘 `candidate.patch` SHA-256 为 `8ba1aa9c3a43e54dcae41a243779b0a857b01030bd95ddb598e64c6dcecb2023`。改前 41/41 文件摘要和反向应用检查均通过。另用首版索引副本重建差异逐字节核对，原证据保留。下表用例名称片段可在 R6 `check-tests.log` 检索，新增协议测试集中于 `src/tests/wire_contract/w2a/revision.rs`。

| 项目 | 实现及复现证据 |
|---|---|
| 1 会话移交 | `handoff_requires_distinct` 以父水位 42、子序号 0 验收。子 ID 须为独立 UUIDv7，父指针须回指请求，限本机且工作区未绑定或有效。相同合法 ID、空值、错父和远程均拒。 |
| 2 可空参数 | 按 `packages/protocol-ts/src/bindings.ts` 的 CommandRequest、AppSettingsPatch、SpendGuardrails 和 Rust serde 逐层核对。`nullable_command_fields` 对通用入口 native_frame 和原生入口 intent 输入实际 InvokeBody，覆盖五审批及普通命令。只对特定 op 和嵌套路径恢复序列化省略的 null，拒错位、未知、类型错误及页面证明。仅头像裁剪坐标按声明的 f32 对照。guardrails、preferences 测试区分整块缺省、内层移除与 Clear。 |
| 3 五审批 | `review.rs` 按五类拆分，统一确认、复查和核销。技能按七语展示范围、名称、触发、斜杠、钩子、192 个 Unicode 标量以内的前缀、完整正文 SHA-256 与决定 SHA-256。摘要绑定全量原文。关键字段不能完整呈现时拒绝。`long_skill_keeps_impacts` 用两份仅尾字节不同的 64401 B 正文核验实际可编码、摘要和面板上限。`tool_proof`、`settings_snapshot`、`new_scope_and_session` 对照五类证明的 kind、target、pin、resource 和 decision，另验两工具入口不可重复结算。MCP 与技能的证明样本主要覆盖全局域，未完整验证工作区域及机器人域。 |
| 4 执行隔离 | GenerateAvatar、HandoffSession、UploadAvatar、DedupeMemories 独立执行通道，回包预算依次 190、30、15、30 秒。`revision_execution_commands` 核声明，`slow_handoff` 占满执行位仍可读控急停，EOF 退代。`written_avatar_timeout` 实等 15 秒，已写未知不重放，局部超时保留代次。 |
| 5 文件工作线程 | `files::blocking` 共用两个非等待许可，调用方最多等 3 秒，许可留在工作线程。打开、元数据、目录与应用包检查在后台。绑定前再验页面，文件动作复询目标与偏好，持柄核 dev、ino、模式、F_GETPATH 和原生引用。主线程复核连接、页面、焦点并交 NSWorkspace。`resolution_rechecks` 对临时文件测实际 prepare、错误 inode、未知应用、TextEdit 包和执行位，未打开文件。 |
| 6 PATH 生命周期 | 每宿主一席，扫描每根限 512 项、取至多 64 项，计入 1.5 秒总期限。阻塞任务持有自建进程组，waitid + WNOWAIT 保留组长 PID，先清本组再 wait。超时可先回退，任务继续负责清理。`group_leader_exits_first` 用隔离临时目录和 /bin/sh 拉起 sleep，令组长先退、后代持管。观察 900 ms 预算下的返回和 kill -0 不再成功，另验正常退出。未模拟 waitid、killpg 失败或后代脱组，未验证异常路径确保回收。`no_env_or_output_injection` 核输出拒绝。 |
| 7 授权与计数 | 权限设置一秒限流。确认后实际派发前核页面和焦点代次。`queued_permissions` 验失焦、换页不派发。`delayed_badge_jobs` 仅核合并标志和 1→0 后两次读取同一原子值，未执行真实 AppKit 逆序回调或观察托盘和 Dock 画面。`event_mute_uses_fresh_events` 用同页新事件和未静音类别对照。 |
| 8 批次取消 | `cancel_invoke_is_document` 使用生产 invoke::cancel_media、Tauri InvokeBody、认证 UDS 模拟对端和 32769 B 源。首块后取消，完整回包只见 Abort 后 EOF，半帧断连退代。两者均无第二块、Finish 或结果发布，错页面、错连接、额外 uploadId、重复及上一批 ID 均拒。rpc 与令牌核销复用 valid_attachments 判数量和种类。 |
| 9 目录快照 | `folder_boundaries` 和 `directory_count_depth` 直接使用临时目录和 Objective-C 遍历。恰好 500 个文件、512 个空目录、第六层普通文件仍有同级项，以及 true 标志下紧凑 UTF-8 长 32767 和 32768 B 的边界都立即标记并停止。true 比 false 短 1 B，保留完整 JSON。回执 folder_file_count 上限仍为 500。 |
| 10 设置诊断 | `shell_status_accepts_only_empty` 通过生产解码检查严格空对象、初始 pending 和受控 unsupported_shell 回退，仅返回状态、目录数。读取时不触发探测。 |

## R3 两项 D40 修复

改前已核对基点、原索引、分支、R2 工作树 44/44 个文件、补丁反向应用和独立索引还原结果。R2 的 `candidate.patch` SHA-256 为 `f688d7f1714f1c0918ec5d2ac3d0eb561f4551e57edd4ac0a5dd1cc8ca20eca4`，树为 `ed7ef370bcda488791b22382063651eda4b7934a`。R3 复核时没有改动公有协议、调用签名、前端、依赖或发布脚本。

### 延迟剪贴板

- **修改前**　`red.py` 从 R2 树读取原生桥，在工作树外将 generalPasteboard 替换成合成提供方。100 ms 供数期间主队列回调没有执行，为 R3 受控观察。
- **线程依据**　本机 SDK 27.2 中 `AppKit.framework/Headers/NSPasteboard.h` 157–165、220–237 行声明 changeCount、可延迟供数和同步数据读取。`SDK.swift` 只做 Swift 6 非隔离类型检查，读取接口无诊断，NSOpenPanel 对照出现主 actor 警告。这项检查不能证明任意跨线程共享安全。保留主线程原生确认、文档和前台焦点检查，剪贴板、类型和 NSData 都在同一后台任务的 autoreleasepool 内使用。没有改用标注非线程安全的 HIServices Pasteboard API。
- **限制与失效**　`media/batch.rs` 确认后先注册并发布批次 ID，再经 `paste_image` 非等待取得唯一读取许可。排队及取数共用 3 秒等待上限，`hex_cancel_media_batch` 可唤醒等待者。工作线程始终持有许可到实际退出，满载返回 `rate_limited`。超时或取消后旧任务结果无人接收，没有上传和发布权限。复核页面、连接存活、焦点代次、当前批次和主窗实际焦点后才进入原有会话校验与暂存。
- **字节边界**　`drag.m` 仅取 PNG、JPEG、WebP 或 GIF，核 changeCount 和焦点代次。同步 dataForType 没有预读长度或中止参数，无法保证系统首次物化的大小与时长。宿主至多预留一个 20 MiB 读取缓冲区，拿到长度后立即拒空或超限，合格内容在后台复制一次，Rust 复核长度和图片头。若提供方长期不返回，单个工作位可能持续占用，后续粘贴会限流，其他文件工作位不受占用。
- **证据**　`src/tests/drop.m` 通过生产 readImage 及合成提供方，让工作线程等待主队列实际执行回调后才返回，核恰好上限、超一字节未复制、空值、类型、改版与失焦。`paste_reader_cancellation_timeout_and_stale_results_are_isolated` 使用生产调度、真实取消解码器和受控闭锁，覆盖取数中取消、实等超时、迟到时仍忙、下一批取得自己的数据、换页、退代和监听端零连接。`clipboard_requires_an_image_within_the_exact_composer_limit` 复核 Rust 边界。旧任务无成功批次结果，未运行真实 WebView 发布链。没有读取用户剪贴板。

### 通知排队

- **修改前**　`red.py` 在 R2 原生桥中以计数器替代主队列派发，2,000 个不同目标产生 2,000 次提交。该结果是受控提交计数，不代表系统已发出通知。
- **主队列**　轮次流、全量待办查询与托盘刷新共用 `Notifications::post`。256 条历史只用于去重。Turn 和 Needs You 各有一个待消费槽，同类保留最新合格目标。只有空槽转为占用才提交主线程回调，暂停消费时最多两个回调。调度失败丢弃本槽并释放，后续新事件能重新提交。主线程取走后释放槽，复核页面代次、启用状态、分类静音、当前会话与声音。未持锁等待主队列或通知中心，流与控制命令不等待通知回执。
- **系统请求**　`native.m` 直接在主线程验最小目标和前台焦点，同会话且聚焦时抑制。每类至多一个已提交未完成请求，忙时丢弃该类新横幅，互不挤占。成功、错误完成或同步异常均释放该类许可。若系统一直不回调，本类保持限流，权威待办计数独立更新。点击仍只携带 kind 与 ID，沿用原有就绪和目标存在性复核。
- **证据**　`paused_main_queue_coalesces_each_class_and_rechecks_at_delivery` 在生产调度入口暂停消费，2,000 个不同轮次加 2,000 个待办只安排两次，恢复后核最新目标、去重、静音、会话、声音、换页、调度失败及再次提交。`src/tests/notification.m` 的模拟中心扣住回调，满载时额外 2,000 个轮次请求未增加提交，待办仍可提交，错误回调后恢复。合成窗口覆盖前后台和点击，未实际向系统发通知。

## R4 通知点击入口

在分支 `w32a/desktop` 核基点、空暂存区、R3 工作树全部 45 个文件、补丁反向应用和独立索引还原。R3 补丁 SHA-256 为 `0fbdf5524f48f2093940e0384fc9b464d29fd4a2e9d9c746276917c1ea429e79`，树为 `87e28452ad9882ff4c174e0389b8e775d9b2fc5d`。R4 仅改 `src/native.m` 的点击入口、两个测试文件和本报告。发送端、拖放、剪贴板、协议和 IPC 签名均保留。

**入口限制**　委托同步检查默认动作、应用前缀和规范 UUID 通知标识。带目标的字典只允许 session 或 needs_you 和小写 RFC 变体 UUIDv7，字段多余、类型错误、超长或标识非法均在入队前拒绝。合法旧通知没有目标字段时只请求聚焦。共享槽仅保存 37 字节的带终止符 ID 和一个类别标志。空 ID 表示旧通知。没有将原 response、request、userInfo、正文或 completion 带入主队列。

**合并与消费**　`os_unfair_lock` 保护一个定长槽和一个待唤醒标志，仅空闲转待处理时提交无捕获主队列任务。有效目标以后到者为准，纯聚焦意图不覆盖有效目标。主线程在锁内取走目标并清标志，解锁后才调用 AppKit。期间的新点击可以再唤醒，非法事件不改变槽。委托在 finally 中立即调用一次 completion。冷启等主窗，模态期间延后聚焦和取走目标。沿用 `notifications.rs` 的订阅就绪、可信文档、活动连接和存在性复查，只派发导航。

**先红后绿**　`src/tests/notification.m` 使用实际委托方法、合成响应和暂停消费的调度替身。4 个并发生产者各提交 500 对合法和非法事件，最后再提交一个已知合法目标。每次返回前断言 completion 恰好执行一次。R3 在这 4,001 次调用后有 4,001 个唤醒且 4,001 个响应或载荷仍存活，R4 对照运行退出码 42。R4 在相同检查点仅有一次唤醒，弱引用全部释放。补充非法动作、非本应用标识、多余字段、错误 UUID、超长 ID、冷启、模态和聚焦重入。恢复后仅消费最终有效目标一次，后续点击仍可用。原生合成夹具通过，并连续复跑 10 次。没有操作系统通知中心。

## R5 拖入与通知的在途任务

改前复核 R4 全部 45 文件、实际空暂存区、反向补丁及临时索引还原。R4 `candidate.patch` 的 SHA-256 为 `682a88a8f8a80eb52e5a5d0c317f2135626cf79fef19d89c24710b621b9a1c39`，树为 `f86c4487fd363a2fa8a0bfab4437a5ca31d08d0e`。见 `start.log`。本轮沿用原 IPC、七语、签名和权限边界，没有引入模型决策。

### SDK 和生命周期

[拖放委托](https://developer.apple.com/documentation/appkit/nsdraggingdestination/performdragoperation(_:)) 与 [draggingPasteboard](https://developer.apple.com/documentation/appkit/nsdragginginfo/draggingpasteboard) 在主线程访问。SDK 27.2 的 NSDragging.h 标注主 actor。Swift 6 非隔离类型检查对读取 NSDraggingInfo.draggingPasteboard 报主 actor 警告，对 NSPasteboard 的 changeCount、pasteboardItems 和条目 string(forType:) 无诊断，见 R5 `actor.swift`、`sdk.log`。这只说明声明约束，不能推断供应方一定按时返回或任意并发访问都安全。

[NSPasteboardItem](https://developer.apple.com/documentation/appkit/nspasteboarditem) 只在单次交互有效。[changeCount](https://developer.apple.com/documentation/appkit/nspasteboard/changecount) 随所有权变化。主线程只从本次 sender 取得原对象、版本、焦点和坐标，拒绝系统通用、字体、标尺和查找板。单一后台读取者使用原对象，绝不按名称重开，不传递 NSDraggingInfo、窗口或视图。条目仅在后台 autoreleasepool 内使用。所有权变化、失效、异常或缺少文件 URL 均整批拒绝。版本和来源复核截至生成本地不可变路径列表，后续使用该快照，不再取板。

本地 Wry 0.58.2 的 wkwebview/drag_drop.rs 在 draggingEntered 和 performDragOperation 均调用 collect_paths。守卫仅覆盖具体 Wry 子类，进入、移动和准备阶段不触发 Wry 读取，perform 对所有输入吞掉默认导航。真实落点仍取最近 data-hex-drop。窗口与 NSDraggingInfo 留在主线程。

### 容量、满载和恢复

| 边界 | 准入和上限 | 满载、失效和释放 |
|---|---|---|
| 原生拖入 | `drag.m` performDrop / captureDrop 只保留一份待认领或已认领来源，二者互斥。起止页面加载均清待处理来源。前后两个主循环检查同一 Weak Peer。 | 忙时吞掉新输入，不覆盖。主线程先取得共享 selection 的唯一许可才 claim，失败丢弃未认领槽。已认领的槽只由最后一份 DropSource 释放。 |
| 落点和延迟供数 | `media/picker.rs` drain 在 eval 和 spawn 前完成准入。每批一次落点评估。之后用 files::blocking 两个共享位之一执行 readDrop，单批一个读取者。各等待 3 秒。 | `events::held` 由实际回调持有引用，单次取走后解锁执行。投递失败、闭包销毁或返回会释放。等待方超时可归还 selection，仍存活的回调或读取者继续占用原生槽，迟到结果无接收者。未释放前新的拖入不能开始。 |
| 业务与事件 | 复核页面、焦点代次和 Peer。工作区仅一个目录，Ping 后在每次实际写前重验。输入框复用既有单批会话、权限、取消与暂存。每批最多一次开始事件及一次结果事件。 | 原生槽覆盖业务及各次实际事件回调。读取、落点和发布均无等待许可的任务。事件脚本核文档标记与注册身份。换页、失焦、退代或取消后不再发起新的绑定、上传或发布。已写操作仍按原有未确认语义处理。 |
| 通知点击 | R4 委托一个固定槽和一个唤醒。主线程待定位一个目标。新合法目标等待唤醒时，先不取旧目标。就绪、模态、订阅和可信页面复核后，`admit_click` 在 takeClick 和 spawn 前非等待取得一个许可。 | 忙时不取目标、不派任务。查询上限 3 秒，失败、超时、取消或成功后，最后持有者把许可交给一次主线程续调。续调释放后直接再检查，无需再点。解析失败直接释放，调度失败销毁闭包归还许可。成功时持有至导航回调，旧页注册和待处理目标失效。冷启保留到就绪。 |
| 待办横幅 | 空权威快照把同页未发送目标置空，保留原排队标记和共用计数。 | 旧唤醒可消费新目标，无额外派发。已提交系统的横幅仍可能过时，点击会复查目标。会话查询共用 bridge::active_session，媒体 limit 为 0，点击为 1。 |

本轮沿原生入口、MainEventsCleared、WebView、查询、业务和发布逐段核过上述三条路径。拖入无第二个排队批次，点击无额外等待查询的任务。关闭或重载时丢弃旧文档工作。同步 changeCount 元数据、系统首次物化列表和单个表示均无硬实时保证。最多处理 128 项，单 URL 最多 16384 个 UTF-16 单元，输出每项 4096 B。超过上限或远程、外链、非法混合整批拒绝。系统回调被永久扣留时相关工作位会保持忙，无法由宿主强制中断，其他选择可继续。上述界限只覆盖本票链路，没有将普通流广播或监听注册计入拖入和点击容量。

### 受控反例

- R4 合成供数的 128 项共 256 次读取使主队列至少等待 250 ms。本轮 `src/tests/drop.m` 经 performDrop、claim、readDrop 和 finishDrop，1 ms 延迟读取中必须先完成主队列回调，128 项成功。每轮忙时再送 1000 次，129 项零字符串读取。另验旧版本零读取、读取中换所有者、换页、失焦、3.05 秒迟到、非法混合及随后有效输入。仅合成对象，未使用用户数据。
- `paused_webview_retains_drop_through_timeout_and_late_callback` 以单槽替身和生产 admit、held、landing 暂停消费，6 轮各 1000 次竞争，等待超时及取消后各追加 1000 次。落点实际待处理上限 1。迟到、重复返回、拒绝投递、旧页、工作区和输入框分流、最终回调释放均有断言。`bind_requires_proof_correlated_grant_and_registry_without_path_disclosure` 在认证模拟连接的 Ping 前撤回授权，确认未写绑定命令。
- `slow_click_queries_keep_latest_and_resume_after_failure` 用生产准入与查询等待逻辑、受控异步应答和续调队列，5 轮各 1000 个新目标，查询及等待续调期间均不能再取走目标，查询高水位 1。仅取最终目标一次，另验拒绝、旧页、超时、解码失败、取消和随后可用。`src/tests/notification.m` 保留 4001 次实际委托调用，补换页前后旧目标和唤醒复用，未发系统通知。`queued_need_cannot_restore_a_cleared_count_or_expose_details` 验空快照及同槽新事件。

## R6 受控复核

改前核验分支、基点、空暂存区、47 个工作树文件、R5 补丁及临时索引重建，结果见 `start.log`。R5 补丁 SHA-256 为 `2dc1510d0e4398a20fd9c44561b7cf7152494ed0b877566e3267dd19692adddf`，树为 `379400f5d62705887a5f4117e9182da5077eaa75`。本轮未改 IPC、权限清单、协议、应用配置或 UI。沿用原 typesafe-ai 适用性判断。没有读取早期原始跟踪日志。

### 四项修改与反例

1. **托盘急停**　`tray::start_stop` 在投递前独占一个任务位，固定本次 Peer、页面和原始时刻。仅合并执行中的重复点击，不补发旧急停。执行仍受既有 emergency 容量和 200 ms 预算约束，保留原始 request_id、结果和错误。失败唤窗、成功反馈和非成功反馈各一位，主队列和 WK 回调各自持有到实际结束，同类忙时不排队。R6 固定发起文档，回包时才取受众，不能保证同页原订阅身份。该缺口见 R7。展示失败不能伪造成功或阻止后续执行。R5 抽取原 stop，暂停 spawn 的替身对 2000 次调用记录 2000 个任务。R6 `r6_tray_admission_precedes_spawn_and_blocked_displays_do_not_block_stop` 三轮各 2000 次竞争，每轮最多一个任务，执行中再点也不派发。认证 UDS 模拟对端依次返回 Rejected、Stopped、Draining，逐帧比对。扣留显示时峰值为主窗一个、WK 两个，每类各一。回调执行、销毁、调度失败释放及再次失败提示均有断言。未真实急停。
2. **系统权限**　`permission_wait.h` 用独立原子位管理通知状态、通知授权、相机授权和麦克风授权。进入系统前非等待准入。通知授权的两个 IPC 共用 `Notifications::enable` 和同一原生位。查询等 1 秒、请求等 60 秒，等待超时不解锁。每次结果与信号只属于本次调用，首次真实完成才能归还已提交位，重复及迟到完成无法解锁新请求。明确未提交可直接释放，异常无法确定提交状态时保守保留位。无有效结果时状态为 unavailable，通知授权调用返回 backend_unavailable，不覆盖已知开关。显式原生确认之后及系统派发前复查页面和焦点代次，返回前再验。R5 原等待逻辑配合立即超时替身，四类各 1000 次均提交。R6 `tests/permissions.m` 与 `tests/notification.m` 用零等待预算扣住回调，每类 1000 次尝试只提交一次，验证并行类别、未提交、迟到释放、重复旧回调、错误与重试。没有发起真实申请或等待真实的 60 秒。
3. **退订与换页**　`Readiness` 分别保留当前就绪页与宿主是否曾就绪。退订任一必需事件的最后监听只清当前就绪。换页在注册表锁内取出历史判断，解锁后才清主线程目标与既有委托槽，保留唤醒。只有首次就绪前的冷启动保留目标。R5 抽取原退订和换页分支，两种退订均跳过清理。R6 `r6_unlisten_then_reload_retires_even_a_busy_click` 覆盖两个入口、重复换页和原订阅失效。原生夹具分别验证待取、已排队、冷启、模态、换页及新点击。沿用 `slow_click_queries_keep_latest_and_resume_after_failure` 验证忙时不取和旧页不定位。查询后另核就绪状态。
4. **快照交错**　`notifications/pending.rs` 按类别串行更新计数、去重、选择和目标。页面只向前，托盘刷新沿用开始时的页面。清空仅撤回未发提示，保留已有唤醒。外部调度在解锁后执行，失败只清自己的版本。发生替换时由原调度者尝试提交较新意图，内联消费后不会删除另一唤醒。原生已提交横幅无法撤回。首次 `r6_failed_wake_preserves_replacement_and_rejects_stale_snapshot` 在 R5 失败，R6 通过。另用 `r6_empty_snapshot_wins_while_nonempty_schedule_is_paused` 暂停实际调度。外盘 `snapshot.py` 抽取两版 observe 与 take，在写入非空计数后用屏障替代 select。R5 允许空快照清零后旧目标重新入槽，100/100 次残留。R6 此时同类更新被锁串行化，放行后 100/100 次均为零且无旧目标。两类槽和分类静音仍独立。

`compare.py`、`red-controls.log` 为 R5 隔离分支对照，替身不执行任何系统动作。快照对照见 `snapshot.log`。R6 生产入口、调度和模拟服务分别验证，没有把不同夹具拼成一次真实系统运行。

### D40 异步入口清单

| 来源 | 准入和实际持有者 | 超时、换页、失败与恢复 |
|---|---|---|
| 托盘菜单、鼠标及快捷键 | 见上文。另查 shortcut::on_key，许可不足同步交回限流错误，不再启动拒绝任务。快捷键警告单独一个主队列位，成功和非成功反馈各一，独立于托盘。 | 显示回调被扣留时同类停止投递。认领前失败、任务销毁或实际回调释放。命令直接回执、订阅及原流背压未改。 |
| 托盘 watch、进入菜单、计数更新 | 安装时一个 watch，串行消费连接更新。refresh 在 spawn 前合并为一个任务，每轮顺序查会话及待办。菜单与 Dock 一个待刷新位，共读原子计数。 | 查询沿用传输期限，检查 Peer 和页面。正常或查询失败结束刷新，主队列投递失败清标志。watch 随宿主结束。 |
| 通知 post、点击及定位 | 两类各一个待唤醒槽和一个系统提交。点击固定槽一个、主线程目标一个、查询与续调共用一个许可，覆盖实际导航 WK 回调。 | 见 R4、R5 和本轮交错。过期文档与不再存在的目标不得定位，系统已接收的通知可能滞后。 |
| 权限状态、显式申请与设置 | 状态列表一个工作位，串行查询六类。确认和设置共用 selection 一位，交给阻塞任务或实际主队列回调，系统异步调用另按四类管理。 | 仅状态查询不索权。设置仍限每秒一次。无完成的系统调用保持该类忙，迟到数据不更新页面。 |
| 拖入、选择、粘贴与订阅注册 | 见 R5。补齐监听注册的 64 个实际 WK 位，非拖入媒体开始事件单独一位。拖入原生槽继续覆盖本批事件。 | 注册 3 秒超时或换页只停止等待，许可留到 WK 完成或销毁。非拖入开始通知忙时拒绝当前批次。`r6_listener_and_batch_notices_hold_real_callback_capacity` 补测 1000 次竞争与恢复。 |
| 目录、编辑器与 Finder | files::blocking 在派发前取两个共享位之一。文件展示经 selection 和主线程复核。另查 open_with 原先传 nil completion，现按 NSWorkspace 实际回调限一个打开请求。 | 读取者超时仍持位。合成工作区在一次提交后拒绝 1000 次，错误完成后可恢复。Finder 及隐私设置使用无完成回调的系统派发，只能约束宿主调用，无法观察系统内部队列。 |
| 原生确认、登录项、PATH 与目录遍历 | 单一 selection 覆盖主线程确认及授权流程，无异步重试。登录项在审批流程中阻塞派发一次并读回。每宿主一次 PATH 探测，一个自有进程组，限制扫描和输出。目录按深度、数量和字节三重限制。 | 页面及焦点检查见上。PATH 等待 1.5 秒后回退，实际工作持有到回收。系统同步操作无法强制中止。 |
| 其他既有路径 | 追查主窗绑定、快捷键注册驱动、连接监管、普通流广播和已有订阅 ACK。它们没有承载本轮托盘反馈或权限授权。 | 本轮未重新设计既有无 ACK 普通流、系统事件循环或第三方运行时内部调度。不声称所有跨票队列均经主队列停消费实测。 |

## R6 验证和资源

R6 证据根目录 `/Volumes/HexagonBuildCache/w32a-desktop-261/r6/` 仅属主访问，目录 0700、umask 077。采用非登录 shell，关闭命令跟踪。原生只记录合成断言结果和退出码，Rust 保留逐名结果。未读取旧版原生运行日志。命令 nice -n 15，重构建按空槽串行，使用外盘 targets/w32a-desktop、tmp、sccache 和服务器套接字，5 jobs、6 测试线程。内盘 Mozilla.sccache 前后均为 3038830 B，增量 0 B。收尾内盘可用 56 GiB、外盘 314 GiB。已清理隔离副本、原生可执行文件及自有测试进程，保留外盘构建产物和共享缓存。

| 本轮检查 | 结果及证据 |
|---|---|
| `cargo fmt -p hex-desktop -- --check` | 通过，full2.log |
| `cargo check --workspace --all-targets --locked` | 通过，full2-check.log |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 通过，full2-clippy.log |
| `python3 scripts/check-workspace-dag.py` | 策略及解析图通过，full2-dag.log |
| `cargo test -p hex-desktop --locked -- --test-threads=6` | 205 通过，0 失败，34.79 s。按 R5 逐名保留 200 个普通用例和 8 个隔离用例，新增 5 个。见 full2-test.log、check-tests.log。 |
| 隔离 `HEX_TEST_DAEMON` 加 `cargo test -p hex-desktop --locked -- --ignored --test-threads=6` | 8/8，8.20 s。临时目录与副本均 0700，cmp 和摘要核验一致。基点 daemon SHA-256 为 `59b0775772dc0965977d3ed5a617b964ceb545430de8c38505a84d08b6916d3f`，见 full2-isolated.log。 |
| 原生和语言 | native2.log 记录四座桥 Clang ARC -Wall -Werror、嵌入适配器语法、三个合成夹具和 plutil 结果。metadata.log 记录七语 51 键和参数对账、法语占位符负例、四份开发元数据四键一致。 |
| 差异与隔离 | git diff --check、临时索引差异检查、完整及增量补丁正反核对见 freeze.txt。start.log、resources.log 记录调度、空间和清理。 |

**失败与重跑**　初次局部 Clippy 指出嵌套条件可合并，修正后通过。定向首轮 3/5，两个同步测试误建依赖 Tokio 的 mock listener，改为无连接 Desktop 后 5/5。见 red.log、target1.log、target2.log。首次串行全量 full1-test.log 为 204/205。既有 `tests::wire_contract::invalidation_excludes_each_nonblocking_fragment_without_blocking_queries` 失败。单测共复跑三次，两次在 `src/tests/wire_contract.rs:1201` 的 30 ms 互斥断言失败，耗时均约 3.05 s，一次通过。见 full2.log 开头及 replays.log。第二轮完整串行门禁 full2 全通过。该测试、links.rs 和 wire.rs 相对 R5 无改动。现象与夹具在持读锁期间等待 3 秒的同步屏障相关，未确定根因，保留原门限和断言，列为跨轮间歇失败风险。

**验收边界**　合成供数、窗口、队列与通知中心仅验证受控宿主行为。8 个实物用例只覆盖基点已有离线能力。未接触真实凭据、授权、用户剪贴板、系统通知、登录项、网络模型或安装流程。未验证签名应用的 WKWebView、系统通知点击、拖放、权限说明、托盘与其他平台。新增 P2 私有帧、审批核销、UI 实接与发布链仍需独立验收。

## R7 同步准入与原订阅反馈

R6 基树为 `aa4b3e6e995061901ad296b96297f5545edfc77a`。隔离诊断完成后复核 R6 的 51 项摘要、工作树、实际索引、原测试产物和证据内容一致，才开始修改。R6 架构已通过，D40 与受众身份尚未放行。下表补充并更正上面的 R6 清单。

### 分段测试诊断，保留已知风险

外盘同票 `diag-r6/report.md`、`manifest.sha256` 单列诊断。基点和 R6 的原始测试文件完全相同。冻结产物副本单例 1/8 失败，独立离线构建基点和 R6 各 2/30 失败，均在 1201 行。晚读 Peer 两版各 2/2 失败。R6 监视先读、同延迟换成 Cycle 各 3/3 通过。并发查询正常完成后，park 的监视任务在已有失效写者时再次同步取 Peer 读锁，唯一运行时线程无法推进观察和放行。首段写者在 3 秒自行超时后才退锁，失效随之返回。独立线程心跳在此期间正常。未观察到生产分段提前退代。

只在可抛弃副本将观察及放行移至独立阻塞线程。单例 40/40、强制晚读双分支 5/5、相关回归 130/130。分别故意提前释放 Peer 与 Cycle 锁，各 3/3 在 30 ms 断言检出。独立 `fix.patch` 的 SHA-256 为 `31d37d482d430c1ce92f3bd09b5107efd7dea46dfd283b4d26f290abfd4c4e51`。副本与探针已移除。按复审要求，本轮未纳入该补丁，原断言及时限不改。一次通过无法排除该夹具再次失败，建议后续单独收口。

### D40 入口核对

R6 的 invoke.rs 有 14 个显式 respond_async，events.rs 另有监听入口。R7 统一为 `invoke::respond` 一处，先通过普通同步函数 `schedule` 非等待取得许可再构建任务。满载同步拒绝 RateLimited，不向运行时排队。任务未轮询即销毁、执行失败或完成释放本次持份。实际回调持有的另一份单独到完成或销毁才归还。接收窗口先验可信主文档，异步分支依原页面、焦点、代次、类型与业务规则继续校验。IPC 名称和载荷未改。

| 来源 | 提交前上限与实际持有者 | 满载、页面、恢复 |
|---|---|---|
| invoke.rs 媒体选择、粘贴、工作区选择、文件动作、权限申请与设置、通知启用、原生审批与更新确认 | 共用一个交互入口位，业务内部继续使用原 selection、工作线程和原生回调限制。权限状态另一个入口位，沿用查询和真实系统状态许可。 | 未排入的请求直接拒绝。阻塞取图、拖入、文件、授权和系统回调的原有独立约束见 R3 至 R6。 |
| invoke.rs 与 native.rs 的 CLI 状态和安装 | 查询和安装共享一位。等待任务、cli_job 实际阻塞任务、panel_held 主线程确认共享持份。安装确认和最终写入还持有 selection。 | 先检查状态，安装需原生确认。确认及阻塞工作前复核文档。取消等待不能提前归还仍工作的许可。没有操作真实安装。 |
| hex_query、hex_command、连接状态 | 同步按实际 DTO 分类，复用 24 查询、8 控制、3 长执行、1 取消、1 急停。连接状态使用查询位。CompleteConnectorAuth 入口一位，授权后才用原控制位。 | 仅 FetchServiceModels 与 TestService 的 20 秒探测总预算和急停的 200 ms 派发预算从收到 invoke 起算，含首次调度。其余回包等待在写完后按 reply_budget 另计，急停回包同样另计。见 bridge.rs 23–40、205–207、297–299。类型解析与路由校验在提交前执行，未做真实高负载 UI 延迟测量。 |
| 流订阅和退订 | 订阅和退订各 12 位，复用原 MAX_STREAMS 常量。流任务和背压仍由 streams 管理。 | 退订不与订阅抢位。事件退订、媒体批次取消、路径诊断、事件就绪、通知上下文和协议版本同步响应。 |
| events.rs 监听 | 原 64 位在 respond_async 之前获取一次。等待任务和 document_callback 持有同一许可。 | WK 完成不提前释放尚在运行的任务。换页、3 秒等待超时或取消不释放仍在途 WK。回调销毁或首次返回后按剩余持份释放。 |
| 托盘与快捷键 | start_stop 在取得执行位时用 try_lock 快照 SERVER 的 Audience。快捷键按下、驱动警告及释放也在派发前捕获。无受众或锁忙时仅跳过反馈。 | 复用页面和 Arc 注册身份筛选，不重新查询同号监听。页面标记继续限制脚本执行。既有 200 ms 预算、显示和执行分限不变，不回收已交给 WK 的脚本。 |

### R7 受控反例

- `r7_pending_tasks_reject_before_build_and_recover_on_drop_or_failure` 每类提交 1000 次，暂停首次轮询时四类各一位、订退各 12 位，共 28。额外提交不建任务。销毁、错误、重入分别验证。
- `r7_listen_reservations_cover_pending_waiter_and_real_document_callback` 2000 次尝试最多保有 64 个注册任务和对应回调。直接使用生产回调和通道，验证重复、迟到、等待方销毁及恢复。模拟 WK 扣留，未启动真实 WebView。
- `r7_cli_cancelled_waiter_does_not_reopen_running_worker` 通过实际 cli_job 阻塞调度替换工作内容。中止等待方后，1000 次全部被拒，实际工作退出后可重新进入，失败后也可恢复。
- `r7_paused_rpc_admission_keeps_control_read_execution_and_urgent_lanes_separate` 五类各提交 100 次，先占满控制、查询和执行，再接收取消与急停，合计 37 个未轮询任务。测试调用实际调度函数，未造 Tauri 窗口。
- `r7_tray_retains_original_registrations_without_waiting_for_feedback` 四轮认证模拟 UDS 均收到正确急停帧并比对回执。空受众、注册表忙均可执行。同页撤销并复用 ID、执行后新监听均不在收件人中，原监听恰好一个。扣住反馈仍能再次执行，换页不能再投递。

### 验证与证据

`/Volumes/HexagonBuildCache/w32a-desktop-261/r7/` 目录 0700，umask 077。锁定离线，nice -n 15、5 jobs、6 测试线程，外盘目标、临时目录、sccache 和 UDS。原生只存合成断言状态。初次局部检查遇到处理函数类型推断和 future 生命周期错误，二次仍有生命周期错误，显式限定持有任务的生命周期后通过。新增测试首检遇到错误转换和闭包类型问题，修正后定向 4/4，再加 CLI 取消反例 5/5。见 check1 至 check4 和 target1、target2。

- full1.log 及分项日志记录一次串行通过的 fmt、workspace check、Clippy 全目标拒绝警告、DAG 策略及解析图、桌面测试 210/210（34.73 s）。check-tests.log 逐名确认 R6 的 205 项全部保留并新增 5 项。隔离 HEX_TEST_DAEMON 8/8（11.22 s），复核原摘要后只用私有临时副本，退出清理。
- native.log 包含四桥与嵌入适配器语法、通知、拖放与剪贴板、权限合成夹具及 plist 语法。metadata.log 记录七语 51 键参数核对、法语错误占位符负例，以及 5 份开发元数据中的 4 键匹配。内盘缓存前后 3038830 B，增量 0 B。见 start.log 和 resources.log。
- R6 的验收边界继续适用。没有真实急停、真实索权、用户数据、系统通知、安装或外部服务操作。签名应用、真实 UI、P2 及发布链另验。仅冻结待双审，未提交或推送。

## R8 快捷键驱动反馈

R7 冻结树 `3bf4a84bc96dc7fe366a9a171558a7a4c924a610` 的 54 项摘要、完整补丁、清单、工作树和基点均已复核。原监视器在较新的活跃序列到达时取消上一注册租约并提交新动作。R7 在每个主队列闭包中保留整份反馈受众，显示许可只约束后续回报。暂停消费时，注册表本身的 64 项上限无法限制这些旧引用。

### D40 准入和释放

- `Shortcut::schedule` 先非等待取得独立的 driver_snapshot 一位，才尝试读取该页 SERVER 原订阅。注册表忙、空受众直接归还，位忙不捕获。所有情况均继续投递原 Action。排队闭包与同步失败后备通过 Arc 共享同一不可变列表和同一许可，最多一份驱动列表、64 个注册实例持份。快照携带原页，回包不重新取得受众。
- `Dispatch::run` 继续检查失效警告、执行注册和释放。无快照也会更新失败标记、走警告路径或按原逻辑产生负确认。主队列闭包被丢弃、失效早退、无反馈、显示位忙或派发失败时按所有权释放。同步失败后备只用原快照。需要显示时，快照许可与原成功或非成功显示许可一起移入 events::feedback，继续检查页、注册实例与文档。列表在生成脚本后不再需要，许可持续至 WK 首次实际回调或回调销毁。回调持续扣留只影响相应反馈，不重排动作。
- 直接 release 由 main.rs 的 Exit 同步调用。按键在手势时捕获，on_key 先过滤按键和状态，执行许可一位，忙时同步返回限流。两处都不经监视器的逐帧主队列投递，反馈仍需先取得独立显示许可再入主队列。它们不占 driver_snapshot。托盘仍用自己的执行及显示位。没有更改 monitor、权限解析、急停预算、原分段测试或时限。

### 受控对照

1. `r8_paused_driver_limits_snapshots_without_skipping_monitor_actions` 使用认证模拟 UDS 的递增序列，经 Feed、生产 schedule 和可暂停的提交替身。先抽出生产投递接缝，保持 R7 无准入和深复制，第一轮退出 101。red.log 的三项为捕获次数、提交时注册额外持份峰值、暂停后持份数，分别为 100、6464、6400。修复后 green1.log 定向 4/4，三轮各 100 个动作、64 个监听，逐轮断言 1、64、64。恢复后额外持份清零，并收到最新注册的成功确认。100 是人为暂停的每轮样本量。原监视器动作仍逐项投递，未设置系统队列总上限，也未测真实 AppKit 队列峰值。
2. `r8_feedback_callback_and_failed_submission_share_one_snapshot` 覆盖正常反馈及同步失败后备。两名原监听中的同 ID 重注册者被排除，另一名仍在。分别扣留生产 held 回调并运行 100 次忙时警告，均无二次捕获。模拟注册、按键急停、回执和释放仍完成。首次回调或销毁后可重新捕获。
3. `r8_failed_registration_still_nacks_and_releases_while_feedback_is_busy` 在首动作滞留期间使后续注册投递失败，核失败标记、负确认、警告、释放、旧租约早退及下一轮恢复。`r8_empty_or_contended_registry_and_stale_warning_leave_slot_available` 另验空受众、锁忙、旧代警告、闭包销毁和换页拒绝。

### 验证与范围

R8 证据在 `/Volumes/HexagonBuildCache/w32a-desktop-261/r8/`，0700、umask 077，禁跟踪，外盘 target、tmp、sccache 和 UDS，nice -n 15、5 jobs、6 测试线程，离线串行。除了预期红例，full1.log 及分项记录 fmt、工作区全目标 check 和 Clippy 拒绝警告、DAG、桌面 214/214（34.64s）、隔离 HEX_TEST_DAEMON 8/8（5.98s）通过。check-tests.log 逐名核对保留 210 项与新增 4 项。原分段夹具风险仍按上节单列。native.log、metadata.log 核验原生语法、三组合成夹具、七语 51 键与占位符负例、开发 plist 四键合并。内盘缓存增量 0 B，临时程序与副本已清理。

未实际注册全局快捷键、执行系统急停、访问用户数据、通知或索权。AppKit 和 WK 只在受控边界替换。签名包、真实 UI、P2 和发布链仍另验。未提交或推送。

## D40 范围与冻结

R8 相对 R7 更改 5 个文件含报告。相对基点，除报告外 54 个文件，+9024 / −823。`implementation.patch` SHA-256 为 `87210b17c303c96250376b534496318163ed2dd344fa02555a0f90745ef22fc2`。含全部新增文件和报告的 candidate.patch 与 r7-to-r8.patch 摘要、双向还原树见 freeze.txt。绝对路径、逐文件摘要和行数见 candidate.absolute、candidate.sha256、candidate.lines。

本轮 shortcut.rs 372 行、events.rs 438 行，新增测试单列 255 行。新增生产模块最多 494 行，新增测试模块最多 489 行。既有超过 500 行的文件本轮均未改动。main.rs 保留生命周期及派发，相对基点减少 33 行。streams.rs 仅对本包公开并发常量，行数不变。bridge.rs、pair.rs、v3.rs 保留传输、配对和端点校验。tests/scope.rs 的 1261 行原夹具只保留 R5 的两行增补。

| 相对 crates/hex-desktop | 基点 | R7 | R8 |
|---|---:|---:|---:|
| `Info.plist` | 新增 | 14 | 14 |
| `build.rs` | 52 | 61 | 61 |
| `permissions/desktop.toml` | 9 | 12 | 12 |
| `src/approval.rs` | 456 | 473 | 473 |
| `src/approval/fields.rs` | 新增 | 112 | 112 |
| `src/approval/review.rs` | 新增 | 444 | 444 |
| `src/bridge.rs` | 737 | 543 | 543 |
| `src/bridge/validation.rs` | 新增 | 241 | 241 |
| `src/drag.m` | 79 | 237 | 237 |
| `src/events.rs` | 278 | 428 | 438 |
| `src/files.m` | 新增 | 159 | 159 |
| `src/files.rs` | 新增 | 494 | 494 |
| `src/host.rs` | 529 | 477 | 477 |
| `src/invoke.rs` | 新增 | 330 | 330 |
| `src/invoke/tests.rs` | 新增 | 136 | 136 |
| `src/links.rs` | 230 | 261 | 261 |
| `src/main.rs` | 580 | 547 | 547 |
| `src/media.rs` | 新增 | 481 | 481 |
| `src/media/batch.rs` | 新增 | 232 | 232 |
| `src/media/cancel.rs` | 新增 | 93 | 93 |
| `src/media/picker.rs` | 新增 | 363 | 363 |
| `src/native.m` | 258 | 385 | 385 |
| `src/native.rs` | 381 | 329 | 329 |
| `src/native/text.rs` | 231 | 262 | 262 |
| `src/notifications.rs` | 新增 | 348 | 348 |
| `src/notifications/pending.rs` | 新增 | 119 | 119 |
| `src/notifications/tests.rs` | 新增 | 347 | 347 |
| `src/pair.rs` | 777 | 762 | 762 |
| `src/permission_wait.h` | 新增 | 28 | 28 |
| `src/permissions.m` | 新增 | 138 | 138 |
| `src/permissions.rs` | 新增 | 279 | 279 |
| `src/rpc.rs` | 新增 | 361 | 361 |
| `src/settings.rs` | 新增 | 209 | 209 |
| `src/shell_env.rs` | 新增 | 347 | 347 |
| `src/shortcut.rs` | 278 | 305 | 372 |
| `src/streams.rs` | 774 | 774 | 774 |
| `src/tests/drop.m` | 新增 | 191 | 191 |
| `src/tests/notification.m` | 56 | 262 | 262 |
| `src/tests/permissions.m` | 新增 | 123 | 123 |
| `src/tests/scope.rs` | 1261 | 1263 | 1263 |
| `src/tests/wire_contract/w2a.rs` | 119 | 124 | 125 |
| `src/tests/wire_contract/w2a/r6.rs` | 新增 | 124 | 124 |
| `src/tests/wire_contract/w2a/r7.rs` | 新增 | 123 | 123 |
| `src/tests/wire_contract/w2a/r8.rs` | 新增 | 新增 | 255 |
| `src/tests/wire_contract/w2a/revision.rs` | 新增 | 477 | 477 |
| `src/tests/wire_contract/w2a/settings.rs` | 新增 | 360 | 360 |
| `src/tests/wire_contract/w2a/w32.rs` | 新增 | 489 | 489 |
| `src/tray.rs` | 新增 | 294 | 294 |
| `src/v3.rs` | 671 | 671 | 671 |
| `src/wire.rs` | 459 | 477 | 477 |
| `src/workspace.rs` | 427 | 389 | 389 |
| `tauri.conf.json` | 38 | 39 | 39 |
| `tests/embedded.py` | 247 | 248 | 248 |
| `tests/native.m` | 115 | 125 | 125 |
| `W32A-DESKTOP.md` | 新增 | 296 | 319 |
