# W1W-SCOPE-DAEMON · 本机验收记录

分支 `w1w/scope-daemon`，固定基线 `978d45907ad912652896f7e01dab969211d2e1e7`。仅改 `crates/hex-daemon`，无协议、依赖、UI、桌面或共享配置变更。工作区独有的 `.cargo/config.toml` 由原有排除规则忽略。以下以源码路径和可重复的用例名标识验证点。

## 宿主与权限

- 根据 [D04、D20](../../.progress/decisions.md)、[W1-02](../../.progress/contracts/spec.md) 和[架构契约](../../.progress/contracts/arch.md)，用户选择目录即可使用项目记忆。主仓与工作树共享约定，未选目录仍能即时聊天。依据是本项目的工作树隔离、隐式记忆与调试约定，没有对竞品实现做额外假设。
- 原生宿主启动 `hex-daemon "$HOME/.hexagon/v2/run" [--local-composer-v1]`。沿用私有目录、同 UID、本地双向挑战和新鲜的 32 字节应用密钥。应用密钥只经 stdin，隔离启动环境只按需提供 HOME、PATH。默认探测固定目录，显式 `ProbeAllBackends.include_login_shell_path=true` 才增加启动宿主传入的搜索目录，已固定项延续原来源复查。私有凭据、PTY、Inspect/Bind 仍属原连接。同代应用的鉴权连接共享绑定、D20、草稿控制。普通 renderer 必须由桌面 Rust 拦截，只有原生 picker 或 OS 拖放才可提交 BindWorkspacePath。冻结协议没有手势证明或单独的桌面角色，daemon 无法从路径证明用户同意。
- [唯一的范围解析器](src/memory/mod.rs) 规范化绝对目录，清空继承环境，用固定 Git 命令求 common dir。相对输出按所选目录解析。只接受 C locale 确定的非仓库诊断，拒绝不可信输出、损坏标记及超时。按规范路径原始字节求 SHA-256。返回 `git-<hex>` 或 `dir-<hex>` 和截短标签，不回传目录名。branch 为空、dirty_count 为零表示本接缝未采集状态。
- [AuthGate](src/auth/workspace.rs) 检查本地写许可并生成选择对象。主库单写者在每次启动事务中以 IF NOT EXISTS 升级既有 v1 DB。只持久化范围、随机代次和精确选择的目录指纹，不记录原路径。旧会话、日志目录、哈希、展示字段均不补授权。每次请求经连接鉴权，授权检查与数据操作在写者上排序。重启重新认证，内存中的执行对象和代理选择不恢复。持续有效的绑定和关联继续可用。
- 会话持有当前代次的关联。解绑级联清除关联，在同一事务终止可取消的活跃会话轮次与未确认草稿。保留历史，不将旧会话静默变成全局会话。重绑同一 id 后仍须显式 SwitchWorkspace 重新挂接，或 DetachWorkspace 后继续普通聊天。没有代次的历史记录不能自行复活。冻结 DTO 不携带随机代次，完全相同的 DTO 只可引用当前有效绑定。工作区记忆编辑器按主机有效绑定过滤，切换单个会话不撤销主机授权。
- 私有 Workspace/WorkspaceGroup 只允许实际选择过的 daemon cwd，同仓另一工作树的选择不能代替。目录指纹含设备、inode 和规范路径摘要。启动时仍需同连接选中的 Agent、平台校验和独立的 Run 许可。原有 Store 是进程内受信存储接口，不能直接由 renderer 调用。私有执行与撤权用读写锁排序，已进入的原生操作可能先结束。撤权只停止仍由 daemon 持有的子进程，无法证明脱离进程组的后代已清理，也不按持久化 PID 发信号。
- [D20](src/transport/logs/files.rs) 在绑定时检查并创建私有目录，文件系统锁跨越绑定事务。若提交失败可能留下空目录，目录本身无权限。已开始的导出或写入先完成。所有新操作以提交后的绑定为准。状态只报告有效且有文件的分区。全局开关管理整个实例，未指定过滤条件的导出与清除只涵盖 global 和当前有效分区。解绑保留历史，再次绑定可查看。物理轮转只用未授权文件的元数据计入 50,000,000 字节和七文件预算，绝不读取原文或删除归档。历史占满预算时拒绝追加，须重新选择并清理相关分区。

