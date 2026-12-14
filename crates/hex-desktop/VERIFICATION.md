# W1W-DESKTOP 本机验证

2026-12-14，分支 `w1w/hex-desktop-wire`，基点 `68145423324c52725fcc557ab8819a5b51d9a645`。macOS 26.6.2 (25G83)，Rust 1.98.1，Python 3.12.9。下方 W1B 为历史结果。W1W 取消断线续用旧订阅和空闲占键，调用方以 [README](README.md) 为准。

## 复核修复与冻结实物复测

在 `6a2e52fbb3c3e3090fca3a4955b173c531041b64` 上追加修复。变更限于桌面，保留 D08 的外盘目标目录、5 个构建任务和 sccache。含 build/dev 的依赖树中，唯一其他工作区包为 hex-protocol。以下结果取自修复后最后一轮。

| 检查 | 退出码 | 结果 |
| --- | --- | --- |
| cargo fmt -p hex-desktop -- --check | 0 | 通过 |
| cargo check --workspace --all-targets --locked | 0 | 通过 |
| cargo clippy --workspace --all-targets --locked -- -D warnings | 0 | 通过 |
| python3 scripts/check-workspace-dag.py | 0 | workspace policy OK，resolved graph OK |
| cargo test -p hex-desktop --locked -- --test-threads=6 | 0 | 48 通过，0 失败，4 项实物默认忽略 |
| 并发与退役回归 | 0 | 10 项连续 5 轮全部通过 |
| cargo test -p hex-desktop --locked -- --ignored --test-threads=6 | 0 | 4 项实物通过，0 失败 |

### 并发反例与证据

除注明外，测试在 `src/tests/wire_contract.rs`，使用独立临时目录、Mock UDS 和假热键注册器。

1. `status_reader_does_not_drop_a_native_press` 在另一线程持有状态读锁期间进入实际回调入口 `Shortcut::on_event`，Mock 收到全局急停，核对回执后才放开读锁。状态与按键共享读取绑定，消除原 try_lock 失败丢键。
2. `native_press_cannot_cross_idle_during_proof_or_reply` 分别延迟服务端证明和 Stopped 回执，同实例经历活跃 → 空闲 → 活跃。旧连接在证明后无写入，旧成功回执不生效，下一轮可发新急停并收到 Draining。连续活跃的新 seq 共用同一活动期。
3. `invalidation_excludes_each_nonblocking_fragment_without_blocking_queries` 分别让代际失效和活动期结束与首段写入竞争。普通 ListBots 在屏障内完成，失效须等本次非阻塞调用结束，接收端只读到前两个字节。每段写入均在 `Peer::try_live_write` 内核验，不跨 await 持有读锁。就绪 ACK 短写直接终止连接，不重放。
4. `src/tests.rs` 的 `delivery_failure_ends_only_one_stream_and_rejection_is_terminal` 与 `remote_unavailable_retires_only_its_id_and_drops_tail` 同批注入尾帧。失败流终止后按任务身份立即移出活跃表，尾帧被丢弃，旧 ID 冲突，新 ID 可以恢复。另验断连、原始 ResyncRequired 退役和普通取消屏障。
5. `stale_warning_keeps_history_and_shutdown_interrupts_backoff` 检查换代过滤告警时仍保留历史标志，并在第四次启动失败的 400 ms 退避中关闭，监督任务在 150 ms 内返回。预览、内部首帧和 UI 全局快照共用 `pair::local_snapshot`。
6. 50 次慢写期间注入回调至 Mock 收到完整请求，P50/P95/最大值 185/390.5/486.042 µs。100 次连接内 Ping P50/P99 为 23.792/28.5 µs。未计入物理按键与真实冻结耗时。

### 冻结实物 e6d6ff4b

后端提供的 `68145423` 加 `w1w/hex-daemon-wire` 未提交 debug 样本，按二进制摘要标识。源复制前后及独立可执行私有副本 SHA-256 均为 `e6d6ff4bbe4c517549780b0d0c266ddc3a7f20c3780c1cba3b057deab006e9dd`，副本运行后复核一致。只从 0700 私有目录运行，独立临时 HOME 和 run，cwd 为副本目录，清空继承环境，私有 stdin 双向鉴权。修复前先用同一副本验证，修复后复跑无协议不符。下文旧开发样本的 Unsupported 仅属历史。

