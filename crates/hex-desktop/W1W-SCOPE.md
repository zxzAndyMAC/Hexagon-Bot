# #140 桌面宿主交接

> 以下为 eada42ee 首轮记录。新版 UI、83d8dee daemon、两轴修复、最终产物和运行命令见 [定向复验](W1W-SCOPE-RECHECK.md)。

分支 `w1w/scope-desktop`，基点 `978d45907ad912652896f7e01dab969211d2e1e7`。本地 macOS 26.6.2 arm64，Rust / Cargo 1.98.1，Python 3.12.9 跑 DAG，系统 Python 3.9.6 跑应用夹具，Node 24.18.0。调用签名、返回值和断代行为见 [README](README.md)。

## 选择与约束

- [交互规范](../../docs/design/spec/interaction.md) 要求选择目录或全局拖入。让 JS 交回用户选的路径无法证明选择发生过，监听普通 drop 还会泄漏父目录。直接调用 AppKit 需要不安全的 FFI。复用本地已有的 `rfd 0.16.0`，只在 macOS 启用，关闭默认特性，主线程创建挂在主窗上的 NSOpenPanel。没有给页面注册通用文件对话框插件。Cargo.lock 新增 rfd 和 10 项跨目标 Windows 解析记录，已有 windows-targets 0.52.6 的 windows_i686_gnullvm 依赖增加版本消歧。无删除、无既有包升级。L3 内部仍只依赖 hex-protocol。
- [VS Code 的 Workspace Trust](https://code.visualstudio.com/docs/editing/workspaces/workspace-trust) 和 [Zed 的 Worktree Trust](https://zed.dev/docs/worktree-trust) 都把打开陌生目录和执行其中的配置分开。这里的原生手势只请求 daemon 签发受限工作区引用，桌面不运行工程脚本、不推导哈希或给父目录授权。没有做竞品性能比较。
- [Z0-ONBOARD](../../.progress/contracts/onboard-agent.md) 的 GUI 最小 PATH 漏掉全部六个 CLI。只在 `env_clear` 后明确给受管子进程设置 HOME 和确定性 PATH。不执行登录 shell 或安装脚本。私有 Inspect、Bind、Enrollment 和 PTY 帧按基点 [transport](../hex-daemon/src/transport/mod.rs) 与 [onboarding](../hex-daemon/src/transport/onboarding.rs) 窄映射。没有引用 L2 crate，凭据字节不经过桌面协议。
- 单连接慢写会阻塞查询和急停，每请求一连接会丢失私有归属。按 Peer 分代的有界连接池在空闲时只等待读事件和借用信号。未完整收发就放弃租用、收到非预期数据或 EOF 时整代失效。只有急停、宿主观察、独立订阅和生命周期保留专用路径。每代重新双向认证，原生 ACK 保持与全局流同一连接。原有 UI 订阅失效时通知旧 ID，重查和换 ID 由 UI 负责。
- [冻结基线](../hex-daemon/W1W-RECHECK.md) 的私有 composer 只有 Job/Answer，无生产授权推理和用量接口。只在测试注入异步 Rust 替身。生产 provider 为 None，省略开关并使用 daemon 模板。版本化来源、模型授权和计量另属 W15-COMPOSER-LIVE。宿主不提交提案，不消费真实账户。

## 原生放置的证据

核对锁定依赖的源码。Wry 0.58.2 的 `wkwebview/drag_drop.rs` 从 AppKit 拖放粘贴板取 URL。tauri-runtime-wry 2.14.0 对 WindowContent 发送一次合成 WindowEvent 并返回 true，Wry 因此消费 enter、over 和 drop，跳过 WebKit 默认投递与导航。Rust 只处理主窗内容区的原生 Drop，检查单项、绝对目录、当前文档和当前 Peer。没有接收路径的自定义窗口调用。

Tauri 2.13.1 的 `manager/window.rs` 仍会把 enter 和 drop 路径交给内部事件系统。默认 event 插件的 listen 不检查具体事件名。仅在前端忽略那些事件不足以隔离。应用在 build 后、run 创建主窗前以 Rust 白名单插件替换同名监听入口，沿用本地主 WebView ACL 和 JS listen/unlisten 回调约定，仅投递两个 hex 事件。没有向默认事件系统登记 JS 回调。Tauri 的 `scope/mod.rs` 在未启用 protocol-asset 时不添加文件或目录访问。嵌入夹具检查 Cargo 特性、事件与文件命令拒绝、合成 JS drop、跨源导航及二进制替换失败。没有 fs、shell、通用 dialog 或 emit ACL。

`tests/native.m` 仅以单次 cargo rustc 链接参数放入测试探针。它用独立的 NSPasteboard 和测试 NSDraggingInfo 调用真实 WKWebView 的 AppKit 拖放方法。父目录取随机 unique-parent 标记，不使用 Finder、系统剪贴板、键鼠合成或用户文件。独立 WebView 观察到原生取消正常返回，悬停退出、多项和普通文件均为零事件、零工作区。单目录一次授权、一次回调，回调只有 scope 且与重查一致。移除监听后再拖不增加回调。所有阶段可信 DOM 拖放次数和父路径标记命中均为零。测试初版误把展示名等于文件夹字面名称作为断言，复验区分路径泄漏、结构和展示名，按 daemon 实际回显比较。未人工从 Finder 拖入，未人工在选择器中选中目录。原生取消已跑，成功路径由受控选择结果、真实 AppKit 放下和真实 daemon 分段覆盖。

## 最终实测

原始输出保留在 `/Volumes/HexagonBuildCache/targets/w1w-scope-desktop/evidence/`。表内的命令均带 `TMPDIR=/Volumes/HexagonBuildCache/tmp RUST_TEST_THREADS=6`，串行执行。退出码见 `summary.txt`，耗时取墙钟整秒。初轮将每条应答后断线的旧 Mock 与持久连接混用，出现 7 个失败。现保留仍需复用的服务端 socket，独立错帧使用新代。另有空闲 EOF、未决写、错误代际与重复健康检查的行为断言。

| 最终命令 | 退出码 | 秒 | 结果 |
| --- | ---: | ---: | --- |
| `nice -n 15 cargo fmt -p hex-desktop -- --check` | 0 | <1 | 通过 |
| `nice -n 15 cargo check --workspace --all-targets --locked` | 0 | 3 | 全目标通过 |
| `nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | 1 | 无警告 |
| `nice -n 15 python3 scripts/check-workspace-dag.py` | 0 | 1 | workspace policy OK，resolved graph OK |
| `nice -n 15 cargo test -p hex-desktop --locked -- --test-threads=6` | 0 | 13 | 57 通过，8 个实物用例单独执行 |
| `nice -n 15 cargo build -p hex-desktop --locked` | 0 | 4 | debug arm64 |
| `nice -n 15 cargo test -p hex-desktop --locked -- --ignored --test-threads=6` | 0 | 5 | 新 daemon 8/8 |

- **Mock 和本地 socketpair**。`tests.log` 中的 scope 测试覆盖禁止 JS 直接绑定或凭哈希给会话授权、空选择不连 daemon、错 ID、错摘要形状、带路径展示名、错误脱敏、晚回执、跨代拒绝、单连接多次读和取消、普通写占满时取消名额、分片 cancel 紧跟下一任务以及终帧后的迟到取消。PTY 字节和 Enrollment 仅用合成夹具。
- **冻结 daemon**。本工位按基点 `nice -n 15 cargo build -p hex-daemon --locked`，debug SHA-256 `f29a4a59db8396a919192f8092d92f52a2dbf819429f333f32b02b9ebdb42b90`。同一实物命令加 `--skip d20 --skip scope::`，退出 0，启动、聊天重放、离线群草稿确认与重启 3/3，见 `frozen-final.log`。未把它用于新授权、取消或新握手验收。
- **首份联调 daemon**。后端 978d4590 上的未提交 debug 样本，SHA-256 `a1c8fc1805518a3945831a174eaf51b9be5486f95ae0801a7021287363fe4d84`。源 inode 1097855 复制前后不变，副本 1103293，三次摘要相同。只运行自有副本，见 `copy-v1.log` 和 `real.log`。真实宿主握手、目录授权后跨连接重查、会话切换、D20 定向导出、清理和解绑后即使仍有分区数据也拒绝导出及清理均通过。ProbeAllBackends(true) 使用隔离 HOME 下的 Volta 夹具。PTY 专项仅在重查路径和内容为临时目录内系统签名的 true 后显式启动，依次验证私有 Inspect/Bind、公开 StartPtyLogin 与原连接关闭。未执行真实产品。
- **双工和无提供方分测**。`duplex_cancel_and_next_generation` 通过真实子进程 stdin socketpair 与独立认证 UDS。第一条增量后主动取消，观察匹配的 UserCancelled、受控生成任务释放和下一任务完成。对已成稿再取消。超长答案导致端口关闭，在途 DraftFailed，后续请求可由 daemon 完成。全程没有确认或新增 Bot。`default_template_cancel_before_confirmation` 不配置 provider，走默认模板到待确认后主动取消。两者均检查取消回执与流终结，留出 100 ms 观察重复。没有声称真实在线生成。
- **应用**。`native.log` 为上文原生测试，退出 0。只读基点 UI 和 packages/protocol-ts 通过 git archive 放入私有副本，`npm ci --offline --no-audit --ignore-scripts` 成功。`npm run build` 退出非零，`demoTransport.ts:897,1059` 报 TS2366，详见 `ui.log`。独立 Vite 8.3.0 build 退出 0，保留大块警告。开发模式自有 localhost:1420 和 QA release 包各用新的 HOME、CFFIXED_USER_HOME，主窗可见，受管子进程和私有 socket 存在，正常退出后 socket 消失。见 `dev-smoke-final.log`、`release-final.log`、`release-smoke-final.log`。首次调试探针直接解包 CoreGraphics CFArray 失败，改为显式桥接后重跑成功。
- **QA 产物**。`/Volumes/HexagonBuildCache/targets/w1w-scope-desktop/release/bundle/macos/Hexagon.app`，只用于隔离验证。内嵌的是基点 Vite 静态资源和上述临时联调版 sidecar。桌面 release SHA-256 `dfe02e2593ef66298c79ece19816b9caa8567c80462274bf860f29c9f9fae471`，开发 debug SHA-256 `b80f5a4b0a1c44a48df87c98d87024feffe8fad4cbe5e414587a931eb6f1c6fc`。两者为 Mach-O arm64。见 `artifacts.txt`。实际 QA 包未签发、未公证。下一轮需替换成获批的最终 daemon 与配套 UI，重新固定摘要并使用全新测试库。未验证新版 UI 端到端交互、后端旧私有入口封锁、带作用域草稿撤销、真实登录、安装或真实模型。

## 复现准备

从仓库根运行。保持工单 D08 本地配置，外盘挂载点为 `/Volumes/HexagonBuildCache`，专属 target 为 `/Volumes/HexagonBuildCache/targets/w1w-scope-desktop`。Cargo -vv 核实 sccache 包装、30G 环境、共享 UDS 和专属目标。共享服务自身报告最大 10 GiB。未重启、未更改共享缓存。本地 .cargo/config.toml 由已有规则忽略。

```sh
export TMPDIR=/Volumes/HexagonBuildCache/tmp RUST_TEST_THREADS=6
export PATH="/Users/andyzheng/miniconda3/bin:$PATH"
target=/Volumes/HexagonBuildCache/targets/w1w-scope-desktop
# HEX_TEST_DAEMON 指向已获授权、核验过的独立私有副本的绝对路径。
test -x "$HEX_TEST_DAEMON"
export HEX_BUNDLED_DAEMON_SHA256="$(nice -n 15 shasum -a 256 "$HEX_TEST_DAEMON" | cut -d' ' -f1)"
nice -n 15 cargo test -p hex-desktop --locked -- --ignored --test-threads=6
HEX_NATIVE_TEST=1 nice -n 15 python3 -B crates/hex-desktop/tests/embedded.py
```

每次测试都使用新的 HOME 和运行目录。探针会替换专属 target 中的 debug 输出，之后重新执行普通 cargo build。不可把探针当成开发壳或打包输入。

## 开发与打包

保持上面的环境。下一轮应在已经合入完整 UI 和 daemon 的集成工作区执行。若保持 UI 只读，复制同一版本的 `ui/` 和 `packages/protocol-ts/` 至同级临时目录，再把下方的 ui 路径和 frontendDist 改指该副本。只允许来自受信构建的 sidecar。开发服务器必须由本次启动并独占 localhost:1420。

```sh
# 终端一
(cd ui && nice -n 15 npm ci && nice -n 15 npm run dev -- --host localhost --port 1420 --strictPort)
# 终端二，在已合入后端的版本构建两个相邻的开发二进制
nice -n 15 cargo build -p hex-daemon -p hex-desktop --locked
home="$(mktemp -d "$TMPDIR/hexqa.XXXXXXXX")"
HOME="$home" CFFIXED_USER_HOME="$home" nice -n 15 "$target/debug/hex-desktop"
```

开发机若使用跨票副本，应在新的 0700 目录并置 debug/hex-desktop 和经授权核验的 hex-daemon 再启动。基点直接构建的 daemon 缺少新授权和取消语义。不要运行旧库或使用未核验的同名程序。

生产前提为 UI 完整类型检查和打包通过、同架构最终签名后的 daemon 已在可信清单中固定摘要。下面的 `--no-sign` 只用于打包检验，随后仍需按发布流程完成外层签名和公证，不能替换或重签已固定的内层字节。

```sh
set -e
(cd ui && nice -n 15 npm ci && nice -n 15 npm run build)
nice -n 15 cargo build -p hex-daemon --release --locked
# RELEASE_DAEMON 与 HEX_BUNDLED_DAEMON_SHA256 由可信发布流程提供
test -x "$RELEASE_DAEMON"
test "$(nice -n 15 shasum -a 256 "$RELEASE_DAEMON" | cut -d' ' -f1)" = "$HEX_BUNDLED_DAEMON_SHA256"
export HEX_BUNDLED_DAEMON_SHA256
nice -n 15 cargo build -p hex-desktop --release --locked --features custom-protocol
(cd crates/hex-desktop && nice -n 15 ../../ui/node_modules/.bin/tauri bundle --no-sign --ci --bundles app --features custom-protocol --config '{"bundle":{"active":true}}')
app="$target/release/bundle/macos/Hexagon.app"
nice -n 15 install -m 500 "$RELEASE_DAEMON" "$app/Contents/MacOS/hex-daemon"
cmp "$RELEASE_DAEMON" "$app/Contents/MacOS/hex-daemon"
nice -n 15 shasum -a 256 "$app/Contents/MacOS/"hex-*
```

仓内默认 bundle.active 为 false，未自动包含 daemon，frontendDist 为 ../../ui/dist。嵌入壳只接受 .app/Contents/MacOS/hex-daemon 并按编译时摘要校验，修改运行时环境变量不能覆盖。测试包使用独立标识 dev.hexagon.scopesmoke，将 `TAURI_CONFIG` 设为含该 identifier、绝对 build.frontendDist 和 bundle.active=true 的 JSON，构建时导出，并将同一 JSON 传给 bundle --config。放置已核验的测试 daemon 后运行 `nice -n 15 python3 -B crates/hex-desktop/tests/bundle.py "$app"`。只对独立 QA 标识生效。

后续 Codex computer_use QA 应在新的临时 HOME 和 CFFIXED_USER_HOME 下直接启动测试包的 Contents/MacOS/hex-desktop。确认主窗加载、取消不报错、选定临时目录、Finder 拖入与移出、名单、会话切换、解绑、离线待确认取消和退出清理。观察回调无父路径。不要操作真实账户、安装、凭据或系统快捷键。退出后确认私有 socket 消失，再清该次 HOME。
