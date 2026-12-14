# #140 桌面定向复验

本轮源码为 `w1w/scope-desktop` 的 `4cab37ecba8af96ca2b56b3d347173a78043a9e1`，以上轮 `eada42ee` 为起点。相对 4cab37ec，仅调整一条测试断言的 rustfmt 换行并补交接文档，生产代码未变。第一轮历史数据见 [原交接](W1W-SCOPE.md)，当前调用约定见 [README](README.md)。

## 输入与边界

- 外盘证据目录为 `/Volumes/HexagonBuildCache/targets/w1w-scope-desktop/verified-ui-2a49c070.H7n6SN5o/evidence`。首个受阻窗口的整份隔离副本已删除。重新从 `2a49c070e022fbad2c48224b4ce591e3f233f8c5` 提取 ui 和 packages，ui 树与 `64e9049f5042bd77c486cdbfa66029c2ad64e1c0` 相同，树 ID 为 `e8f10a82e8e10362d59d060c697c6d1def6c99c4`。Node 24.18.0、npm 11.16.0。全新离线 ci 安装 619 包，标准 `npm run build` 包含 tsc -b 和 Vite，均退出 0，TS2366 消失。仍有分块超过 500 kB 的提示。95 项产物摘要见 `ui.sha256`，入口 `index-BUDrpQoc.js` SHA-256 为 `f9c4db26a27625381083071011b1a355294d10222c4c4ad3a9c7b52518fcd133`。见 `provenance.log` 和 `ui.log`。
- 后端为 `w1w/scope-daemon` 的 `83d8dee377aca9f5722ca166fc3d84172a6812d6` **debug** 样本。交接源前后 inode 1320765，副本 1322789，三次均为 28669384 字节，SHA-256 为 `6228c77f08129c52967950e7d4c7535a6eb41e68fc478eca86722b43d34b0773`。只运行核验后的独立副本，每次独立 HOME、运行目录和数据库。见 `verify83.log`。收到本样本前，`baseline-*` 测了旧桌面 eada42ee 和新 UI，`preview-*` 测了修复中桌面和新 UI，两组均只配早期 a1c8fc18 预览 daemon，未纳入新版后端结论。
- 最终 QA 包为 `/Volumes/HexagonBuildCache/targets/w1w-scope-desktop/verified-ui-2a49c070.H7n6SN5o/Hexagon.app`，独立标识 `dev.hexagon.scopesmoke`，内嵌上述 95 项静态资源，`Contents/MacOS/hex-desktop` SHA-256 为 `2495a11ba8ed0ba349f8351a067bf057f0b5f099f1a6721016b5f47b04a630b6`，相邻的 `hex-daemon` 为上述 debug 样本。无分发签名或公证。开发 debug 壳 SHA-256 为 `c5c52c7613fb3b259c0882a7d398df60dcbd6e0e0c25597f6908f5090fc335ba`。开发模式须使用自己独占的 localhost:1420，禁止连接他人开发服务器。

## 修复与证明

