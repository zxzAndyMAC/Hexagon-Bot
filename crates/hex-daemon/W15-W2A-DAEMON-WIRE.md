# W15-W2A-DAEMON-WIRE 本地验收

本地分支 `w15/w2a-daemon-wire`，授权基点 `zero-base/v2` 当时为 `ccb2d7b7cc2277288fee71fda1e8aba14fd744ad`。先验初始分支、干净状态、同一提交与祖先关系，再按完整 SHA 切出本地分支。夹具提交 `ae9f8a5944f278a12773e6a39899a99d22fb6d25`，首次冻结 `77bf878778cf864264c072166120db1c13094347`。复核修订版 `9ee7c8722ff1f60b269f063c9c12b0a2bb95f6a5`。视口故障修订 `6756cc4d9550bc16857d4cb07c0e84fc82f8065d`。最终源码与测试 `9e2c19e20fc27e8e2cb29522d5760c53a507deeb`。本文件独立提交。无推送、合并、PR 或跨工作区写入。

## 接线依据

- [协议枚举](../hex-protocol/src/frames.rs) 与桌面 `45ada4212f2c3c393be01dde6298b94511502a46` 的协议树均为 `087e0e676b115a2838f85751ad89e0126c189435`。冻结增量为 8 查询、19 命令和 2 对流。现有 DAG、daemon 清单和根锁已有 hex-browser。未改依赖、锁、DAG、协议、客户端或 UI。
- 参考 [.progress 契约](../../.progress/contracts/)、[既有 SCM 与 MCP 调研](W15-DAEMON-SCM-MCP.md)、[实时链路验收](W15-DAEMON-LIVE.md)、[浏览器约束](../hex-browser/README.md)。桌面每类请求可另开已鉴权连接，换页会撤订。socket 生命周期无法代表终端进程或整次应用启动。沿用本地挑战应答，按 AuthGate 所代表的应用、会话、工作区和绑定代次判定资源归属。每次访问仍复核权限。登录 Guide 保留原连接私有语义。
- Orca 的 gh 条件请求与 T3 的原生 HTTP 都要避免后台刷新耗尽配额。沿用现成 provider、按账户缓存及 10% 保留线，省去额外 CLI 常驻与凭据副本。T3 checkout guard 与 Orca 活性检查对应误删和共享分支互踩风险，复用既有活跃保护、双层租约、隔离改名与分步回收。历史 16 路 Agent 和 MCP 约 8.07 GB 属仓内调研样本。本票复用冷索引和按需进程，未推算实际节省比例。
- [生产入口](src/transport/mod.rs) 保留每连接同步线程、[三通道路由](src/transport/wire/mod.rs)、[流泵](src/transport/wire/streams.rs) 和原 SQLite actor。进程、HTTP、目录扫描和可信人类审阅在写事务外执行，单个请求可以占用其连接，其他连接仍可处理查询和输入。未另建 Tokio runtime。耗时宿主回调依赖宿主遵守返回与取消约定。
- [HostServices](src/transport/wire/resources.rs) 仅能由原生组合入口 `serve_host` 安装。真实桌面普通 `hex_command` 不带独立原生人类意图证明。默认可执行程序未注册审阅器、MCP 可执行配置或 GitHub HTTP 凭据，未配置时分别拒绝审批、返回空目录或拒绝查询。授权正例通过受控原生适配器和同一生产 UDS 实现。不存在普通 RPC 自签入口。测试不发送真实模型请求、执行个人 Hook 或访问外部业务站点。

## 冻结协议对应

核对枚举、实现引用及测试函数，名称与对应关系为 8 / 19 / 2 对，27 个专项测试全部列出。下表测试均在 [tests/wire/wave.rs](tests/wire/wave.rs)，使用生产鉴权、长度前缀与协议类型。缩写对应的完整函数名如下。

| 代号 | 用例 |
|---|---|
| B | `wave_browser_lifecycle_and_csp` |
| X | `wave_scope_rollback_then_targeted_browser_and_pty_cleanup` |
| H | `wave_managed_parent_exit_releases_resources` |
| W | `wave_worktree_guard_switch_and_revocation` |
| A | `wave_native_turn_guards_managed_tree` |
| G | `wave_github_account_cache_and_reserve` |
| K | `wave_hooks_require_native_gesture_and_verified_bytes` |
| N | `wave_services_fail_closed_without_registration` |
| M | `wave_mcp_scope_exit_and_trip` |
| V | `wave_secret_is_resolved_only_during_authorized_launch` |
| S | `wave_skill_digest_revalidation_and_unbind` |
| P | `wave_terminal_cross_socket_utf8_and_untrusted_exit` |
| T | `wave_six_byte_escapes_and_multibyte_roundtrip` |
| L | `wave_terminal_loss_resubscribe_and_restart` |
| E | `wave_workspace_process_groups_survive_views_and_end_on_shutdown` |
| D | `wave_recovery_denies_self_approval` |
| R | `wave_human_resolution_receipt_survives_restart` |
| F | `wave_pending_review_never_approves_and_abandon_is_durable` |
| I | `wave_picker_rejects_home_and_sensitive_aliases` |
| B1 | `wave_ready_installation_cannot_be_substituted_in_request` |
| B2 | `wave_viewport_before_dispatch_and_replay` |
| B3 | `wave_viewport_update_failure_explicitly_drains_and_fences_replay` |
| D1 | `wave_live_paused_review_resolves_without_replaying` |
| D2 | `wave_two_reviews_one_abandon_keeps_other` |
| X1 | `wave_unbind_keeps_cleaning_after_unconfirmed_group` |
| P1 | `wave_pty_pending_text_never_overtaken_by_status` |
| G1 | `wave_check_group_incomplete_time_orders_by_id` |

