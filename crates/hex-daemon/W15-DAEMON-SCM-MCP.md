# W15-DAEMON-SCM-MCP 实现与复核记录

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

`src/upgrade/mod.rs`、`src/store/{actor,mod}.rs`、`src/transport/mod.rs`、`tests/upgrade.rs`。宿主参数仍是 run 目录，若末级为 run，data_root 取其父级，生产布局对应 ~/.hexagon/v2。已有 db/main.sqlite 可直接打开，同时存在 run/main.sqlite 则拒绝歧义。旧库和默认新库沿用宿主实际使用的 run/main.sqlite，避免协议外改动和旁路数据副本。单独传普通目录时该目录就是测试根。telemetry.sqlite 保留原位置，独立于快照和回滚组。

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

## 冻结门禁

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

## 文件清单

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
