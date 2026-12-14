# W1W-DAEMON 独立复核修订

本节为 `ab052a40bb282de1e7d238d746085b44265f9aa4` 后的复核结果，分支 `w1w/hex-daemon-wire`，最初基线仍为 `68145423324c52725fcc557ab8819a5b51d9a645`。[VERIFICATION.md](VERIFICATION.md) 保留上次交付及更早的历史记录。本报告更新其中的交接、引导、生成、计量、CUA 和日志条目。仅 hex-daemon 变更，依赖和锁文件不变。

## 定向复验索引

在下文的 D08 环境执行 `nice -n 15 cargo test -p hex-daemon --test wire --locked -- <过滤前缀> --test-threads=6`。下列前缀均在 `tests/wire.rs`。通过真实认证 UDS 验证公开行为，受控 CUA 和合成存储由进程内宿主提供。独立子进程由用例直接启动，包括安装、PTY 和本机生成器路径。

| 复核项 | 变更和原始反例 | 复验前缀 |
| --- | --- | --- |
| 1 交接和 D20 | 原导出行的 backend_id 与 Switchover 目标不同，中断前读到 Streaming。改为同一事务写新代、目标、封存内容，下一次调度核验后提交导入回执和同步水位 | scoped_diagnostics、interrupted_handoff、manual_import、quota_drains、manual_switch |
| 2 预选 | 移除后普通 SendUserMessage 报 BackendUnavailable。改为目录变更时清除失效身份，开机也清理历史遗留值 | next_choice、editable_roster |
| 2 速率 | 完成后新订阅 65.57377049180327，重启后报表实时值 64.98194945848375。本次将每个 turn 的实时贡献放在单写者临时表，结束、取消和切换在事务中移除，账本保留累计值 | live_card_drains、simultaneous_rates、usage_tick、live_speed、ledger_lock |
| 3 计划 | 无离线包仍给 InstallPlanReady，有包换连接却 Unauthorized。改为实际校验预置文件后签发同代一次性计划 | no_release、verified_staging、plan_expires、backend_snapshots |
| 3 探测与 PTY | false 时仍发现额外 PATH，改正后已选择的测试 CLI 仍返回 Unsupported。现按显式选项检查，登录仅使用本连接已绑定的签名候选 | explicit_probe、backend_snapshots |
| 3 句柄 | 初始私有入口缺失，E0599。现由持有活跃账户的宿主获取不透明引用并走公开 BindBackendCredential | enrollment_reference、backend_snapshots |
| 4 生成 | 原进程不识别本机生成器启动模式，无法连接。改为受信启动器准入、逐次接收、校验和提交，待生成时拒绝抢先确认 | local_generator_streams、generator_cancel、model_group、draft_replay |
| 5 许可与轮次 | admit 后尚暂停却 permitted。A → A+B → A 折叠后因内容相同无新帧，读取 WouldBlock | control_requires、unchanged_active、shortcut_rounds、shortcut_proof |
| 5 单运行状态 | 首次空闲和清理后原来都超时。空闲明确返回关联 NotFound，已观察运行的订阅在移除时收到真实终态 | idle_global、control_requires、shortcut_proof |
| 6 D20 | 合法混合大小写 UUID 在重编码后逃过高熵判定，原始 max_bytes 为 52428800。新增原始行检查，写入、重开和导出上限统一为 50000000 字节 | export_checks、concurrent_rotation、scoped_diagnostics、persisted_toggle |

## 交接和计量边界