实现路径以 [src/transport/wire](src/transport/wire/) 为准。Q 为 QueryRequest，C 为 CommandRequest，流列同时覆盖 StreamTopic 和 StreamPayload。

| 类别 | 冻结变体 | 生产实现及实证 | 用例 |
|---|---|---|---|
| Q1 | GetBrowserFrameSummary | browser.rs 按会话返回已发布的生命周期与最后一帧 | B |
| Q2 | GetBrowserDiagnostics | browser.rs 读原生环，按请求及编码预算裁剪，保留网页不可信标识 | B |
| Q3 | ListWorktrees | worktrees.rs 已选树读分支、HEAD 与活跃保护，未选受管树仅读登记摘要 | W、A、I |
| Q4 | FetchGitHubSummary | github.rs 映射 PR、Issue、Checks、GraphQL，身份与额度隔离 | G、G1、N |
| Q5 | ListMcpServers | multiplexer.rs 冷工具索引、进程状态、RSS、空闲剩余时间和启动次数 | M、V、N |
| Q6 | ListSkills | skills.rs 依目录层级、bot 与绑定代次扫描，重验摘要 | S |
| Q7 | GetUpgradeStatus | upgrade::status 读已提交启动状态 | D |
| Q8 | ListRecoveryCheckpoints | recovery.rs 联查原生 turn、attempt、effect 与检查点 | D、R、F、D1、D2 |
| C1 | OpenBrowserSession | browser.rs 复用预验驱动，按需开进程组、独立 profile，视口先记账 | B、B1、B2、B3、X、H |
| C2 | CloseBrowserSession | browser.rs 显式关闭并等待引擎清理 | B、B3 |
| C3 | NavigateBrowser | browser.rs 通过原生导航与请求账本防重派 | B |
| C4 | CaptureBrowserFrame | browser.rs 原生截图，只投影尺寸、字节数及帧代次 | B |
| C5 | AnnotateBrowserElement | browser.rs CSP 页面原生标注，保留人工说明与来源，不发送消息 | B |
| C6 | DispatchBrowserInput | browser.rs 校验帧，点击正例、旧帧拒绝 | B |
| C7 | CreateManagedWorktree | worktrees.rs 从已选仓库建独立树并登记身份 | W、A |
| C8 | SwitchWorktreeBranch | worktrees.rs 校验分支及活跃保护，更新受管基线 | W、A |
| C9 | ReclaimManagedWorktree | worktrees.rs 共享树拒绝、活跃拒绝、静默期、撤销、隔离、回收 | W、A |
| C10 | PrepareScmHookPlan | worktrees.rs 扫描完整配置与文件清单，限时计划 | K |
| C11 | ExecuteApprovedScmHook | worktrees.rs 一次性可信审阅，执行前复核身份、内容、配置 | K |
| C12 | ControlMcpServer | multiplexer.rs Enable、Wake、Reclaim、Disable，拒绝错配引用 | M、V、N |
| C13 | BindBotSkill | skills.rs Catalog 绑定、读取验证及持久化 | S |
| C14 | UnbindBotSkill | skills.rs 缺文件仍可撤销，文件恢复后仍禁用 | S |
| C15 | StartPtySession | terminal.rs 启动隔离 shell，复核会话和目录授权 | P、X、X1、H、W |
| C16 | WritePtyInput | terminal.rs Express 优先，普通块可部分接受 | P、P1、T、L、E |
| C17 | ResizePtySession | terminal.rs 通过 master 设置窗口并以 stty 回读 | P |
| C18 | TerminatePtySession | terminal.rs 终止进程组、等待 leader 及清理回执 | P、E |
| C19 | ResolveRecoveryCheckpoint | recovery.rs 精确授权、原子决议、代次推进或取消及持久幂等 | D、R、F、D1、D2 |
| 流1 | BrowserStatus | streams.rs 按会话快照，订阅、退订、重连、跨空窗保活 | B、B3 |
| 流2 | PtyOutput | streams.rs 有界日志、内外序号、换连接续订、丢段和重启重同步 | P、P1、T、L、E |

## 反例、修复及复验

### 启动预算与基线