- `src/tests.rs::real_sidecar` 10 轮完整宿主启动。Ping → CuaGlobalSnapshot → ProtocolInfo → 全新 CuaGlobalStatus(None) 首帧均同代，空闲无热键动作。独立 UI 流亦为 0 和空列表。10 次全局急停均收到 Rejected，影响 0。保留非受管实例、错误证明和退出检查。
- 修复前首次就绪 401.271 ms，等待 386.389 ms。修复后末轮 10 次就绪为 19.649–323.713 ms，3 次超过 100 ms，最慢一轮等待子进程 322.243 ms。1000 次连接内 Ping P50/P95/P99 为 31.75/78.583/197.083 µs。未证明冷启动稳定低于 100 ms。
- `src/tests/offline_sample/d20.rs::full_host_idle_and_d20` 走完整宿主。末轮 epoch 1797249419848，另订全局首帧 seq 1，内外代际一致，0 和空列表。零活跃急停为 Rejected，Idle，原因 `No managed run in scope`。DebugLogStatus 和 SetDebugLogging 确认关闭 → 开启 → 关闭，关闭后再次查询 Bot 无增量。
- 仅该忽略测试以自建的两个私有非 Git 目录规范路径取 SHA-256 构造 Directory。会话及日志状态回显均与两个夹具匹配后才定向操作。末轮全局 1833 字节，A 949，B 950。两个导出均在临时 HOME 的 exports 内，redacted 为真，文件大小匹配响应，包含各自会话 ID，未见另一区或全局会话 ID。清 A 后剩 2783 字节，B 和全局不变，最后清空测试日志为 0。字节数仅为观察值。此例验证分区透传和隔离，未验证可信路径授权或完整脱敏效果。
- `src/tests/offline_sample.rs` 两项低层离线实物复测通过。LocalHost，协议版本及最低版本均为 1，预览成功。聊天回放接实时 4+4 帧，原始 ResyncRequired 的 head 为 8。草稿回放、编辑及跨重启幂等确认通过。
- 活跃时同连接 S:seq ACK、Draining、Stopped、Quarantined 仍仅由 Mock 覆盖。未使用真实用户数据、外部模型、系统按键或真实 CUA，未测正式 UI 和签名包。测试子进程、临时会话、日志、导出及私有副本均在本轮回收，保留共享缓存。

## 重跑 W1W

仓库根目录使用 D08 本地配置。实物命令只对可信、离线的 W1W 开发实物执行。将 `HEX_TEST_DAEMON` 指向三次摘要核对通过的私有副本绝对路径，副本放在独立的 0700 目录中。可选 `HEX_WIRE_REPORT`、`HEX_TIMINGS`、`HEX_D20_REPORT`、`HEX_MOCK_TIMINGS` 指定四个不同的私有输出路径。

```sh
set -e
export PATH="/Users/andyzheng/miniconda3/bin:$PATH"
export TMPDIR=/Volumes/HexagonBuildCache/tmp RUST_TEST_THREADS=6
export SCCACHE_DIR=/Volumes/HexagonBuildCache/sccache SCCACHE_SERVER_UDS="$TMPDIR/hex-sccache.sock"
nice -n 15 cargo fmt -p hex-desktop -- --check
nice -n 15 cargo check --workspace --all-targets --locked
nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings
nice -n 15 python3 scripts/check-workspace-dag.py
nice -n 15 cargo test -p hex-desktop --locked -- --test-threads=6
test -x "${HEX_TEST_DAEMON:?请先设置已核验的私有副本绝对路径}"
nice -n 15 cargo test -p hex-desktop --locked -- --ignored --test-threads=6
for round in 1 2 3 4 5; do
  nice -n 15 cargo test -p hex-desktop --locked --quiet -- --test-threads=6 status_reader_does native_press_cannot invalidation_excludes remote_unavailable stale_warning_keeps delivery_failure_ terminal_ ui_resync_ reconnect_reauthenticates
  echo "round $round passed"
done
```

## 历史记录 · 6a2e52fb 与此前三个开发样本

### 当时结论

| 检查 | 退出码 | 结果 |
| --- | --- | --- |
| cargo fmt -p hex-desktop -- --check | 0 | 通过 |
| cargo check --workspace --all-targets --locked | 0 | 通过 |
| cargo clippy --workspace --all-targets --locked -- -D warnings | 0 | 通过 |
| python3 scripts/check-workspace-dag.py | 0 | workspace policy OK，resolved graph OK。含 build/dev 的工作区依赖只有 hex-protocol |
| cargo test -p hex-desktop --locked -- --test-threads=6 | 0 | 43 通过，0 失败，3 项真实 daemon 测试按需启用 |
| offline_sample 单跑 | 0 | 各样本 2 通过。真实子进程，桌面低层强类型通道，未发布宿主就绪 |
| real_sidecar 单跑 | 101 | 完整宿主首个 Ping 成功后 Query CuaGlobalSnapshot 返回 Unsupported，拒绝就绪 |