- `wire/turns/handoff.rs` 把离线胶囊的可变输入、源 attempt、源和目标身份以及水位封存在独立插入记录中。核心类型没有 serde，故以版本化记录和 SHA-256 封存整个交接，常量部分按版本重建。事务复查持久活动代，变更 epoch 时同时切换 backend 和 model，状态为 Switching。此时既没有已同步事件也没有成功日志。下一次调度从数据库重读并核对封存摘要、源 attempt、身份和目标，重建并通过核心胶囊校验。同步驱动没有未清理的子进程。导入目标、身份和已有回执后，清理确认、激活、导入回执、账本和流随同一事务生效。失败会回滚整笔提交，重启时无未知写的未完成离线交接安全取消。未知写保持挂起。没有把模拟驱动核验外推为供应商导入成功。
- manual_import 使用隔离测试数据库注入导入回执写入错误，断言只取自公开时间线、用量和导出。成功时手动切换同步到 1，日志序号 2。scoped_diagnostics 的工作区 429 同步到 2，日志序号 3，并核对真实 session、turn、Bot、后端和 epoch。quota_drains 检查双 Bot 只有一条故障交接，每人各一回执。原 P1 迟到结果栅栏及清理屏障仍运行。
- 预选按会话、Bot、后端和模型匹配，编辑与删除时在同一事务校验。只重排不会丢失有效身份。删除后再加入同槽不会复活失效预选。实时卡片聚合仍在输出的各 lane，取消一个不会将其他生成清零。历史均速仍用总输出与 active_generation_ms 的比值，实时 KPI 与微卡共用当前值。

## 宿主与桌面联调

### 引导、安装和引用

- `GuideBackend(RequestInstallPlan)` 仅支持宿主启动时提供已预置、签名及摘要可验证的 Codex 包。没有包或预置内容已不可用会返回 BackendUnavailable。实际版本、官方来源与目标目录来自 Preview。计划归当前进程、已鉴权应用和指定 backend，单次使用，30 秒有效，最多保留 32 个未过期计划。桌面可在新连接用原 plan_id 和 backend_id 调 ConfirmInstall。确认再次通过 AuthGate，并复用平台对源文件、目标目录、签名和私有副本的核验。同步硬链接发布核验过的 inode，不覆盖既有文件，避免短连接退出时杀掉正在发布的子进程。回执 run_ref_id 等于 plan_id。原私有 PreviewInstall / Install 仍绑定原连接。
- 成功测试仅复制系统自带的签名空操作文件到合成暂存位置，验收目标在临时 HOME，不运行该文件。旧正向计划断言保留，给它提供了真实可核验的暂存夹具。另测无包、错误关联、同代换连接、重复、换代、实际过期 30050 ms、篡改及发布后再次申请。没有下载或安装真实产品。
- ProbeAllBackends(false) 使用固定系统目录和宿主 HOME 下的确定性目录。true 额外使用启动宿主已提供的 PATH 绝对项，不执行 shell，不读取用户配置。若需要独立的登录 shell 路径快照，现有布尔字段没有携带来源，须在受信任启动器准备好受控 PATH。成功探测不表示授权。
- PTY 和凭据是连接私有的。受管宿主用 ListBackends 找 profile，在同一持久认证连接用既有私有 Inspect、Bind 选择签名候选，再发公开 GuideBackend(StartPtyLogin)。只有固定适配器的固定参数可用。ReadGuide、WriteGuide、CloseGuide 仍在原私有连接，测试只读取签名夹具输出。PtyLoginOpened 的 pty_session_id 是展示引用，不能独立重连。没有运行实际登录或浏览器 OAuth。StartOAuthLogin 仍为 Unsupported，冻结命令缺少可信提供方配置与回调校验接口。
- 既有私有登记完成后，通过同一连接的 `Request::Enrollment(profile)` 取 `Reply::Enrollment(reference, fingerprint)`，再将这两项和 backend_id 交给公开 BindBackendCredential。引用每次登记重新签发，指纹取自不透明引用，不从凭据派生。认证连接、活跃账户、绑定目的、CLI 类型及摘要必须吻合。仅所属连接的 ListBackends 投影 Configured 和引用，未宣称 Authenticated，不向共享快照泄漏。撤销或断线失效。成功测试采用合成 SecretStore，未读系统凭据。普通桌面一命令一连接只能处理可重连的安装计划。若要支持完整 PTY 和登记流程，需宿主持有专用连接和这些私有入口。冻结公开协议没有登记签发命令、原生回调或 PTY 读写命令。

### 本机生成器