[测试夹具](tests/fixture/agent.rs) 和 [daemon 目标](tests/daemon.rs) 的定位沿用 W15-DAEMON-LIVE 的入口标记和运行阶段日志。基线首跑 24/24，六线程、nice 15、禁增量重复中连续两次 23/24，退出码 101。两次都是 `cleanup_barrier_survives_retry_rebind_and_reopen_until_confirmed` 在首次 Start 被拒，入口标记计数 0。两次 `initialize` 分别耗时 2,813,665 和 2,811,135 μs，marks[7→8] 分别为 19,226→2,813,663 和 18,675→2,811,134 μs。其后同基线四次均过，确认间歇性。

[生产 runtime](src/transport/runtime.rs) 从启动起算 2,700 ms，包含重验、启动与初始化，给 3 s 边界保留余量。超时后的停止也会计入诊断耗时。只在清理屏障用例中预先执行一次刚编译的同一夹具，参数 `--fixture-ready` 在入口计数和 ACP 前直接退出。临时诊断测得五次首次执行 2.370、1.997、2.001、1.948、2.048 s，诊断轮各 24/24。该结果说明首次启动足以消耗大部分预算，无法区分系统调度和可执行文件校验各自所占比例。保留独立冷启动用例、原始重试、断言、并发、测试和生产时限。正式五轮另列。

### 工作区、Git 与存储

- P0-1 的 `inert_included_git_policy_is_applied_before_planning` 首败于 `Core.sshCommand`。按 Git 节、子节和末段解析 include 后的配置。拒绝指定的核心命令、凭据、收发包、外部协议、过滤器、子模块更新、外部差异程序与别名，检查 remote 地址和 URL 重写目标。区分仓库输入与执行器注入值。批准前后均强制 `core.fsmonitor=false`、`gc.auto=0`、`maintenance.auto=false`、`protocol.ext.allow=never` 和空 `credential.helper`。原 `cmd.config.is_empty()` 断言保留，仅表达 Hook 开关。K 在已批准的无害 setup 中通过 Git 实读五值，依次为 false、0、false、never 和空行。更换内容、换 inode、身份列表错配、重复使用均阻断。执行前再读配置、HEAD、计划、设备号、inode 和 SHA-256。setup 仅执行已验证字节。使用 RunRef 约束等待与回收。未执行推送。
- P1-1 的 `scope_alone_cannot_mint_mcp_authority`、`scope_alone_cannot_mint_memory_authority` 先红，原路径仅凭逻辑 scope 即可使用。正例经 AuthGate 和 `Store::bind_directory` 正式选取及注册。普通 MCP 和 shared_mcp 以主体、授权、目录绑定代次及配置分池，Client、实际交付和最后一跳复核。解绑事务成功后按代次驱逐，SQLite 和进程退出不占池总锁。Memory 在写事务内重验写、删、撤销，搜索失效时去掉工作区域。原生回归 `native_rebind_never_revives_memory_or_pool_clients` 以独立 cwd 子进程验证两个旧 MCP 进程均消失、迟到回收保留新进程、旧句柄持续拒绝且会话记忆仍在。X 用离线安装的失败触发器验证事务回滚后终端仍可使用，成功解绑只收目标代。W 另复现静默期可重新启动 PTY，修复为创建到入池持有共享准入，BeginQuiesce 独占准入并撤销旧终端。
- P2-1 以规范路径组件执行 [选择策略](src/auth/workspace.rs)，纯路径覆盖根、系统目录、HOME、敏感子树、近名、普通项目与两种 var/folders，实际别名只在临时 HOME 中建立。旧夹具曾将 HOME 当项目而返回 Unauthorized，另一原生用例因 cwd 未随绑定移动而无法建立旧回合。仅分离临时 HOME 与普通项目，保持精确 cwd 授权。固定种子 `0x21512026` 覆盖敏感目录与近名。
- P2-3 的 `history_checks_parent_mode_and_preserves_private_wal_on_reopen` 首败于不合格父目录可打开。现核对所有者、0700 私有目录、0600 单链接普通文件及打开前后身份，禁止跟随终端库符号链接，不修改共享上级。连接设置且回读 trusted_schema OFF、WAL 和 FULL。首次全包预跑另有三个旧 PTY 用例因默认临时目录权限被拒，夹具显式创建 0700 目录后全部通过。另在同一临时目录将已有 terminal.sqlite 设为 0644，重开拒绝，权限仍为 0644。原登录和只读历史语义保留。
- D21 与浏览器请求账本为加法迁移，纳入启动清单。`wire_receipts_require_snapshot_and_restore_exact_pre_wire_store` 构造缺两表的旧布局，正常路径只多一个快照，重开不再迁移，故障路径由无效遥测库触发回滚，原 main.sqlite 逐字节相同。初测把新装数据库误当成 run 下的旧布局，修正夹具定位到 db 后验证了实际文件。

### 鉴权、决议与服务