1. UI 的 `src/store.ts:718–818` 会先注册两个监听，取 protocol_info，再并发十个查询。桌面允许 24 个并发读请求，普通读在本代 5 个槽上排队，每次最多 3 秒。ListBackends 等待同一引导槽。急停、取消和流不占上述槽。回归在五条普通连接和一条引导连接均延迟时让余下四次查询复用一条释放的连接，另测失效时十个请求全部退出。失效原因只有第一次生效。会话创建、绑定、切换只转发名单内标识和摘要匹配的完整原值。
2. 页面直接请求 `GuideBackend(StartPtyLogin)` 在发送前得到 `unsupported`。Rust 专用 `onboard::login` 必须提供原生消费者，私有 Inspect、Bind、PTY、关闭走原连接。消费者正常结束、取消或超时后回收，半帧中断或无法确认关闭时断代。Pending、EOF、描述符错误和拒绝分别对应继续等待、正常结束、`internal`、`unauthorized`。在途读写监听本代结束并复验，旧字节丢弃，未确认写返回 `unknown_side_effect_in_flight`。写帧首个非零片段发送后保留未确认状态，直到有效应答且连接仍有效才清除。总时限到达时若仍有写在途，优先报告未知写，不继续使用旧连接。回归由服务端读完两帧后再触发 5 ms 总时限，不回 ACK，核对客户端 EOF 与零重发。与已确认后空闲超时、明确拒绝、未发送的空闲等待分别对照。实物只把系统签名 true 复制到临时 HOME，核验路径和字节后连续两次开、读至 EOF、关闭。无真实登录、安装或凭据。现有 daemon 的私有 input 在短写和权限拒绝时都回 Rejected，宿主只能报告拒绝，不能证明零字节写入，不能自动重发。
3. Wry 0.58.2 的 collect_paths 会丢弃网页 URL，单数路径无法证明原始单项。AppKit 适配器只替换 Wry 具体类的 performDragOperation:，按原始粘贴板项数、本地文件 URL、目录类型与 changeCount 过滤。Rust 在处理主窗 Drop 前检查已安装标志，未安装时拒绝。没有替换 WKWebView 或 NSView 的基类方法。构建使用系统 clang，Cargo.lock 仅给桌面增加已解析的 objc2 0.6.5。升级 Wry 后须重跑原生夹具。手势记录页面代和原监听实例，主线程投递时再查文档、来源与连接。回归精确在名单复核后、投递前复用旧回调 ID，换页和同页重挂都收不到旧结果。
4. `native83.log` 首次 multiple 阶段误出现一次绑定。`native83-atomic.log` 改原子写后第一次 single 在固定 300 ms 仍为零，随后退出监听阶段名单为一。两次旧失败缺少逐步原生输入与绑定关联证据，**原因未证**。保留原记录。现用原子 JSON 指令，拒绝空、残缺、未知指令。每个手势独立 UUID，读回真实 NSPasteboard 类型及数量，测试专用 cfg 只按 UUID 计数 Rust 绑定，进程退出后核对顺序与次数。测试使用私有粘贴板与真实 WKWebView 拖放方法，未手动从 Finder 拖入。前一版独立三轮见 `native83-three.log`，最终版另以 `native-4cab.log` 记录三个全新 HOME 的 24 次动作。

| 实际动作 | 宿主绑定调用 | 名单增量 | 回调增量 |
|---|---:|---:|---:|
| 移出、空、目录加文件、目录加网页 URL、仅网页 URL、普通文件 | 0 | 0 | 0 |
| 单目录 | 1 | 1 | 1 |
| 移除监听后另一目录 | 1 | 1 | 0 |

24 个动作路径泄漏计数均为 0。三轮选择器取消均为 `{"status":"cancelled"}`，未人工点击成功选择目录。通用 `hex_command` 拒绝 `bind_workspace_path`。零参数 `pick_and_bind_workspace()` 成功只返回 `{"status":"bound","scope":WorkspaceScope}`。放下目录只投递 `hex://workspace-bound` 的 `{scope}`。保留 `hex://server-frame` 与 listen/unlisten 行为。

## 验收记录

- 最终 `real-4cab.log` 8/8。两次前置复验 `real83.log` 和 `final-real83.log` 也各 8/8。真实目录先经宿主绑定获取 daemon 回显 ID，跨连接名单、切换、解绑以及 D20 解绑后的导出与清理拒绝均通过。扩展 PATH 只给受管子进程。双工 socketpair 受控替身测增量时主动取消、后继生成、成稿撤销和失步后续降级。生产无授权提供方时省略 flag，离线模板成稿后取消。未调用在线模型，未验证 W15 在线授权或用量归因。
- `4cab-start.log` 在未经插桩的 QA 包看到 1 个主窗、13 条桌面 Unix 连接和 1 个受管 daemon，退出后 socket 消失。`4cab-ui-observed.log` 是第二个一次性测试壳，`real83-ui.py` 只在独立 Rust 副本记录成功查询名与白名单事件名，链接原生夹具，未改变 UI 源码或 dist。观察到两个监听、protocol_info、全部十种启动查询和 load_session 成功。单目录事件后实际页面再次请求 list_bound_workspaces 和 debug_log_status。未把测试壳用于交付。移入交付目录后再次通过 `4cab-delivery-start.log`，摘要见 `artifacts-4cab.log`。已删除自建源码、旧中间包、探针、暂存副本和测试 HOME，保留最终 QA 包及证据，见 `cleanup-4cab.log`。
- D23 暂停时跨窗口的旧 debug 二进制为 arm64，codesign --verify 返回 0。桌面构建和开发验证各退出 0，日志及校验值在 `d23.log`，旧结果与下表分列。修复后以 `summary-4cab.log` 单列记录，命令均带以下 D08 环境和 nice 优先级。开发启动实测 1 个主窗、16 条 Unix 连接、受管子进程及干净退出。开发服务由本次测试独占，结束后 1420 无监听。