- 默认启动仍使用明确标注的 Offline template。没有把该路径计入生成器验证。新增 `hex-daemon <run> --local-composer-v1`，只允许启动宿主通过 stdin 继承一个双向匿名 Unix socketpair 端点，不能同时接受其他参数。宿主先写私有应用引导的 32 字节，再按原四字节大端长度加 JSON 发送 `{"type":"ready","version":1}`。外部普通 RPC 无法设置、替换端口或指定程序和参数。没有网络、真实模型、供应商登录或系统操作。
- 应用照常通过独立认证 UDS 发 StartComposeDraft，按回执 draft_id 订 ComposeDraft(None)。宿主端口收到 `{draft_id,kind,prompt}`。每条响应带相同 draft_id 和 type，delta 与 ready 含 members 数组，每个成员只允许 name 和 soul，另提供 rationale，完整群还需 title。每次为当前提案快照，可逐次细化。应用第一条 DraftDelta 可在提供 ready 前读到。每一帧独立事务，按序号回放，完整前即使客户端自行把 complete 改为 true 也不能确认。成员槽来自本地目录，权限只读，额外工具字段被拒。只有 ConfirmComposeDraft 才能落成 Bot 和群，相同确认只提交一次。
- 适配器可发送 cancelled 或 failed 结束，分别映射为 UserCancelled 或 BackendUnavailable 的 DraftFailed。未完成任务重启转失败并保留已发增量。每个响应有 64 KiB 帧限制，每次最多 128 帧，单读超时 15 秒，独立线程串行处理，排队上限 4。取消是宿主适配器的终止信号。公开 Unsubscribe 只退订，不会取消其他观察者的任务。冻结协议没有按 draft_id 主动取消生成的命令，若需 UI 触发生成取消，宿主要提供对应控制或上游新增取消命令。当前桌面没有接入此启动模式。实测为受控本地生成器，未验证模型质量。
- 最短复验参照 `tests/wire.rs::composer_daemon` 与 `local_generator_streams_before_ready_and_replays_confirm_once`。开发期探针从发送 StartComposeDraft 前量至独立连接解析首帧后，含分配、订阅、Ping 栅栏和受控适配器。两次为 1401、987 µs，重新序列化 StreamPayload 为 738、739 字节。此临时探针初次触发 clippy 的 print_stderr，现已移除，保留帧大小和先后关系断言。

### CUA 和 D20

- prepare 创建 PausedForDecision，admit 仅领用一次预约，仍暂停且不可执行。Resume 或 HandBackToAgent 进入 RunningBackground 并换轮。只有当前轮的同一已鉴权订阅在时限内完成 `S:seq` 确认，且运行仍持有 Issued，permitted 才为真。ACK 本身不更新轮次。接管、断线、退订、换代和停止都立即使旧许可失效。unchanged_active 用分帧 Ping 阻塞订阅连接的读端，在另一连接使 B 加入再撤销。A 内容不变仍收到新 seq，旧请求被拒，同轮无重复推送。shortcut_proof 复用相同 S 和 seq 跨重启拒绝旧 epoch。
- 全局空闲仍有权威 0 和空列表。单运行 CuaStatus 首次无匹配时给出带订阅 ID 的 NotFound，因为该载荷无法编码空运行。已被观察的运行保留独立终态回执，在移出集合前写入，订阅者随后可读到 Aborted 或 Completed。四种停止结果核对许可、状态、清理可信度、原因和数量。本轮只测试受控宿主与真实 UDS，未执行 CUA、触碰快捷键或重跑桌面。[历史报告](VERIFICATION.md) 中 78d8dfe0 的桌面实物证据仍仅适用于原开发样本。
- 50,000,000 字节同时满足十进制 50 MB 和 50 MiB，跨分区最多七份。concurrent_rotation 保留原预置恰好 50 MiB 的断言，外部人工预置数据状态照实报告，受管写入或重开时按更严预算裁剪。导出先校验闭合结构，检查原始行，再重编码并复检。export_checks 使用能正常解析为 UUID 且会被 SecretRedactor 判为高熵的合成值，检查拒绝导出并回收部分文件。
- 锁文件不含 tracing-subscriber，继续使用原子开关。关闭时 route 在创建计时与日志行之前检查 AtomicBool，调度器跳过额外会话查询与 trace 构造。日志写锁内再核对关闭状态，避免热切换时旧请求在关闭后写入。启动失败仍有轻量白名单诊断。scoped_diagnostics 验证切换期间同一轮继续到达终态及导出，persisted_toggle 验证偏好跨启动，未用人为内存占位或调低门限。

## 最终代码、门禁与事故记录