## 草稿和双工接线

- 冻结 [frames.rs](../hex-protocol/src/frames.rs) 和 [bot_group.rs](../hex-protocol/src/bot_group.rs) 没有独立取消事件或服务端编辑 RPC。CancelComposerDraft 回 ComposerDraftCancelled，草稿日志追加一次 DraftFailed，错误码 UserCancelled，内外 seq 相等。离线成稿可在 DraftReady 后收到取消。重复取消返回相同回执。确认与取消以先提交者为准，已确认或其他失败终态返回 Conflict，未知 ID 返回 NotFound。确认仍检查保存的状态、编辑内容与绑定代次。重启只将未结束的生成置为失败。
- 省略 flag 使用离线模板。指定 flag 时宿主将 Unix socketpair 的一端接到 stdin，在 32 字节密钥后继续用 u32 大端长度和 JSON，单帧至多 64 KiB。握手为 `{"type":"ready","version":1,"offline_fallback":true}`。密钥之后的握手期限是两秒，缺失或失步关闭生成器并提供离线模板。生成请求含 draft_id、kind、prompt。宿主并行读控制帧 `{"type":"cancel","draft_id":"…"}`，中断对应任务并回 `{"type":"cancelled","draft_id":"…"}`，已发终帧则无需再回。daemon 不等待回执。排队未发的直接移除，已就绪的只终止确认资格。取消后下个请求可紧随控制帧。保留半帧边界，最近 128 个取消 ID 只用于丢弃迟到帧，每请求最多跳过 128 帧。普通生成至多 128 帧，单响应预算 15 秒。
- 通道失步时进行中与已排队的请求诚实失败。显式 offline_fallback=true 时后续新请求转离线模板。保留旧 v1 无该字段握手的失败语义，见 [W1W-FOLLOWUP](W1W-FOLLOWUP.md)。模板的 rationale 为 `Offline template · no model connected`。协议没有专用来源或降级字段，rationale 是可编辑文字，ready_backend_count 是候选槽数。未接在线模型、真实凭据或供应商计量。AuthGate 鉴权应用命令，无法代替模型执行授权。只验证受控宿主控制帧及子进程生命周期，真实模型是否终止取决于宿主适配器。

## 红绿证据

真实进程通过 tests/wire.rs 的独立双向认证客户端驱动。下表记录按开发顺序的代表性失败与修复，时间是当次命令的整数墙钟秒数，均含构建。红灯退出 101，绿灯退出 0。定向复验从工作区根运行 `nice -n 15 cargo test -p hex-daemon --test wire --locked -- <用例前缀> --test-threads=6`。测试文件为 [bindings.rs](tests/wire/bindings.rs) 和 [cancel.rs](tests/wire/cancel.rs)。

| 前缀 | 红灯现象 / 秒 | 修复后同轮通过 / 秒 |
| --- | --- | --- |
| canonical_binding | 首条请求 Unsupported / 36 | 1/1 / 12 |
| reject_ambiguous | 相对路径返回 WorkspaceBound / 5 | 2/2 / 13 |
| only_host_bindings | 无授权逻辑 DTO 返回 WorkspaceUpdated / 6 | 7/7 / 12 |
| diagnostics_exclude | 绑定未创建分区 / 3 | 3/3 / 4 |
| cancel_ready | Unsupported / 3 | 3/3 / 7 |
| cancel_blocked | 半个帧头阻塞时宿主收不到控制，os error 35 / 7 | 5/5 / 10 |
| opt_in_disconnect、missing_or_truncated | 两例均无应用 socket / 7 | 首修 4/5，半关闭未 EOF / 14，单例复现 / 10，解除 fd 0 重复引用后 11/11 / 13 |
| unbind_cancels | 宿主未收到取消 / 13 | 1/1 / 10 |
| private_execution | 私有 Workspace 在未授权时成功 / 5 | 1/1，另有下述八例旧前提失败 / 16 |
| cancelled_host_ack | cancelled 后旧 delta、ready 使下一草稿失败 / 6 | 3/3 / 7 |
| git_environment | 空嵌套 .git 被跳过，错误继承父仓库 / 6 | 9/9 / 14 |
| malformed_scope_prefix | 非 ASCII 伪造前缀触发写线程切片异常并回 Internal / 7 | 1/1 / 7 |
| archived_segments | 七个归档后全局又写入 216 字节 / 5 | 3/3 / 8 |
| private_execution 增补历史断言 | 旧尝试缺少 cancel 事件 / 6 | 1/1 / 11 |
| binding_never | 可绑定到 ListBoundWorkspaces 返回 InvalidFrame / 9 | 3/3 / 13，超过无分页列表预算时事务回滚并回 QuotaExhausted |

