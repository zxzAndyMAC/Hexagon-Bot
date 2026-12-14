# W1B-DESKTOP 本机验证

2026-12-14，macOS 26.6.2 (25G83)，arm64，Rust 1.98.1。分支 `w1b/hex-desktop`，基点 `e35aeb872baedcda2e80633d4e4dcd0e03710acd`。D08 的本地配置将 target-dir 指向外盘 cargo-target，jobs 为 5。未清共享缓存。共享目录曾命中只有 Ping 的旧协议编译产物，以下运行用 CARGO_INCREMENTAL=0 使 Cargo 重新检查本工作区的 hex-protocol。系统未设置 CURL_CA_BUNDLE，使用系统 CA。DAG 用带 tomllib 的 Python 3.12.9。

## 重跑

从仓库根目录串行执行。以下命令中的 release 实物需已存在且与后端记录的哈希完全一致。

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
nice -n 15 cp -p /Volumes/HexagonBuildCache/cargo-target/release/hex-daemon "$HEX_TEST_DAEMON"
digest=c8c0a9ace9f80d0ca9940da27291215df5e714d0358bcedb779e518aabe7d117
test "$(nice -n 15 shasum -a 256 "$HEX_TEST_DAEMON" | cut -d' ' -f1)" = "$digest"
nice -n 15 cargo test -p hex-desktop real_sidecar -- --ignored --test-threads=6
cat "$HEX_MOCK_TIMINGS" "$HEX_TIMINGS"
rm -f "$HEX_TEST_DAEMON" "$HEX_MOCK_TIMINGS" "$HEX_TIMINGS"
rmdir "$work"
```

最终 format、build、check、两次 Clippy、DAG、默认测试和单独实物测试均退出 0。DAG 的 workspace policy 与 resolved graph 均 OK。依赖树中工作区成员只有 hex-desktop 和 hex-protocol。Cargo.lock 原有包版本无变化。默认离线 13 通过，0 失败，1 个实物测试隔离。实物单跑 1 通过。

## 实物与计时

用 git show 只读对照 `be6f1fac31fe71da74327d183d9a7182bbb9827a` 的 hex-daemon main、transport、auth、tests/daemon.rs、benches/daemon.py 和 VERIFICATION.md。上方 SHA-256 来自该验证记录，外盘已有 release 文件及私有副本测试前后匹配。没有重新链接。桌面测试使用 debug 客户端，每轮新建临时 HOME 和空存储。计时从并发获取两次 peer 前起，到完成创建目录、派生进程、密钥交付、握手、首个 Ping 校验且两次调用均返回为止。每轮验证只得到同一自有实例，第二宿主无权接管或关闭，错误密钥被拒，原宿主仍能 Ping。真实订阅和全局急停均为 Unsupported。Shutdown 获 Ok、Child 退出、socket 消失。客户端没有使用私有 Since。

| 采样 | 首样本 ms | 其余 9 次按顺序 ms | Ping N | P50 / P95 / P99 ms |
| --- | ---: | --- | ---: | --- |
| 候选副本第一次运行 | 142.086 | 45.375, 34.798, 33.223, 31.057, 37.804, 38.182, 31.218, 34.652, 34.769 | 1000 | 0.013792 / 0.024667 / 0.035334 |
| 最终复跑 | 99.247 | 31.524, 27.976, 31.385, 30.300, 30.847, 31.256, 31.403, 30.247, 31.399 | 1000 | 0.013459 / 0.019458 / 0.028375 |

单次启动 <100 ms 的目标有一次未达标，原因未拆分。每轮另开一条认证连接，连续 100 次从编码发出 Ping 前到解码校验 Pong 完成，排位取 ceil(N × q)。之前另一个开发中 debug 实物的首次副本曾为 1786 ms，第二次 95 ms，不并入候选统计。

## 离线反例

- Mock 使用临时 0700 目录、真实 macOS UDS 及独立服务端握手逻辑。100 次连接内 Ping P50 0.019500 ms，P99 0.109292 ms。保持慢命令未返回，同时让查询完成，再发 50 次急停。从创建请求前到 Mock 解码完整请求，含连接和握手，P50 0.107834 ms，P95 0.379417 ms，最大 0.447583 ms。未测物理按键至冻结。
- 验证通道饱和、错误类型和关联 ID、错误证明后零帧、超长或空帧、权限与链接、UID 不匹配判断、外部 socket 与锁、启动取消。真实同 UID 走系统调用，异 UID 用注入值测试判定。拒绝、未知字符串、超时及断线均不重发写请求。
- 两个 ID 独立恢复到 7 和 12，续订重复序号丢弃。默认取消不影响显式订阅。投递 2 失败仍从 1 续订。错误 ID 或载荷主题、永久拒绝都终止该流。

## macOS 桥接抽查

用仅本机回环的临时页面和独立标识，通过 TAURI_CONFIG 覆盖开发端口。将构建的 debug 桌面壳与已核验 release sidecar 并置在私有临时目录，HOME 和 CFFIXED_USER_HOME 指向其中的空目录。页面用 Tauri invoke 和事件监听依次调用状态、错路由 Ping、ListBots、全局急停、带 ID 的订阅与取消。两次启动均返回 connected、shortcut_registered=true，错路由 invalid_frame，查询与命令 unsupported，hex://server-frame 回传同 ID 的 unsupported 错误。仅观测到一个直接子进程 hex-daemon，两次均通过 NSRunningApplication 请求自有 PID 退出，退出 0，未留 socket。进程启动至页面上报状态为 3066 和 446 ms，含测试 HTTP 往返，不能作为正式 UI 首交互时延。

进程定向合成按键未观察到 Carbon 全局回调。未向其他应用或系统全局投键，未验证物理按键、后台焦点或真实冻结。正式 ui/dist、视觉首帧、发布签名和整机内存仍待集成。真实 Query、Command、Stream 成功路径与急停生效由 W1-WIRE 验收。本票需要复审的边界为原生快捷键、可信同目录可执行文件、私有管道和退出归属，无协议类型变更。