外盘挂载点 `/Volumes/HexagonBuildCache`，本地 Cargo 配置未提交。cargo metadata 解析为 `/Volumes/HexagonBuildCache/targets/w1w-desktop`，详细构建输出确认 `/Users/andyzheng/.local/bin/sccache` 包装 rustc，NUM_JOBS=5。检查串行。未清缓存。

### Mock 与反例

- `src/tests/wire_contract.rs` 新增 15 项，与 `src/tests.rs` 的独立临时目录、真实 UDS 和独立服务端 HMAC 共用夹具。空闲预览接活跃首帧及反方向均覆盖。首帧缺失不能就绪。用假注册器驱动与生产相同的请求处理逻辑，不操作系统键。
- `atomic_first_event_and_interleaved_ack_on_same_socket` 在同一连接读回 S:seq。重复、倒序、连续活跃、无操作空闲、跨轮迟到回执均不重复注册或误恢复。还覆盖半帧时主线程回调、错内外 ID、错代际、错布尔值、注册失败、主线程超时回 false、回执缺失、释放失败和快速重入。注销失败保持告警并停用注册，因为 global-hotkey 0.11.0 的 macOS 实现在调用系统注销前已经移除本地记录。
- `reconnect_reauthenticates_and_child_exit_invalidates_again` 在双 UI 流和慢写并存时断掉宿主流。两个旧 ID 各收一次本地错误，旧写结果未知。重新双向鉴权，预览、版本核对和新 S 首帧后，旧注销回调不会卸载新键。子进程退出用可控的 /bin/cat 句柄注入 reaper，UDS 对端仍是测试进程。另验相同 epoch 重连、正常退出静默、UI 流 EOF、RPC EOF、Pong/ProtocolInfo/流错代和 daemon 原始 ResyncRequired。保留 W1B 双屏障测试。
- `native_and_button_preserve_all_outcomes_and_session_scope` 对原生回调及会话按钮逐帧比较四态。错作用域、伪造宿主就绪、超时、明确拒绝和断连均不确认成功或重发。D20 仅验证查询在慢写期间完成、RPC 类型与回显匹配。不访问真实日志，不证明目录授权。
- 最终默认测试里，慢写未结束时注入 50 次原生回调到 Mock 解码全帧 P50/P95/最大值为 318.542/459.958/629.625 µs，100 次连接内 Ping P50/P99 为 37.625/57.667 µs。没有测量物理按键到冻结。

### 真实开发样本

从指定的 `/Volumes/HexagonBuildCache/targets/w1w-daemon/debug/hex-daemon` 只读取样。各次源复制前、复制后与独立 inode 私有副本 SHA-256 三者一致才运行，运行后复查副本。一次重链窗口内源路径短暂不存在，未能取得复制前摘要，该次副本已弃用。未将可重链的开发文件归因于未经核对的 git SHA。

| 私有副本 SHA-256 | 首次聊天进程 epoch 示例 | 低层聊天及草稿 | 完整宿主 |
| --- | --- | --- | --- |
| `7787813eebb94a2bc101c6089ecbf898524543708acc8c7e6e1e2cf32ad5d76f` | 1797248308282 | 2/2 | Unsupported |
| `7b284b2b58a14bdf6b17e55a4105b54399096822304c642a0c9030896be4f432` | 1797248332306 | 2/2 | Unsupported |
| `08dad0a7c1f7a2a0d65044092108ae08269c2a385a7641a9d76e99acb8c4cd46` | 1797248598630（最终复跑） | 2/2 | Unsupported |

`src/tests/offline_sample.rs` 使用生产启动和认证、Lane、Streams、帧配对及关停代码。仅测试编译允许 Ping 后独立测试传输，不设置应用 ready。每例为空 HOME 和私有 cwd，独立运行目录、stdin 密钥和双向证明。ProtocolInfo 为 LocalHost，协议版本及最低版本均为 1，安全整数上限 9007199254740991。首个未支持请求为 `QueryRequest::CuaGlobalSnapshot`，返回 `ErrorCode::Unsupported`，retryable=false。最终低层探测 request_id 为 `01a2745d-44c2-7754-9053-d3d35f931f34`。完整宿主不绕过该门槛。