- 原路由未接通时专项查询与命令返回 Unsupported。交付版复用挑战、应用密钥与每连接授权，普通短连接可归零。订阅不授予 CDP 或终端操作权限。RPC 不接受任意本地执行程序、原始密钥或人类许可对象。日志、回执和响应只保留所需摘要，终端按完整逻辑行检查再分帧。
- D21 使用原生账本中 command 与 action 确定检查点。审阅包含应用、会话、bot、turn、attempt、epoch、工作区、绑定代次、原因和决议。单次 BEGIN IMMEDIATE 内消费短时 `ResolveRecoveryOp`，比对原记录、当前绑定和精确 fence，再写事件与唯一回执。相同键同载荷取原响应，键或目标冲突、结案后不同命令返回 Conflict。桌面放弃不带新键，用原检查点派生唯一放弃键。待批确认只在新代重新呈报，不执行原操作。单项放弃标记目标取消，尚有其他待核条目时保留合法处置入口。旧运行中回合的未知写封存原 effect，确认后只从原账本派发安全本地后续，未核实的外部效果仍显示未知，只有匹配的真实回执能解除外部屏障。R、F 均跨重启核对回执和效果，固定种子 `0x21_2026_1214` 检查主体、目标、授权和撤权组合。
- G 走受控 Http 实现，两个身份、同仓库独立 ETag，304 沿用分页状态及原有余量。9/100 时后台请求被拒，用户请求可再验证，错误身份拒绝。未访问 GitHub。M、V 只运行隔离 Python stdio 夹具，Wake 发送 tools/list。受控服务另宣告 unapproved，热态可见缓存与冷态同为唯一获准的 run，发现结果不能自行扩大权限。未调用业务工具。观察五态、启动次数、RSS、倒计时、熔断、冷回收与错配拒绝。可信 Keychain 别名起初被通用记忆过滤器拒绝，改为完整描述先过 SecretRedactor，再对可信签发者的别名部分执行额外文本检查。解析仅发生于授权启动最后一跳。未连真实 Keychain。空闲到期沿用 [原有指标时钟测试](tests/mcp.rs)，未在桌面实等五分钟。
- S 使用数据根下 skills、已选目录下 .hexagon/skills、数据根下 bots/<id>/skills 三层原生 Catalog，绑定钉住层与内容摘要。实际调用 bind 和 inject 验证可读取性，不将内容自动提升成系统提示或 Hook 权限。未提供可信凭据配对的技能引用被拒绝。UDS 实测全局文件绑定到 bot、文件变化失效、删除后撤销与重新出现仍禁用，三层行为另由原 [Skills 用例](tests/skills.rs) 覆盖。

### 复核要求与修订回归

首版 `77bf8787` 上补齐 9 条针对性反例，首跑全部失败。D1 首次为临时路径错误，改用 live 原有临时目录方案后单跑复现 Conflict。修订版 `9ee7c872` 冻结前同一代码专项 26/26，生成器竞态 3/3，daemon clippy 无警告。以下是 8 项对应关系。

1. B 旧版测试把查询 EOF 当作面板退出，错误地期待自动关闭。先观察 Ready，再让全部连接归零 3 秒，原实现已失去会话。删除 900 ms 计时器和观察者计数，现核同一 PID 和 Ready，随后显式关闭并验收。H 先完成首次安装，再装入受控浏览器并重启。测试初始化顺序调整前，一次冷启动未能在 5 秒内连接到 socket。未扩大连接预算。
2. B1 原来可在服务就绪后替换为可用驱动。现由服务进入监听前启动预验，整个实例沿用同一 gate，缺失或校验失败对浏览器关闭服务。B2 通过离线触发器拒绝写入浏览器账本，原版仍拉起 900×600 页面。修订后非默认视口在开进程前持久化 dispatching，故障零启动。移除故障后成功，关闭、重启、相同请求重送时仍仅一条已派发回执且无新进程。原生引擎仍负责开进程时的包身份复核。
3. D1 经真实隔离 native 子进程产生 OutcomeUnknown，旧逻辑要求 running，而 journal 记录 live。现在单独核实 live 的原始 effect、持久活动投影、暂停原因、未隔离 attempt 与当前绑定，保持其他 running 限制。确认或放弃都关闭旧尝试、递增代次，保存通知和原未知证据，确认后允许全新输入。缺证被拒，重启后同请求回原回执，活动列表为空，两分支各仅一个 live_start 和一个未知 effect。不会自动重启模型、推断写入成功或重新执行旧操作。旧记录缺少可验证绑定时拒绝。
4. D2 的两条待批原先一起消失。现在放弃只取消精确目标，另一条保持原状，重启重送同一决议仍不改变第二条，随后可独立处置。仍有未审动作时确认不推进有副作用的执行。
5. X1 注入未确认进程组证据，原实现误报解绑成功。现提交后逐个驱逐并继续 turns、native、compose 中断，失败给出 UnknownSideEffectInFlight。X1 验两个旧终端失效且同 scope 新代可写。[生成器竞态](src/transport/wire/compose/generator/races.rs) 的 `unconfirmed_pty_drain_still_interrupts_active_composer` 另以真实授权 socket 和宿主端检查取消帧。turns、native 没有逐函数故障计数器，其他正常撤权路径沿用对应原回归。
6. P1 的首帧原为 OSC，越过未换行正文。保留事件在已解码 UTF-8 中的偏移，等待完整逻辑行过 SecretRedactor，按顺序发布。订阅核对 seq 1–3 分别为含中文的前段、状态和含 emoji 的后段。第二次输入用 OSC 隔开合成敏感串，seq 4–5 只出现脱敏占位与状态。分两次输入避免相邻安全输出在同一批被合并。标记积压以 256 个为界，溢出按整行丢弃发通知。
7. W 原来创建后立即可切换分支。受管树改为在私有数据根旁的 `~/.hexagon-worktrees` 下创建，避免将选择器指向受保护的 `~/.hexagon`。自定义嵌入根仍用其 worktrees 子目录。创建只登记身份和摘要，未选取时禁止破坏性操作。W 和 A 分别验证切换和原生回合先拒、明确选择后可用，并核活跃保护。冻结响应无可交给选择器的原生目录句柄，本票未新增桌面选择入口。
8. G1 先得到旧取消项 7。两条 GitHub 路径共用 [rank_checks](src/scm/github.rs)，同组有缺失时间时按 run ID 排序。两种输入顺序都选择新排队项 8。保留 G 的身份隔离、304 与配额断言。

