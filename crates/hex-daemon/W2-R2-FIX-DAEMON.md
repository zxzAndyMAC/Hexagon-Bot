# W2 R2 · hex-daemon 交付记录

项目 #82，工单 #209。基线 `24ded5018d1658b741d30bb0d30758a1a988f376`，独立工作区初始干净，从该对象切本地 `w2/r2-fix-daemon`。首次源码与测试冻结 `743c163a70e536754e51287e94fd8e530c0d61d1`，根据两项复核意见修订冻结为 `3d9a30160f928d365705093eb525cbfb94710f58`，随后闭合未派发的回执分支，最终源码与测试为 `516cf9fbd896e2f8765c2fe007491c86c96cd939`。三次均已交协调者供独立只读复核。本记录单独提交。QA 判据取 W2-FULL-QA-R2.md 第 11–13、29、34、37 行。文中 wire 指 src/transport/wire，qa 指 tests/wire/qa。跨包及旧实现行号均取基线，其余取最终源码版。表格和各节中 7 项定向结果取 3d9a3016，门禁节另附最终版读数。

**最终门禁通过，另有启动和签名风险。** 完整包 339/339，daemon 五轮各 24/24。原 10 项并发扩展组两次 9/10，均为旧启动认证超过 3 秒。中间版另有一次未定位的 BrowserUnavailable。核准的 CfT 树摘要吻合，整包严格签名校验失败。详见下方环境、并发观察和分段诊断。

| 判据 | daemon 验证 | 跨端边界 |
| --- | --- | --- |
| #13 Connecting 关闭 | 独立认证 Close 打断真实在途 CfT，确认后立即同会话重开一次并读图 | UI 负责 Open 尚未到达、不同请求 ID 的重复关闭及同会话重开排序 |
| #8 导航后显示 | 单次成功导航产生一张新图。三个页面的首次摘要、流、分块和实际像素一致 | UI 需消费摘要和流，空图禁止回读上一序号。未跑 GUI |
| #16 Reclaim | 新建和切支后两项均按三阶段完成。原始直发中段仍明确拒绝 | 协调者确认由 UI 串行编排三个命令。本票只增加 daemon 回归，未改变 SCM 产品逻辑 |

## 环境、取舍与复现