**旧前提逐项迁移**。保留原业务断言和原测试名。以下失败为启用权限检查后的实际结果。

- [wire.rs](tests/wire.rs) 的 logical_workspace_history_uses_common_dir_without_directory_authority、shared_worktree_memory_tombstone_and_redaction、scoped_diagnostics_hot_switch_export_and_free、backend_snapshots_probe_pin_and_deny_untrusted_actions 均因原先直接挂接逻辑 DTO 返回 Unauthorized，3/7 通过，8 秒，退出 101。改用 picker 等价 RPC，伪造标签单独断言拒绝。共享记忆旧例在切换会话后显式解绑，再通过另一工作树重绑。迁移后 7/7。
- concurrent_rotation_reopen_caps_all_partitions_and_refuses_links 人工造七个哈希目录，状态由预期 52428800 变为 0，2/3 通过，11 秒，退出 101。预置大文件前先真实绑定七个目录，关调试以隔离准备期流量，恢复开关后保留容量、轮转、并发、硬链接、符号链接断言，3/3 通过。
- [daemon.rs](tests/daemon.rs) 中 bound_agent_is_restarted_only_for_committed_generation_and_reconnect_loses_binding、cleanup_barrier_survives_retry_rebind_and_reopen_until_confirmed、concurrent_cold_start_has_bounded_initialize_budget、dispatch_failure_distinguishes_timeout_eof_and_recheck、import_failure_or_missing_extension_never_grants_a_synced_binding、managed_group_restore_does_not_disclose_peer_context、switchback_requires_context_receipt_and_matches_watermark、synthetic_keychain_roundtrip_is_local_to_one_authenticated_client 依赖 cwd 自动授权，八项打开失败，0/8，组合命令 16 秒，退出 101。各自在首个私有工作区请求前选择独立临时 HOME，首次回归 24/24，7 秒。原 Start 预算、错误、切换、隔离和清理断言均在。
- 开发期针对包的 clippy 两次报错分别为 needless_question_mark 和三处 cloned_ref_to_slice_refs，均直接修正，未加豁免。

**持久与交错验证**。v1_upgrade 从现有主库移除新增表并注入旧逻辑会话，使用 SQLite 触发器强制注册和撤权分别回滚。通过应用 RPC 查结果，另用 SIGKILL 后重启复查。binding_state 用可收缩的操作序列、两个真实连接和种子 `0xD04D20` 跑 16 例。concurrent_confirm 用种子 `0xca11ce1` 跑 12 例，每次 2–5 个连接争用同一草稿，收缩线程数与延时，重启检查确认赢家、Bot 数量和流头。三项组合首次 3/3，6 秒。未模拟整机掉电。

**资源验证**。long_lived_peer 在 3.1 秒空闲后复用原连接，另建 48 条短连接，使用限定到子 PID 的 lsof 检查 FD 增长不超过 4，覆盖三次 socketpair 建销、两次正常关停、一次强杀、生成阻塞中 EOF 和 wait。定向 1/1，6 秒。首个隔离联调副本是开发中间版，SHA-256 `a1c8fc1805518a3945831a174eaf51b9be5486f95ae0801a7021287363fe4d84`，独立 inode 1097855，定向 11/11。桌面确认复制到独立 inode 1103293 后，已复核原件 inode 和摘要，仅删除本票共享源。此摘要不代表最终代码。未对桌面或 UI 做跨包修改、实机 picker 交互、真实模型质量测试或 release 性能复测。

