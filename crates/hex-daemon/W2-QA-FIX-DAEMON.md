# W2 QA 修复验收 · hex-daemon

工单 #82 / #190，独立分支 `w2/qa-fix-daemon`。以收到的 W2-FULL-QA.md 第 15–16、31–32、36–38、42、44–45 行和冻结协议为验收依据。初始 Orca 子工作区干净，HEAD 与 zero-base/v2 当时同为 `aae829f9d64d482b3829e336bb2d97373e2bd3e2`，按该对象创建本地分支。下文「基线」指此对象，「首版」为 `7b980c0de40fcd1d6f30859e3944cc50bb11f479`。行号以各自版本为准，wire 指 src/transport/wire，qa 指 tests/wire/qa。

**终验结论**。源码 `508a97a4bcb5f950ae8ee2349588eed8c3757fab` 的 334 项全部通过，含原 309 项和新增 25 项，五轮独立 daemon 各 24/24。真实 CfT 的新默认视口得到 2560×1500 PNG，17 片，最大 JSON 43983 B。三种自导航首操作和延迟路由对照均拒绝过期图。主仓受限切支和受管回收成功，共享检出保持受保护，默认服务未给 Hook 执行授权。技能、终端、叶名和离线计数走认证 UDS 验证。

**仍需区分的边界**。本票未运行桌面 GUI 或打包版。外盘多实例冷启动可能超过 3 秒，系统对上票指定 CfT 的整包严格签名校验仍报资源错误。旧版速率断言的 1 ULP 精度问题已另列 #204。下文保留每个比较点、首败和同版门禁，末尾列出终版实测与清理。

## 选择和验证接缝

- 参照 [W15 接线记录](W15-W2A-DAEMON-WIRE.md) 第 7–11、121–127 行与 [SCM 调研](W15-DAEMON-SCM-MCP.md) 第 14–21 行。T3 的 checkout guard、Orca 的锁与活性检查都针对共享分支误改和删除冲突。沿用当前 ActiveTurnGuard、双层租约、登记及分阶段回收，代价是每次多做几次本地 Git 与文件核验。主仓选中后即可操作它创建的树，不把仓库内每个路径都交给工作区工具。
- 已有 Rust 单写者、浏览器 CDP 管道、PTY 解码器和技能目录足够。保留一张压缩截图，按需分片，免去磁盘副本和长期图像索引，代价是每张图有多次本机请求、一次高水位写入。未加依赖、表或迁移。工作区列表发生变化后即扫即验，避免陈旧权限缓存，代价是多目录扫描和 Git 解析时间。没有另做竞品实机评测。
- 按 diagnosing-bugs 先还原生产调用，再按 tdd 先走认证 UDS 观察失败。下列命令以仓库根为当前目录。定向测试使用 `nice -n 15 cargo test -p hex-daemon --test wire --locked qa_ -- --test-threads=6 --nocapture` 或按文中用例名称过滤。首版新增 16 个 UDS 用例、1 个属性测试、1 个零值单测。终版累计新增 23 个 UDS 用例及上述另两项。旧 309 项全部保留，两个明确裁决见下。
- tests/wire/qa.rs:7–50 对照 hex-desktop/src/host.rs:87–120、206–264 和 bridge.rs:248–258、357–391。普通 daemon 二进制以自身目录为 cwd，首参隔离 HOME 下的 .hexagon/v2/run。清环境只给 HOME 与构造的 PATH，经私管道提供本次夹具的应用密钥。没有 live、composer 参数或子进程浏览器覆盖。每个 socket 单独双向鉴权。选择目录在同一连接先查版本和 Ping，绑定后另连核对注册表。命令、查询和订阅分连接，归属由 auth/mod.rs:107–116、230–239 的宿主主体与当前代决定。未接真实 UI、系统选择器、用户数据或外部业务服务。

## 冻结版本与范围

项目经理授权继承 `f6857b68505771c61806690d96d2c57f5a51b5bb`，含只读接口提交 `835548b635e5db30865c21d9e8c1aa788689e677`。核验原基线为共同祖先，保全本包三个比较点后，仅在本任务分支合入该指定对象。由原基线到继承版本共 32 个文件，涉及 .progress、hex-browser 和 UI。继承差分来自上游，本包没有编辑这些文件。本地整合提交相对 5ec79bcd 没有 daemon 差分。

**源码冻结** `508a97a4bcb5f950ae8ee2349588eed8c3757fab`。相对获准基线改动 20 个文件，新增 3116 行，删除 171 行。最终交付只另加本文。未改 Cargo.toml、Cargo.lock、冻结协议、共享分支或其他工作区，未推送。除明确标为整合后外，UI 行号及观测均指原 QA 对照，不据此评价上游 UI 修改。本文按原始问题、版本、回归名称和测量数据定位。

## B1b / B1c · 视口、帧与批注

QA 在未绑定和绑定普通目录两种情况下均见 Closed、ValidationFailed、零 HTTP，导航还出现 unknown，批注报 Unauthorized 且草稿为空。基线 UI BrowserCuaSidecar.tsx:135、153 分别使用占位字符串和 1280×800@2。原 wave.rs:388–416 传空视口并使用之前创建的会话，没有测这个组合。基线 wire/browser.rs:285–321 在启动引擎及登记请求后才设置视口。hex-browser/src/engine.rs:183–195 的硬上限为 4,000,000 物理像素，原请求为 4,096,000。另一个独立前置条件是 wire/browser.rs:194 的 UUID 解析。合法尺寸但传 `sess-browser-default` 的订阅、命令都拒绝，未假定该占位出现于原 QA 的每次失败。

**原始接缝**。真实认证连接上的基线 Open 后换连接 Navigate，两种绑定都得到 ValidationFailed、Unauthorized、Closed、frame=None、无请求。首个预期可用性错误的用例失败，13.81 秒。基线 wire/browser.rs:366–369 把没有活动实例也归入 Denied。下面把动态 ID 换成等长示意符，保留判别与 null。Open 形状在加入诊断文案前记录，导航按基线实测错误码和统一封装复原，并非 GUI 抓包。

```json
{"type":"error","request_id":"00000000-0000-7000-8000-000000000001","subscription_id":null,"error":{"code":"validation_failed","message":"ValidationFailed","retryable":false,"recovery_action":{"kind":"none"},"details":null}}
{"type":"error","request_id":"00000000-0000-7000-8000-000000000002","subscription_id":null,"error":{"code":"unauthorized","message":"Unauthorized","retryable":false,"recovery_action":{"kind":"none"},"details":null}}
```

首版 wire/browser.rs:26、291–397 在预留和启动前验证长宽、DPR 和像素上限，保留原样回显。超限 message 为 `Use a viewport of 1–4096 CSS pixels per side at 1–4× scale, up to 4,000,000 physical pixels.`。未打开导航返回 BrowserUnavailable 与 `Open a browser session first.`。仍校验 Op::Cdp、应用、会话与绑定代次。qa/browser.rs 的 qa_browser_open 用真实 UUIDv7 先订阅 BrowserStatus，确认超限后无进程、无 profile、无帧、无 HTTP，再用**同 session、同 request_id**在新连接合法重开。并行查询摘要与 limit=128 诊断，先截空白帧，再导航回环 /demo-app，旧帧即失效。

