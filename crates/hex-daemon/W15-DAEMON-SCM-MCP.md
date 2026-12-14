# W15-DAEMON-SCM-MCP 实现与复核记录

本轮最终源码为 `401ad4b4b8f3f8e26a8e1b60e37315b4322df368`。请先看下方[追加修订](#三方静查后的追加修订)、[最终门禁](#最终源码门禁与复跑)和[文件清单](#交付范围和清理)。前半部分保留初版实测记录。

## 初版存档

本地分支 `w15/daemon-scm-mcp`，起点 `9abb030976f44ef00a884c11b4abcb8c76e425b7`，冻结源码 `d793333cf39b2c37a20ddc952fb95ba3b13a2d67`。证据提交只增加本文件。未改协议、UI、根清单、锁文件、其他 crate 或共享 Git 配置。没有推送或合并。

## 范围与判断依据

本票对照 Z0-ARCH v1.2 §3 的 1、2、4、5、6，架构师补充 msg_1643f42cca41，`.progress/contracts/arch.md`、`.progress/decisions.md` D19–D21、`.progress/INDEX.md` W1W-SCOPE-DAEMON / W15-CORE 以及基线 `hex-core` 领域测试。下表第二列来自 W1R 的 `w1r-parity-2026-12-14/MATRIX.md`，属于既有调研。本票没有重测竞品。

| 痛点 | 调研依据 | 本票取舍与代价 |
|---|---|---|
| PR 刷新挤占交互额度，跨账号复用错误响应 | 1.1–1.2 记录 Orca 通过 gh 发请求、条件再验证及合并轮询，T3 使用原生 HTTP | 以 AccountScope 分隔请求、缓存和额度，按请求串行更新预算。HTTP 适配器需自行按作用域隔离连接与鉴权 |
| 共享分支互踩、删大目录阻塞、误删未保存修改 | 2.1–2.4 记录 T3 checkout guard 和异步删除，Orca 的锁与活性核查 | 先用双层租约和精确授权排除冲突，改名后异步清理。当前写入准入较保守，跨仓库并行写也可能被拒。保留 Git 管理归档会占用空间 |
| 每个会话重复启动同一服务，工具正文占用上下文 | 4.4、8.1 记录 Skills 扫描开销及原设备 16 路 Agent、MCP 共 8.07 GB 的一次现场样本 | SQLite 摘要索引、按身份复用和空闲退出可减少重复启动。RSS 与实际工作负载相关，本票没有测内存节省比例 |
| 迁移半完成、恢复重复副作用 | D21 和 W1W 的事件、回执及草稿契约 | 本地启动多一次版本探测。迁移要完整读取、复制和校验文件。对未知结果优先人工核对，可能暂停原本可以继续的工作 |

审批、租约和回执由确定性代码复核。模型无法从对话判断用户刚刚撤权、目录已被替换或外部动作是否已经落地。工具说明、Git 状态和 Skill 正文都是不可信输入。稳定的名称、短描述、schema 摘要可按字典序供 L0 使用，变动的工作区记忆由 L1 版本化，时间线只追加，临时状态和本轮选定内容按预算展开。发现不触发执行，提示内容不能签发权限。

## 从基线到运行时

* 原入口 `main.rs → transport::serve_configured` 从私管道拿应用证明，检查 0700 根与 daemon.lock，发布 UDS。现先经 `upgrade::locked → Store::start → Actor::open`，Wire 初始化与遥测打开成功后才允许提交。检查点和未完成改名在监听前处理。独立 Store 使用同一启动路径和文件锁。最终 writer 退出才解锁。
* W1W 的 `auth/workspace.rs` 保留绑定代际和精确目录指纹，`memory::WorkspaceScope::resolve` 仍按规范化 common-dir 做哈希。`store::actor` 串行化 BEGIN IMMEDIATE，`effects`、`canonical_events`、`attempts`、原生 Fence 与 Wire 投影分别保留原身份。没有从会话历史推断目录许可。
* 原有 `wire::boot` 的 sessions、turns、compose、streams 恢复继续运行。已就绪草稿、历史时间线与回执保留，生成中失去驱动的草稿按原策略失败，未完成的离线 turn 不重发，未知写保持暂停。`platform::RunRef` 仍负责子进程组所有权核查与等待。MCP 只额外取出专用 stdio。
* 运行时 Rust 接口供受信宿主调用。没有对冻结 RPC 或 AgentHostPort 添加方法，未在启动时扫描用户 Skills、启动外部服务、打开真实账号或发起推送。

## 验收映射

### A1 工作树

`src/scm/{mod,reclaim}.rs`、`src/auth/workspace.rs`、`src/store/mod.rs` 和 `src/transport/wire/{mod,turns/mod}.rs`。由 `Store::worktrees(&gate,&session)` 取得本机入口，`select` 代表宿主的明确目录选择。主树和外部创建的 linked tree 都按 SharedCheckout 处理。只有本库记录目录、管理目录、分支、HEAD 的对象可进入回收。新目录必须再次明确选择。公共记忆键是 `git-<sha256(realpath(git-common-dir))>`，执行复核 subject、连接代际、绑定代际与精确目录。

`create/list/switch/turn/check_mutation/reclaim/lifecycle` 使用 WorktreeSpec、ActiveTurnGuard、WorktreeLeaseManager 及 WorktreeStateMachine。核心 tombstone 预检查会询问能否取得删除租约，所以在同一互斥区内先检查，再取 WorkspaceDelete，避免把自己的租约当成冲突。实际改名和 Git 注册迁移结束才发布历史。Wire 新消息、原生 begin 与解绑也参与准入。变基、回滚只提供防撞判定，未执行实际变基或重置。

四项 ReclaimPrecheck 来自受信宿主，额外核查已登记 turn、未决写、清理栅栏、待批、HEAD、锁、dirty、untracked、ignored、符号链接和管理目录。未实现任意外部进程句柄普查。调用方须提供其掌握的活跃进程与未保存审批。Git 子命令使用清空的环境和受限配置，涉及配置型 hook 或外部过滤器的内建写操作保守拒绝。

先写 SQLite 日志，再同卷改名到 data_root/trash/worktrees；不同设备改用父目录的同 UID、0700、Git 工作树外的 .hex-trash。EXDEV 返回 CrossVolumeRenameBlocked。只移动本工作树的 Git 管理目录到 common-dir/hex-retired，保留分支、reflog 和私有内容。第二步失败尝试恢复，无法判明时保留资产。开机检查 pending，第一步后中断可恢复原路径。已发布条目按旧 ID 查询，路径可立即复用。后台独立线程每 5 秒至多取一项，删除前复核路径、dev、ino，替换件隔离。节流降低清理优先级，没有修改 daemon 的 OS nice。单棵目录的递归耗时无硬上限。外部工具绕开本服务的并发改写仍有文件系统竞态。

`tests/scm.rs` 使用临时真实 Git 仓库、进程中止与屏障，覆盖原路径与原分支先复用、并发拒绝、活跃共享树、外部 checkout、HEAD 移动、脏文件、EXDEV 及同卷暂存分支、重启和替换件。跨卷通过故障接口模拟，没有改动挂载。固定种子 `0x1515_2026_1214` 运行 10 个活性和授权样本。既有 Wire 的 `shared_worktree_memory_tombstone_and_redaction` 验证共享记忆。

### A2 Hook

`src/scm/hooks.rs`、`src/auth/mod.rs` 与 `tests/scm.rs`。Worktrees::hooks 对 Push 或 Setup 生成一次性计划，扫描 Git 实际使用的隔离配置及 includes、common hooks 和 hooksPath、pre-push、reference-transaction、post-checkout、hook.* 与显式 setup 文件。拒绝不透明 shell 片段、不可读对象与链接。审批绑定有效配置、HEAD、目录、目标和文件身份。pending() 只给摘要和受限预览。AuthGate::approve_hooks 从本机人类入口取得并消费核心 Authorized 许可，30 秒有效。Worktrees::execute 重扫、核验后才调用注入器。无钩子或显式禁用强制传递独立的 -c core.hooksPath=/dev/null，禁用配置钩子并省略 setup。

测试实际改写内容、原内容换 inode、新增文件、配置和目标改变、撤权、禁用及拒绝，未调用 git push，未执行测试脚本。受信执行适配器仍须使用同一环境、逐项应用配置并立即消费核验过的字节。外部 Git 再次按路径打开 hook 的最后时间窗未做内核级封闭。真实用户手势、远端写入及结果确认留给宿主。

### A3 GitHub

`src/scm/github.rs` 和 `tests/github.rs`。异步 SourceControlProvider::fetch 和 GitHub::checks 处理 REST 分页、Enterprise 路径、GraphQL PR/Issue 合查、ETag 及 If-None-Match。304 要求匹配缓存，不本地扣额。10% 等值按核心放行，低于时拒后台，交互在额度为零时也会被拒。区分 Quota、Status、Graphql、Malformed 与传输错误。CheckRun 按核心维度择优，保留没有替代的新近取消项。缺 workflow 时用 suite 或 run 身份保守区分，可能少合并。

本地 TcpListener / TcpStream 测试适配器实际往返 HTTP 文本，验证路径、请求头、缓存、无缓存 304、403、账号与 host 隔离。未用 gh、真实令牌或公网。正式 Http::send 仍需实现 TLS、HTTP/2、凭据末跳、重定向策略、超时和连接池隔离，未验证服务端账单或生产吞吐。

### B1 MCP

`src/mcp/{mod,stdio}.rs`、`src/platform/process.rs`、`tests/mcp.rs`。Store::mcp 共享同一 daemon 的 Hub。启动参数指纹、workspace_scope、主体、代际、有效 D2 层级和不透明 SecretRef 绑定 ID 共同派生键。首次 cache 由受信宿主提供已知目录，tools 只读 SQLite 的名称、描述、schema 摘要与最低层级，按名排序和权限过滤。缓存不包含执行命令与凭据。只在相同身份下跨 Store 重开复用索引，新连接若更换 subject 或凭据绑定须重新登记。没有实现无凭据跨身份复用或自动向真实服务器发现工具。

首次 call 触发 McpServerFsm 和真实 stdio 进程。初始化握手后再发 tools/call，用 JSON-RPC ID 关联乱序结果，限制每进程 16 个在途请求、全局默认 8 进程、单请求 15 秒、帧上限与有界队列。每秒采样，空闲满 300000 ms 退出，RSS 超过上限触发强制隔离，冷却 30000 ms。会话撤销、轮换或消失也触发回收。启动末跳验证 SecretRef，解析器由宿主注入，输出逐字段过 SecretRedactor 和合成 canary。错误正文拒绝、stderr 丢弃。测试没有接系统 Keychain。该适配器要求可信的可执行路径与配置，未提供任意恶意进程的系统级沙箱、变形编码秘密检测或对脱组后代进程的全面约束。

受控 Python stdio 子进程收齐 16 个请求后逆序回应，16 个结果同 PID。进程内屏障证明第 17 路拒绝且在途请求跨 5 分钟不被切断。虚拟时钟 299999/300000 ms，真实 /bin/ps RSS 样本 **14,434,304 bytes**，另注入上限加一触发熔断。测试覆盖冷索引重开、全局上限设为 2、主体与凭据隔离、退出与轮换、崩溃和合成值回显拒绝。这是一个夹具进程的一次采样，没有据此推算总内存收益。

### B2 Skills

`src/skills/mod.rs` 和 `tests/skills.rs`。Catalog::new 校验本机代际，mount 注册可信目录和 SkillScope，discover 只给 SkillManifest、SlashCommandSpec、HookSpec。支持 `<root>/<name>/SKILL.md` 的严格标量头，必填 name、description，可选 slash 和 hook。只读合成的 UTF-8 文件，限制 64 KiB、256 项，拒绝异常权限、硬链接、符号链接、重名字段及未知语法。bind 按名称、内容哈希、SkillBindingTarget 建立显式绑定，inject 在指定 SkillResolutionContext 重扫并用核心 resolver 核验后才返回正文。相同 target 的同名绑定后者替代前者，明确 Bot 禁用或失效会抑制低层回落。测试覆盖三级同名来源、其他 Bot、同 mtime 同大小覆盖、删除、失效与撤权。按访问刷新，绑定留在宿主对象生命周期内。未运行用户 Skills 或提供完整 YAML、常驻 FS watcher、自动执行 Slash/Hook 的能力。

### C1 D21 本地数据升级

`src/upgrade/mod.rs`、`src/store/{actor,mod}.rs`、`src/transport/mod.rs`、`tests/upgrade.rs`。宿主参数仍是 run 目录，若末级为 run，data_root 取其父级，生产布局对应 ~/.hexagon/v2。已有 db/main.sqlite 可直接打开，同时存在 run/main.sqlite 则拒绝歧义。初版默认新库沿用 run 位置。修订后新装固定为 db/main.sqlite 与 db/telemetry.sqlite。旧装已有 run 数据原位使用，两处同时有文件则拒绝。单独传普通目录时该目录就是测试根。telemetry.sqlite 独立于快照和回滚组。

1. 独占 daemon.lock，拒绝异常文件身份、未来 user_version、protocol_version、min_daemon_semver 与 app_format_epoch。只读探测无 sidecar 主库；有 sidecar 时在私有副本上探测，防 SQLite 初始化原 SHM。已有合法空头、v0、W1W v1 或缺 schema_meta 先快照。新文件无需备份空数据。版本头为 user_version 2、HXDB、单行 schema_meta，增量迁移与 resume_checkpoints 在同一 IMMEDIATE 事务内。
2. 合计 main、现存 WAL 和 SHM 的实际字节，checked_add 与核心 SnapshotPrecheck 的 u128 整数上取整算法校验 2.5 倍。私有临时目录分块复制、分别复读原件和副本，验证摘要和 manifest.json 后同步文件及目录、原子发布。使用核心验证证明。当前接的是本地数据 trial；未伪造 UpgradeFsm 的 DownloadVerified 事件。签名二进制、下载、切换旧进程和 Launcher 的完整 UpgradeFsm 驱动仍归后续宿主。
3. run/upgrade-state.json 使用 schema_version=1。TrialBoot 对应 TrialPrepared，记录 candidate_ver、from_ver、snapshot_dir、manifest_sha256。SQLite 检查、Wire 初始化和遥测健康检查通过才发布 Committed，随后恢复待办并允许服务。未完成的 trial 启动前检查清单自身和所有文件，再安全暂存，先处理 sidecar 并移除快照中没有的污染文件，最后替换主库。中断后再做全组恢复，成功写 Idle 和 last_outcome.RolledBack，拒绝同一故障版本再次试迁移。校验失败拒启，保留原组。已提交之后发生的外部服务故障不降级覆盖新写入。

真实进程测试覆盖有效事务仅在 WAL、发布后及提交后中止、Prepared/Migrated/Restoring 中止、二次启动、manifest 或数据损坏、未来版本、低空间与精确临界、健康检查故障无 socket、新旧路径与重复启动。未做物理断电、实际填盘、跨设备挂载或绕过 daemon.lock 的外部 SQLite 写入。发布前后硬中止可能遗留私有暂存或未引用快照，未自动清除取证副本。

### C2 恢复与原有数据

`src/upgrade/resume.rs`、`src/store/mod.rs`、`tests/resume.rs` 和 `tests/upgrade.rs`。resume_checkpoints 同时承载 outbox 和完成回执，命令 UUIDv7 全局唯一，业务幂等键为 turn + action。intent 与未知效果同事务，receipt 与确认同事务，cancel 同步更新。既有未知效果导入待核对。启动把持久字段还原为 ResumeCheckpoint，交由 RecoveryReducer 决定，复核 Fence、授权路径、原 scope 与 generation。先提交尝试次数，再派发，只允许 queue_note 的本地幂等会话事件，追加事件和完成回执同事务。审批等待与未知外部写可由 recovery 查看，取消和终态不复活。无自动重启 CLI、重放 MCP 外部请求或重新提交推送。

进程在派发前连续退出 3 次，再启动保持 Halted。真实 daemon 由客户端 Since 读到唯一恢复事件。其他回归覆盖同 action 不同 turn、重启去重、未授权工作区、待批、未知写与取消零重放。`0x1500_2026_1214` 固定 24 组并发提交、取消、未知效果与重复启动组合。原有 Wire 的草稿确认、cancel、uncertain fixture 和重启重放测试继续执行。

## 协议与 UI 接入边界

| 入口 | 受信宿主职责 | 后续桥接 |
|---|---|---|
| Worktrees、HookPlan | 本机选择器确认目录和创建目标，用同一 session 与代际；仅人类确认摘要后调用 approve_hooks | DTO 传不透明 worktree_id、scope、生命周期、摘要和错误，禁止透传绝对路径。Denied、CrossVolumeRenameBlocked、OutcomeUnknown 分开提示 |
| GitHub | 按 AccountScope 绑定原生 HTTP 传输与认证上下文 | 区分主动刷新与后台轮询，PR、Issue、CheckRun 采用分页 DTO，保留状态码与重置时间 |
| Store::mcp、Catalog | 宿主可信配置指定 executable、workspace、policy、SecretRef 与 skill roots。模型只能选择已授权工具或引用指定技能 | AgentHostPort / ToolPort 尚无本票专用桥。后续以真实 TurnDispatch、permit、命令账本和取消令牌接入，避免把 cache、bind 或 approve 暴露给模型 |
| upgrade 与恢复 | 在开放 UDS 前处理 trial 和恢复。保留现有 Session、Draft、ActionId、attempt/epoch 与回执关联 | 新 UI 需增加检查点状态与人工核对入口，区分 Review、Halted、Cancelled、Completed。时间计数按 SafeU64，对外隐藏快照与文件路径 |

## 红灯、诊断与修复

各纵切先走 `nice -n 15 cargo test -p hex-daemon --locked --test <目标>`。基线 upgrade 在旧库缺失 upgrade-state.json 时返回 NotFound。resume、scm、github、skills、mcp 各自在未实现公开入口时编译红灯（E0432 / E0599）。编译红灯只证明缺少接口。以下行为红灯和故障注入用于核对具体约束，未改原有测试、断言或超时。

| 目标 | 首败或复现证据 | 改动后 |
|---|---|---|
| 全套首次运行，退出 101 | properties 的 virtual_group_schedule_keeps_receipts_bills_and_visible_heads_separate，最小输入 [(0,0),(0,0)]，3 过 1 败。单测复跑同败，新增双 turn 复现 SQLite 1555 UNIQUE constraint failed: resume_checkpoints.command | 5dfb77e2 拆开命令 ID 和 turn 内 action，原属性 4/4、双 turn 回执独立 |
| Wire 激活 | 故障 wire_epoch 导致 daemon 退出，但状态没有 RolledBack | e624feb5 把 Wire 健康检查纳入试迁移，真实进程无 socket 且恢复旧头 |
| 会话代际 | SCM 属性缩到 bit=0、count=1，轮换后旧 checkout 仍能 list | 6da1191d 加入本机代际和新消息准入围栏 |
| 两次 rename 之间中止 | 进程退出 72，重启后 path.is_dir() 失败 | 8f1cc996 验证恢复日志、原目录和管理目录，实际中止回归通过 |
| SCM 并行复跑 | rename_failure_releases_leases_and_reap_rejects_replacement 一次 Denied，单独重跑通过；加位置后 4 轮中 1 轮 reopen Denied，另 3 轮通过。取锁错误单独分类后的 5 轮未复现，底层原因没有确定 | 最后一个持锁对象显式 unlock，避免仅靠最后一个描述符关闭。随后 SCM 6 项 5 轮全过，耗时 5.13 / 4.57 / 4.53 / 4.45 / 4.32 秒。最终扩至 8 项再全过，保留间歇性风险 |
| MCP 撤权 | 轮换后主动采样仍见原 PID | 897cc3ba 将会话代际的弱引用绑定到进程，保留另一身份 |
| 旧库边界 | 已初始化空 SQLite 头被当作不合法布局，低空间未返回 Exhausted。无 last_outcome 的 Idle 被拒 | aee42ec8、d793333c 区分空头、全新文件、Idle 和回滚隔离，精确 2.5 倍与少 1 字节分别通过和拒绝 |
| Push 范围 | 仅换 remote.origin.url 仍能进入测试执行器 | c8dc0fc0 绑定配置与 HEAD，换目标和 setup 换包均拒绝 |
| DAG 环境 | 首次退出 1，0.07 秒，系统 Python 3.9.6 缺 tomllib | 仅该进程 PATH 选已有 Python 3.12.9，未安装包或改脚本，退出 0 |

## 初版冻结门禁

在上述同一源码 SHA 上，原有 **139** 项和新增 **29** 项共 **168** 项通过。按输出逐个计数，含 8 个编译失败文档用例。所有最终轮次 0 failed、0 ignored。五轮只跑 daemon 集成目标，没有混入全量结果。墙钟来自 /usr/bin/time -p，含编译与 Cargo 开销。

| 检查 | 结果 | 墙钟秒 | 退出码 |
|---|---|---:|---:|
| 定向格式 | 通过 | 0.19 | 0 |
| DAG | workspace policy OK / resolved graph OK | 0.35 | 0 |
| workspace check | 通过 | 7.49 | 0 |
| workspace Clippy，warnings 拒绝 | 通过 | 2.20 | 0 |
| hex-daemon 全量 | 168/168 | 85.39 | 0 |
| daemon 第 1 轮 | 24/24 | 18.10 | 0 |
| daemon 第 2 轮 | 24/24 | 5.35 | 0 |
| daemon 第 3 轮 | 24/24 | 5.13 | 0 |
| daemon 第 4 轮 | 24/24 | 5.12 | 0 |
| daemon 第 5 轮 | 24/24 | 5.13 | 0 |

全套测试输出顺序为 lib、main、auth、daemon、github、mcp、memory、platform、properties、resume、scm、skills、store、upgrade、wire、doc-tests。以下摘录保留各轮完成行与结果行。

```text
[fmt]
real 0.19
[dag]
workspace policy OK
resolved graph OK
real 0.35
[check]
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 7.45s
real 7.49
[clippy]
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 2.13s
real 2.20
[suite]
    Finished `test` profile [unoptimized + debuginfo] target(s) in 11.46s
test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.14s
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.28s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
MCP sample 14434304 bytes
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.68s
test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.82s
test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.48s
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.97s
test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.22s
test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 4.77s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
test result: ok. 11 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.73s
test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.62s
test result: ok. 72 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 35.57s
test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.18s
real 85.39
[retry1]
    Finished `test` profile [unoptimized + debuginfo] target(s) in 12.05s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.27s
real 18.10
[retry2]
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.17s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.13s
real 5.35
[retry3]
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.09s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.00s
real 5.13
[retry4]
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.09s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 4.99s
real 5.12
[retry5]
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.09s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.01s
real 5.13
```

## 复跑

从本工作区根执行。Rust 1.98.1、Apple Git 2.54.0、macOS，已忽略的 .cargo/config.toml 使用 D08 专属 target `/Volumes/HexagonBuildCache/targets/w15-daemon-scm-mcp`、sccache、5 jobs，缓存与 socket 在外盘。外盘不可用即停止。使用既有 Rust 工具链及只读离线依赖来源，专属 HOME，未修改共享服务。原有部分短 UDS 测试在 /tmp 建立隔离夹具。测试子进程与临时目录由夹具回收。工作区、被忽略的 D08 配置、外盘目标及共享缓存保留。

```sh
set -e
export TMPDIR=/Volumes/HexagonBuildCache/tmp RUST_TEST_THREADS=6
test -d "$TMPDIR"
export CARGO_HOME="$HOME/.cargo" RUSTUP_HOME="$HOME/.rustup"
export CARGO_NET_OFFLINE=true GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export PYTHONDONTWRITEBYTECODE=1
scratch=$(mktemp -d "$TMPDIR/w15-replay.XXXXXX")
export HOME="$scratch/home"
mkdir -p "$HOME"
nice -n 15 cargo fmt -p hex-daemon -- --check
PATH="/Users/andyzheng/miniconda3/bin:$PATH" nice -n 15 python3 scripts/check-workspace-dag.py
nice -n 15 cargo check --workspace --all-targets --locked
nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings
nice -n 15 cargo test -p hex-daemon --locked -- --test-threads=6
export CARGO_INCREMENTAL=0
for round in 1 2 3 4 5
do
    /usr/bin/time -p nice -n 15 cargo test -p hex-daemon --test daemon --locked -- --test-threads=6
done
git diff --check 9abb030976f44ef00a884c11b4abcb8c76e425b7..HEAD
git diff --name-only 9abb030976f44ef00a884c11b4abcb8c76e425b7..HEAD
git status --short
git check-ignore -v .cargo/config.toml
```

## 初版文件清单

相对指定基线共 25 个文件，含本报告。源码阶段 diff --check 无输出，工作区清洁。未改已有测试文件或扩展 workspace 依赖。独立复核由协调方安排。

```text
crates/hex-daemon/W15-DAEMON-SCM-MCP.md
crates/hex-daemon/src/auth/mod.rs
crates/hex-daemon/src/auth/workspace.rs
crates/hex-daemon/src/lib.rs
crates/hex-daemon/src/mcp/mod.rs
crates/hex-daemon/src/mcp/stdio.rs
crates/hex-daemon/src/platform/process.rs
crates/hex-daemon/src/scm/github.rs
crates/hex-daemon/src/scm/hooks.rs
crates/hex-daemon/src/scm/mod.rs
crates/hex-daemon/src/scm/reclaim.rs
crates/hex-daemon/src/skills/mod.rs
crates/hex-daemon/src/store/actor.rs
crates/hex-daemon/src/store/mod.rs
crates/hex-daemon/src/transport/mod.rs
crates/hex-daemon/src/transport/wire/mod.rs
crates/hex-daemon/src/transport/wire/turns/mod.rs
crates/hex-daemon/src/upgrade/mod.rs
crates/hex-daemon/src/upgrade/resume.rs
crates/hex-daemon/tests/github.rs
crates/hex-daemon/tests/mcp.rs
crates/hex-daemon/tests/resume.rs
crates/hex-daemon/tests/scm.rs
crates/hex-daemon/tests/skills.rs
crates/hex-daemon/tests/upgrade.rs
```

## 三方静查后的追加修订

从 `d44506ad25d63c1c7ca098dc15290f84bccb4557` 保留历史追加提交。本节取代上轮关于默认数据库目录、离线健康门、检查点受理、共享 checkout 身份和 MCP 跨连接复用的描述。原报告与原门禁记录保留作历史对照。

本轮冻结源码 `401ad4b4b8f3f8e26a8e1b60e37315b4322df368`。对照原始基线 `9abb030976f44ef00a884c11b4abcb8c76e425b7`，修改均在 `crates/hex-daemon/`。本轮证据单独提交。未改共享分支、Cargo 清单、锁、依赖、协议、UI、其他 crate、用户配置或 D08 配置。

### 启动与布局

- `6c8861c4` 统一 `Store::open → upgrade::open` 和 `transport::serve_configured` 的 `upgrade::locked` 入口，去掉空激活回调。SQLite writer 持有 `Lease`，排空任务、join 后显式 unlock。工作区仍以 run 目录启动。生产根取 run 的父目录。新装主库和遥测同在 `db/`，W1W 已有 run 数据继续原位使用，普通独立测试目录继续支持。检查主库、遥测及各自 WAL/SHM，跨两处同时有文件直接拒绝，不选较新者，不合并。主库单独快照，遥测独立打开。原 139 项中的 `tests/daemon.rs` 三处、`tests/wire.rs` 两处和 `tests/wire/bindings.rs` 一处只更新新装故障注入文件地址，保留业务断言和时限。其后 `4ad74bdf` 另加强合成金库测试的监听就绪检查。
- `aec1cfd9` 区分“必须存在原库”和“本候选已提交”。同版本回滚隔离，其他候选通过健康门后重写 Committed。拒绝直接对 db/ 另取锁以及经末端 run 软链分叉。主库与遥测的布局探测仅读文件元数据，避免遥测探测顺手关闭主库的文件描述符。
- `src/transport/wire/{mod,catalog,compose,turns/mod}.rs` 把表准备、Active / Draft / Choice 解码和 SQL 验证与业务变更拆开。迁移或已有库待首次确认候选时，SQLite `VACUUM INTO` 在 0700 临时目录生成一致副本，在副本上执行同一个 Wire SQL 事务，覆盖运行期触发器失败。副本不带外部派发。除主库快照外会有额外临时 I/O，空间不足时拒绝开放。遥测打开也在提交前。SQLite 主库迁移仍按真实主库、WAL、SHM 合计字节的整数 2.5 倍预检。
- 生产库只有在 `Committed` 持久化后才执行 `wire::recover`。预置目录、清理旧速率、终止遗留普通 Wire Turn、为生成中草稿记录失败、清理选择和推进 epoch 在同一事务内。保留未知外部效果和已经可用的草稿，依原有 session、timeline、draft 和 stream 记录重建视图。随后修复记忆投影、核对 Git 暂存和恢复本地待办，最后才开放 socket。提交后恢复失败不再拿旧快照覆盖新数据，重启重试未完成阶段。健康门覆盖 SQLite 与 Wire 激活，未把监听、后续 OS 服务的可用性当作已验证。

### 命令、恢复与作用域

- `846400c8` 修改 `src/{store/mod,auth/workspace,upgrade/resume}.rs`。真实私有 P1 `Delta → Batches::flush` 所在批处理路径调用 `Store::append → append_once`。每次受理在一个 BEGIN IMMEDIATE 内写 canonical_events、command_heads、resume_checkpoints、command_receipts 和 outbox_effects。会话消息的安全待办是维护 message_index 游标，可用 `indexed_messages(session, after)` 读每页最多 256 项。队列忙、进程中断或索引事务失败留待启动重试。接受回执给出原 seq，完成状态由检查点及其完成回执单独记录。
- 宿主可直接用 `append_once(Fence, ActionId, body)`，同一 Turn、有效 Fence、原键和相同内容重取原序号，改内容或跨用途拒绝。同 ActionId 跨 Turn 独立。已有 P1 批次只有连接内 ordinal，未新增客户端跨重连幂等字段。普通 append 每批分配新键。另一个本地任务 `queue_note` 受理只发无正文的 note_queued，重启获准才追加 note 并同事务写完成回执。重复排队拒绝，原有检查点也可恢复。intent / receipt 保持与 effects 同事务，既有未知外部写不转为本地任务。
- `RecoveryReducer` 再加 SQLite 全 Turn 阻断检查，先排待批和后排待批都阻断同 Turn 的本地续办。撤权触发原生取消栅栏并标 Review，用户取消保持 Cancelled。检查点绑定原 session、bot、turn、attempt、epoch、backend、scope、generation 和目录。绑定路径沿用 P1 的 daemon cwd，离开 SQLite writer 重新运行隔离 Git 发现，按 canonical git-common-dir 重算 scope，同时校验 dev、ino、路径摘要。领取和派发前各复核一次，领取单独提交次数，领取后漂移标 Review，已花费的尝试保留。三次领取遇进程中止后下次启动 Halted。未知外部写、待批、漂移不自动执行，用户取消和已完成不复活。
- 需核对的 `Review`、`Halted`、`Cancelled`、`Completed` 和 `Queued` 由 `Store::recovery(Fence, ActionId)` 返回。状态查询、人工审批处理和展示仍需宿主或未来协议接入。没有重发外部写、恢复 CLI 进程、隐式替用户审批或自动执行真实 MCP 请求。

### SCM 与 GitHub

- `caef5c16` 修改 `src/scm/{mod,reclaim,github}.rs`。共享树按真实目录身份持久化 shared_checkouts，受管树仍取 managed_worktrees。每次操作核对原授权、实物、记录的 ID 和种类。显式 TurnStart 与 GitMutate 是两个核心槽，核心 ActiveTurnGuard 只硬拒共享树。daemon 在同一临界区检查实际活跃计数，并通过 admission 和持久的原生 Turn / Wire 会话阻断活跃树的破坏性操作。旧新句柄互斥。真实切分支仅在临时仓库执行，变基与回滚只验证 `check_mutation` 拒绝与释放。
- 跨卷受控暂存区含 .git、权限不符或不能验证时返回 `CrossVolumeRenameBlocked`。改名前再验父目录、目标设备、目录身份和目标缺失。失败不记录成功、不原地删，原树与分支、登记及两层租约可继续使用。跨卷由故障接口模拟，未改挂载。对不受本进程控制的并发文件系统替换，路径校验到 syscall 之间仍有时间窗。
- GitHub checks 跨页收集后，若同 pipeline、event、name、attempt 内有缺失时间，就给该组相同时间等级，让核心按 run_id 破平局。时间完整的其他组仍按时间优先，保留更高 attempt 和最新取消项。测试包括真实 loopback HTTP 和内存顺逆序 JSON。未连接公网，生产 TLS 与凭据适配仍由宿主负责。

### MCP 接入及边界

- `5542800c` 涉及 `src/auth/{mod,workspace}.rs` 与 `src/mcp/{mod,stdio}.rs`。默认 `Store::mcp(gate, connection, server)` 维持单连接私有隔离。受信宿主对无凭据、适合共享的服务显式选 `Store::shared_mcp(gate, connection, business_session_id, server)`。要求同一个 AuthGate 或其 clone 的本地应用证明、同一可执行配置、同一 scope、相容实际目录授权和相同有效 D2 上限。受绑定会话须通过原生 cwd 身份核对，键额外包含目录授权代际与目录身份。两条已验证连接、两个持久业务会话能复用一个 PID。单独撤销一方不影响另一方。不同 AuthGate 即使使用相同合成证明材料仍隔离，remote 拒绝。共享入口拒绝 Credential，私有入口按不透明绑定 ID 和连接代际隔离。应用主体仅稳定于一次 AuthGate 生命周期，不推定跨启动或不同 launcher 的身份等价。宿主提供的默认私有 Server.workspace 仍是可信配置，不从模型输入获取权限。
- 全池锁只用于登记、配额和读取快照。每键串行启动，Starting 即占全局容量，进程回收结束后才释放。后台线程在锁外采样，按进程代次回填，停机和 join 也在锁外。解析器最多等 5 秒，返回后核对连接代次、索引版本、授权和程序文件身份再 spawn，握手后 stdio 出队前还检查代次、配置版本和业务会话绑定。已派发的数据无法撤回。超时的宿主同步回调无法被 Rust 强制终止，仍占额度直到退出，晚返回只会释放受保护的值，不能再启动进程。解析器、脚本内容和可执行路径的最终可信交付仍属宿主职责。
- `cache` 只收已审核工具元数据，`tools` 在 Dormant 只读索引，`call` 按名和 D2 复核，`pid/state` 供宿主观察。未新增公共协议帧或 UI 控件。后台按 1 秒间隔观察虚拟时钟和 RSS，空闲 300000 ms 收口，16 路在途不会因空闲回收。硬熔断、断连、超额和授权失败仍通过核心状态和 `Error::{Stopped,Exhausted,Denied,Timeout}` 返回。受控 Python stdio、匿名合成值和本机 ps 是实测边界。全量当轮单个夹具进程 RSS 为 14467072 字节。没有测算全机内存节省。未启用真实 Keychain、用户 Skills、外部写入或网络服务。

### 行为、故障与红灯对照

下面各项先在原入口或目标公开接口构造失败，再实现和复跑。测试全名在后面的目标索引中列出。原 `restart_completes_only_safe_work_once` 曾期待待批 Turn 的 note 仍被消费，本轮拆为独立正常 Turn 完成一次、待批 Turn 进入 Review 且零派发。两处旧长度断言改为精确检查仅有 start 和 note_queued 两种事件，防止误把受理事件算作执行成功。

| 靶点 | 首败或对照 | 后续验证 |
|---|---|---|
| 启动、布局 | upgrade 初跑 11 过 3 败。新装主库在 run、离线入口接受坏 wire_epoch、Validated 中断子进程返回 0 而非 71 | 独立开库失败后实际 daemon 仍拒启，原字节保留。新旧布局只选一对主库与遥测，双路径或散落 sidecar 拒绝 |
| Wire 健康门 | 仅 prepare SQL 时 fail_epoch 触发器错误被推迟到 Committed 之后。首版夹具也发现 host_id 应为带 kind 的对象，旧装无需预创建 db/ | 隔离副本执行事务识别触发器。Validated 退出仍有 Active、Generating 与未领取检查点。Committed 退出尚未恢复。WireRecovered 中断再启动只留下两条 Wire 终态日志与一次 note |
| 版本与磁盘 | 过新 user_version、min_daemon_semver、protocol_version、app_format_epoch 和 WAL/SHM 2.5 倍边界在原实现均已正确拒绝或放行 | 独立修改各头字段，原主库不变。实际 WAL 中的 99 保留。比所需少 1 字节拒绝，恰好足额通过 |
| 进程锁 | 旧回滚状态换候选后仍显示 Idle。run 软链在拒启前创建了旁路目录 | 新候选落盘 Committed，缺主库拒启。仅 Memory 持有 writer 时另一进程退出 72，释放后同一探测退出 0，run 别名无旁路目录 |
| 冷启动争用 | 加入多组中断子进程后真实 daemon 用例遇启动超时，三轮定位均为 14 过 1 败。单测通过，计时显示超时到来时尚未进入子进程 main。只串行三个 daemon 启动仍两次失败 | 同一升级测试目标内独立冷启动夹具共用启动互斥量，计时仍从真实 spawn 后开始，原 deadline 和 6 线程不变。15 项阶段两轮 6.57 / 6.92 秒通过，追加锁与候选后 17 项通过。并发抢占另用存活 writer 加另一进程验证 |
| 受理与恢复 | resume 初跑 5 过 3 败。canonical_events 注入未阻断排队、同 Turn 待批及同 inode 移走 .git 均误得 Completed 1。新增 append_once 和 indexed_messages 时 E0599。真实撤权初得 Cancelled | 五表逐一 RAISE(ABORT)，note 与消息受理整组回滚。索引失败跨启动恢复一次，相同命令回原 seq，改内容拒绝。真实 Delta 在库内产生相连回执与 outbox。待批两顺序、未知写、已取消、撤权、改属另一仓库与移走 .git 均零派发。领后漂移 Review 1。三次进程退出 73 后 Halted 3 |
| Git | scm 原有 8 过，新增 3 败。旧新共享句柄、受管 Turn 活跃都能 switch，含 .git 的跨卷暂存返回错误类别不符 | 重开双向持有、显式 guard、Store::begin/cancel、真实临时 switch、变基与回滚准入、Git 登记、两层租约释放、崩溃恢复通过 |
| CheckRun | github 初跑 1 过 1 败，旧取消 7 排在无时间新排队 8 前 | 两种输入顺序含重复项都保留 8 Queued，完整时间的另一组保留 9 Cancelled |
| MCP | 解析阻塞时自动采样未回收 A。首次 shared_mcp 为 E0599。握手中切换作用域虽对调用方拒绝却已写入子进程。解析时替换程序链接也未拒绝 | 无主动采样的空闲回收及 RSS 熔断、全局占位、索引撤销、轮换、晚回调、握手变更零派发、程序替换、双业务会话和跨连接隔离均通过 |
| 属性与竞态 | 固定种子按用例内配置复跑 | resume `0x1500_2026_1214` 24 组，SCM `0x1515_2026_1214` 10 组，MCP `0x15ac_2026_1214` 20 组。使用 Barrier、通道、虚拟时钟、真实进程退出和 SQLite 触发器。保留原 139 项及上一轮新增覆盖 |


### aec1cfd9 复验追加项

| 改动及用例 | 初败与修复 | 实测范围 |
|---|---|---|
| `021271c7`，`occupied_fallback_target_is_preserved` | 已占用 `.hex-trash/<id>` 首次返回 Denied。本地暂存目标分开核对，含悬空链接也算占用，跨卷分支报告 CrossVolumeRenameBlocked | 真 Git 临时树与已提交文件，检查旧目标内容未被改写。复验原路径、inode、分支和 Git 登记、队列与历史均无新增、再切换和再次回收成功 |
| `metadata_exdev_can_only_report_blocked_after_proven_rollback` 与 `occupied_original_after_metadata_exdev_stays_pending_and_never_reaped` | 管理目录移动故障初回 OutcomeUnknown。现在先核对原目录缺失、暂存与管理目录身份、回移原树、同步两侧目录、核对 .git 双向登记和 HEAD / branch，再清待办。证明成功才把 EXDEV 映射为 CrossVolumeRenameBlocked | 使用 before_admin_rename 注入 EXDEV，另在原路径放置无关对象阻止回移。后者保留 OutcomeUnknown 和 Quiescing，跨启动不删除任一对象。原树移动、管理归档与回移均使用已锁定 tempfile 3.27 的 persist_noclobber 并关闭自动清理，macOS 走排他 rename，不支持的文件系统上目录无法使用硬链接回退。未进行真实跨挂载操作 |
| `712ce6a2`，`committed_v2_missing_tables_requires_protected_trial_and_healthy_telemetry` | 已 Committed 同版本 v2 模拟旧候选缺表时，低空间首次未返回 Exhausted。只读预检新增 `needs_schema`，核对启动增量表、resume_queue 索引和缺失的未知效果检查点 | 从真实 run 布局 v2 删除上一版不存在的四表和 shared_checkouts，分别执行不足额、坏 Wire、坏 telemetry application_id、正常迁移和完整库低预算重开。低空间原组和状态保全，两个健康故障回滚主库并隔离，正常只增加一次快照，遥测不进主库快照。夹具重建旧候选结构，未运行旧二进制 |
| 提交前允许的写入 | 迁移允许在未开放业务写入时补 schema_meta、必要表与索引、旧 OutcomeUnknown 对应的 external 待核对行。副本上的 Wire 验证不向生产库发布业务终态 | 迁移不会为待办计次、派发、消耗、确认外部效果或把未知写转为本地操作。已有业务行的版本迁移和新建缺失结构均在健康门之前，原始主库快照可供整组回滚 |
| 真实 UDS `actual_daemon_consumes_safe_checkpoint_before_serving` | 私有管道启动实际 daemon，认证后 Since 恰读一次恢复 note，再提交 Delta 并收到 Committed(seq) | 通过真实 SQLite join 核对业务 session、turn、seq、command_receipts、outbox_effects 与检查点。该用例证明真实命令受理，没有在 UDS 流程注入索引失败 |
| Store `accepted_delta_replays_receipt_and_rebuilds_local_index_after_failure` 与 `message_cursor_cannot_skip_a_pending_earlier_projection` | SQLite trigger 阻止早序索引后晚序先成功，原游标读到 [3]。现在 `indexed_messages` 只返回同 session 最早 queued 索引之前的完成序号，永久拒绝的任务不阻塞后续游标 | 独立 Store 路径，先收空页，移除故障并重启后按序恰取 [2, 3] 一次，继续传 3 收空页。与进程领取三次中止测试分开 |
| 无凭据双业务会话 `opt_in_shares_only_proven_app_identity_across_business_sessions` | 真实两个持久 session 和两条 AuthGate 接受的连接，同一应用主体显式共享无绑定服务 | 同 PID、撤一保一、扣除最后授权后回收。不同 AuthGate、默认私有连接、仅切换 workspace、不同有效 D2 不混用 |
| 带凭据 `isolated_bindings_and_crashes_fail_closed_without_echoes` | 两个不同 Credential 的合成绑定，即使 label 相同也分键 | 两个进程 PID 不同。共享入口拒绝带凭据配置。没有真实账户、系统凭据或跨用户共享 |
| `bd903fed`，`src/mcp/write_tests.rs::shared_pipe_revocation_at_delivery` | 同一真实临时工作区通过选择、NativeGrant::cwd、attach 给两个业务会话授权。首字节前和已写 512 字节后轮换，原实现均让旧帧到达。现保留 Dispatch 至整帧结束，每次可写时重新核对绑定、索引版本和连接代次，持该连接代次锁做一次最多 512 字节的非阻塞写，WouldBlock 后重新 poll | 受控真实 stdio 子进程，测试态在 poll 可写后通过通道注入不可写并暂停，不依赖内核管道大小。未发时零派发且另一连接保留原 PID。半帧时关闭失步通道，全帧未交付不登记为待回执 ID。送达后撤权不能撤回已有字节，拒绝旧回复，另一连接可继续。定向 Clippy 首次提示 unused_unit，移除多余表达式后通过 |

在追加三次提交前，`aec1cfd9279ad8f269983f43b8394947bf8db6c6` 的独立中间记录为格式 0.20 秒、check 2.66 秒、Clippy 2.68 秒、DAG 0.35 秒、全量 191 项 99.92 秒、禁增量五轮各 24 项 14.06 / 5.60 / 5.46 / 5.33 / 5.44 秒，退出码均为 0。最终门禁单列在文末。

### bd903fed 复验与回归修正

`bd903fedd9cf9052ae0f196e2a06e595c27db6dc` 的格式 0.19 秒、check 1.92 秒、Clippy 1.87 秒、DAG 0.34 秒均通过，全量 100.93 秒退出 101，Wire 71 过 1 败，未把该轮当作最终结果。原用例 `bindings::v1_upgrade_and_rollback_do_not_turn_history_into_authority` 单跑同样在第二次启动找不到 socket。追加回归确认 SQLite CannotOpen 扩展码 1550，目标是 `alias/db/<临时目录>/probe.sqlite`。补表触发的新试迁移继承 SQLITE_OPEN_NOFOLLOW，在 macOS /tmp 软链下无法 VACUUM INTO。

- `e4154674` 的 `protected_schema_repair_works_below_a_symlinked_temp_parent` 规范化新建私有临时父目录后再拼接新文件名。保留原 run、db 末级软链拒绝、Wire 旧测试和授权断言。独立路径和原 Wire 复跑均通过。
- `trial_snapshot_names_match_header_even_when_candidate_semver_is_unchanged` 初得 v0 而预期 v2。现在从只读主库和存在的 WAL 中识别 user_version，缺 schema_meta 的 W1W 按契约计 v0，当前已提交缺表库为 v2。TrialPrepared.from_ver 和 snapshot_dir 的 v0- / v1- / v2- 前缀相符后才准恢复。v0 与 v2 的进程中断、清单来源、快照原字节、回滚和拒启均实测，未单独构造带 schema_meta 的 v1。
- `88d99f7d` 的 `mcp::stdio::tests::eof_never_turns_a_revoked_prefix_into_a_complete_request` 初败为 512 字节 JSON 的 512 字节前缀在 EOF 被解析一次。受控 Python 先读到 EOF 再解尾行，父进程关闭管道并等子进程自然退出，不依赖信号胜负。验证 JSON 净长度 511、512、513、1023、1024、1025，撤权前缀可解析次数为 0，正常帧为 1。对每个可能的短前缀偏移检查下一次分块。若下一块会只剩换行，提前缩短一字节。最终右花括号与换行同一次不超过 512 字节的非阻塞管道写入。依赖管道对 PIPE_BUF 内写入的原子语义，不推及其他流式传输。
- `mcp::write_tests::shared_pipe_revocation_at_delivery` 另用两条有效共享连接，在 A 已初检、尚未首发短帧时让 B 发布空清单。旧实现子进程仍记录到请求。新实现按连接代次锁、同一 Entry 的 revision 锁顺序，最终复核并只做一次非阻塞写。索引发布先释放全池锁，再短时推进同键 revision，SQLite 单 writer 在提交前串行化目录读取。清单先变更时零首发。帧已完整交付后再轮换或清空目录则丢弃迟到结果，返回 OutcomeUnknown，不暗示外部未执行，也不自动重放。首发前注入不可写后保留权限重试可正常完成。
- 每块都核对连接和索引代次。绑定会话在帧首、背压恢复和最后一块复核实际工作区，避免正常连续发送时每 512 字节都重新执行 Git。工作区发现和 SQLite 读取在上述短锁外，不持全池锁。外部文件系统和 Git 没有参与内存锁，仍可能在路径检查与 syscall 之间变化。不声称实测内核管道饱和或在撤权后能收回已写的前缀。半帧失权会牺牲整个通道并让其他未完成请求失败。

### 88d99f7d 复验与按调用判定 MCP 交付

`88d99f7d12e7a62a070ff8753597a899b084735b` 的格式 0.19 秒、check 2.02 秒、Clippy 1.71 秒、DAG 0.35 秒、全量 200/200 项 104.57 秒、禁增量第一轮 24/24 项 12.73 秒均退出 0。第二轮 5.11 秒，23 过 1 败，退出 101，停止当轮序列。`synthetic_keychain_roundtrip_is_local_to_one_authenticated_client` 报 ConnectionRefused 61。隔离 UDS 先 bind 再 listen，明确观察到文件已存在时连接码 61，listen 后为 0。旧夹具只等文件存在，日志没有捕获初败时两次系统调用的确切相对顺序。`4ad74bdf` 与 launch 使用相同就绪探测，另检查子进程仍存活，原 4 秒预算和授权断言保留，禁增量单跑 1/1 通过。

`401ad4b4` 的 `src/mcp/mod.rs` 让每个 Dispatch 独立记录交付。最后一次原子写与等待结束后关闭发送资格使用同一个短锁。监控可先摘走进程，旧调用完成时只对同一个仍在用的进程代次扣减在途计数或触发清理。是否交付由调用自身决定。`src/mcp/stdio.rs` 只接受已完整送达的请求 ID，响应须为 JSON-RPC 2.0，且有 result 或合法 error 二者之一。无效信封使通道失效，未把来自子进程的原始错误字符串返回给调用方。

| 接口和故障 | 旧版初败与新断言 |
|---|---|
| `tests/mcp.rs::last_grant_reaped_before_completion_preserves_delivery_and_successor` | 受控子进程写入一次 hold 后阻隔回执。撤唯一在用的连接，sample_mcp 回收，用时钟通道暂停原线程的完成记账，初得 Stopped。分别验证空槽和虚拟时钟推进 30000 ms 后的新代。旧调用均为 OutcomeUnknown，旧帧一次。后继帧一次，PID 维持、在途数在旧调用完成后仍为 1，放行新回复后为 0 |
| `delivered_timeout_is_unknown_and_not_replayed` | 子进程实收一次，不撤权，阻隔到原 15 秒时限。初得 Timeout，现为 OutcomeUnknown，旧 PID 清除，状态 Tripped，无自动重放 |
| `delivered_calls_require_a_matching_receipt_even_without_revocation` | 无回执退出初得 Stopped。断连、错 ID、缺结果、无效 error 或同时有 result 与 error 均为 OutcomeUnknown，各发一次。未授权工具 Denied 且未发。合法成功返回 PID，匹配的合法 JSON-RPC error 保留 Stopped 并丢弃子进程诊断，既有合成值回显仍为 Denied |
| `src/mcp/write_tests.rs::shared_pipe_revocation_at_delivery` | 双会话标记改为追加并逐次核对。未写或半帧被撤权均为 Denied，完整请求计数 0。已送达后轮换或清空索引为 OutcomeUnknown 且计数 1。未撤权的背压重试计数 1，返回同 PID |

三条新增集成用例首次 0 过 3 败，15.39 秒退出 101。修订后 MCP 整目标 14/14，15.46 秒退出 0，双连接定向单元回归也通过。最后一条连接测试主动调用 sample_mcp 控制先后，自动回收由另一组无主动采样用例验证。这里的交付是写入本机管道完成。子进程在夹具中记录收到完整请求的次数，真实工具是否完成外部操作仍须可信回执或人工确认。交付状态属于当前调用，未新增跨 daemon 崩溃的 MCP 请求账本，也没有新增协议和 UI。

#### 单独验证 15 秒等待

保持三方已审源码 `401ad4b4`。在下节门禁完成后，沿用隔离 HOME、D08 目标和六线程配置，单独运行该测试。

```sh
/usr/bin/time -p nice -n 15 cargo test -p hex-daemon --test mcp --locked delivered_timeout_is_unknown_and_not_replayed -- --exact --test-threads=6
```

- Cargo 单例输出为 `1 passed; 0 failed; 0 ignored; 0 measured; 13 filtered out; finished in 15.31s`，编译 7.67 秒，整条命令 real 23.73 秒，退出 0。
- `nice -n 15` 直接调用该次生成的 mcp 测试二进制，以相同的 `--exact` 名称和线程数再跑一遍，测试 15.18 秒，单调时钟计进程墙钟 15.191 秒，退出 0。仅对本次测试父子进程采样。自启动计 1.081、8.073 和 14.929 秒，lsof 均观察到同一子 PID，父进程 FD 8、9 与子进程 stdin、stdout 两对 PIPE 仍双向对应。未见提前退出或早期断管。该计时包含创建夹具和进程的开销，最后一次采样至结束仍有未观测窗口，不能完全排除临界点前断连。
- 用例断言为子进程计数一次、`OutcomeUnknown`、旧 PID 消失和 Tripped。它没有对耗时作断言，也没有记录内部 `RecvTimeoutError` 的分支。断连和超时在无可信回执时均返回同一枚举，单看枚举无法证明超时。初败中的 `Err(Timeout)` 是旧版分支证据。
- 宿主须区分拒绝的阶段。`Denied` 也可能来自有效回包的输出脱敏，单看它不能推断请求未发送。半帧失权会停用整个通道，其他同通道在途请求也受影响，其中已完整交付却没有可信回执的请求按各自的交付事实返回 `OutcomeUnknown`。不得据此自动重放。

### 最终源码门禁与复跑

沿用上文复跑环境，离线依赖、隔离 HOME、D08 外盘、jobs=5、RUST_TEST_THREADS=6，所有构建验证用 nice -n 15。定向格式后按 workspace check、Clippy、DAG、hex-daemon 全量顺序执行，随后设置 CARGO_INCREMENTAL=0 连续跑 5 次 daemon 集成目标。用 /usr/bin/time -p 计墙钟，含编译开销。下列结果行只取各 Cargo 目标最后一次汇总，排除内部子进程的 --exact 嵌套计数。

全量 **203/203** 项通过，保留原 139 项。每轮 daemon 单独 24/24，均无失败和忽略。

| 目标 | 通过数或结果 | 墙钟秒 | 退出码 |
|---|---|---:|---:|
| fmt | 通过 | 0.21 | 0 |
| check | 通过 | 2.12 | 0 |
| clippy | 通过 | 1.68 | 0 |
| dag | workspace policy OK / resolved graph OK | 0.34 | 0 |
| suite | 203/203 | 111.68 | 0 |
| daemon1 | 24/24 | 13.19 | 0 |
| daemon2 | 24/24 | 5.31 | 0 |
| daemon3 | 24/24 | 5.32 | 0 |
| daemon4 | 24/24 | 5.92 | 0 |
| daemon5 | 24/24 | 5.36 | 0 |

```text
[fmt]
real 0.21
user 0.18
sys 0.01
[check]
Finished `dev` profile [unoptimized + debuginfo] target(s) in 2.09s
real 2.12
user 2.08
sys 1.24
[clippy]
Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.62s
real 1.68
user 2.27
sys 1.10
[dag]
workspace policy OK
resolved graph OK
real 0.34
user 0.17
sys 0.09
[suite]
Finished `test` profile [unoptimized + debuginfo] target(s) in 8.88s
MCP sample 14467072 bytes
src/lib.rs  test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 4.29s
src/main.rs  test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
tests/auth.rs  test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
tests/daemon.rs  test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.82s
tests/github.rs  test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
tests/mcp.rs  test result: ok. 14 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 15.44s
tests/memory.rs  test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.71s
tests/platform.rs  test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.97s
tests/properties.rs  test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.52s
tests/resume.rs  test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.52s
tests/scm.rs  test result: ok. 14 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.63s
tests/skills.rs  test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
tests/store.rs  test result: ok. 11 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.61s
tests/upgrade.rs  test result: ok. 20 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 8.02s
tests/wire.rs  test result: ok. 72 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 35.83s
doc-tests  test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.53s
real 111.68
user 31.39
sys 21.83
[daemon1]
Finished `test` profile [unoptimized + debuginfo] target(s) in 7.04s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.34s
real 13.19
user 3.68
sys 1.97
[daemon2]
Finished `test` profile [unoptimized + debuginfo] target(s) in 0.11s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.14s
real 5.31
user 2.10
sys 1.61
[daemon3]
Finished `test` profile [unoptimized + debuginfo] target(s) in 0.11s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.16s
real 5.32
user 2.10
sys 1.65
[daemon4]
Finished `test` profile [unoptimized + debuginfo] target(s) in 0.10s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.78s
real 5.92
user 2.20
sys 1.65
[daemon5]
Finished `test` profile [unoptimized + debuginfo] target(s) in 0.14s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.16s
real 5.36
user 2.05
sys 1.54
```

### 按目标列出的全部通过用例

下列名称取自本次全量输出。同名子进程仅列一次。可在上述环境内使用 nice -n 15 cargo test -p hex-daemon --locked --test upgrade -- --exact <用例名> 单独复核。其他集成用例替换目标名，单元测试使用 --lib。

```text
[src/lib.rs] 8
auth::workspace::tests::discovery_requires_the_same_live_local_generation
auth::workspace::tests::revocation_fences_the_attempt_and_marks_its_checkpoint_for_review
auth::workspace::tests::slow_discovery_preserves_the_one_second_write_budget
mcp::stdio::tests::eof_never_turns_a_revoked_prefix_into_a_complete_request
mcp::write_tests::shared_pipe_revocation_at_delivery
store::crash::before_commit_process_death_restores_whole_old_generation
transport::wire::compose::generator::races::cancel_before_delivery
transport::wire::compose::generator::races::unbind_before_delivery
[src/main.rs] 0
[tests/auth.rs] 1
challenge_and_permit_are_single_use_bound_to_exact_live_connection
[tests/daemon.rs] 24
authenticated_services_mask_secrets_and_reconcile_late_accounting
binding_commands_require_a_backend_uuid_v7
bound_agent_is_restarted_only_for_committed_generation_and_reconnect_loses_binding
cleanup_barrier_survives_retry_rebind_and_reopen_until_confirmed
concurrent_cold_start_has_bounded_initialize_budget
dispatch_failure_distinguishes_timeout_eof_and_recheck
forged_success_byte_does_not_authenticate_a_server
group_turn_continues_after_one_bot_is_cancelled
import_failure_or_missing_extension_never_grants_a_synced_binding
interleaved_fences_flush_independently_on_switch_and_disconnect
large_catchup_pages_preserve_all_events_without_losing_the_connection
legacy_delta_consumes_only_its_ordinal_in_a_committed_batch
managed_group_restore_does_not_disclose_peer_context
process_benchmark_enforces_strict_limits
real_daemon_requires_application_proof_and_reclaims_socket
rejected_mixed_batch_preserves_async_members_and_peer_order
rejected_overflow_cannot_steal_another_bots_ack
rejection_of_a_joined_payload_returns_each_ordinal_once
singleton_rejects_second_instance_and_unsupported_dtos_cannot_signal_success
stream_batches_bypass_ping_and_switch_survives_sigkill
switchback_requires_context_receipt_and_matches_watermark
synchronous_delta_returns_its_batch_ack
synthetic_keychain_roundtrip_is_local_to_one_authenticated_client
temporary_guide_is_connection_private_and_has_no_transcript
[tests/github.rs] 2
a_queued_successor_without_a_timestamp_supersedes_old_cancelled_in_any_order
scoped_revalidation_and_quota_under_real_loopback_http
[tests/mcp.rs] 14
authority_change_during_initialize_cannot_reach_stdio
blocked_start_cannot_hide_automatic_idle_or_rss_and_late_dispatch
cold_index_concurrent_reversed_responses_idle_and_rss
delivered_calls_require_a_matching_receipt_even_without_revocation
delivered_timeout_is_unknown_and_not_replayed
isolated_bindings_and_crashes_fail_closed_without_echoes
last_grant_reaped_before_completion_preserves_delivery_and_successor
opt_in_shares_only_proven_app_identity_across_business_sessions
replacing_program_during_resolution_denies_launch
session_rotation_reaps_only_the_revoked_identity
seventeenth_call_hits_backpressure_while_active_calls_survive_idle_deadline
shared_index_requires_same_proven_gate_and_effective_policy
starting_reservation_counts_against_cap_and_index_change_cancels_spawn
timed_out_callback_cannot_spawn_or_free_capacity_early
[tests/memory.rs] 7
bound_workspaces_remain_private_across_reopen_until_explicit_global_write
projections_revalidate_undo_and_replacement_and_skip_clean_rewrites
punctuation_cannot_split_a_high_entropy_credential_into_public_words
real_worktree_shares_git_scope_and_plain_directory_does_not
secrets_never_reach_markdown_or_search_and_workspace_is_isolated
startup_refuses_poisoned_legacy_memory_before_publishing
supersession_is_scoped_and_tombstones_hide_everywhere_until_undo
[tests/platform.rs] 7
credentialed_start_consumes_a_live_agent_bound_grant_over_a_private_pipe
detached_descendant_is_not_killed_or_reported_as_fully_cleaned
discovery_deduplicates_rejects_bad_signatures_and_invalidates_user_pin
explicit_guide_requires_matching_purpose_and_private_tty
managed_group_has_bounded_acp_separate_from_pty_and_idempotent_stop
synthetic_secret_ref_is_revocable_and_cannot_cross_sessions
timeout_and_kill_escalation_are_scoped_to_the_owned_group
[tests/properties.rs] 4
capabilities_never_survive_scope_subject_or_generation_change
committed_effect_stays_unique_across_fences_but_usage_is_per_attempt
secret_markers_and_undo_boundary_are_fail_closed
virtual_group_schedule_keeps_receipts_bills_and_visible_heads_separate
[tests/resume.rs] 10
accepted_delta_replays_receipt_and_rebuilds_local_index_after_failure
blocked_turn_never_dispatches_in_either_enqueue_order
command_acceptance_is_atomic_and_replayable
commands_with_same_action_across_turns_are_distinct
message_cursor_cannot_skip_a_pending_earlier_projection
one_claim_across_racing_producers_and_repeated_boot
restart_completes_only_safe_work_once
restart_rederives_git_identity_before_claim_and_dispatch
retry_budget_survives_process_death
workspace_memory_scope_alone_does_not_authorize_restart
[tests/scm.rs] 14
any_live_gate_prevents_tombstone_and_rotating_session_invalidates_directory
approval_cannot_follow_retargeted_remote_or_setup_replacement
concurrent_delete_blocks_contending_mutation
crash_between_git_renames_restores_original_and_releases_lease
hook_approval_is_single_use_and_rechecks_inventory
managed_active_and_real_session_turn_fence_each_checkout
metadata_exdev_can_only_report_blocked_after_proven_rollback
occupied_fallback_target_is_preserved
occupied_original_after_metadata_exdev_stays_pending_and_never_reaped
rename_failure_releases_leases_and_reap_rejects_replacement
reopened_shared_checkout_cannot_split_identity_or_active_lease
shared_turn_fences_changes_and_managed_reclaim_releases_branch_before_reap
switched_branch_moved_head_and_external_checkout_are_preserved
unsafe_cross_volume_stage_preserves_registration_and_both_leases
[tests/skills.rs] 1
scoped_hot_reload_requires_fresh_digest_and_never_auto_grants
[tests/store.rs] 11
committed_tail_is_ordered_and_reopens
concurrent_switch_has_one_winner_and_keeps_other_group_slot_live
domain_ids_reject_wrong_version_and_variant_without_changing_wire_shape
exhausted_chain_releases_the_slot_and_refuses_late_results
late_usage_is_idempotent_and_a_locked_ledger_never_stalls_chat
latest_quota_preserves_local_account_amount_and_provenance_across_reopen
one_unknown_action_blocks_reactivation_after_cancellation
rebuild_plan_contains_the_frozen_capsule_and_gap_cursor
stale_native_binding_forces_rebuild_before_resume
telemetry_cannot_attach_to_a_misplaced_session_database
uncertain_write_survives_restart_and_receipt_prevents_replay
[tests/upgrade.rs] 20
actual_daemon_consumes_safe_checkpoint_before_serving
committed_v2_missing_tables_requires_protected_trial_and_healthy_telemetry
corrupted_manifest_or_data_cannot_replace_live_group
crashes_outside_trial_leave_an_openable_database
different_candidate_after_rollback_commits_before_recovery_and_missing_main_stays_closed
executable_wire_gate_rejects_epoch_trigger_before_commit
existing_empty_sqlite_header_is_v0_and_exact_disk_boundary_is_allowed
failed_wire_health_gate_rolls_back_before_socket_publication
fresh_database_has_version_header_and_does_not_snapshot
idle_launcher_state_and_modern_db_location_do_not_create_a_second_main
interrupted_restore_preserves_committed_wal_and_quarantines_candidate
last_writer_retains_lock_across_processes_and_run_aliases_cannot_fork_layout
new_install_and_legacy_choose_one_pair_and_one_lock
old_store_requires_durable_snapshot_before_open
protected_schema_repair_works_below_a_symlinked_temp_parent
refuses_low_space_and_future_headers_without_mutating_main
standalone_health_failure_quarantines_before_daemon
trial_cannot_consume_wire_or_resume_work_and_recovery_is_reentrant
trial_snapshot_names_match_header_even_when_candidate_semver_is_unchanged
wal_group_budget_counts_every_byte
[tests/wire.rs] 72
active_shortcut_expiry_reissues_challenge_without_renewing_old_permission
authenticated_instance_survives_reconnect_and_advances_after_restart
backend_snapshots_probe_pin_and_deny_untrusted_actions
bindings::archived_segments_reserve_disk_budget_without_becoming_visible_or_deletable
bindings::binding_never_strands_the_unpaged_list_beyond_the_frame_limit
bindings::binding_state_across_two_peers_matches_last_committed_selection
bindings::canonical_binding_is_redacted_idempotent_and_durable
bindings::diagnostics_exclude_revoked_partitions_even_without_filter
bindings::git_environment_and_damaged_nested_metadata_cannot_redirect_identity
bindings::malformed_scope_prefix_cannot_stop_the_single_writer
bindings::only_host_bindings_authorize_cross_connection_memory_and_live_sessions
bindings::private_execution_needs_exact_selection_and_never_revives_old_fence
bindings::reject_ambiguous_git_discovery_and_invalid_selections
bindings::v1_upgrade_and_rollback_do_not_turn_history_into_authority
cancel::cancel_blocked_and_queued_interrupts_host_before_next_job_even_mid_frame
cancel::cancel_ready_draft_survives_restart_and_cannot_be_edited_or_confirmed
cancel::cancelled_host_ack_followed_by_late_output_does_not_poison_peer
cancel::concurrent_confirm_and_cancel_have_a_single_durable_winner
cancel::incomplete_socketpair_key_exits_without_serving_an_unauthenticated_template
cancel::long_lived_peer_idle_reconnect_and_socketpair_teardown_are_bounded
cancel::missing_or_truncated_host_ready_is_bounded_and_offline
cancel::opt_in_disconnect_or_framing_loss_fails_current_then_labels_offline
cancel::saturated_host_cannot_block_writer_or_reuse_a_poisoned_stream
cancel::unbind_cancels_scoped_proposals_and_stops_generator
concurrent_rotation_reopen_caps_all_partitions_and_refuses_links
control_requires_live_admission_and_termination_freezes
draft_replay_edit_and_idempotent_confirmation
editable_roster_and_order_survive_reopen
enrollment_reference_requires_live_owner_and_matching_backend
explicit_probe_uses_host_path_and_owned_pty_only
export_checks_valid_raw_line_before_uuid_normalization
generated_secrets_never_save
generator_cancel_failure_invalid_output_and_interruption_are_terminal
generator_lost_framing_disables_adapter_for_queued_jobs
idle_cua_subscriptions_follow_first_run_until_completed_or_aborted
idle_global_snapshot_and_stop_never_claim_success
interrupted_handoff_never_reports_a_watermark
late_generator_after_bad_delta_does_not_poison_next_job
late_generator_after_timeout_does_not_poison_next_job
ledger_lock_does_not_hold_turn_scheduler_or_drop_usage
live_card_drains_on_cancel_completion_and_restart
live_speed_precedes_completion_and_estimated_quota_never_switches
load_subscribe_replay_live_resync_and_restart
local_generator_streams_before_ready_and_replays_confirm_once
logical_workspace_history_uses_common_dir_without_directory_authority
malformed_and_oversize_replies_are_correlated_without_losing_ping
manual_import_receipt_is_required_for_trace_and_attribution
manual_switch_cancel_and_next_turn_are_fenced
model_group_cannot_assign_permissions_or_auto_activate
native::exact_receipt_after_revoke_is_reconciliation_only
native::legacy_global_dispatch_never_becomes_global_authority
native::native_dispatch_is_partitioned_for_both_outcomes_and_archived_on_revoke
native::seven_legacy_segments_preserve_history_and_business_until_offline_relocation
next_choice_is_invalidated_on_edit_but_survives_reordering
no_release_no_install_plan
offline_text_follows_committed_count_and_leaves_time_to_switch
old_subscription_identity_resyncs_but_fresh_id_replays_durable_log
persisted_toggle_restart_and_mid_turn_recovery
pinned_host_only_survives_default_scan_until_replaced
pinned_host_version_resolves_ambiguity_until_replaced
plan_expires_and_cannot_cross_boot_or_staging_change
quota_drains_once_reuses_tool_and_isolates_group
scoped_diagnostics_hot_switch_export_and_free
seeded_cross_connection_cursor_cancel_interleavings_and_slow_reader
shared_worktree_memory_tombstone_and_redaction
shortcut_proof_cannot_cross_process_epoch_even_if_seq_repeats
shortcut_rounds_host_disconnect_expiry_and_scoped_cleanup
simultaneous_rates_remove_only_the_cancelled_lane
uncertain_fixture_never_replays_or_switches_after_restart
unchanged_active_set_still_requires_new_shortcut_round
usage_tick_report_export_and_reopen_exclude_wait
verified_staging_survives_command_reconnect_and_is_one_shot
[doc-tests] 8
crates/hex-daemon/src/ids.rs - ids (line 1) - compile fail
crates/hex-daemon/src/ids.rs - ids (line 10) - compile fail
crates/hex-daemon/src/ids.rs - ids (line 15) - compile fail
crates/hex-daemon/src/platform/process.rs - platform::process::RunRef (line 64) - compile fail
crates/hex-daemon/src/platform/process.rs - platform::process::RunRef (line 67) - compile fail
crates/hex-daemon/src/platform/process.rs - platform::process::RunRef (line 70) - compile fail
crates/hex-daemon/src/platform/secrets.rs - platform::secrets::CredentialRef (line 23) - compile fail
crates/hex-daemon/src/platform/secrets.rs - platform::secrets::SecretHandle (line 12) - compile fail
```

### 交付范围和清理

相对原始基线合计 32 个文件，含本报告。源码冻结时 git diff --check 无输出，git status --short 为空。仅文档证据提交追加本轮报告。所有门禁前台任务均已退出。独立夹具、故障库、合成值、进程及专属临时 HOME 按本轮所有权回收。保留常规 D08 构建产物和本工作区，不清共享服务。.cargo/config.toml 由既有本地 exclude 忽略且未暂存。未 push 或合并。

```text
crates/hex-daemon/W15-DAEMON-SCM-MCP.md
crates/hex-daemon/src/auth/mod.rs
crates/hex-daemon/src/auth/workspace.rs
crates/hex-daemon/src/lib.rs
crates/hex-daemon/src/mcp/mod.rs
crates/hex-daemon/src/mcp/stdio.rs
crates/hex-daemon/src/mcp/write_tests.rs
crates/hex-daemon/src/platform/process.rs
crates/hex-daemon/src/scm/github.rs
crates/hex-daemon/src/scm/hooks.rs
crates/hex-daemon/src/scm/mod.rs
crates/hex-daemon/src/scm/reclaim.rs
crates/hex-daemon/src/skills/mod.rs
crates/hex-daemon/src/store/actor.rs
crates/hex-daemon/src/store/mod.rs
crates/hex-daemon/src/telemetry_store.rs
crates/hex-daemon/src/transport/mod.rs
crates/hex-daemon/src/transport/wire/catalog.rs
crates/hex-daemon/src/transport/wire/compose.rs
crates/hex-daemon/src/transport/wire/mod.rs
crates/hex-daemon/src/transport/wire/turns/mod.rs
crates/hex-daemon/src/upgrade/mod.rs
crates/hex-daemon/src/upgrade/resume.rs
crates/hex-daemon/tests/daemon.rs
crates/hex-daemon/tests/github.rs
crates/hex-daemon/tests/mcp.rs
crates/hex-daemon/tests/resume.rs
crates/hex-daemon/tests/scm.rs
crates/hex-daemon/tests/skills.rs
crates/hex-daemon/tests/upgrade.rs
crates/hex-daemon/tests/wire.rs
crates/hex-daemon/tests/wire/bindings.rs
```