代码提交 `d651109b16d73b6197e43acdcb339358d3318e8f`。macOS 26.6.2 (25G83) arm64，Apple M3 Pro，11 逻辑核，18 GiB 内存，Rust 与 Cargo 1.98.1，系统 Python 3.9.6，DAG 为 3.12.9。外盘专属 target，五个构建任务，沿用 sccache。以下命令均从工作区根按顺序执行。未清共享缓存，未关闭任何保护。

```sh
export RUST_TEST_THREADS=6 TMPDIR=/Volumes/HexagonBuildCache/tmp
export SCCACHE_DIR=/Volumes/HexagonBuildCache/sccache
export SCCACHE_SERVER_UDS="$TMPDIR/hex-sccache.sock" CARGO_NET_OFFLINE=true
if [ -n "$CURL_CA_BUNDLE" ]; then export CARGO_HTTP_CAINFO="$CURL_CA_BUNDLE"; fi
(
  export CARGO_INCREMENTAL=0
  for round in 1 2 3 4 5; do
    nice -n 15 cargo test -p hex-daemon --test daemon --locked -- --test-threads=6 || exit 1
  done
)
nice -n 15 cargo fmt -p hex-daemon -- --check
nice -n 15 rustfmt --edition 2024 --check crates/hex-daemon/tests/fixture/agent.rs
nice -n 15 python3 -B crates/hex-daemon/benches/test_daemon.py
nice -n 15 cargo check --workspace --all-targets --locked
nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings
PATH="/Users/andyzheng/miniconda3/bin:$PATH" nice -n 15 python3 scripts/check-workspace-dag.py
nice -n 15 cargo test -p hex-daemon --locked -- --test-threads=6
```

| 六线程轮次 | 构建秒 | 测试秒 | 墙钟秒 | 结果 | 退出码 |
| --- | ---: | ---: | ---: | --- | ---: |
| 1 重编译 hex-daemon | 6.69 | 5.49 | 13.00 | 24/24 | 0 |
| 2 热 | 0.26 | 5.04 | 5.34 | 24/24 | 0 |
| 3 热 | 0.10 | 4.94 | 5.09 | 24/24 | 0 |
| 4 热 | 0.14 | 4.95 | 5.15 | 24/24 | 0 |
| 5 热 | 0.10 | 5.01 | 5.15 | 24/24 | 0 |

本次连续五轮没有失败或重试。第一轮使用既有依赖缓存，每轮独立编译测试夹具，无预热。原 22 项、受控并发 Start 和真超时/拒绝诊断均在内。前票 initialize 超时、受控延迟叠加及首轮 21/22 的归因限制仍见 [历史报告](VERIFICATION.md)。本轮开发期 PTY 读取初次收到 Pending，改为在原有两秒时限内按既有 guide_read_min 的分帧约定收取，未重发登录或 Start。

| 门禁 | 墙钟秒 | 退出码 | 结果 |
| --- | ---: | ---: | --- |
| fmt 与独立 fixture rustfmt | 0.17、0.02 | 0、0 | 通过 |
| Python 判定 | 0.06 | 0 | 4/4 |
| workspace check | 4.03 | 0 | 全目标 |
| workspace clippy | 3.21 | 0 | 全目标，警告视为错误 |
| DAG | 0.45 | 0 | workspace policy OK，resolved graph OK |
| daemon 全量 | 50.44 | 0 | 102/102，0 忽略。lib 1、auth 1、daemon 24、memory 7、platform 7、properties 4、store 11、wire 39、文档 8。旧 61 加前票 25 加本次 16 |

## 性能原始数据

```sh
d=crates/hex-daemon
target=/Volumes/HexagonBuildCache/targets/w1w-daemon
bin="$target/release/hex-daemon"
out=$(mktemp -d "$target/recheck-XXXXXXXX")
nice -n 15 cargo build -p hex-daemon --release --locked
nice -n 15 shasum -a 256 "$bin"
HEX_BENCH_RAW="$out/w1w-recheck-release.json" nice -n 15 python3 -B "$d/benches/daemon.py" "$bin"
echo "$?"
nice -n 15 shasum -a 256 "$bin"
nice -n 15 cp -n "$bin" "$out/hex-daemon"
cmp "$bin" "$out/hex-daemon"
nice -n 15 shasum -a 256 "$out/hex-daemon"
HEX_BENCH_RAW="$out/w1w-recheck-copy.json" nice -n 15 python3 -B "$d/benches/daemon.py" "$out/hex-daemon" 1 1000 0 1
echo "$?"
nice -n 15 shasum -a 256 "$out/hex-daemon" "$bin"
```