### 视口写后回执更新故障

B3 只在视口写成功、回执由 dispatching 更新为 dispatched 时触发 SQLite ABORT。复核版上已实见 PID 90254 消失和 profile 清空，未发现泄漏，但流头 seq=3，缺显式 Closing。旧代码仅靠 Link::drop，无法检查 close 的实际返回。新代码在引擎打开后立即纳入 slot，后续所有初始化错误都显式调用 close，分别检查关闭与驱动退休，均确认时才发布 Closed/Confirmed，否则发布 QuarantinedCleanupUnconfirmed/Unknown。不会创建替换驱动。写后回执失败仍返回 UnknownSideEffectInFlight，原 dispatching 留存，清理成功也不覆盖写结果。测试核实首个 PID 和 profile 实存、结束后 ESRCH、子进程组与 profile 为空，状态修订号依次计入 Opening、Closing 和 Closed，取关闭快照时 seq=4。同实例及移除故障后重启重送均 Conflict 且无进程。未人为制造 Chromium 系统级清理失败。

### 浏览器、终端与生命周期

- 按授权仅将 [Chrome for Testing 159.0.8154.59 官方 mac-arm64 归档](https://storage.googleapis.com/chrome-for-testing-public/159.0.8154.59/mac-arm64/chrome-mac-arm64.zip) 放入专属外盘临时目录。SHA-256 `f5ee4cd641f1c3b0b15ec3f5126881fc08a9bf61a35c84b869379c842b6da0b4` 与既有验收一致后解包。主程序 SHA-256 `5cece4d8ec2b7cbd8234951dfb3cc15010a31b51e24dd2710db11e22d4e9e315`。官方 ad hoc 包无完整资源封签，`codesign --verify --deep --strict` 对整个包失败，与上游验收记录一致。逐字节相同的独立主程序严格验证成功，BrowserDriver 实际强制整树摘要 `a5c305c39cd5e15970a77530db09d7ed3ac3acf799f601741a682f12115de8da`。未重签、绕过系统或引擎检查，未使用个人浏览器。此结果不提供开发者身份公证。
- B 在没有驱动时先确认按需启动失败，空闲无浏览器子进程，因而无该进程 RSS 或监听端口。随后仅在临时数据根放置到核定测试包的链接。用回环 HTTP 和严格 CSP 实测导航、截图、网络诊断、原生按钮标注、点击、过期帧拒绝及零消息。初测服务端未等 HTTP 完整请求头即响应，导航返回未知，改为等待请求头并容忍预连接。运行中按进程组查 lsof，无 TCP LISTEN。显式关闭、作用域解绑、已鉴权 Shutdown 和受管父进程退出均核对所采子进程 PID 不存在及临时 profile 消失。H 保留已鉴权 socket，仅关闭受控启动父进程，核对 daemon、浏览器和终端一并退出。证据限本次持有的组和 profile，不推断其他用户或其他进程组。
- 浏览器 CDP 写锁按操作释放，无持久 Agent 写授权。短命令完成或查询断开不独自触发清理。Ready 被观察后撤订或全连接短暂归零仍保留进程，无空窗超时。另用系统父进程变化作为退出信号，250 ms 轮询，仅用于清理。应用鉴权不授予人类意图。冻结桌面未传独立面板租约、attempt 持有者或人类手势证明。不能判定同一宿主中的各窗口是否仍有未表达的租约，也未证明最坏负载下每次 CDP 操作都能在 2 秒内排空。未启用 Agent 或混用 CUA。帧对象只有原生图像与尺寸等信息，未提供权威最终 origin，返回空字符串，像素不进入 UDS。
- `escaped_frame_budget_and_sequence` 用种子 `0x18_2026_1214` 做 48 例整帧属性测试，`any_live_gate_prevents_tombstone_and_rotating_session_invalidates_directory` 用种子 `0x1515_2026_1214` 核验活跃保护与身份轮换。P、T 以真实序列化 JSON 整帧计量，长度前缀另计 4 字节。包含实际 PTY ID、内外 seq、时间戳及状态，为最长转义订阅 ID、epoch 和通知留量并复核编码长度。约 31,417 B 引号与 32,000 B 制表符、中文和窗口回读逐字节还原。T 另用 128 个高转义 ID 字节和大量 6 字节转义、中文及 emoji。首个慢读夹具未出现预期丢段，定位到传统屏幕过滤 C0，现仅在线上输出保留普通 C0 数据，ESC、OSC 与 CSI 仍独立解析，Guide 与历史过滤不变。L 让旧订阅停读至缓冲覆盖，重订过期游标收到 ResyncRequired，从保留区继续取得截断通知与真实退出码 7，重启实例 epoch 提升、旧续订触发重同步。Subscribe 本身不携带 epoch，新订阅 ID 的调用方必须检查实际事件 epoch。
- E 使用不同连接创建、退订、重新输入和终止并检查 sleep 子进程与 leader 均已消失。P 的 OSC 7501 done 提示没有退出码，OSC 133 命令提示为 17，实际正常退出码为 9。E 的信号退出为 None。工作区 PTY 按内存 64 KiB 和 256 条事件限制，行结束或 EOF 才发布已检查文本，超限整行舍弃并通知，未验证无换行提示的低延迟。历史库只保留原有只读用途，未实现重启后接管存活 shell。冻结终端请求无 worktree_id，静默期按同工作区同代保守收回，不据显示名称猜测具体树。

## 运行条件和门禁

macOS 26.6.2 (25G83) arm64，Rust 及 Cargo 1.98.1，Python 3.12.9。测试进程使用临时 HOME，短路径 UDS 在独立 /tmp 目录，Git 禁用用户和系统配置。构建及测试导出 `TMPDIR=/Volumes/HexagonBuildCache/tmp`、`RUST_TEST_THREADS=6`、`CARGO_NET_OFFLINE=true` 和指向本票测试包的 `HEX_WAVE_BROWSER`。`HEX_WAVE_BROWSER=/Volumes/HexagonBuildCache/tmp/w2a.KhMrcf/chrome-mac-arm64/Google Chrome for Testing.app`。未配置此变量时 B 只走无驱动部分，B1、B2 直接返回，H 与 X 只运行其余资源分支，以下实测配置了测试包。以下用时为 `/usr/bin/time -p` 的 real，命令按表中顺序运行。

### 首次冻结记录

以下为 `77bf878778cf864264c072166120db1c13094347` 历史结果，不计入最终连续五轮。2026-12-14 19:47:00 UTC 开始。首版 fmt、check、clippy、DAG 和全包分别为 0.40、38.99、10.93、0.49、149.13 秒，退出码均为 0。全包主目标共 300/300，包含当时 147 个 wire 及 8 个文档测试。

| 禁增量轮次 | 通过 | 退出码 | 秒 |
|---|---:|---:|---:|
| 1 | 24/24 | 0 | 27.51 |
| 2 | 19/24 | 101 | 9.38 |
| 3 | 17/24 | 101 | 13.95 |
| 4 | 24/24 | 0 | 7.25 |
| 5 | 24/24 | 0 | 6.80 |

- 第 2 和第 3 轮共同失败项为 `group_turn_continues_after_one_bot_is_cancelled`、`authenticated_services_mask_secrets_and_reconcile_late_accounting`、`concurrent_cold_start_has_bounded_initialize_budget`、`bound_agent_is_restarted_only_for_committed_generation_and_reconnect_loses_binding`、`dispatch_failure_distinguishes_timeout_eof_and_recheck`。第 3 轮另有 `interleaved_fences_flush_independently_on_switch_and_disconnect` 和 `import_failure_or_missing_extension_never_grants_a_synced_binding`。
- 七项均止于 `tests/daemon.rs::launch` 的 startup，在 UDS 可连接前，早于受测业务逻辑和 ACP 的 2,700 ms 预算。旧诊断未分开 5 秒到期和进程提前结束，不能断言当时每次都是超时。三次额外诊断均 24/24，前五个并发启动从送入密钥到可连接耗时 2.073–2.432 秒，到 run 目录首次出现耗时 2.025–2.391 秒，绝大部分花在早期启动，随后新实例可在约 20 ms 就绪。修订后测试进程对该构建产物只做一次无参数、无密钥、无环境的首次加载，强制断言其在参数校验处退出码为 1。保留 6 个测试线程与各自 UDS 启动、5 秒判据及原冷启动 Agent 断言，失败时记录 run 目录出现时刻、socket、子进程状态。未增加业务重试。

### 复核修订版记录

`9ee7c8722ff1f60b269f063c9c12b0a2bb95f6a5` 于 20:02:54 UTC 开始。fmt、check、clippy、DAG、全包用时 0.32、3.12、3.06、0.36、129.05 秒，均退出 0，全包 308/308，含 wire 154。禁增量五轮均 24/24，退出 0，依次 17.70、6.48、6.31、6.32、6.19 秒。后续浏览器异常清理修订后重新独立运行整套门禁。

### 视口修订后的启动预算反例

`6756cc4d9550bc16857d4cb07c0e84fc82f8065d` 于 20:06:56 UTC 开始。fmt、check、clippy、DAG 依次为 0.39、2.71、2.35、0.42 秒，均退出 0。全包 135.62 秒退出 101，wire 154/155，B 首次浏览器进程取样前报 ENOENT，未进入文档目标。B3 通过，实测 PID 96768 和临时 profile 消失。禁增量 5 轮均 24/24 退出 0，用时 17.82、6.36、6.20、6.19、6.20 秒。

- 首败没有逐行调用位置，未将路径错误直接等同于确定的系统故障。结合 H 的历史 ENOENT，核对桌面 `45ada421` 的 `host.rs` 对 bootstrap 使用 `wire::LIMIT` 3 秒。并行启动 6 个隔离目录下的测试 daemon，清理探针上轮自有 socket 后再计时。无包时首次出现 socket 用时 48–69 ms，带已校验的 386,508 KiB 测试包时 4.263–4.264 秒。B 增补从二次启动到鉴权及读取 epoch 的 3 秒断言，首败实测 3.22823425 秒，超桌面预算。这一对照仅证明同步预验可使服务启动超时，不能还原原失败发生时每个系统调用的耗时。
- 最终版在启动阶段固定路径并独立发起整包预验，只有首次打开会等既有任务完成，随后复核属主。空闲无 Chromium，未打开就退出也回收预验任务。未绕过摘要、打开时身份校验或设备限制。相同六实例带包为 49–58 ms，B 鉴权及读取 epoch 为 13.205791 ms，6 项浏览器专项通过。未测所有负载下的桌面首次开页时延，若刚启动即开页仍要等待剩余预验。没有修改生产超时或降低并发。

### 同版门禁命令

```sh
nice -n 15 cargo fmt -p hex-daemon -- --check
nice -n 15 cargo check --workspace --all-targets --locked
nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings
nice -n 15 python3 scripts/check-workspace-dag.py
nice -n 15 cargo test -p hex-daemon --locked -- --test-threads=6
for round in 1 2 3 4 5
do
  CARGO_INCREMENTAL=0 nice -n 15 cargo test -p hex-daemon --test daemon --locked -- --test-threads=6
done
```

### 最终源码实测

自 2026-12-14T20:11:29Z 起，源码 `9e2c19e20fc27e8e2cb29522d5760c53a507deeb`，全部在本工作区按上述顺序执行。repeat1–5 为禁增量 daemon 目标连续五轮，期间无重试或筛选。

| 命令 | 输出摘要 | 退出码 | 秒 |
|---|---|---:|---:|
| fmt | 无格式差异 | 0 | 0.51 |
| check | workspace all-targets 完成 | 0 | 2.56 |
| clippy | workspace all-targets 通过，警告 0 | 0 | 2.86 |
| dag | workspace policy OK，resolved graph OK | 0 | 0.33 |
| all | 309/309，失败 0，忽略 0 | 0 | 138.52 |
| repeat1 | 24/24，失败 0，忽略 0，过滤 0 | 0 | 18.32 |
| repeat2 | 24/24，失败 0，忽略 0，过滤 0 | 0 | 6.42 |
| repeat3 | 24/24，失败 0，忽略 0，过滤 0 | 0 | 6.20 |
| repeat4 | 24/24，失败 0，忽略 0，过滤 0 | 0 | 6.24 |
| repeat5 | 24/24，失败 0，忽略 0，过滤 0 | 0 | 6.19 |

按独立目标汇总，剔除测试内部递归启动的同名子用例。原 271 项保留，新增 38 项。对变更的 Rust 文件按同路径核对原有 test 函数名，未移除原用例。目标次序为 lib、main、auth、daemon、github、mcp、memory、platform、properties、pty、resume、scm、skills、store、subscription、upgrade、wire、doc。通过数分别为 14、0、1、24、2、15、8、7、4、10、11、15、1、11、2、21、155、8。

本次全包测试明确启用 HEX_WAVE_BROWSER。下列为实际测试输出节选，PID 仅标识对应测试执行期间的进程。B 核对受控进程组和临时 profile，B3 采到启动后首个进程时即记录，再核进程组及 profile 清空。P 和 T 的帧数包含状态或退出事件，各自从 seq 1 连续递增，实测最大 JSON 帧小于 61,440 字节，正常切片无丢失。L 的丢失值随调度变化。

```text
HEX_WAVE_BROWSER authenticated boot 9.546667ms
dense PTY max=61360 frames=5 bytes=31426
pty max=60600 frames=8 bytes=63435
slow PTY seq=9 reported loss=81002
HEX_WAVE_BROWSER opened pids=[5591, 5612, 5613, 5617, 5618, 5628, 5629, 5633, 5635, 5636] profiles=1
HEX_WAVE_BROWSER explicit close pids=[5591, 5612, 5613, 5617, 5618, 5628, 5629, 5633, 5635, 5636] profiles=0
HEX_WAVE_BROWSER UPDATE failed pids=[5835] reaped, profiles=0
HEX_WAVE_BROWSER before EOF gap pids=[5655, 5667, 5668, 5670, 5674, 5675, 5677, 5679, 5680]
HEX_WAVE_BROWSER closed pids=[5655, 5667, 5668, 5670, 5674, 5675, 5677, 5679, 5680] profiles=0
```

### D08、清理和范围

- 仅本工作区使用已忽略的 `.cargo/config.toml`。目标目录 `/Volumes/HexagonBuildCache/targets/w15-w2a-daemon-wire`，wrapper `/Users/andyzheng/.local/bin/sccache`，jobs 5。强制 `SCCACHE_DIR=/Volumes/HexagonBuildCache/sccache`、`SCCACHE_CACHE_SIZE=30G`、`SCCACHE_SERVER_UDS=/Volumes/HexagonBuildCache/tmp/hex-sccache.sock`。保留配置、正常构建产物和共享服务。
- 构建前及最终门禁后，原 HOME 的 Library/Caches/Mozilla.sccache 均为 2,996 KiB、12 个文件。按 inode、字节数、mtime 逐文件排序后计算 SHA-256，两次均为 `184e154e09a00696dc93f77684b4bcf326061fa076c7c5e8cfeafe879db30804`。观察到的本机缓存增量为零。
- 只清理本票专属临时目录及隔离 HOME、下载归档、解包和日志。核对本票专属目标与临时路径没有在运行的子进程。全包、五轮和专项分别检验退出与回收，不将此结论外推至用户系统所有进程或其他工作区。
- 基点为当前本地分支祖先，git diff --check 通过。相对基点的全部文件为下列 43 项，包含此独立报告。配置未跟踪。

```text
crates/hex-daemon/W15-W2A-DAEMON-WIRE.md
crates/hex-daemon/src/auth/mod.rs
crates/hex-daemon/src/auth/workspace.rs
crates/hex-daemon/src/mcp/mod.rs
crates/hex-daemon/src/mcp/stdio.rs
crates/hex-daemon/src/memory/mod.rs
crates/hex-daemon/src/platform/process.rs
crates/hex-daemon/src/pty/decode.rs
crates/hex-daemon/src/pty/mod.rs
crates/hex-daemon/src/scm/github.rs
crates/hex-daemon/src/scm/hooks.rs
crates/hex-daemon/src/scm/mod.rs
crates/hex-daemon/src/scm/reclaim.rs
crates/hex-daemon/src/store/mod.rs
crates/hex-daemon/src/transport/mod.rs
crates/hex-daemon/src/transport/wire/browser.rs
crates/hex-daemon/src/transport/wire/compose/generator/races.rs
crates/hex-daemon/src/transport/wire/github.rs
crates/hex-daemon/src/transport/wire/mod.rs
crates/hex-daemon/src/transport/wire/multiplexer.rs
crates/hex-daemon/src/transport/wire/recovery.rs
crates/hex-daemon/src/transport/wire/resources.rs
crates/hex-daemon/src/transport/wire/skills.rs
crates/hex-daemon/src/transport/wire/streams.rs
crates/hex-daemon/src/transport/wire/terminal.rs
crates/hex-daemon/src/transport/wire/turns/live/tool.rs
crates/hex-daemon/src/transport/wire/turns/mod.rs
crates/hex-daemon/src/transport/wire/worktrees.rs
crates/hex-daemon/src/upgrade/mod.rs
crates/hex-daemon/src/upgrade/resume.rs
crates/hex-daemon/tests/daemon.rs
crates/hex-daemon/tests/fixture/agent.rs
crates/hex-daemon/tests/mcp.rs
crates/hex-daemon/tests/memory.rs
crates/hex-daemon/tests/pty.rs
crates/hex-daemon/tests/scm.rs
crates/hex-daemon/tests/upgrade.rs
crates/hex-daemon/tests/wire.rs
crates/hex-daemon/tests/wire/bindings.rs
crates/hex-daemon/tests/wire/cancel.rs
crates/hex-daemon/tests/wire/live.rs
crates/hex-daemon/tests/wire/native.rs
crates/hex-daemon/tests/wire/wave.rs
```