| 命令或阶段 | 退出码 | 结果 | 证据 |
|---|---:|---|---|
| `nice -n 15 cargo fmt -p hex-desktop -- --check` | 0 | 最初提示一条断言的换行，格式化后通过 | fmt-4cab.log |
| `nice -n 15 cargo check --workspace --all-targets --locked` | 0 | Finished | check-4cab.log |
| `nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | 无警告 | clippy-4cab.log |
| `nice -n 15 python3 scripts/check-workspace-dag.py` | 0 | workspace policy OK，resolved graph OK | dag-4cab.log |
| `nice -n 15 cargo test -p hex-desktop --locked -- --test-threads=6` | 0 | 63 通过，0 失败，8 实物单列 | test-4cab.log |
| `nice -n 15 cargo test -p hex-desktop --locked -- --ignored --test-threads=6` | 0 | 8 通过，0 失败 | real-4cab.log |
| `nice -n 15 cargo build -p hex-desktop --locked` | 0 | debug arm64 | build-4cab.log |
| 开发启动、退出 | 0 | shutdown=clean | dev-4cab.log |
| release、bundle、启动、真实页面验证 | 0 | 独立归档中 86 个输入逐个与 4cab37ec 比对通过 | 4cab-input.log、4cab-release.log、4cab-bundle.log、4cab-start.log、4cab-ui-observed.log |

## 可复现步骤

在 macOS arm64 安装开发工具、Rust、Node、npm，预热锁定的 npm 离线依赖，并按本票 D08 配置好五任务与 sccache。以下在桌面分支根目录执行。每轮用新目录及新的已核验后端副本。复验时可以从上述未插桩 QA 包复制 daemon，不能把此 debug 样本用于分发。下列命令保留 QA 包，不覆盖已有工作区或 ui。

```sh
set -eu
umask 077
export TMPDIR=/Volumes/HexagonBuildCache/tmp RUST_TEST_THREADS=6
export PATH="/Users/andyzheng/miniconda3/bin:$PATH"
export TARGET=/Volumes/HexagonBuildCache/targets/w1w-scope-desktop
export QA="$(mktemp -d "$TARGET/recheck.XXXXXXXX")"
export SRC="$QA/source"
mkdir -p "$SRC/.cargo" "$QA/staging"
nice -n 15 git archive 4cab37ecba8af96ca2b56b3d347173a78043a9e1 Cargo.toml Cargo.lock crates | tar -x -C "$SRC"
nice -n 15 git archive 2a49c070e022fbad2c48224b4ce591e3f233f8c5 ui packages | tar -x -C "$SRC"
sed "s|^target-dir = .*|target-dir = \"$QA/build\"|" .cargo/config.toml > "$SRC/.cargo/config.toml"
export HEX_BUNDLED_DAEMON_SHA256=6228c77f08129c52967950e7d4c7535a6eb41e68fc478eca86722b43d34b0773
export HEX_TEST_DAEMON="$QA/staging/hex-daemon"
nice -n 15 install -m 500 "/Volumes/HexagonBuildCache/targets/w1w-scope-desktop/verified-ui-2a49c070.H7n6SN5o/Hexagon.app/Contents/MacOS/hex-daemon" "$HEX_TEST_DAEMON"
test "$(nice -n 15 shasum -a 256 "$HEX_TEST_DAEMON" | cut -d' ' -f1)" = "$HEX_BUNDLED_DAEMON_SHA256"
(cd "$SRC/ui" && nice -n 15 npm ci --offline --ignore-scripts --no-fund --no-audit && nice -n 15 npm run build)
nice -n 15 cargo test -p hex-desktop --locked -- --ignored --test-threads=6
HEX_NATIVE_TEST=1 nice -n 15 python3 -B crates/hex-desktop/tests/embedded.py
# 测试专属探针之后重建普通 debug 壳
nice -n 15 cargo build -p hex-desktop --locked
cd "$SRC"
export TAURI_CONFIG='{"identifier":"dev.hexagon.scopesmoke","bundle":{"active":true}}'
nice -n 15 cargo build -p hex-desktop --release --locked --features custom-protocol
(cd crates/hex-desktop && nice -n 15 ../../ui/node_modules/.bin/tauri bundle --no-sign --ci --bundles app --features custom-protocol --config "$TAURI_CONFIG")
app="$QA/build/release/bundle/macos/Hexagon.app"
nice -n 15 install -m 500 "$HEX_TEST_DAEMON" "$app/Contents/MacOS/hex-daemon"
cmp "$HEX_TEST_DAEMON" "$app/Contents/MacOS/hex-daemon"
nice -n 15 python3 -B crates/hex-desktop/tests/bundle.py "$app"
```

要复跑真实页面观察，在上述 `$SRC` 下运行 `nice -n 15 python3 -B /Volumes/HexagonBuildCache/targets/w1w-scope-desktop/verified-ui-2a49c070.H7n6SN5o/evidence/real83-ui.py "$app"`。仅在此一次性源码副本中执行。观察器会重新链接 release 输出，不会替换已经打包的应用，不能把探针用于分发。

生产集成须先换用最终签名且来自受信清单的 sidecar，按该文件实际摘要设置编译期变量，恢复正式标识，按发布流程为整个应用签名和公证。正式构建时在全新构建目录执行同一组 release 和 bundle 命令，并将 `TAURI_CONFIG` 改为 `'{"bundle":{"active":true}}'`，使用正式版本的 `ui/dist`。仓内 bundle.active 默认为 false，bundle 命令没有自动放入 daemon。运行时改环境变量不能替换壳内固定摘要。

开发模式可在以上步骤后保留环境变量，从原仓库根运行 `nice -n 15 python3 -B /Volumes/HexagonBuildCache/targets/w1w-scope-desktop/verified-ui-2a49c070.H7n6SN5o/evidence/dev83.py`。该脚本使用临时目录中相邻的 debug 桌面与 daemon，独占 1420，以 `nice -n 15 npm run dev -- --host localhost --port 1420 --strictPort` 等效优先级启动隔离 UI，检查窗口、子进程、连接及退出。手工 QA 可在独立终端用相同命令从 `$SRC/ui` 启动服务。为避免复用用户环境，桌面启动如下。

```sh
home="$(mktemp -d "$TMPDIR/hx.XXXXXXXX")"
mkdir -m 700 "$QA/dev"
nice -n 15 install -m 500 "$TARGET/debug/hex-desktop" "$QA/dev/hex-desktop"
nice -n 15 install -m 500 "$HEX_TEST_DAEMON" "$QA/dev/hex-daemon"
env -i HOME="$home" CFFIXED_USER_HOME="$home" PATH=/usr/bin:/bin TMPDIR="$TMPDIR" RUST_TEST_THREADS=6 /usr/bin/nice -n 15 "$QA/dev/hex-desktop"
```

嵌入 QA 无需开发服务器。另建临时 HOME，将末行可执行文件改为 `"$app/Contents/MacOS/hex-desktop"`。退出后检查临时 HOME 中的 `.hexagon/v2/run/daemon.sock` 已消失，清理本次临时目录。后续人工 QA 仍需 Finder 和选择器点击正例、会话切换、撤权与新建草稿取消。