1. ListBots 首 Bot → CreateSession(DirectBot, Unbound) → LoadSession(head=0) → UUIDv7 订阅 SessionTimeline(None) → SendMessage。核对 MessageAccepted、turn_id、订阅 ID、会话、代际、连续序号、已提交工具事件、离线文本和完成速率。新 ID 从 None 回放第一轮，接收第二轮实时流，共 4+4 帧。超前游标收到原始 ResyncRequired，head=8。退出并重启，epoch 改变，4 条会话记录和两轮回放一致。
2. StartComposeDraft(Group) 后订阅回放，核对增量和完整草稿。编辑首个 Bot 名再确认，返回两个 Bot、Group 与会话。认证退出并重启，对已知成功的同一草稿以新请求 ID 显式复验幂等，回执相同，Bot 数量净增 2。没有自动重放未确认写入。

当时尚未验证完整 W1W daemon 的全局首帧、真实快捷键注册回执、真实 D20、/demo 429、系统按键、真实 CUA、冻结时延、正式 UI 或签名包。未调用外部模型或触碰真实用户会话。更新后的可选 `tests/embedded.py` 已做 Python 语法检查，未启动 WKWebView。

---

# W1B-DESKTOP 本机验证

2026-12-14，macOS 26.6.2 (25G83)，arm64，Rust 1.98.1。分支 `w1b/hex-desktop`，基点 `e35aeb872baedcda2e80633d4e4dcd0e03710acd`。D08 的本地配置将 target-dir 指向外盘 cargo-target，jobs 为 5。未清共享缓存。共享目录曾命中只有 Ping 的旧协议编译产物，以下运行用 CARGO_INCREMENTAL=0 使 Cargo 重新检查本工作区的 hex-protocol。系统未设置 CURL_CA_BUNDLE，使用系统 CA。DAG 用带 tomllib 的 Python 3.12.9。

## 重跑

从仓库根目录串行执行。实物步骤默认使用本轮 `43bc8ca6` 的 release 文件。重跑历史 `be6f1fac` 时须同时切换为对应可信实物与摘要 `c8c0a9ace9f80d0ca9940da27291215df5e714d0358bcedb779e518aabe7d117`。不可用共享路径当前内容自行生成预期值。

```sh
set -e
export CURL_CA_BUNDLE="${CURL_CA_BUNDLE:-/etc/ssl/cert.pem}"
export TMPDIR=/Volumes/HexagonBuildCache/tmp RUST_TEST_THREADS=6 CARGO_HTTP_CAINFO="$CURL_CA_BUNDLE"
export PATH="/Users/andyzheng/miniconda3/bin:$PATH" CARGO_INCREMENTAL=0
work=$(mktemp -d "$TMPDIR/dsk.XXXXXX")
export HEX_MOCK_TIMINGS="$work/mock" HEX_TIMINGS="$work/real" HEX_TEST_DAEMON="$work/hex-daemon"
nice -n 15 cargo fmt -p hex-desktop -- --check
nice -n 15 cargo build -p hex-desktop --locked
nice -n 15 cargo check --workspace --all-targets
nice -n 15 cargo clippy --workspace --all-targets -- -D warnings
nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings
nice -n 15 python3 scripts/check-workspace-dag.py
nice -n 15 cargo test -p hex-desktop -- --test-threads=6
nice -n 15 cargo tree --locked -p hex-desktop --edges normal,build,dev --prefix none | grep '^hex-' | sort -u
for i in 1 2 3 4 5; do
  nice -n 15 cargo test -p hex-desktop terminal_ -- --test-threads=6
done
source_bin=/Volumes/HexagonBuildCache/cargo-target/release/hex-daemon
digest=5b5a77f425c261b4728fb3f0b265015471231187530652b918de7e0f3259691e
verify_desktop_artifact() {
  test -f "$1" && test ! -L "$1" || return 1
  test "$(nice -n 15 shasum -a 256 "$1" | cut -d' ' -f1)" = "$digest"
}
verify_desktop_artifact "$source_bin"
nice -n 15 cp -p "$source_bin" "$HEX_TEST_DAEMON"
verify_desktop_artifact "$source_bin"
verify_desktop_artifact "$HEX_TEST_DAEMON"
test "$(stat -f '%i' "$HEX_TEST_DAEMON")" != "$(stat -f '%i' "$source_bin")"
rc=0
nice -n 15 cargo test -p hex-desktop real_sidecar -- --ignored --test-threads=6 || rc=$?
verify_desktop_artifact "$source_bin"
verify_desktop_artifact "$HEX_TEST_DAEMON"
test "$rc" = 0
cat "$HEX_MOCK_TIMINGS"
echo
cat "$HEX_TIMINGS"
# 可选的历史嵌入模式抽查，另需相应的可信实物
# HEX_BUNDLED_DAEMON_SHA256="$digest" nice -n 15 python3 crates/hex-desktop/tests/embedded.py
# nice -n 15 cargo build -p hex-desktop --locked
unlink "$HEX_TEST_DAEMON"
unlink "$HEX_MOCK_TIMINGS"
unlink "$HEX_TIMINGS"
rmdir "$work"
```