### 首次五轮尝试与额外启动回归

首次在禁增量、六线程下连续运行。第 1 轮重编 13.29 秒，测试 5.75 秒，墙钟 19.762 秒，24/24，退出 0。第 2 轮构建 0.25 秒，测试 6.92 秒，23/24，退出 101。脚本立即停止，本轮未记录精确总墙钟。cleanup_barrier_survives_retry_rebind_and_reopen_until_confirmed 第一次 Start 收到 Rejected。白名单诊断 phase=initialize，failure=timeout，elapsed_us=2817795，marks_us=[2,17812,17930,17946,18328,24856,24859,25134,2817794,0,0,0]。已到 spawn 后等待 initialize，无法据此推断系统调度、签名或首执行的具体原因。与[历史记录](VERIFICATION.md)中的风险同类。没有放宽 2700 ms 初始化预算、三秒客户端断言或调整并发，没有预跑夹具。后续通过不抹去这次失败。

另以 incomplete_socketpair_key 覆盖宿主只写入 31 字节密钥就停住。此前六秒仍无 EOF，退出 101，墙钟 11 秒。增加完整密钥前缀三秒总预算，密钥缺失直接拒绝启动。密钥完整后可选生成器握手失败才允许离线降级。定向 2/2，墙钟 7 秒，退出 0。此改动只涉及启动密钥读取，与上述 Agent initialize 超时无因果结论。

## 最终复验命令

macOS 26.6.2 (25G83) arm64，Rust 1.98.1，Python 3.9.6，DAG 用 3.12.9。专属外盘 target、sccache、jobs=5，重任务串行。隔离 HOME，同时显式指定已有的 CARGO_HOME、RUSTUP_HOME。命令由工作区根执行，使用私有短 run 路径和合成夹具。

```sh
export TMPDIR=/Volumes/HexagonBuildCache/tmp RUST_TEST_THREADS=6 CARGO_NET_OFFLINE=true
export SCCACHE_DIR=/Volumes/HexagonBuildCache/sccache SCCACHE_CACHE_SIZE=30G
export SCCACHE_SERVER_UDS="$TMPDIR/hex-sccache.sock"
export CARGO_HOME=/Users/andyzheng/.cargo RUSTUP_HOME=/Users/andyzheng/.rustup
export HOME="$(mktemp -d "$TMPDIR/scope-home.XXXXXXXX")"
nice -n 15 cargo fmt -p hex-daemon -- --check
nice -n 15 rustfmt --edition 2024 --check crates/hex-daemon/tests/fixture/agent.rs
nice -n 15 python3 -B crates/hex-daemon/benches/test_daemon.py
(
  export CARGO_INCREMENTAL=0
  for round in 1 2 3 4 5; do
    nice -n 15 cargo test -p hex-daemon --test daemon --locked -- --test-threads=6 || exit 1
  done
)
nice -n 15 cargo check --workspace --all-targets --locked
nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings
PATH="/Users/andyzheng/miniconda3/bin:$PATH" nice -n 15 python3 scripts/check-workspace-dag.py
nice -n 15 cargo test -p hex-daemon --locked -- --test-threads=6
```

### 第二次尝试与最终连续五轮

密钥回归后第二次尝试仍在同一旧用例的首次 Start 出现 initialize / timeout。第 1 轮重编 1.78 秒，测试 6.76 秒，墙钟 8.608 秒，24/24，退出 0。第 2 轮构建 0.21 秒，测试 7.86 秒，墙钟 8.109 秒，23/24，退出 101。诊断 elapsed_us=2815479，marks_us=[2,13855,13933,13948,14200,20157,20160,20404,2815477,0,0,0]。同样立即中止，未接续计数。

给原断言增加了失败时的夹具入口计数，测试 Mach-O 使用 rustc 的体积优化 s，并显式保留 debug-assertions 和 overflow-checks。仍从相同源码在测试进程内编译，每个 HOME 写独立 inode，无预执行、无额外重试、无调整线程或放宽时限。不能仅由后续绿灯断言减小夹具体积消除了这类抖动。持续保留 concurrent_cold_start、dispatch_failure 和 cleanup_barrier 回归。