构建耗时 27.06 秒，退出 0。未预热、未删首样。源文件 `/Volumes/HexagonBuildCache/targets/w1w-daemon/release/hex-daemon` inode 1001103，首副本 `recheck-glmsfzKT/hex-daemon` inode 1001117，同一外盘，各 7316704 字节。构建后、源测后、副本测前、副本测后、源复核 SHA-256 均为 `4462811d7f0bde8561c54a5dcca30d3d1ff62a77555861737a7f4950521474d2`。cmp 成功。每次使用新的临时 HOME、cwd 和私有握手，计时从启动前至服务端证明核验完成。

| 项目 | n | 最小 | P50 | P95 | P99 | 最大 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 源链接后首次就绪 ms | 1 | 625.592875 | 625.592875 | 625.592875 | 625.592875 | 625.592875 |
| 源后续热启 ms | 29 | 7.526000 | 8.250916 | 8.843625 | 8.969500 | 8.969500 |
| 副本首次就绪 ms | 1 | 270.186542 | 270.186542 | 270.186542 | 270.186542 | 270.186542 |
| 源已鉴权 Ping ms | 10000 | 0.011959 | 0.015584 | 0.020375 | 0.024583 | 0.119875 |
| 副本已鉴权 Ping ms | 1000 | 0.012875 | 0.015208 | 0.052167 | 0.073083 | 0.233833 |
| 源空闲 RSS MB | 480 | 7.700480 | 7.733248 | 7.733248 | 7.733248 | 7.733248 |

- [源样本](benches/w1w-recheck-release.json) 30 个子进程退出 0，基准退出 1。启动 1/30 超出 100 ms，已鉴权 Ping P99 低于 1 ms。RSS 在空闲 60 秒后每 250 ms 记录一次，以十进制 MB 计，低于历史 10–25 MB 区间，未填充。
- [副本样本](benches/w1w-recheck-copy.json) 子进程退出 0，基准退出 1。首次就绪超标，Ping 通过，10.452992 MB 单点没有等待空闲，未纳入空闲统计。
- 源和副本首轮分别在 621.205542、264.027083 ms 首次观察到 stdin 已读空，至完成双向认证还用 4.387333、6.159459 ms。热启 29 次观察后剩余 P50 为 2.910708 ms。FIONREAD 采样包含进程调度和观察延迟，无法独立归因到系统签名机制。首启目标仍未达成。
- [受控生成与空闲帧样本](benches/w1w-recheck-composer.json) 为同一 release 附加启动，使用私有 socketpair 和两个独立认证客户端，退出 0。Python 3.9.6 逐次交替请求 Bot 和 Group，各 10 次。每次从 StartComposeDraft 发出前计时，收回执和宿主请求后用新订阅 ID 加 None 订阅，并以 Ping 确认已挂接。宿主按请求文本生成单成员 delta，读到该帧才发 ready，群再加第二个成员。用 monotonic_ns 至客户端读满并解析首个事件，从命令起算 P50/P95/最大为 0.602333/1.179834/1.202000 ms，从适配器发送 delta 前起算为 0.214000/0.630583/0.648166 ms。帧大小含 4 字节长度，首增量 859–863 字节，完成帧 856–1492 字节。只衡量本机受控生成和协议开销。
- 同次退出前另订微卡、全局 CUA、后端状态和空闲 CuaStatus，依次取到 1、1、8 帧和 NotFound。Ping 栅栏后 5.010056958 秒各秒额外帧均为 0。未使用真实 CUA 或用户数据。

## 回收与提交范围

复验结束后重新核对源和副本的 SHA-256、临时目录和副本 inode，已回收本轮临时副本、门禁临时输出及 recheck-glmsfzKT 目录。未发现本次启动的 daemon 或测试夹具进程残留。保留专属 target 下的常规 release 产物和上述三份原始样本。相对 ab052a40 的修订包括 18 个源码和测试文件，以及本报告、历史报告的入口和三份样本，均位于 crates/hex-daemon。