- macOS 26.6.2 (25G83) arm64，Cargo 1.98.1，DAG 单独使用已有 Python 3.12.9。依照 AGENTS.md、.progress/decisions.md D08、D10、D16–18，contracts/arch.md、parity-cua.md、qa-inv.md、spec.md。仅在已忽略的 .cargo/config.toml 指定 jobs=5、target-dir=/Volumes/HexagonBuildCache/targets/w2-r2-fix-daemon、rustc-wrapper=/Users/andyzheng/.local/bin/sccache。[env] 强制 SCCACHE_DIR=/Volumes/HexagonBuildCache/sccache、SCCACHE_CACHE_SIZE=30G、SCCACHE_SERVER_UDS=/Volumes/HexagonBuildCache/tmp/hex-sccache.sock。无共享服务操作。
- 参考 [既有接线](W15-W2A-DAEMON-WIRE.md#L9) 和 [SCM 取舍](W15-DAEMON-SCM-MCP.md#L16)。T3 checkout guard 和 Orca 活性检查针对并发误删，保留显式阶段、双层租约和按树归档，代价是多两次请求。浏览器沿用私管道、原驱动独占和按需 PNG，每次成功导航增加一次截图与一次序号持久化，避免常驻轮询、页面注入及重发导航。仅沿用仓内调研，未另测竞品。
- 按 diagnosing-bugs 和 tdd 先跑真实公共接口，保留首败及反例。使用独立外盘临时 HOME、同值 CFFIXED_USER_HOME 和专属 TMPDIR，Cargo 离线，RUST_TEST_THREADS=6、GIT_CONFIG_NOSYSTEM=1、GIT_CONFIG_GLOBAL=/dev/null。旧短路径夹具沿用 /tmp 下随机私有目录。所有构建及测试 nice -n 15。未打开桌面、未读个人浏览器或个人仓库，业务 HTTP 仅 127.0.0.1 动态端口。
- 依据 [上票核验](W2-QA-FIX-DAEMON.md#L104)，仅从 [核准官方归档](https://storage.googleapis.com/chrome-for-testing-public/159.0.8154.59/mac-arm64/chrome-mac-arm64.zip) 下载一次 CfT 159.0.8154.59 mac-arm64，ZIP SHA-256 `f5ee4cd641f1c3b0b15ec3f5126881fc08a9bf61a35c84b869379c842b6da0b4` 核对后解包。独立按相对路径排序、类型、链接目标和文件内容摘要遍历，与 hex-browser/src/managed.rs:38、54–115、134–162 强制核验的树 `a5c305c39cd5e15970a77530db09d7ed3ac3acf799f601741a682f12115de8da` 一致。**整包 codesign --verify --deep --strict 退出 1**，原文 `code has no resources but signature indicates they must be present`。同字节独立主程序 SHA-256 `5cece4d8ec2b7cbd8234951dfb3cc15010a31b51e24dd2710db11e22d4e9e315`，严格校验退出 0。未重签，未跳过任何引擎校验。整包签名仍有上述限制。
- 显式设置 `HEX_WAVE_BROWSER="$HOME/.hexagon/v2/Google Chrome for Testing.app"` 并在门禁前验证目录。新浏览器用例 [r2.rs:14–19](tests/wire/qa/browser/r2.rs#L14) 与旧夹具共用 [install_bundle](tests/wire/qa/browser.rs#L99)，以 cp -cR 放入每例独立 HOME 的同一路径。普通生产二进制按 [qa.rs:7–73](tests/wire/qa.rs#L7) 清环境，仅传子 HOME 和受控 PATH、run 路径、一次性夹具管道，未向子进程传覆盖变量、注入服务或更改启动参数。旧失回执用例另有 HostServices 夹具。tests/wire.rs:80–153、171–192 独立双向认证、长度界限、请求对应检查及版本/Ping。浏览器 session_id 取 CreateSession 真实 UUIDv7。
- 定向重现用 `nice -n 15 cargo test -p hex-daemon --test wire --locked r2_ -- --test-threads=6 --nocapture`，可换成 r2_cancel、r2_navigation、r2_reclaim 各自过滤。3d9a3016 冻结前同源码追加过滤 wave_native_turn_guards_managed_tree、wave_viewport_、qa_browser_lost_navigation_receipt，7/7，退出 0，墙钟 24.87 s，测试本体 16.95 s。首次冻结同组 7/7，墙钟 21.38 s。以下分段数值取这次记录，另有显式标注的开发轮次。首败摘录保留错误与计时，不保存凭据、图像或私有路径。

## #13 · 先登记，再启动，排空由原启动者证明

**真实调用。** ui/src/components/views/BrowserCuaSidecar.tsx:174–187、419–421、513–519 和 ui/src/store.ts:1256–1267、1302–1457。先设置本地 opening，订阅 browser_status，检查本地代次，然后发 `{op:"open_browser_session",session_id,viewport:{width:1280,height:750,dpr_milli:2000}}`。按钮触发 setSidecarOpen(false)，有会话时会走 Close，卸载也可能触发一次。退订后发 `{op:"close_browser_session",session_id}`，异常被忽略。订阅尚未返回时取消可阻断 Open。已派发时两条连接可能乱序，不能从开关或 R2 截图推断是否曾收到 Close。

**桌面边界。** hex-desktop/src/main.rs:92、101–141、155–158 提供 8 个普通命令许可。host.rs:328–375 仅管理实例，links.rs:22、57–63、99、134–140 有 5 个普通写槽，单连接单在途，池满即拒。bridge.rs:106–112、185–225、294–332 允许独立转发，wire.rs:21、184–201、220–236 约束传输与认证。写完后整帧预算 Open 30 s、Close 3 s、Navigate 10 s、Capture 15 s、每步 Reclaim 3 s。未改时限。旧 tests/wire/wave.rs:368–629 在 Open 返回后关闭，还要求普通短连接断开保持 Live，未覆盖启动中关闭。

**首败与归因。** 基线 wire/browser.rs:302 先 try_lock，:313–351 持锁等待预验、open、视口和 Ready，:329 只有局部默认取消信号。另一条连接在 :410 的关闭分支前就因占锁失败。实包出现后暂停本例自有组长，独立认证 Close，两次退出 101。恢复进程后旧请求均返回 Ready，再以显式 Close 和 Shutdown 清理。

```text
pid=39283 221.708µs Ok(Err(Conflict)) remaining=[(39283, "Google Chrome for Testing")]
late Open Ok(CommandAck … BrowserSessionOpened … state: Ready …)
pid=39873 865.542µs Ok(Err(Conflict)) remaining=[(39873, "Google Chrome for Testing")]
```

首次修订 87.947 ms 排空。追加反例中，同 ID 旧 Close 在重开后再次返回 Closed，错误关闭新代。另一次预验阶段 4.762 ms 取消后，原 ID 的 Open 在空槽可重放为 Ready。两次退出 101。现有 browser_dispatch 以会话和请求 ID 的哈希去重，在合法视口检查后、慢等待前记入。open_requested 和 close_requested 只证明请求已登记。视口仍走 dispatching 及单次条件更新，丢失 UPDATE 保持 unknown，未覆盖已发写入状态。

**实现和观察。** [wire/browser.rs:76–205](src/transport/wire/browser.rs#L76)、[取消和解绑](src/transport/wire/browser.rs#L368)、[登记到交付](src/transport/wire/browser.rs#L571)、[关机](src/transport/mod.rs#L722)。按代次、宿主、会话、目录与绑定代核对。预验可中断等待，原 join 保留。取消和慢启动在锁外。Close 一次性发信号，等待本代的清理证明。启动者接住迟到的引擎，在设置视口前与提交 Ready 前再核对，失败时显式 close 后检查原驱动 wait_for_cleanup。引擎见 hex-browser/src/lib.rs:58–74、transport.rs:117–173、235–291、325–344、engine.rs:137–145、managed.rs:174–205。未替换驱动，也没有先查 Idle 判成功。

| 同一已授权会话 | GetBrowserFrameSummary / BrowserStatus |
| --- | --- |
| 已登记，尚未取消 | Opening，无图 |
| Close 登记后，旧启动者仍未排空 | Closing，无图。流为快照，可能合并中间态 |
| 排空确认 | Closed，无图，流 cleanup=confirmed，允许新代 |
| Close 等待超过 2 s | 命令 UnknownSideEffectInFlight，取消仍有效，旧启动者继续负责排空 |
| 排空未确认 | QuarantinedCleanupUnconfirmed，流 cleanup=unknown，隔离且拒绝重开 |
| 初始空槽 | 摘要也可能是 Closed，初始流 cleanup 为空。真实会话 Close 实测 BrowserUnavailable |

查询逻辑见 [状态快照](src/transport/wire/browser.rs#L470)、[首查](src/transport/wire/browser.rs#L824)，空槽拒绝见 :722。解绑后可能 Unauthorized。Closed 只对已知代的核态有意义，无法排除尚未抵达的 Open。不同 ID 的迟到关闭没有协议代次，UI 应合并同代关闭并等旧操作结束，不能用空槽响应宣布关闭成功。超时另有受控阻塞实测。隔离路径见 :231–247、350–357、586，未人为制造真实进程无法回收。

**实测。** [r2_cancel_opening](tests/wire/qa/browser/r2.rs#L45) 先验空槽拒绝、预验期间取消 8.207 ms，随后首次 Open 成功。对另一在途代，按独立包路径和自有进程组双重定位，等两条 crashpad 出现后只停自有组长，种子 0x02090013 的 32 次交错覆盖错误会话、重复 Open、摘要和 epoch。真实 PID 68413、68419、68422，Close 在 86.560 ms 返回 Closed/Confirmed，独立包进程 0，逐 PID ESRCH，hex-cdp- 目录 0。状态修订 7 为 Opening，9 为已确认 Closed，无旧 Ready。原 daemon 同 epoch 一次重开，迟取的旧 Open 为不可重试 UserCancelled，旧 Close 重放 Conflict。新图代次变化、序号上升、首块 PNG 可读，旧片 NotFound。Live 8 进程含 2 个 crashpad，关闭后归零。另两次在途断连后分别解绑和关机，每轮 3 个已记录进程均消失。生产以引擎 close 与驱动回收为准，测试另查私包进程覆盖独立组 crashpad，未增加生产扫描或向其他进程发信号。

### 复核后追加的三个边界

1. **投递可能被 OS 启动阻塞。** 首次冻结版 :290–297 在同步 cancel 返回之后才开始计时。hex-browser/src/lib.rs:62–69、transport.rs:99–103、managed.rs:227–229 表明 cancel 和 OS spawn 使用同一锁。已有 SIGSTOP 只停已出现的进程，未覆盖 spawn 持锁期。在私有接缝把同步动作换成可控通道屏障，首次进入后并发第二个 Close，3 s 截止前不放行。最初两次测试编译分别缺 Write 导入和通道类型，修正后首个可运行用例退出 101，原始错误为 `blocked delivery replies=[Err(Timeout), Err(Timeout)]`，0/1，测试本体 5.02 s，墙钟 12.74 s。未改引擎。
2. **每代投递一次，清理凭据不可跨代。** [Delivery 和 Completion](src/transport/wire/browser.rs#L102) 在公布 Opening 前预置一个有 join 的线程，取消信号只可取走一次。启动者在引擎的 Open 返回或提前中止准备后取出句柄、在锁外 join，最后才可能提交 Ready 或通过原驱动排空。这个方案每次 Open 多建一个短期线程，换取 Close 不做线程创建、不阻塞在 spawn 锁，重复调用也不积累等待列表。:696–715 每次从命令入口起分配绝对 2 s，:159–172 只等剩余时间并限制成功判定，给桌面 3 s 留约 1 s。相同 ID 的重放仍被拒。调用者超时保留 Closing 与原驱动责任。预算限制在途取消和等待，不能对 OS 调度、外层 I/O、DB 阻塞或 Live 的引擎关闭作硬实时保证。
3. **取消与视口写入。** 依据 .progress/contracts/qa-inv.md:6，:622–629 在核权后再检查本代启动资格。:195–204、647–659 以取消同锁下取走唯一写入凭据为视口派发点。取消先到则凭据未消费，不调引擎。认领先到则释放锁后只派发一次，照实际结果更新回执，:662–685 再按代次和取消状态决定是否可交付。迟到的成功也要显式 close。启动时引擎完成握手可能已解除 OpenCancel，见 hex-browser/src/transport.rs:254–263，不能只依赖 token。

[阻塞与双序回归](src/transport/wire/browser.rs#L1208) 可用 `nice -n 15 cargo test -p hex-daemon --lib --locked blocked_delivery_is_inside_both_close_deadlines -- --test-threads=6 --nocapture` 复现。3d9a3016 冻结前 1/1，退出 0，本体 2.01 s，墙钟 8.89 s。屏障未释放即得到两条 OutcomeUnknown，2.005105 s 和 2.005018 s。检查 closing、无清理证明、未发视口，放行后唯一任务归还，旧代排空，另验旧代拒领、新代认领后取消不能提交。此处模拟阻塞，未暂停系统 spawn。

[独立即时重开轮](tests/wire/qa/browser/r2.rs#L291) 预先认证新连接，旧启动进程为 68488、68493、68496。从发 Close 到收到 Closed/Confirmed 并立即发送一次 Open 共 87.503 ms，中间无额外 I/O、状态查询、轮询或等待旧 Open 回执。先收到新 Ready，后取旧 UserCancelled，截到序号 3，首块为新 PNG，epoch 不变。独立归零轮仍保留完整的逐 PID、目录及状态检查。

### 取消线程创建失败时的写入登记

3d9a3016 的 wire/browser.rs:555–563 在非默认视口占用 dispatching 后可能因 Delivery::arm 的 I/O 错误直接退出，绕开原 :646–648 归还未派发凭据的路径。提取同样的登记与线程准备顺序，在临时 Store 的真实 SQLite 运行 [failed_delivery_arm_rejects_only_the_unsent_viewport](src/transport/wire/browser.rs#L1174)。私有闭包以 WouldBlock 模拟线程创建失败，无需消耗系统线程。首败原文为 `left: "dispatching", right: "rejected"`。同时运行截止用例，共 1 通过 1 失败，退出 101，墙钟 10.40 s。

[修订](src/transport/wire/browser.rs#L501) 保持哈希、INSERT OR IGNORE、条件 UPDATE 与原失败类型，将两项私有 DB 操作放到 Store。:538–569、588–605 先占用请求，线程创建或 Opening 发布失败与 :676 共用 reject_unsent_resize，仅对未取走的视口凭据尝试写 rejected。原插入仍在，更新再失败也不能重放。发布失败时 Delivery 析构先断开再 join。此时还没有写入 opening、取走共享槽位或执行 :629 的驱动调用。已取走的凭据永不走未派发处理。

同一测试验证原 WouldBlock、实际 rejected、相同请求 Stale、新请求获得新凭据且投递线程正常归还。两项均通过，退出 0，本体 2.01 s，墙钟 8.27 s。此处直接验证到新请求可完成预备阶段。真实启动、清理和重开由 UDS 单独覆盖，未向生产二进制注入线程故障。未直接注入 Opening 发布失败或 rejected 回写失败，相关处理据代码审阅。

## #8 · 导航与截图分开记结果

**调用对照。** BrowserCuaSidecar.tsx:208–262 在 Ready 后以真实 activeSessionId 提交 `{op:"navigate_browser",session_id,action:{kind:"navigate",url}}`。ui/src/lib/browserViewport.ts:13–17 默认 1280×750、dpr_milli=2000。store.ts:1380–1416 仅在 Open 后无初始图时补截，:1608–1648 导航后清 Blob、保留旧摘要、并发查 get_browser_frame_summary 和 get_browser_diagnostics(limit=128)，空图回退旧摘要。:1336–1367 流同样回退。:1498–1536 按 session_id、sequence、offset、max_bytes 请求图块。导航没有第二个 UI 自动截图。旧 qa/browser.rs:84–96、235–250 和 tests/wire/wave.rs:481–496 在导航后又显式 Capture，掩盖了缺图。

**首败。** 基线 wire/browser.rs:634–654 导航成功后清 latest，未截图。:443–447 发布 Ready 空图。两次 /review 请求实达，首次 217.067 ms，复现 127.697 ms。两次均退出 101，实测简摘如下。

```text
GET /review default-src 'none'
BrowserNavigated { session_id: <same>, viewport: { width: 1280, height: 750, dpr_milli: 2000 }, outcome_unknown: false }
BrowserFrameSummary { session_id: <same>, state: Ready, frame: None }
BrowserStatusEvent { session_id: <same>, state: Ready, latest_frame: None, cleanup: None, reason: None, … }
```

首版自动截图后仍有一项独立失败，退出 101。流已附序号 2、epoch 6、109250 B，首次 meta 收到不可重试 Conflict。摘要和诊断竞争同一个 try_lock。增加并发读协调后，/review 通过，/demo-app 首片断言退出 101。检查发现共享验图函数还额外发两条批注，带来该测试未消费的旧状态快照，首片错误的原始帧没有记录。已拆开验像素与批注，原 check_frame 仍逐一执行二者，新例按 UI 只读图。首轮开发时在临时实例启动后装入帧计数写入故障触发器，终版改在实例关闭后安装，避免在线第二写者。

**修订。** [wire/browser.rs:748–804](src/transport/wire/browser.rs#L748)、[快照校验](src/transport/wire/browser.rs#L809)、[共享捕获](src/transport/wire/browser.rs#L992)。hex-browser/src/engine.rs:201–305 已按提交、载入和文档身份等待，:308–399 比较截图前后观察。[Navigate、Back、Forward、Reload、SetViewport](src/transport/wire/browser.rs#L1038) 的成功路径统一先条件更新导航回执，再自动截图一次，重新核对当前授权后发布。hex-protocol/src/frames.rs:627–632 的 BrowserNavigated 仅含 session_id、viewport、outcome_unknown。截图失败仍返回已知导航结果，流 Ready、latest_frame 为空、reason=capture_failed。旧图失效，禁止重发导航。真实失回执保留 UnknownSideEffectInFlight。没有固定等待、重试或放宽时限。

流触发的分块与首次并发摘要和诊断按读锁串行使用可变 CDP 链路，遇在途写仍可拒绝。原 #198 的全量引擎帧 ID、每片校验、持久化高水位和授权重查保留。发布新图前完成写入回执，释放驱动锁后通知。仍需 UI 在空图时清掉过期引用。动态页面若在截图或分块过程中再次改变，原失效保护可能拒绝，未对任意网页承诺稳定。

**实测。** [r2_navigation](tests/wire/qa/browser/r2.rs#L501) 先显式截初始空白序号 1，之后不再调用 Capture。每次成功回执后取首个流快照，并发发出摘要、诊断及基于流序号的首块请求。新旧帧 session 和 target_generation 相同，document_epoch 上升。旧序号片为 NotFound。每次另连重放相同请求 ID 均 Conflict。下表为定向 7 项的实测，三个文档各 GET 一次。前两页严格 default-src 'none'，后一页仅增加 style-src 'self' 并 GET /size.css 一次。

| 路径 | 导航回执 ms | 新线序号 / epoch | PNG 字节 / 片数 | 最大完整 JSON 字节 | PNG 首像素 RGB |
| --- | ---: | --- | --- | ---: | --- |
| /review | 309.585 | 2 / 6 | 101384 / 4 | 43980 | 18, 52, 86 |
| /demo-app | 101.975 | 3 / 10 | 247750 / 8 | 43982 | 101, 67, 33 |
| /viewport | 246.240 | 4 / 14 | 241223 / 8 | 43982 | 160, 176, 192 |

[qa/browser.rs:309–455](tests/wire/qa/browser.rs#L309) 按 32768 B 片重组 Base64，独立验 PNG 2560×1500、CRC、解压扫描线和首像素，种子 0x32768b1c 另查 32 个区间，最大 JSON 限 52 KiB。首像素来自实际解压数据，第三页只有同时命中 1280px、750px、2dppx 才出现目标色。此次逐页实测为 navigate，其他四种动作核对共用分支。

**反例。** 第四次单独 GET /capture-fault，[在引擎截图成功之后只令帧计数器更新失败](tests/wire/qa/browser/r2.rs#L510)，未注入引擎截图失败。两种错误均由 :781–789 的 capture 结果分支处理。实测 BrowserNavigated.outcome_unknown=false，新摘要无图、流 capture_failed、旧片拒读，同 ID 重放拒绝。旧 qa_browser_lost_navigation_receipt 让 GET /hang 不返回，实测 unknown_side_effect_in_flight、retryable=false，重新打开后同 ID Conflict。旧 wave_viewport_update_failure_explicitly_drains_and_fences_replay 对实际视口成功回执写入设故障，确认原进程消失、profile 0 并拒绝重放。

### 中间版门禁异常

3d9a3016 的完整门禁在 r2_navigation 记录首个 GET 前返回 `Error: "BrowserUnavailable"`，wire 180/181。同期的独立取消用例实测 244.842 ms、即时重开 104.350 ms。原日志没有 Open、初始 Capture 分段，且最后 Close 可能遮盖先前错误，无法仅凭该记录判定底层原因。[最终版夹具](tests/wire/qa/browser/r2.rs#L532) 分别记录 Open 和初始 Capture 的计时与错误，:721–734 只保证主检查返回的 Result 错误优先于正常返回的清理错误。:557–564、622–640 的部分意外帧只报告阶段错误，:727–728 的 stop 若触发断言 panic 仍可能覆盖检查结果。未放宽断言、延长预算或降低并发，测试未对失败请求重试。此异常作为遗留不确定性保留。

## #16 · 首次点击的真实阶段

WorktreeGitHubPanel.tsx:305–346 的首点对主检出和受管树都传 tombstone_to_trash。store.ts:1755–1829 新建传 workspace_scope_id、branch_name、base_ref=null、account_scope=null，切支只传 worktree_id 和 branch_name。回收仅传 `{op:"reclaim_managed_worktree",worktree_id,stage:"tombstone_to_trash"}`，无 BeginQuiesce 和 CompleteReap。没有聊天 session_id。wire/worktrees.rs:84–129、193–248 按已认证宿主、范围和当前绑定代查登记，未依赖同一套接字。:254–350 先保护共享检出，受管树首发中段在 :313 要求已有 phase。旧 qa/worktrees.rs:34–58 主仓直发中段，受管树按三步测试。

[r2_reclaim](tests/wire/qa/worktrees.rs#L469) 以两个独立无远端仓分别跑冻结前端形状和完整编排。每仓只有一个基础提交。qa-fresh 直接首点，qa-review 创建后先切到预建 qa-second，工作树 ID 不变。均断言 HEAD 与 main 相同、无脏项、Git 记录及管理目录精确对应。下表为同源码 7 项定向实测，单位 ms。每段新建认证连接，按请求 ID、树 ID 和精确生命周期验回执，单步读预算 3 s。

| 树 | 原直发中段 | BeginQuiesce | TombstoneToTrash | CompleteReap | 重复 CompleteReap |
| --- | --- | ---: | ---: | ---: | ---: |
| qa-fresh | Conflict 0.348 | 89.559 | 407.193 | 1.110 | 0.282 |
| qa-second | Conflict 0.319 | 75.190 | 326.654 | 1.099 | 0.424 |

- 直发组两个错误均为明确 Conflict，前后 git worktree list --porcelain 相等，两树目录、Git 管理登记与 Active 保留，最终含 main 共 3 行 worktree。没有把错误转成成功。
- 正向组的第一个动作就是 BeginQuiesce，之后依次收到 transitioned 的 Quiescing、TombstonedInTrash、Reaped。中段后原目录和 .git/worktrees 下原登记都消失，列表逐字等于初始 main。末段清除目标暂存，重复返回同一 Reaped 时间，工作区登记只剩 main，保留 .git/hex-retired 下该树管理归档。主仓分支、提交不变，主检出始终 RejectedSharedCheckout。
- tests/wire/wave.rs:1438–1497 构造真实活跃 Turn 并拒绝开始回收，定向通过。原 tests/scm.rs:43–118、434–535、627–654 覆盖脏树、租约、活跃保护、跨卷和回滚。未修改这些校验或旧断言。UI 负责按每次回执决定能否进下一阶段，失败不能当作已删除。


## 串行门禁与两次额外并发观察

三个源码版本分别完整执行下列顺序。以 `/usr/bin/time -p` 的 real 为秒，表中每格为退出码 / 墙钟。每一步前检查 HEAD，白名单环境继承 `nice -n 15`，启用核定的 HEX_WAVE_BROWSER。五轮仅在各自进程设 CARGO_INCREMENTAL=0。DAG 均有 workspace policy OK 和 resolved graph OK。

```sh
nice -n 15 cargo fmt -p hex-daemon -- --check
nice -n 15 cargo check --workspace --all-targets --locked
nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings
nice -n 15 python3 scripts/check-workspace-dag.py
nice -n 15 cargo test -p hex-daemon --locked -- --test-threads=6
# 单独连续执行以下命令五次
CARGO_INCREMENTAL=0 nice -n 15 cargo test -p hex-daemon --test daemon --locked -- --test-threads=6
```

| 门禁 | 743c163a | 3d9a3016 | 516cf9fb |
| --- | ---: | ---: | ---: |
| fmt | 0 / 0.58 | 0 / 0.70 | 0 / 0.74 |
| check | 0 / 48.20 | 0 / 3.51 | 0 / 4.29 |
| clippy | 0 / 12.83 | 0 / 3.17 | 0 / 3.85 |
| dag | 0 / 0.56 | 0 / 0.43 | 0 / 0.57 |
| full | 0 / 179.83 | 101 / 161.55 | 0 / 160.17 |
| daemon-1 | 0 / 27.25 | 0 / 19.59 | 0 / 19.39 |
| daemon-2 | 0 / 6.89 | 0 / 6.94 | 0 / 6.58 |
| daemon-3 | 0 / 7.02 | 0 / 6.76 | 0 / 6.64 |
| daemon-4 | 0 / 6.63 | 0 / 7.06 | 0 / 6.40 |
| daemon-5 | 0 / 7.59 | 0 / 6.68 | 0 / 6.37 |

- 首次版完整包 337/337，wire 181/181，文档 8/8。3d9a3016 完整包已运行的 330 项中 329 通过、1 失败，wire 180/181，文档 8 项因前项失败未执行。两次均继续完成各自独立的五轮。
- 最终版 339/339，0 失败、0 忽略。原 334 项全部保留，加 3 项真实 UDS 和 2 项私有边界回归。只统计每套顶层汇总，排除崩溃与恢复测试产生的筛选子进程汇总。lib 17、main 0、auth 1、daemon 24、github 2、mcp 15、memory 8、platform 7、properties 4、pty 11、resume 11、scm 15、skills 1、store 11、subscription 2、upgrade 21、wire 181、文档 8。三个版本的每一轮 daemon 都为 24/24，0 失败、0 忽略。
- 最终版定向扩展组按下方命令执行。首次运行 9/10，退出 101，本体 20.79 s，墙钟 32.99 s。旧 qa_browser_open 的 `desktop auth 3.590572625s` 超过 [原 3 s 断言](tests/wire/qa/browser.rs#L126)，位置在启动到鉴权、ProtocolInfo 与 Ping 结束，早于该用例的 Open。三项 R2 通过。此失败与上文的 BrowserUnavailable 来自不同版本和不同测试，不能假设同一根因。旧 [启动诊断](W2-QA-FIX-DAEMON.md#L112) 也记录过并发冷启动超过预算。本次未观测 OS 内部或首次异常的唯一诱因。

```sh
nice -n 15 cargo test -p hex-daemon --test wire --locked wave::qa::browser:: -- --test-threads=6 --nocapture r2_reclaim wave_native_turn_guards_managed_tree wave_viewport_
```

认证来自旧 qa_browser_open，从启动 daemon 前计到认证、ProtocolInfo 和 Ping 完成。Open 与初始图取 r2_navigation 的独立 daemon，从各自调用公共助手前计到回执，包含建连，Open 可能还等待包预验。各列场景彼此独立，不能相加，也不能据此证明所有 RPC 的硬时限。

| 516cf9fb 场景 | 认证 | 首次 Open | 初始图 | 总结果 |
| --- | ---: | ---: | ---: | --- |
| 冻结前扩展组 | 3590.573 ms | 10.298869 s | 99.703 ms | 9/10，原门槛失败 |
| 完整门禁 | 246.334 ms | 11.824163 s | 213.051 ms | 339/339 |
| 同版扩展组对照 | 3144.608 ms | 9.482435 s | 219.900 ms | 9/10，原门槛失败 |

完整门禁日志第 500、534、536 行分别记录 246.3335 ms、11.824162541 s、213.051125 ms。完整门禁后只追加一次原 10 项组，退出 101，测试本体 19.73 s，墙钟 19.96 s。对照同样在旧 qa_browser_open:126 超过 3 秒，原文为 `desktop auth 3.144608458s`。三项 R2 均通过。对照用同一外层 HOME、外盘、CfT、白名单、nice、编译参数和 6 线程，先以 cargo test 的 --no-run 恢复普通增量产物，再与完整包期间记录的两项 SHA-256 核对。wire 测试二进制 `59b97c7bdb02454c93eb80d9318b2c92ac44ddf122873abe650d6e0d4a6f9e55`，hex-daemon `33d657517b91060efee7e63d4fdc563108b53cd8796d1ebdd12af70a7bd57d7e`。未清系统缓存，无法保证各轮冷热状态相同。观察保留首败，不推断冷启问题消失。

### 最终版完整包的现场读数

- #13 受控阻塞两次 OutcomeUnknown 为 2.003642、2.005547 s。真实预验期间取消 5.751 ms。在途 CfT 88826 与 crashpad 88833、88835，Close 364.224 ms，Closed/Confirmed，`remaining=[]`。独立即时重开 317.408 ms，新图序号 3，解绑及关机断言均通过。
- #8 /review、/demo-app、/viewport 回执分别 755.081、320.655、310.573 ms。首条 GET 和回执行与并发测试名称交错，保留的耗时行以 `755.080583ms CommandAck` 开头。序号 2、3、4，epoch 6、10、14，三组像素、PNG 字节和分块与前表一致。/capture-fault 也收到一次 GET，计数器故障仍保留导航结果。
- #16 两树直发中段 Conflict 各 0.189、0.219 ms。依次执行三步和重复末段，qa-fresh 为 65.086、322.083、0.723、0.162 ms，qa-second 为 65.332、230.587、0.814、0.192 ms。实际登记和路径核对通过。

### 启动分段对照

两次扩展组均在发送 Open 前触发同一认证断言。未再运行该组。另做一次受控启动诊断，用两个不同 inode、与上述 daemon SHA-256 一致的外盘副本，分别启动单实例和六个并发实例。每个都是独立 HOME。六并发中 4 个预装实包，2 个不带包，均为普通进程。以屏障同时起跑，不打开桌面。没有额外预热，核对摘要会读取文件，未控制系统页缓存。诊断为分段观察，没有改测试时限。

沿用 [已有诊断](W2-QA-FIX-DAEMON.md#L118) 的匿名管道、独立双向认证、ProtocolInfo 和 Ping。首次读取以父进程观察到本例匿名管道剩余字节从 32 到 0 估计，只查计数。约每 0.5 ms 观察一次文件和管道，调度可能使观测偏晚。下表至 Ping 均为从 spawn 前起算的累计毫秒。Open 列从发起独立连接至返回 Ready 单独计时，初始图列为随后 Capture 到回执耗时。带包实例均使用真实新会话、1280×750@2，显式 Close 获 confirmed。全部正常 Shutdown，退出 0，socket 消失。

| 实例 | 管道写完 | 首读 | lock | socket 0600 | 双向认证 | Ping | Open | 初始图 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 单实包 | 2.068 | 953.602 | 955.116 | 1114.909 | 1115.447 | 1116.198 | 6065.139 | 103.977 |
| 并发 1 实包 | 4.656 | 588.016 | 589.144 | 889.811 | 890.059 | 890.718 | 6367.522 | 105.935 |
| 并发 2 实包 | 4.982 | 587.689 | 589.132 | 1048.950 | 1049.121 | 1049.436 | 11661.645 | 156.507 |
| 并发 3 实包 | 4.091 | 587.307 | 588.387 | 1026.116 | 1026.411 | 1026.738 | 9917.206 | 197.941 |
| 并发 4 实包 | 1.285 | 584.034 | 585.239 | 1007.198 | 1007.463 | 1007.896 | 8127.313 | 108.553 |
| 并发 5 无包 | 4.861 | 589.810 | 589.852 | 890.449 | 890.572 | 890.746 | — | — |
| 并发 6 无包 | 4.032 | 588.349 | 589.419 | 1028.313 | 1028.424 | 1028.572 | — | — |

单实例至 Ping 1116.198 ms，六并发 890.718–1049.436 ms，未重现 3 s 超限。带包的四个并发 Open 耗时范围为 6.368–11.662 s，包含等待预验。分段观察未模拟 Rust 测试进程的链接、其它用例及临时包安装交错，不能直接外推首次异常。

入口见 src/main.rs:6–32、src/transport/mod.rs:615–685、wire/browser.rs:291–317。与基线相比，仍在独立线程验包，增加 verifying 标记和唤醒，不在认证前 join。取消投递线程在 Open 时才创建。新增的两个实包夹具增加了并发包复制、校验和浏览器负载。独立诊断没有建立其与超时的因果关系，也没有排除磁盘、系统调度等环境影响。**外盘并发启动超过原认证预算的风险仍在**，不能断言为本票引入、已修复，或已在桌面单实例复现。

## 交付范围和清理

| 相对 crates/hex-daemon 的路径 | 变更 |
| --- | --- |
| src/transport/mod.rs | 关机先通知启动者 |
| src/transport/wire/browser.rs | 代次、取消投递与回执、导航捕获、并发读取和两个私有测试 |
| tests/wire/qa/browser.rs | 共享安装、验图、批注助手，保留旧断言 |
| tests/wire/qa/browser/r2.rs | 两项实包多连接回归、受控回环 HTTP 和分段记录 |
| tests/wire/qa/worktrees.rs | 两组独立 Git 仓的阶段对照 |
| W2-R2-FIX-DAEMON.md | 独立提交本报告 |

清理后按相同命令核对内部盘 `~/Library/Caches/Mozilla.sccache`。构建前后 `du -sk` 均为 2996 KiB，`find -type f` 逐文件 `stat -f%z` 汇总均为 12 个文件、3,038,830 B，增量 **0 B**。在进程表按本工作区 target 和专属临时路径筛查，未见自建 daemon、桥、CfT、crashpad 或测试程序残留。删除本轮外盘临时目录、隔离 HOME、临时仓、profile、zip、解包、验证副本、原始日志和辅助脚本，复测目录不存在。保留本报告的失败原文摘录及读数、忽略配置与正常构建产物。未动共享缓存服务。

以指定基线执行 `git merge-base --is-ancestor`、`git diff --check`、变更路径白名单和 `git status --short`，源码提交后均通过。报告单独提交，仅本地分支。未修改 Cargo、UI、桌面、协议、引擎、其它包或共享分支，未推送、开 PR 或合入。跨端结论基于冻结代码和 daemon 的真实协议实测，仍需整机复验 UI 的同代排序、空图处理和回收编排。