以下均为 2026-12-14 UTC，第三次从第 1 轮开始，五轮无失败或重试。

| 轮次 | 起始 UTC | 构建秒 | 测试秒 | 墙钟秒 | 最后结果 | 退出 |
| --- | --- | ---: | ---: | ---: | --- | ---: |
| 1 重编 hex-daemon | 14:03:36 | 3.24 | 6.60 | 12.159 | 24 passed, 0 failed, 0 ignored | 0 |
| 2 | 14:03:48 | 0.37 | 7.30 | 7.752 | 24 passed, 0 failed, 0 ignored | 0 |
| 3 | 14:03:56 | 0.11 | 5.27 | 5.420 | 24 passed, 0 failed, 0 ignored | 0 |
| 4 | 14:04:01 | 0.11 | 5.11 | 5.293 | 24 passed, 0 failed, 0 ignored | 0 |
| 5 | 14:04:07 | 0.11 | 5.30 | 5.483 | 24 passed, 0 failed, 0 ignored | 0 |

| 门禁 | 起始 UTC | 墙钟秒 | 最后输出 | 退出 |
| --- | --- | ---: | --- | ---: |
| cargo fmt | 14:03:35 | 0.375 | 无差异 | 0 |
| 独立 fixture rustfmt | 14:03:36 | 0.058 | 无差异 | 0 |
| Python 判断 | 14:03:36 | 0.231 | Ran 4 tests in 0.000s，OK | 0 |
| workspace check | 14:04:12 | 2.332 | Finished dev profile [unoptimized + debuginfo] target(s) in 2.28s | 0 |
| workspace clippy | 14:04:15 | 10.953 | Finished dev profile [unoptimized + debuginfo] target(s) in 10.86s | 0 |
| DAG | 14:04:25 | 0.424 | workspace policy OK，resolved graph OK | 0 |
| hex-daemon 全量 | 14:04:26 | 55.859 | 编译 4.86 秒，130 passed，0 failed，0 ignored | 0 |

最终 130 项含原有 110 项，新增 20 项均在 wire。以相同源文件单独编译且不执行，原夹具为 497680 字节，最终夹具 431008 字节。下面摘录最后一次命令输出，按 lib、main、auth、daemon、memory、platform、properties、store、wire、doc 的顺序列出测试统计。

```text
round1 2026-12-14T14:03:36Z elapsed=12.159 exit=0
    Finished `test` profile [unoptimized + debuginfo] target(s) in 3.24s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 6.60s
round2 2026-12-14T14:03:48Z elapsed=7.752 exit=0
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.37s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 7.30s
round3 2026-12-14T14:03:56Z elapsed=5.420 exit=0
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.11s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.27s
round4 2026-12-14T14:04:01Z elapsed=5.293 exit=0
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.11s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.11s
round5 2026-12-14T14:04:07Z elapsed=5.483 exit=0
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.11s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.30s
check 2026-12-14T14:04:12Z elapsed=2.332 exit=0
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 2.28s
clippy 2026-12-14T14:04:15Z elapsed=10.953 exit=0
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 10.86s
dag 2026-12-14T14:04:25Z elapsed=0.424 exit=0
workspace policy OK
resolved graph OK
full 2026-12-14T14:04:26Z elapsed=55.859 exit=0
    Finished `test` profile [unoptimized + debuginfo] target(s) in 4.86s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.14s
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
test result: ok. 24 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.14s
test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.72s
test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.38s
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.60s
test result: ok. 11 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.21s
test result: ok. 67 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 35.07s
test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.35s
```

## 回收与范围

本票专属临时 HOME、夹具、手工副本、测试仓库及工作树均回收。终检未发现本票 daemon、夹具或测试进程残留。工作区全量检查触发 Tauri 自动生成的四个忽略 schema 已回收。本票首次创建的专属 target 与原始临时日志在结果封存后回收。共享 sccache、服务、其他工作区与共享排除规则保持原样。仅留本地忽略的 Cargo 配置。交付以本分支相对 978d4590 的 git diff --name-only 为准，未推送、开 PR 或合并。