初版 d12944d 的 format、build、check、两次 Clippy、DAG、默认测试和单独实物测试均退出 0。DAG 的 workspace policy 与 resolved graph 均 OK。依赖树中工作区成员只有 hex-desktop 和 hex-protocol。Cargo.lock 原有包版本无变化。默认离线 13 通过，0 失败，1 个实物测试隔离。实物单跑 1 通过。

## 初版实物与计时

用 git show 只读对照 `be6f1fac31fe71da74327d183d9a7182bbb9827a` 的 hex-daemon main、transport、auth、tests/daemon.rs、benches/daemon.py 和 VERIFICATION.md。上方 SHA-256 来自该验证记录，外盘已有 release 文件及私有副本测试前后匹配。没有重新链接。桌面测试使用 debug 客户端，每轮新建临时 HOME 和空存储。计时从并发获取两次 peer 前起，到完成创建目录、派生进程、密钥交付、握手、首个 Ping 校验且两次调用均返回为止。每轮验证只得到同一自有实例，第二宿主无权接管或关闭，错误密钥被拒，原宿主仍能 Ping。真实订阅和全局急停均为 Unsupported。Shutdown 获 Ok、Child 退出、socket 消失。客户端没有使用私有 Since。

| 采样 | 首样本 ms | 其余 9 次按顺序 ms | Ping N | P50 / P95 / P99 ms |
| --- | ---: | --- | ---: | --- |
| 候选副本第一次运行 | 142.086 | 45.375, 34.798, 33.223, 31.057, 37.804, 38.182, 31.218, 34.652, 34.769 | 1000 | 0.013792 / 0.024667 / 0.035334 |
| 最终复跑 | 99.247 | 31.524, 27.976, 31.385, 30.300, 30.847, 31.256, 31.403, 30.247, 31.399 | 1000 | 0.013459 / 0.019458 / 0.028375 |

单次启动 <100 ms 的目标有一次未达标，原因未拆分。每轮另开一条认证连接，连续 100 次从编码发出 Ping 前到解码校验 Pong 完成，排位取 ceil(N × q)。之前另一个开发中 debug 实物的首次副本曾为 1786 ms，第二次 95 ms，不并入候选统计。

## 初版离线反例

- Mock 使用临时 0700 目录、真实 macOS UDS 及独立服务端握手逻辑。100 次连接内 Ping P50 0.019500 ms，P99 0.109292 ms。保持慢命令未返回，同时让查询完成，再发 50 次急停。从创建请求前到 Mock 解码完整请求，含连接和握手，P50 0.107834 ms，P95 0.379417 ms，最大 0.447583 ms。未测物理按键至冻结。
- 验证通道饱和、错误类型和关联 ID、错误证明后零帧、超长或空帧、权限与链接、UID 不匹配判断、外部 socket 与锁、启动取消。真实同 UID 走系统调用，异 UID 用注入值测试判定。拒绝、未知字符串、超时及断线均不重发写请求。
- 两个 ID 独立恢复到 7 和 12，续订重复序号丢弃。默认取消不影响显式订阅。投递 2 失败仍从 1 续订。错误 ID 或载荷主题、永久拒绝都终止该流。

## 初版 macOS 桥接抽查

用仅本机回环的临时页面和独立标识，通过 TAURI_CONFIG 覆盖开发端口。将构建的 debug 桌面壳与已核验 release sidecar 并置在私有临时目录，HOME 和 CFFIXED_USER_HOME 指向其中的空目录。页面用 Tauri invoke 和事件监听依次调用状态、错路由 Ping、ListBots、全局急停、带 ID 的订阅与取消。两次启动均返回 connected、shortcut_registered=true，错路由 invalid_frame，查询与命令 unsupported，hex://server-frame 回传同 ID 的 unsupported 错误。仅观测到一个直接子进程 hex-daemon，两次均通过 NSRunningApplication 请求自有 PID 退出，退出 0，未留 socket。进程启动至页面上报状态为 3066 和 446 ms，含测试 HTTP 往返，不能作为正式 UI 首交互时延。