**回执界限**。不推断原 QA 中 unknown 的唯一来源。hex-desktop/src/bridge.rs:269–330、406–410 在回执未确认时也可生成该码。桌面 wire.rs:21 的 LIMIT 为 3 秒。hex-browser/src/transport.rs:18–20、295–315 的 Open 预算 10 秒，单次 action 与排空分别 2 秒，engine.rs:270 另有导航等待。截图有前后 observe 和截图调用。daemon 预验在启动时异步进行，首次打开仍可能等待剩余验证，未证明端到端有单一硬期限。测试首开客户端读取预算 20 秒，只影响新夹具，认证和既有用例时限不变。

- qa_browser_lost_navigation_receipt 用带审阅回调的 serve_host 对照普通进程。回环端收到实际 GET 后故意不回包，得到 `{"type":"error","request_id":"lost-navigation","subscription_id":null,"error":{"code":"unknown_side_effect_in_flight","message":"UnknownSideEffectInFlight","retryable":false,"recovery_action":{"kind":"none"},"details":null}}`。重开后原请求再来返回 Conflict，不重派。旧 wave_viewport_before_dispatch_and_replay、wave_viewport_update_failure_explicitly_drains_and_fences_replay 覆盖写前拒绝、已写但 UPDATE 失败、回收及防重放。
- 预检失败不会写 reservation。预留后但尚未调用 set_viewport 的失败会尝试记 rejected。若连这次 UPDATE 也失败，保留原失败和清理路径，磁盘可能仍有 dispatching 哈希，同键继续受保护。不得据此推断已执行或解锁旧键。实际写后无法确认回执仍按 unknown 处理。browser_dispatch 只持久化请求哈希、epoch 和状态，不记录输入或页面内容。
- 基线 wire/mod.rs:341–351、431 未分发分片 DTO，经过 notes.rs:34、sessions.rs:169 落到 catalog.rs:61 的 Unsupported。基线 wire/browser.rs:533 只保留 ID 和摘要。接线前旧块得到 Unsupported（17.17 秒），仅接路由后重建的引擎序号 1→1，旧查询错误命中新图（21.45 秒）。首版 wire/mod.rs:348、browser.rs:455–500、610–644、726 起在原 wire_records 中维护一个 BrowserFrameCounter 高水位，将引擎私有 ID 与线序号分离。只保留最新 Snapshot，受 4M 像素以及 managed.rs:40、373、388 的 24 MiB CDP 包上限约束。旧请求、别的 session、关闭后无帧返回 NotFound 与重查摘要提示，解绑返回 Unauthorized，未安装返回 BrowserUnavailable。max_bytes 为 0 或 32769、offset 大于总长度均不可重试，等于总长度为零字节终片。offset 和 next_offset 按原始压缩字节推进，终片 done=true，next_offset=null。
- qa_browser_open 实测，首版两种绑定的序号跨同会话关开为 2→4、9→11。完整 JSON 按实际 ServerFrame 序列化，另有 4 B 运输长度。每片上限 32768 B，独立标准 Base64 解码、验证重组 PNG 签名、IHDR、各块 CRC、IDAT 解压扫描线长度和 IEND。每张图另用种子 0x32768b1c 的 32 个区间和重组原字节比对。管道内处理，未落盘。

| CSS 视口 | 实际 PNG | 原始字节 | 片数 | 最大 JSON B |
| --- | --- | ---: | ---: | ---: |
| 1280×750@2 不绑定 | 2560×1500 | 556372 | 17 | 43982 |
| 1280×750@2 绑定普通目录 | 2560×1500 | 556372 | 17 | 43983 |
| 1250×800@2 恰达上限 | 2500×1600 | 557346 | 18 | 43982 |
| 1280×800@1 | 1280×800 | 230100 | 8 | 43982 |

冻结协议 cua_browser.rs:186–193 四个 ImagePoint 字段都是 f64，首版 wire/browser.rs:47 直传，基线 engine.rs:620–637 按相对比例投影 CSS 并取 floor。严格 CSP `default-src 'none'` 页第二个按钮，(160,18) 与 (160.5,27.5) 分别返回 (160,18)、(160,27)。selector 为 button，摘录为 button Inspect draft，框为 x=129.203、y=8、width=89.36、height=21。半坐标和双倍坐标均在框外。沿用真实引擎的摘录与边界，UntrustedWebContent、requires_human_confirmation=true、会话 last_seq=0。摘要 origin 仍为空，截图未提供权威最终来源。不以子请求 URL 推断。未验证前端草稿呈现、引用或发送操作。

### 页面自行跳转与重启

独立比较点 `b8634c569440782c7b26e0986af7d34420e6081b` 还将 qa/browser.rs:32–54 回环服务改为单一截止时间内最多读 8192 字节并等待完整 HTTP 头，:304–353 对整条 ServerFrame 的 JSON 断言收紧至 ≤52 KiB（协议 cua_browser.rs:207–212）。