进程定向合成按键未观察到 Carbon 全局回调。未向其他应用或系统全局投键，未验证物理按键、后台焦点或真实冻结。正式 ui/dist、视觉首帧、发布签名和整机内存仍待集成。真实 Query、Command、Stream 成功路径与急停生效由 W1-WIRE 验收。本票需要复审的边界为原生快捷键、可信同目录可执行文件、私有管道和退出归属，无协议类型变更。

## 第一轮复核修复 b019dbf

基于 `d12944d848fc8676724a226836e3a77540cb0c3d` 追加，未改协议、锁文件或打包凭证。上面的重跑命令包含新增的嵌入抽查。以下均为本次修复的结果。

| 最终门禁 | 退出码 | 结果 |
| --- | ---: | --- |
| cargo fmt、cargo build --locked | 0、0 | 仅 hex-desktop |
| cargo check --workspace --all-targets | 0 | 全工作区 |
| cargo clippy --workspace --all-targets -- -D warnings | 0 | 未压制告警 |
| 同一 Clippy 加 --locked | 0 | 锁定依赖 |
| python3 scripts/check-workspace-dag.py | 0 | workspace policy 与 resolved graph 均 OK，cargo tree 含 build/dev 也只有 hex-protocol 一个工作区依赖 |
| cargo test -p hex-desktop -- --test-threads=6 | 0 | 23 通过，0 失败，1 实物测试隔离 |
| real_sidecar 单跑 | 0 | 1 通过，含错误密钥拒绝、外部实例隔离、真实拒绝及退出回收 |
| tests/embedded.py | 0 | 两轮 WKWebView 退出 0，socket 均消失 |

### 反例与修复

1. 原先同 request_id 可错配结果。现在对照 frames.rs 逐个配对操作与结果，只比较可回显的实体与范围。ListBots 收 GroupList、异会话 GetCuaRun、DeleteBot 收 GroupDeleted 或异 ID BotDeleted、旧会话 CancelTurn、旧运行 CUA 控制和过期急停回执均被拒绝。错读为 InvalidFrame，已发写入的未知或错配结果为 UnknownSideEffectInFlight，明确拒绝保留错误。拒绝、断线、未知回执和超时都不重放。
2. 原先握手 EOF 被当成证明错误。现在断线重新建立连接并全程双向认证，测试中断在收到客户端证明后，重连只续订到已投递的 42。完整错误 MAC 立即拒绝且不发请求。错误密钥时真实服务端可直接关连接，EOF 本身不证明身份。终止标记在错误投递前可见，测试阻塞旧任务的错误回调并立即用同 ID 新订阅，后者仍可独立取消。匿名按主窗和主题幂等，变更初始游标冲突，未知主题由强类型反序列化拒绝。最多 12 条流，每条串行读一帧并同步提交，不另建无界宿主队列。第 13 条被拒，投递失败不前移游标。JS 消费确认不在当前契约内。
3. 原先急停可等待启动锁。现在原生回调首行取时间，捕获已验证实例，按钮、原生键各自预留一个名额。异步排队、连接、握手和完整写入共享 200 ms 预算，超时立即停止继续写入并告警。慢命令保持未完成时，50 次注入 Pressed 和 Released 经过与原生回调相同的 on_key、调度与握手，到 Mock 解码完帧，P50 / P95 / 最大值为 0.267750 / 0.471958 / 0.771333 ms。额外 60 ms 握手延迟计入预算，未收到第二帧。阻塞握手用尽预算后无业务帧，已超时调度不连接，未就绪按键不会迟发给新实例。Mock 连接内 100 次 Ping P50 / P99 为 0.044792 / 0.089083 ms。
4. 原先自定义入口与随包二进制缺少显式约束。新增本地能力清单与主窗来源检查，导航和事件发送也复用相同条件。托盘和页面加载共用就绪判断。开发端口、嵌入 scheme、错误端口、错误标签、外部域名及凭据 URL 均有单测。嵌入和发布模式只认应用目录内、与编译期可信摘要匹配的实物，校验类型、属主、权限、路径、SHA-256，并在启动前后检查文件身份。测试缺 pin、内容替换、目录不符与链接均被拒。
5. 发现启动轮询有固定的 2 ms 休眠，已调为请求 100 µs，实际精度受 Tokio 与调度影响。没有提前结束计时，也没有清系统缓存。新采样如下。