- 比较点 qa/browser.rs:616–777 的 qa_autonomous_navigation 在 /first 实际截帧并成功读一片后才放行回环响应。页面自己 location.replace，第二文档 onload 再 GET /loaded，服务端确认 /second 与 /loaded 顺序后才测旧帧。分别以块、标注、摘要作为跳转后第一步，不用新截图或输入来判断旧图是否有效。
- 首版直读仍得非空旧图，标注因原引擎 engine.rs:381–385 报 StaleFrame，线上为 Conflict。之后仍有旧摘要、旧块，定向组 2/3，15.33 秒。比较点 wire/browser.rs:108–125、435–449 在独占槽中撤下匹配的已判旧截图并发布空摘要。原线 ID 不匹配会先返回，不影响后来的图。三次标注后均已空且拒读旧片。先直接读、先直接查摘要这两种仍未拦住，定向组 5/6，13.50 秒。原引擎的 check_ready 只核会话及连接，私有 validate 才核对截图和页面。此处已明确记录整合前失败。
- 在获准整合点 `924f9ca79bfae8e62ea11d2e01fe5ee033d6925d` 保持 daemon 与 5ec79bcd 完全相同，运行 `nice -n 15 cargo test -p hex-daemon --test wire --locked qa_autonomous_navigation -- --test-threads=6 --nocapture`，退出 101，23.06 秒。按首块、首标注、首摘要顺序，直接检查结果为 false、true、false。先标注的组单独断言 Conflict，随后查空摘要和旧片被拒。
- 终版 [wire/browser.rs:463–566](src/transport/wire/browser.rs#L463) 和 [wire/mod.rs:348–354](src/transport/wire/mod.rs#L348) 在每次实际读片及有图摘要前验证。先验当前授权，持同一独占槽确认活动会话、所有者、最新线 ID 及区间，再按 [engine.rs:80–85、308–338、381–399](../hex-browser/src/engine.rs#L381) 调 check_ready 和 validate_frame，传本张 Snapshot 捕获的完整私有 FrameId，返回有图内容前复核授权。显式关闭先移除 active，不查询已关引擎。终版在 541–551 只用摘要长度检查 offset，验证通过后才调用 host_png 读出片段。每片都要重新观察，允许页面在两片间主动变化，不能把一次成功缓存为整张图的许可。
- 引擎将已变化或导航中无法确认的文档均映射到 StaleFrame，撤下该张图并通知 Ready 空摘要，读旧块为非重试 NotFound。线序号不匹配先拒绝，不触碰新图。已过时的标注、槽冲突或 Busy 为 Conflict，忙不清图。Disconnected 走 BrowserUnavailable，不推断进程已关闭或清理成功，未把只读失败当成未知写。BrowserStatus 是最近发布的生命周期事件，保留 Closing 可见性，订阅本身不轮询 CDP 或保证每一刻页面不变。单次读取不能保证随后不再导航。
- a42a1719 上同命令在 `--nocapture` 后加过滤项 `is_not_a_catalog`，修订后共 3/3，退出 0，21.30 秒。三种顺序直接检查为 true、true、true。每次旧标注 Conflict，之后均为空且拒旧片。重截的 document_epoch 变化，迟到的旧标注和旧块不影响新图。同 HOME 关进程重启、同会话再截，线序号严格增加，旧片 NotFound，新片可读。未人为破坏系统服务模拟断联。上游断连和导航中分支另见 hex-browser/src/tests.rs:377–411，本票未另跑该包测试。

## B2c / B2d / B2e · 工作树和审批

QA 在主仓和另选树上都曾看到 Unauthorized，实际分支未切换。主检出回收只见 Unauthorized，Hook 审阅没有进入 Execute。基线 wire/worktrees.rs:83–118、148–178、211–217 只为选过的目录登记可操作句柄，未选的受管树只有展示摘要。创建后的 List 虽然返回 ID，Switch 在 access 查不到对应对象。主仓和另选但不重新 List 的正例在旧实现都失败。另选后重新 List 则成功，原因是 List 这时才调用 remember_tree。三组原实验 1 过 2 败（9.57 秒），修订后三组通过（17.17 秒）。未能在有效主检出直接回收时复现 QA 的 Unauthorized，基线已返回 `{"kind":"rejected_shared_checkout"}`，不能据此推断桌面具体走了哪个路径。

- 首版 src/scm/mod.rs:293–381、447、530、590–676 与 wire/worktrees.rs:84–225 在创建时记住受限句柄。查询能重建句柄，不能写入新目录选择。每次操作核验宿主、主体代次、scope、当前选中目录与绑定代次。派生路径仅限当前主仓、受控根的直属子树、原登记的 ID 和路径设备 inode、规范化 Git common dir、管理目录及反向 gitdir。切支前另核对登记分支与 HEAD，写后条件更新。另选目录有独立授权。无新 PTY、MCP、资源文件或 Memory 目录权。独立只选关联树创建后仍能看到禁止写入的元数据，修正开发中已创建却误报 unknown 的退化。保留 Git 强制参数、活跃保护、租约及 EXDEV 回滚。
- qa/worktrees.rs:10、65、69 超过一个认证连接。临时主仓 main 先用 Git 建 qa-second，再用协议创建 qa-review，验证主仓列表首项、返回 ID 与实际目录。切支后 `git branch --show-current` 为 qa-second，主仓仍 main。另选树后不刷新和刷新列表均可切换相同 ID。受管树 BeginQuiesce、TombstoneToTrash、CompleteReap 全部成功。主检出直接回收、切支失败后回收、另选外部 SharedCheckout 回收均拒绝，无删除。首版 wire/worktrees.rs:254–275、315–318 在透露类别前增加实物校验。冻结 frames.rs:507–508、650 以 op=worktree_reclaimed 返回结果，scm_github.rs:115–122 的 rejected_shared_checkout 无文案字段。安全提示由 UI 翻译成“共享检出不能回收”，活跃受管树为 rejected_active_turns。无权限时不返回类别或路径。
- wave.rs 基线 722–728 在有效主仓上期待失败，与裁决冲突。经指定同意将该负例改为先撤销主仓，再用原树及有效目标分支验证 Unauthorized 和实际分支不变。原另选树、租约、撤权断言保留。qa/worktrees.rs:206 另验同仓未登记外树、错误反向指针、链接和 inode 替换、手工切支、主仓替换、解绑、无关仓及另一宿主。PTY 实际 cwd 仍是主仓，树目录不能派生独立 PTY、MCP、Memory 或脚本读取。wave_native_turn_guards_managed_tree 和 tests/scm.rs 的活跃、轮换、重放、失效及 EXDEV 用例继续通过。
- 基线 UI WorktreeGitHubPanel.tsx:467 传首行 display_label。wire/worktrees.rs:370 错把它当脚本相对路径，src/scm/hooks.rs:247–266 要求该文件存在，导致 `main` 预览 Unauthorized。定向首败 10.77 秒。首版 wire/worktrees.rs:365–450、src/scm/hooks.rs:249–296 区分实际分支标签的只读清单和显式脚本，空清单也给出组合 SHA-256。预览不会隐式运行或将分支当脚本，显式脚本仍要核对内容。qa_review_hook 用真实 worktrees[0]，hooks_enabled_by_user=true，零文件摘要为 `c46336bf60ba07eb50137708fd7649195a8814ebec9f2ab8ea1722454a9a8703`。加入 post-checkout 后核对预览、实际文件 SHA-256 与清单，组合值还包含身份，跨临时仓不固定。两次都走到 Execute，默认生产服务返回 Unauthorized 和 `Hook execution requires confirmation from the native host.`，无标记文件。
- 受控 HostServices 对照验证解绑重绑、真实等待 30 秒后原计划不可用，新批准计划可执行。原 wave_hooks_require_native_gesture_and_verified_bytes 继续验证变更字节、替换 inode、伪身份、一次审批与强制 Git 参数。复核发现未另选的受管树虽不能执行，仍唤起一次宿主审批。修订版在确认前再次复验，qa/worktrees.rs:416 断言回调从 1 次降到 0 次。

## B3d · 技能目录与撤权

基线 wire/skills.rs:161–171 只在显式 scope 时加载工作区，wire/resources.rs:11、15、83 每个 Git scope 只记最后一个目录。UI store.ts:1044、1557–1564 刷新常用两个 null。实际红灯仅 `["qa-shared"]`，缺 qa-local（8.05 秒）。

- 首版 wire/resources.rs:13–40、98 起记住同一代全部显式选择，工作目录仍只取最后一个。wire/skills.rs:128–256 在无 scope 时只合并当前宿主有效选择的工作区清单与全局目录，Bot 目标仍独立过滤。显式 scope 无权即拒，无权不能退回全量。路径、当前代、规范化、设备 inode 和 Git 身份在扫描前后核验。src/skills/mod.rs:36–76、103–191 用逐段 NOFOLLOW 与 fd 比对，限制权限、链接、数量、字节和敏感内容。复核先证实父级 .hexagon 可写时旧代码仍接受，补验后拒绝。恶意文件、硬链、目录链接与权限错误不被当成空目录。
- qa/workspace.rs:28、230、262、301、412 实测双 null 有 qa-shared 与 qa-local。主仓和单独另选树、普通目录共四项，两个 qa-local 分属不同 scope，显式查询各 3 项与 2 项，带合法 Bot 共 5 项。未选树、未绑定目录、不同宿主和错 scope 均不能绑定。解绑后少掉该 Git 域所有条目。同 HOME 重启，列表仍有旧工作区标签，双 null 只见全局，显式旧 scope 拒绝，原生重选后两种查询恢复。遵守 [W1W-SCOPE.md:9–11](W1W-SCOPE.md) 的目录授权边界。
- 复核用 git add/commit 真正跟踪同一 SKILL.md。两个已选检出各自通过核验后，首版返回两份，绑定为 Unauthorized。另有目录被普通文件替换时，聚合请求返回 ValidationFailed。修订版 src/skills/mod.rs:201–219、257 起只合并同域同名同完整内容摘要，发现、绑定及再次消费共用扫描。等价副本只列一份并可绑定，同域异摘要拒绝，两个副本同步改变时旧绑定不再启用。不同域同名不合并，撤权再选不会继承旧代绑定。目录消失或被普通文件替换时不读替换内容，其他有效目录与全局仍可见，显式旧 scope 拒绝。
- `5ec79bcd1c194d3e41d7b4aba8e72492a1aedd99` 追加 qa/workspace.rs:432 起的 linked worktree 对照。已原生选择该检出，再移走临时主仓，原目录与 .git 文件仍在，src/memory/mod.rs:105–115 在解析指向失效的 gitfile 时返回 Invalid。比较点 wire/resources.rs:142–149 将它传给双空请求，实际整次 ValidationFailed（8.13 秒）。这一阶段在目录通过选取实物核验后隔离该次 resolve 的 Invalid，后续收窄见下，绝不把坏 Git 根降级成普通目录。wire/skills.rs:165–168、205–209 对无有效根的显式请求拒绝，未过滤请求只跳过空集合，继续传播数据库、授权和超时错误。三项中只留下 qa-shared 和 qa-live，显式死域 Unauthorized。技能定向 6/6，5.57 秒。终版 qa/workspace.rs:398–475 对普通文件替换和悬空 gitfile 两种情形都精确断言 qa-shared 属于全局、qa-live 属于仍有效的那个范围，恰好各一条。

**区分失效与未知**。a42a1719 的 wire/resources.rs:149–155 将 resolve 上报的 Invalid 都当作该根已失效。实际 src/memory/mod.rs:70–76、105–115 对 Git 异常和损坏标记也可能返回这个错误。终版新增 [qa_git_discovery_error_cannot_choose_one_skill_copy](tests/wire/qa/workspace.rs#L480)。同域主仓与独立选择的关联检出，两个 qa-review 名称相同而字节不同。保持目录、gitfile 和管理目录不动，仅在夹具中将 commondir 临时指向无法解析的位置。

- `nice -n 15 cargo test -p hex-daemon --test wire --locked qa_git_discovery_error -- --test-threads=6 --nocapture` 在 a42a1719 上退出 101，7.06 秒。日志 `reads=[None, None] bind=None` 的 None 表示错误码为空，双空和显式列表都错误地仅返回主仓副本，绑定也错误成功。
- 终版 [wire/resources.rs:21–72、163–211](src/transport/wire/resources.rs#L21) 只在上述解析失败后检查额外证据。gitfile 必须是长度不超过 4096 字节的普通文件，NOFOLLOW、非阻塞打开，设备 inode 与所见一致。仅接受标准绝对路径 worktrees 管理目录格式，按所指 common dir 的规范路径摘要核对所选 Git 域，且该 common dir 的 symlink_metadata 确切返回 NotFound 才隔离。相对或异常格式、仅管理目录坏掉、权限不明和其他 Git 异常均保守返回错误，不猜测该域只剩一个有效技能。未改公共错误或原范围解析器。
- 同命令追加过滤项 `is_not_a_catalog qa_equivalent_skills qa_autonomous_navigation`，5/5，退出 0，17.61 秒。暂时异常时双空、显式、绑定均为 ValidationFailed。只恢复 commondir 后，双空、显式范围和绑定均因分歧返回 Unauthorized。再恢复相同技能内容后，本用例验证双空回读只有一个等价副本且绑定命令成功。指定域等价清单及 enabled 的正例由 qa_equivalent_skills 独立验证。未在这一组直接注入权限故障或超时。两种确失效对照仍各留全局和另一个已选目录各一项。

## B4b / B4c · 命令提示与实际进程

QA 的普通 printf 只有文本，7501;done 无值仍显示运行中，sleep 90 后界面同时显示 Terminated 与退出 0。基线 src/pty/decode.rs:123 起只解析 133;D;数字 和 7501 的键值对，简写被丢弃，wire/terminal.rs:188–201 将 state=done 发为 StatusUpdate。基线 289–357 总取 leader_exit，TERM 被捕获时可返回假正常值。另有独立 UI 问题，store.ts:1771 在收到终止确认时直接写入 0。原始 sleep 90 在基线已返回 null，不能把所有显示错误归于 daemon。

- qa/pty.rs:4 走真实 PtyOutput，混合 BEL、ST、跨块和无效数字。首败为首个事件错误地得到 StatusUpdate。新解码后简写 done、done;0、done;7、state=done、state=done:msg=b2s= 依次得到 CommandCompleted，数值为 None、0、7、None、None，最后文本含 done 和 ok。空尾、256、负数、额外字段和非数字丢弃，流中首尾输出与进程 9 顺序不变。保留 4096 B、脱敏、截断、背压和不可信提示隔离，无进度、标题或时长时不补值。tests/pty.rs 的固定种子 0x7501d00e 另验 1024 组分块与数值。
- wave.rs 基线 68、108–116 原来把 state=done:msg=b2s= 当成 StatusUpdate。按裁决改工作中夹具为 working，仍验 ok、None、相位、次数、顺序、OSC 133 的 17 与真实退出 9。原 done 输入独立验为完成一次。
- qa/pty.rs:42 先确认 shell 与 sleep 均存活。自然 exit 0/7 保持真实数值，事后再终止及重订不能改写。trap 捕获 TERM 并 exit 0 的基线实测错误 0，与命令相位两项首败共 9.45 秒。首版 wire/terminal.rs:299–383、469–479、574 以实际走到的取消分支判定，保留已观测 EOF。终止的内存摘要为 Terminated，冻结 DTO 只有启动响应带摘要，终止响应 op=pty_session_terminated 带 cleanup，流 kind=exited 且 exit_code=null。首版 sleep 与 trap 各 131.94、642.86 ms，均 confirmed 且两 PID 消失。修订另以隔离目录内标记文件证实 TERM trap 已运行，命令级完成与退出仍分离。未声称 UI 已改。

## A2b / A2c · 目录标签与离线计数

- QA 在胶囊、列表、侧栏都看到短哈希。基线 src/auth/workspace.rs:103–113 只由 ID 拼显示名，实测 git-82c5bda0 而非 qa-git（8.19 秒）。首版 65–156、195–223、257、297 在显式选择时只取规范化路径的安全叶名，限 64 字节，禁止敏感值、控制符、隐藏名、账户名及 HOME 基名。不可用或不安全回退原短哈希。同代一份稳定展示名，防止另选关联树破坏已绑定会话的完整 DTO 一致性校验，ID、授权代次、工作目录身份都不由展示名推导。qa/workspace.rs:137 真实绑定 qa-git、plain、中文目录及敏感回退，验证读回、会话、原始 scope ID、父目录不泄露和同 HOME 重启。
- QA 的 Hi 两处显示 1 words。基线 wire/turns/driver.rs:256 固定复数，:50 复用 receipt。实测 ToolReceiptSummary.summary、TextDelta、已保存 AssistantMessage 都有 1 words · 2 characters（5.99 秒）。首版 :5、65、271 将词和 Unicode 字符独立计数。qa/workspace.rs:179 三处及历史工具回执实测 Hi 为 1 word · 2 characters，中为 1 word · 1 character，A B 为 2 words · 3 characters。原 wire/turns/mod.rs:416 拒绝空白消息，UDS 验证零条记录，函数单测另验 0 words · 0 characters。没有放宽消息校验，前端独立统计须由其自行验证。

## 构建、真实包和首败分析

D08 只在本工作区按 info/exclude:38 忽略 .cargo/config.toml。target 为 /Volumes/HexagonBuildCache/targets/w2-qa-fix-daemon，jobs=5，指定 sccache wrapper，强制外盘 sccache、30G 与 tmp/hex-sccache.sock。未调整共享服务。使用单独 mktemp HOME、空环境白名单、TMPDIR=/Volumes/HexagonBuildCache/tmp、RUST_TEST_THREADS=6、CARGO_NET_OFFLINE=true、GIT_CONFIG_GLOBAL=/dev/null、GIT_CONFIG_NOSYSTEM=1。沿用现有测试的 /tmp 短路径隔离 HOME 放置 UDS 和临时仓，实包主对照使用外盘临时 HOME。构建与测试 nice -n 15。仅试验本机回环服务。没有开桌面或访问用户工程内容。

[核定 CfT 159.0.8154.59 mac-arm64](https://storage.googleapis.com/chrome-for-testing-public/159.0.8154.59/mac-arm64/chrome-mac-arm64.zip) 仅从此地址下载一次，归档 SHA-256 为 `f5ee4cd641f1c3b0b15ec3f5126881fc08a9bf61a35c84b869379c842b6da0b4`。按上票 W15-W2A-DAEMON-WIRE.md:123 复验。整包 `codesign --verify --deep --strict` 失败，报 `code has no resources but signature indicates they must be present`。独立同字节主程序严格验证退出 0，摘要 `5cece4d8ec2b7cbd8234951dfb3cc15010a31b51e24dd2710db11e22d4e9e315`。未改签或绕过校验。独立遍历全树及 managed.rs:38、54–115、134–162 引擎校验均符合 `a5c305c39cd5e15970a77530db09d7ed3ac3acf799f601741a682f12115de8da`。所有验收轮次显式设置 HEX_WAVE_BROWSER 指向专属外盘 HOME 的 .hexagon/v2/Google Chrome for Testing.app。普通生产入口在启动前复制实包至子 HOME 相同位置，默认服务，另有注入 HostServices 的回环对照。

### 首败、重试和启动阶段

原始失败按各自时间保留。开发中的编译或夹具问题包括 qa 模块路径 E0583、SQLite u64 FromSql 与 proptest Reason 转换 E0277、Cargo 误传多个过滤参数，已分别纠正。初测有效视口时客户端旧 4 秒读取等待报 WouldBlock，新增浏览器 Open 读取使用 20 秒，未修改生产、旧用例与握手上限。丢回执复放最初断言 Unauthorized，但已有 reservation 由 require 映射为 Conflict，修正新断言。过期测试最初缺隔离父目录，补创建后执行完整真实 30 秒。下表区分外层墙钟与断言所在阶段。

| 阶段 | 首次观测与范围 | 对照 |
| --- | --- | --- |
| 新增 qa_browser_open | 首次 3 秒断言失败未打印分段，后续并行失回执和过期用例时实测 3526 ms。本机 /tmp HOME 复制实包的额外对照 4160 ms，同时占位用例 ENOENT | 从创建 daemon 前计至 HMAC、ProtocolInfo、Ping 完成，不含复制时间。回到外盘实包，首版全包 337.06 ms，旧 wave_browser_lifecycle_and_csp 二次启动 9.66 ms |
| PTY 定向 | 无浏览器，测试目标 5.02 秒报 ENOENT，qa_osc_done、qa_pty_exit、wave_terminal_cross_socket_utf8_and_untrusted_exit、wave_pty_pending_text_never_overtaken_by_status 均未拿到结果 | 原时限原代码同组 4/4，4.31 秒墙钟 |
| 开发预检 --no-fail-fast | 153.29 秒，326/327，qa_linked_source_metadata_only 单项 ENOENT，无包。这次后段另一次 Cargo 定向编译与运行窗口重叠，不能排除产物切换 | 加阶段定位后同项通过，正式门禁均串行 |
| 首版新增组 | 链接后启动 16 项，11/16，49.55 秒。最先并发的 qa_osc_done、qa_pty_exit、qa_browser_placeholder_is_not_a_session、qa_count_receipt_delta_and_history、qa_browser_open 均 ENOENT，只有最后一个放入实包，另一个线程为注入服务 | 无源码变化再测 16/16，34.69 秒，实包 2589 ms。不能把后一次通过当作首次启动通过 |
| 修订定向 | 两个无包进程 qa_replaced_directory_is_not_a_catalog、qa_equivalent_skills 在 5.24/5.16 秒分别报 ENOENT，另有一个带服务的宿主测试 | 对同一可执行文件独立测两个进程，认证 64 ms 左右。随后原测试才到业务红灯，确认为普通文件替换导致 ValidationFailed、等价副本两条且绑定 Unauthorized，另有未选树审批次数为 1 |

旧 Peer::connect 在 tests/wire.rs:80–89 以每次连接开始计 5 秒，未获 socket 时报最后一个系统错误。读超时独立计。旧记录没有每个失败点的子进程退出状态或 socket 时间，不能从 ENOENT 直接推定具体原因。新增独立分段诊断沿用 desktop 启动参数、真实应用管道、双向验证及 Shutdown。以 spawn 前为 0，轮询自建目录下 daemon.lock、权限就绪 socket，再查 ProtocolInfo 和 Ping。新链接首发以实际 cargo test --test wire --no-run 后的产物为准。额外冷副本在外盘换 inode，镜像与原 daemon 的 SHA-256 都为 `5944ec8bd7a7053ea65186e07a340e2a463afc80ec5f6193c5c0c9c14bd8b0f1`。副本实验用自己创建的匿名管道的未读字节数从 32 到 0 的时刻估计子进程首次读取，只取字节计数。诊断继续观察到进程退出，不放宽正式测试阈值。未清理系统页缓存或变更系统服务。

| 实验（ms） | 管道写完 | 读完或首次 lock | socket | 认证 | epoch |
| --- | ---: | ---: | ---: | ---: | ---: |
| 新链接首发 1 实包 + 4 无包中的实包 | 3.86 | lock 2742.18 | 2948.60 | 2948.71 | 2948.87 |
| 同组无包 | 3.07–4.08 | lock 2741.68–2742.07 | 2779.64–2780.44 | 2779.80–2780.71 | 2780.44–2780.93 |
| 同一产物同 HOME 重启实包 | 5.13 | lock 10.73 | 16.21 | 16.29 | 16.42 |
| 同一产物新 HOME 实包 | 4.86 | lock 8.26 | 188.43 | 188.56 | 188.71 |
| 单实例冷副本实包 | 10.21 | 2624.16 | 2801.66 | 2802.23 | 2802.97 |
| 4 个无包冷副本并发 | 109.93–121.91 | 3700.01–3700.93 | 3789.55–3792.40 | 3790.04–3792.68 | 3790.79–3793.06 |
| 1 实包 + 4 无包冷副本中的实包 | 4.67 | 2976.68 | 3207.01 | 3207.25 | 3207.59 |
| 该副本同 HOME 重启实包 | 5.65 | 11.29 | 16.24 | 16.59 | 16.80 |
| 该副本新 HOME 实包 | 5.01 | 7.49 | 160.37 | 160.51 | 160.65 |

B3 修订后再取真实新链接对照，`nice -n 15 cargo test -p hex-daemon --test wire --locked --no-run` 退出 0，用时 8.33 秒。四个无包独立 HOME 的进程均在 3 秒时存活且 SN，写管道 3.12–3.33 ms，管道读空 3261.20–3261.85 ms，lock 3261.66–3262.22 ms，socket 3323.94–3347.70 ms，认证 3325.28–3350.82 ms，epoch 3327.89–3351.72 ms。同一可执行文件同 HOME 重启至 epoch 26.48–32.37 ms，新 HOME 49.16–71.03 ms，各进程退出 0。

上表四无包冷副本组在 3 秒时子进程均存活，ps state=SN，管道初始字节尚未读。混合冷副本组 3 秒时均为 UN。各诊断子进程最终退出 0，socket 均消失。主要等待在 main.rs:6–32 的首次读取前，早于 transport/mod.rs:615 建锁、:625 打开存储、:650 发起浏览器预验及 :685 绑定服务。未据此推断具体 OS 内部原因。外盘并发冷启动确有超过 hex-desktop/src/host.rs:352 的 3 秒风险，未证明已安装桌面版单实例有相同表现，无法通过 daemon 内放宽时限消除此段等待。已将首读分段与部署盘打包实测建议交宿主方，保留所有权限和时限。

### 首版门禁

首次 fmt、check、Clippy 各退出 0，用时 0.41、40.05、11.84 秒。DAG 退出 1（0.07 秒），隔离 PATH 中系统 Python 没有 tomllib，按脚本首行切换该命令至已安装 Python 3.12.9，禁个人 site-packages。以下完整序列用 /usr/bin/time -p 墙钟，含编译，不累计嵌套子进程的 filtered 测试。

| 命令 | 首版退出码 | 首版计数 | 首版秒 |
| --- | ---: | --- | ---: |
| `nice -n 15 cargo fmt -p hex-daemon -- --check` | 0 | 单包 | 0.84 |
| `nice -n 15 cargo check --workspace --all-targets --locked` | 0 | 全工作区 | 20.00 |
| `nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | 全工作区 | 19.40 |
| `nice -n 15 python3 scripts/check-workspace-dag.py` | 0 | policy、resolved graph 均 OK | 0.64 |
| `nice -n 15 cargo test -p hex-daemon --locked -- --test-threads=6` | 0 | 327/327，wire 171，文档 8，0 忽略 | 168.12 |
| `CARGO_INCREMENTAL=0 nice -n 15 cargo test -p hex-daemon --test daemon --locked -- --test-threads=6` 连续五轮 | 0/0/0/0/0 | 各 24/24 | 27.83 / 10.41 / 6.82 / 6.84 / 9.83 |

### 整合后第一轮门禁

a42a1719 的浏览器实包握手至版本和 Ping 为 156.27 ms，既有 wave 启动为 12.50 ms。两种新默认视口各 17 片，最大 JSON 分别为 43982、43983 B。下列通过只涵盖当时的 333 项，不含随后新增的 commondir 异常回归。

版本 `a42a17197d0d7e3d3b0779186a35458a66e9dd13`，各项命令及顺序同上。

| 门禁 | 退出码 | 计数 | 墙钟秒 |
| --- | ---: | --- | ---: |
| fmt | 0 | hex-daemon | 0.70 |
| check | 0 | 全工作区 | 4.32 |
| clippy | 0 | 全工作区 | 3.31 |
| dag | 0 | policy 与 resolved graph | 0.39 |
| full | 0 | 333/333，wire 177，文档 8，0 忽略 | 156.21 |
| daemon-1 | 0 | 24/24 | 24.04 |
| daemon-2 | 0 | 24/24 | 6.46 |
| daemon-3 | 0 | 24/24 | 6.31 |
| daemon-4 | 0 | 24/24 | 7.11 |
| daemon-5 | 0 | 24/24 | 6.38 |

### 058606a8 门禁

按协调方反馈，Spec、Standards、后端负责人对 058606a8 的静查通过，架构师对 b8634c56 的派生 SCM 权限和等价技能副本已复核。门禁串行运行，保留单项首次失败，独立测试不计入全包总数。

版本 `058606a88953018e4bdbf3ed8c75a8a91f82d718`，各项命令及顺序同上。

| 门禁 | 退出码 | 计数 | 墙钟秒 |
| --- | ---: | --- | ---: |
| fmt | 0 | hex-daemon | 0.85 |
| check | 0 | 全工作区 | 3.87 |
| clippy | 0 | 全工作区 | 3.31 |
| dag | 0 | policy 与 resolved graph | 0.40 |
| full | 101 | 325/326，wire 177/178，文档未运行，0 忽略 | 151.53 |
| daemon-1 | 0 | 24/24 | 20.12 |
| daemon-2 | 0 | 24/24 | 6.85 |
| daemon-3 | 0 | 24/24 | 6.42 |
| daemon-4 | 0 | 24/24 | 6.43 |
| daemon-5 | 0 | 24/24 | 6.44 |

### 058606a8 首败与归因

058606a8 全包首跑退出 101，已执行 326 项，通过 325，wire 177/178 结束后 Cargo 停止，文档 8 项尚未执行。唯一失败是旧例 [tests/wire/live.rs:2154–2196](tests/wire/live.rs#L2154) 的 `revision_retire_every_retry_and_restore_missing_copy_without_erasing_cache`。真实 UDS 运行到 2189 的严格相等断言，先前输出词元数 4 已通过。下列两值取自失败日志。由期望值和 `4000. / t` 推算出 t=73 ms。没有抓取首败原始报文。

```text
assertion `left == right` failed
  left: 54.7945205479452
 right: 54.794520547945204
```

**收发路径**。wire/usage.rs:144–155 的整数累计在 :176–181 按 generated × 1000 / active 计算。:289–295、356–377 直接填入 f64 数组和 UsageReport。wire/mod.rs:171–175、270–279、325、378–380 用类型化 QueryResult 成功分支直接 serde_json::to_vec。tests/wire.rs:112–134 校验 4 B 长度并直接 serde_json::from_slice 为 ServerFrame。tests/wire/live.rs:141–149、2184–2196 取数组求和。中间无显式 Value 转换或应用层二次 JSON 往返。从 aae829f9 至 058606a8 核对 usage.rs、tests/wire.rs、tests/wire/live.rs、hex-protocol 的 frames.rs 和 backend_telemetry.rs、清单及锁文件无差分。wire/mod.rs 差分在公开错误与浏览器路由，未动此成功路径。

**同一构建的隔离诊断**。根据本次执行的 wire-81c8b689e4b0da5d 和 Cargo 指纹（同版复验时 cmp 确认可执行文件与 hex_daemon-c6adabcab9d78e04 相同，两者依赖指纹一致），把 serde_json 依赖标识 762149726991996791 以小端转换为 77d7047f23b3930a，匹配 serde_json-b45ee6b15e101f45，版本 1.0.157，特性 default、std。hex_protocol 对应 bb60b9ccb32285c7，匹配 hex_protocol-d9d81abeb806b389。单独在外盘使用 `nice -n 15 rustc --edition=2024` 链接这两个现有 rlib，退出 0。探针按 4 个词元、活动时间 t 构造同型 ServerFrame::QueryResult / QueryResponse::UsageReport，序列化一次，直接按 ServerFrame 解码再求和。另从十进制字段分别直接解析为 Rust 标准 f64 和 serde_json 标量作为对照。这里只是隔离路径复现，不是对首败字节的实测。

| t (ms) | 原始 f64 位 | 序列化十进制 | 标准 f64 解析位 | serde_json 标量与完整 DTO 解码位 |
| ---: | --- | --- | --- | --- |
| 72 | `404bc71c71c71c72` | 55.55555555555556 | `404bc71c71c71c72` | `404bc71c71c71c72` |
| 73 | `404b65b2d96cb65b` | 54.794520547945204 | `404b65b2d96cb65b` | `404b65b2d96cb65a` |
| 74 | `404b06eb3e45306f` | 54.054054054054056 | `404b06eb3e45306f` | `404b06eb3e45306f` |

在 70 至 120 ms 的 51 个整数取值中，标准解析全部还原，serde_json 标量和 DTO 一致，其中 73、91、98、101 ms 相差 1 ULP。73 ms 的接收端值正好复现两个断言数的差异。与生成端速率公式无关，重跑时长变化不能解决这个问题。未改短时限、旧断言、依赖或为特定数值设例外。项目经理裁定另票评估接收端精确往返特性和依赖范围，本包未验证该特性。

### 058606a8 的一次独立复验与自导航修订

五轮 daemon 结束后只复验一次同参数全包，源码、断言和依赖不变。118.24 秒退出 101，325/326，wire 177/178，文档未运行。旧速率测试这次通过。唯一失败为 qa_autonomous_navigation，首轮记录如下。

```text
GET /second + /loaded first=chunk stale_read_blocked_or_summary_empty=true annotate=Some(Conflict) after_empty=true after_denied=true
Error: "Conflict"
```

- 第一轮中旧块已拒、标注已拒、旧摘要已空。此处还没进入重启清理。tests/wire.rs:112–133、171–192 显示裸错误来自 cmd 而非 query。058606a8 的 qa/browser.rs:749–766 打印记录后紧接重截。下一轮若 navigate 或首截失败，:641–646、665–678 不会放行 /release，server.join 的错误会先行返回。因而可将失败收窄到第一轮新页重截，原始记录未携带 CDP 原始事件类型。
- 补首开、导航、首截、旧块、旧摘要、标注、重截及重启的阶段与序号上下文。未改原页面条件的单次对照 20.65 秒通过，三次 epoch 分别 5→9、13→17、21→25。该次通过不能定位早先具体哪个事件到达。
- 原先只等页面在 onload 中发出 /loaded，这说明新文档已到，不能证明渲染或页面后续路由完成。在相同控制页上加入一种明确条件，收到 /loaded 的应答后经两个 requestAnimationFrame 再改 location.hash。保留原就绪判据，定向 13.95 秒退出 101，实测 `first=chunk old_seq=1 recapture second document: Conflict`。这是受控复现同一窗口，并非在原页面抓到 hash 事件。hex-browser/src/transport.rs:451–457 把同文档路由、文档更新、调整大小等纳入 epoch。engine.rs:308–337、342–365 保证截图前后观察相同。此时拒绝变化中的截图符合预期，不修改产品逻辑。
- 最终仅改 [qa/browser.rs:616–845](tests/wire/qa/browser.rs#L616)。仍以 GET /second、/loaded 证明页面到达，等页面读回应答并按序执行 requestAnimationFrame 回调，收到 /settled 才开始首操作。保留普通页三种首操作，追加第四个有延迟路由的首块对照，后者还必须经过 hashchange 才发 /settled。原 8 秒服务截止、4 秒放行、读头限制及旧拒绝断言不变。无固定睡眠代替就绪，无自动重发捕获或吞掉 Conflict。单例 17.18 秒通过，序号 1→2、3→4、5→6、7→8，各组新图可读，第四组 epoch 从 29 变为 34。
- 同版 `nice -n 15 cargo test -p hex-daemon --test wire --locked qa::browser:: -- --test-threads=6 --nocapture` 测四项浏览器用例，4/4，退出 0，17.49 秒。四轮新图序号及文档代次与单例一致，保留旧标注、旧块、关开和宿主重启检查。变化中的页面拒绝截图仍可能是合法 Conflict，该信号只证明受控页面回调及路由顺序，不能证明像素已呈现，也不提供任意网页的稳定判据。

### 508a97a4 同版终验

协调方确认需求、规范、后端三方对本次用例变更复验通过。与 058606a8 相比，仅变更 `tests/wire/qa/browser.rs`。精确浮点往返已单列 #204，不计作已修复。

终验以 `HEX_WAVE_BROWSER="$HOME/.hexagon/v2/Google Chrome for Testing.app"` 启动 Cargo，HOME 是专用外盘测试目录。以相同白名单执行路径等值和目录存在测试，退出 0。qa/browser.rs:100–122 复制实包到独立 HOME，在未传覆盖变量的生产子进程验证默认位置。自导航组在独立 HOME 链接同一已验包。实际出现页面 GET、四组新旧帧序号和图像字节，另有旧 wave 用例输出带 HEX_WAVE_BROWSER 的握手记录。只以这些实测输出证明实包条件分支启用，不能仅以 ignored 数量或通过标志推断。

版本 `508a97a4bcb5f950ae8ee2349588eed8c3757fab`，各项命令及顺序同上。

| 门禁 | 退出码 | 计数 | 墙钟秒 |
| --- | ---: | --- | ---: |
| fmt | 0 | hex-daemon | 1.25 |
| check | 0 | 全工作区 | 2.08 |
| clippy | 0 | 全工作区 | 1.12 |
| dag | 0 | policy 与 resolved graph | 0.38 |
| full | 0 | 334/334，wire 178，文档 8，0 忽略 | 121.74 |
| daemon-1 | 0 | 24/24 | 7.07 |
| daemon-2 | 0 | 24/24 | 6.75 |
| daemon-3 | 0 | 24/24 | 6.62 |
| daemon-4 | 0 | 24/24 | 6.43 |
| daemon-5 | 0 | 24/24 | 6.50 |

**终版自导航实测**。每行均先收到 /second、/loaded 和 /settled。首标注组在标注前没有读旧图。该组依据标注错误码、after_empty 与 after_denied 判断。

| 首操作 | 延迟路由 | 旧线序号 → 新线序号 | 旧 epoch → 新 epoch | 直接结果 | 标注后 |
| --- | --- | --- | --- | --- | --- |
| 旧块 | 否 | 1 → 2 | 5 → 9 | NotFound | 无摘要图，旧块 NotFound |
| 旧标注 | 否 | 3 → 4 | 13 → 17 | Conflict | 无摘要图，旧块 NotFound |
| 摘要 | 否 | 5 → 6 | 21 → 25 | Ready，未附图 | 无摘要图，旧块 NotFound |
| 旧块 | 是 | 7 → 8 | 29 → 34 | NotFound | 无摘要图，旧块 NotFound |

全包日志中第一组新序号行与并发的 qa_reselect_with_refresh 测试名交错，保留的数值尾部为 `1 fresh_seq=2 epoch=5->9`。上表对照同源码单例和浏览器组逐行核对。以下四条就绪记录均完整，实图数据也来自本次完整门禁。

```text
desktop auth 199.958291ms
unresolved single-copy reads=[Some(ValidationFailed), Some(ValidationFailed)] bind=Some(ValidationFailed)
picked copies=1 bind=None
before=2 after=4
2560x1500 png=556372 chunks=17 JSON=43982
selector=button snippet=button Inspect draft bbox=ViewportBbox { x: 129.203, y: 8.0, width: 89.36, height: 21.0 }
GET /second + /loaded + /settled first=chunk late_route=false old_seq=1 stale_read_blocked_or_summary_empty=true annotate=Some(Conflict) after_empty=true after_denied=true
GET /second + /loaded + /settled first=annotation late_route=false old_seq=3 stale_read_blocked_or_summary_empty=true annotate=Some(Conflict) after_empty=true after_denied=true
GET /second + /loaded + /settled first=summary late_route=false old_seq=5 stale_read_blocked_or_summary_empty=true annotate=Some(Conflict) after_empty=true after_denied=true
2500x1600 png=557346 chunks=18 JSON=43982
GET /second + /loaded + /settled first=chunk late_route=true old_seq=7 stale_read_blocked_or_summary_empty=true annotate=Some(Conflict) after_empty=true after_denied=true
selector=button snippet=button Inspect draft bbox=ViewportBbox { x: 129.203, y: 8.0, width: 89.36, height: 21.0 }
1280x800 png=230100 chunks=8 JSON=43982
selector=button snippet=button Inspect draft bbox=ViewportBbox { x: 129.203, y: 8.0, width: 89.36, height: 21.0 }
HEX_WAVE_BROWSER authenticated boot 12.503333ms
before=9 after=11
2560x1500 png=556372 chunks=17 JSON=43983
selector=button snippet=button Inspect draft bbox=ViewportBbox { x: 129.203, y: 8.0, width: 89.36, height: 21.0 }
```

终版 sleep 与 TERM trap 的终止回执分别耗时 156.606334 ms、649.057 ms，清理均 confirmed。终止流退出数值均为 null，trap 单独核实标记。验收运行的握手时间只适用于当次外盘环境，前文冷启动风险仍需实包验证。

## 文件清单与清理

相对获准继承版本的源码及测试清单。各行依次为新增行数、删除行数及仓库相对路径。另以独立提交增加本报告 `crates/hex-daemon/W2-QA-FIX-DAEMON.md`。

```text
83	17	crates/hex-daemon/src/auth/workspace.rs
3	0	crates/hex-daemon/src/lib.rs
6	0	crates/hex-daemon/src/pty/decode.rs
9	0	crates/hex-daemon/src/scm/hooks.rs
203	34	crates/hex-daemon/src/scm/mod.rs
100	16	crates/hex-daemon/src/skills/mod.rs
200	20	crates/hex-daemon/src/transport/wire/browser.rs
13	9	crates/hex-daemon/src/transport/wire/mod.rs
136	7	crates/hex-daemon/src/transport/wire/resources.rs
57	11	crates/hex-daemon/src/transport/wire/skills.rs
39	9	crates/hex-daemon/src/transport/wire/terminal.rs
17	5	crates/hex-daemon/src/transport/wire/turns/driver.rs
80	41	crates/hex-daemon/src/transport/wire/worktrees.rs
27	0	crates/hex-daemon/tests/pty.rs
151	0	crates/hex-daemon/tests/wire/qa.rs
845	0	crates/hex-daemon/tests/wire/qa/browser.rs
107	0	crates/hex-daemon/tests/wire/qa/pty.rs
561	0	crates/hex-daemon/tests/wire/qa/workspace.rs
464	0	crates/hex-daemon/tests/wire/qa/worktrees.rs
15	2	crates/hex-daemon/tests/wire/wave.rs
```

D08 的默认 Mozilla.sccache 实际基线和终检用同一口径。du -sk 均为 2996 KiB，按文件 stat -f%z 汇总均为 12 个文件、3038830 B，增量 **0 B**。保留正常外盘 target、共享缓存及忽略的工作区配置。临时 HTTP 监听、独立宿主和 PTY、回环 Chromium 随测试退出，按本票唯一的外盘目录和 target 前缀检查无残留进程。清理专用下载 ZIP、解包与隔离 HOME、探针、日志及临时目录。未操作他人目录或共享服务。

终检查验 aae829f9、835548b6、f6857b68 及本包审阅点均为祖先。以 f6857b68 为界检查仅上述包内文件，`git diff --check` 通过。工作树与独立证据提交的哈希在交付消息一并确认。