### 同口径实物复测

仍使用历史 be6f1fac 的 release 候选和同一 SHA-256，副本为新复制、非新链接。每次新建 HOME 和空存储，从首次并发获取 peer 前到两次均返回且首个认证 Ping 验证完成。每组 10 次，首个样本保留。各轮另测 100 次连接内 Ping，合计每组 1,000 次。

| 轮次 | 首次 ms | 后续 9 次 ms（采集顺序） | Ping P50 / P95 / P99 ms |
| --- | ---: | --- | --- |
| 新副本 | 635.778 | 44.373, 51.893, 46.718, 47.386, 46.965, 47.291, 37.614, 37.421, 44.336 | 0.013667 / 0.022208 / 0.031292 |
| 最终复跑 | 168.981 | 94.201, 45.839, 46.229, 43.739, 38.248, 46.217, 44.802, 44.526, 26.473 | 0.013584 / 0.021375 / 0.031292 |

| 首样本分段 ms | 目录与预检 | spawn | 交付密钥至 socket 可用 | 连接与双向证明 | 首个 Ping |
| --- | ---: | ---: | ---: | ---: | ---: |
| 新副本 | 0.416 | 1.530 | 625.865 | 1.716 | 6.077 |
| 最终复跑 | 0.167 | 0.652 | 167.860 | 0.143 | 0.120 |

总时间另含锁获取、发布 peer 等少量开销。原 142.086 ms 首样本及本次两轮首样本均超 100 ms。等待阶段占本次两轮首样本的 98% 以上，其中包含系统装载、后端初始化、轮询与调度，未进一步归因。上述客户端为 debug 测试程序，嵌入发布的摘要计算没有混入此口径。

### 嵌入抽查与未证边界

独立脚本只在临时目录产生页面与应用布局，使用 debug + custom-protocol 和真实 WKWebView。临时 TAURI_CONFIG 更改页面目录与应用标识，为本机随机端口的结果收集器加一条 connect-src。主窗实际调用协议版本、状态、订阅、取消、急停。合法实物就绪后组合键注册成功，真实订阅事件和急停明确 unsupported，未知主题被拒。尝试跨源导航未到达收集器，原页面仍可调用本地命令。第二轮以同名、同属主的另一可执行文件替换副本，返回 unauthorized，未注册快捷键。未改正式签名，未用正式 UI。发布管线须为最终签名实物提供可信摘要，正式签名包及系统级装载验证仍需集成验收。

**全局活动契约仍有缺口。** 当前协议没有包含全部 CUA 运行的权威初始快照、代际、同步屏障和开始前确认。CuaEmergencyStopAck 也不回显 session_id。不能把单个运行 Idle、流失联或拒绝当作全局空闲。当前在自有 daemon 鉴权并通过 Ping 后注册，确认 Child 退出或宿主退出后释放，受管进程内空闲时仍可能占键。建议通过 W1-WIRE 提供全局活动代际和启动前注册确认，见 README。物理组合键、真实冻结、正式 UI 和真实后端三通道成功仍未验证。

## 第二轮复核修复与 43bc8ca6 实物复测

追加于 `b019dbfaad1c14758b60adb2f0e8e8b79aab3c6b`。沿用 D08 环境和上方命令，重型检查串行。工作区、协议和依赖边界不变。

| 检查 | 退出码 | 结果 |
| --- | ---: | --- |
| cargo fmt -p hex-desktop -- --check 与 cargo build -p hex-desktop --locked | 0、0 | 通过 |
| cargo check --workspace --all-targets | 0 | 通过 |
| cargo clippy --workspace --all-targets -- -D warnings | 0 | 通过 |
| 同一 Clippy 增加 --locked | 0 | 通过 |
| python3 scripts/check-workspace-dag.py | 0 | workspace policy 和 resolved graph 均 OK，含测试和构建依赖的工作区树只有 hex-desktop 与 hex-protocol |
| cargo test -p hex-desktop -- --test-threads=6 | 0 | 28 通过，0 失败，实物 1 项隔离 |
| terminal_ 定向串行重跑 | 0 | 5 轮，每轮 2 项通过 |
| real_sidecar -- --ignored --test-threads=6 | 0 | 1 通过，28 项过滤 |

### 终止、取消与 ID 复用

第一轮只覆盖回调已经送出错误后停住的场景。旧任务在投递前标记终止时，其他订阅可能提前清掉该条目。现在每次订阅独享完成通知。进入错误投递后仍保留原条目，直到宿主 emit 返回且收发循环结束。同 ID 的取消或复用仅等待这次任务，等待时不持有订阅表锁，旧等待者恢复后也不按 ID 删除条目。

- `terminal_before_delivery_fences_cancel_and_reuse_per_id` 阻塞在错误入队前。先订阅其他 ID，再使旧 ID 取消与重订都进入等待，验证其他 ID 仍可接收和取消。放行后新订阅才返回，延迟完成的旧取消不影响新订阅收发与取消。
- `terminal_notification_allows_immediate_id_reuse` 在模拟入队后、宿主回调返回前阻塞，收到通知即可发起重订。重订等宿主返回后才完成，不等待 JS 响应。Tauri 的 emit_to 返回不保证 WebView 已消费事件。UI 若需跨队列隔离，须使用不同 ID 并过滤旧事件。

### 关联校验与并发急停

按冻结的 session.rs 和 bot_group.rs 比较身份字段。创建、绑定和切换工作区时，同 scope_id 异 common_dir_hash 或 dir_hash 的回执均返回 UnknownSideEffectInFlight，显示名或脏文件数变化仍接受。LoadSession 逐条校验 entries 和 SwitchoverNotice.trace 的 session_id，异会话返回 InvalidFrame。DraftDelta.partial 和 DraftReady.draft 的 draft_id 必须同时匹配事件外层与订阅主题。UDS 测试先投递 seq 1，再对 seq 2 分别注入内层错、外层错、两层同错，均拒绝且游标停在 1。

同一原生急停名额保持首个回执未决，第二次按下立即返回 RateLimited，无第二条连接或延后重放，首次回执后名额释放。慢写期间 50 次注入快捷键回调到 Mock 解码完成的 P50 / P95 / 最大值为 0.125625 / 0.149250 / 0.161375 ms。Mock 连接内 100 次 Ping P50 / P99 为 0.017750 / 0.026583 ms。

### 新候选独立样本

后端实测源 `43bc8ca69c8b6bdf31a756058052cc1880400a54`，文档提交 `f7a4714b8eef2ebca3c3cf59948d04cf2e106413` 仅变更后端说明和验证记录。预期 SHA-256 为 `5b5a77f425c261b4728fb3f0b265015471231187530652b918de7e0f3259691e`。共享 release 源复制前、复制后、测试后和私有运行副本复制后、测试后共五次核对全部一致，副本与源 inode 不同。本次为已链接实物的新副本，未重新链接、未清缓存。

与历史桌面样本同口径。每轮全新临时 HOME 和存储，从两次并发获取 peer 前到验证首次 Pong 且两次获取均返回。每轮另开认证连接做 100 次 Ping，10 轮合计 1,000 次。两版本分列，不合并统计。

| 桌面新副本 | 首次就绪 ms | 后续 9 次就绪 ms（采集顺序） | Ping P50 / P95 / P99 ms |
| --- | ---: | --- | --- |
| be6f1fac 第一轮分段测试（历史） | 635.778 | 44.373, 51.893, 46.718, 47.386, 46.965, 47.291, 37.614, 37.421, 44.336 | 0.013667 / 0.022208 / 0.031292 |
| 43bc8ca6 本轮 | 570.379 | 27.186, 22.309, 24.650, 23.272, 31.245, 25.414, 15.840, 17.021, 26.465 | 0.020875 / 0.136375 / 0.237541 |

本轮首样本按毫秒拆分为预检 0.840209、spawn 4.004333、密钥交付至 socket 可用 558.553542、连接及双向握手 1.417541、首个 Ping 5.358542。总时长 570.379250 ms 还包括锁获取和发布等开销，等待占 97.93%。首次仍超过 100 ms，后续 9 次中位数 24.650458 ms，均低于 100 ms。Ping 最大 0.507750 ms，P99 满足 1 ms 目标。原始 142.086 ms 及各轮超标样本均保留，冷首启交由后端与集成继续排查。

每轮核对同一受管进程、外部宿主拒绝接管、错误密钥无法认证、正确密钥双向握手及 Ping、默认订阅和全局急停真实 Unsupported、Shutdown 返回 Ok、自有 Child 退出并删除 socket。测试后检查 10 个采样 PID 均已退出。临时目录及私有副本已清理。未增加 W1-WIRE 成功路径。本轮沿用已接受的受管实例鉴权后注册与确认退出释放例外，不声称验证了物理按键、真实冻结、正式 UI 或发布签名包。
