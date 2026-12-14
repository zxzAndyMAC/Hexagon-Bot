# W2-QA-FIX-DESKTOP · macOS 验证记录

2026-12-14，美东时间，macOS 26.6.2 (25G83) arm64，Rust/Cargo 1.98.1。分支 `w2/qa-fix-desktop`，基点 `aae829f9d64d482b3829e336bb2d97373e2bd3e2`。最终门禁源码树（不含本报告）`0889ac601588264badda56d366dd80e206fdc6c0`。仅桌面 crate，未改清单、锁、协议、权限、CSP、daemon 或 UI。

## 结论与交接

| 原验收项 | 本票实测 | 仍需联调 |
| --- | --- | --- |
| B1b | 基点仅放行请求，成功块没有匹配分支。现已打通只读分块。有效 PNG 在 WKWebView 的 self、blob、data 三条路径均有像素。旧 3 秒期限可丢失合法回包 | 修订 daemon、UI 合测真实 CfT 启动、导航、图像及点击定位。未验 B1c |
| A3c | 冻结 UI 组件复现纯文本。Shiki 默认引擎被嵌入策略拒绝编译 Wasm，JS 引擎对照可着色 | UI 换引擎并复验生产代码、全语言与主题切换。未验拟议的静态类实现 |
| A2b | 原生事件与名单保留同一显示名。冻结 daemon 本身生成摘要名 | daemon 提供可公开的展示名，UI 使用返回值 |
| B2c–e | 分支、主检出、回收和 Hook 的成功及错误形状通过鉴权 Mock 和 Tauri 序列化。绑定不再重建并丢失恢复信息 | 实际 Git 切换、回收、Hook 审批与执行仍需后端和前端组合验收 |

判断依据为 W2-FULL-QA（原验收基点 `f946fedb52349134a9395023dfe3a52e461252d5`）、冻结 DTO 及本地实测。原验收与本基点的 MarkdownBody、index.css、UI 锁文件、桌面策略无差异。按既有 W2A 的独立急停连接、W1W 的原生授权、D20 的脱敏边界处理。整图塞入单个 JSON 会超过硬限，按请求分片可复用只读连接。放宽脚本策略会影响整个 WebView，故验证同策略 JS 引擎。概率判断不适用于字节、身份、像素或错误字段，typesafe-ai 仅评估适用性，没有模型调用。

## 嵌入式验证

在外盘 `git archive` 副本以锁定依赖 `npm ci --offline --no-audit --no-fund`、`npm --prefix ui run build` 构建夹具。复用 [embedded.py](tests/embedded.py) 的应用结构、sidecar 哈希固定和 [native.m](tests/native.m) 的私有粘贴板。仅副本替换 UI 入口，引入原版 MarkdownBody、i18n、index.css 和对照。通过副本的 protocol_version 调用旁路采集固定测试指标，未改 invoke 来源校验。TAURI_CONFIG 仅覆盖测试标识。未启用原脚本的 connect-src 收集器。用 `cargo rustc -p hex-desktop --locked --features custom-protocol --bin hex-desktop`，原生夹具追加 `-- --cfg hex_native_fixture -C link-arg=<native.o>`。每次新建 HOME、CFFIXED_USER_HOME，在空环境加入系统 PATH、外盘 TMPDIR 及临时 FIXTURE_ROOT。测试壳非分发包，没有修改交付 UI、打开远程页面或实际驱动 Finder。

- 最终夹具构建 7 秒，17:15:13 启动，6 秒，均退出 0。测试壳 SHA-256 `c93d924fd9c5c086a1aa4e7f552e995d38d63276cdb95dbae9cbca37c411d371`。策略文件 SHA-256 `19b5bf89b512b3fd967832697af6164ba2b8306fbe82dd0a5e9df1ae59fa0db1`。
- `tauri://localhost/` 的 securitypolicyviolation.originalPolicy 证实 img-src 仅 `'self' data: blob:`。default-src 为 self，script-src 为 self 加构建哈希，未见 eval、Wasm 或内联脚本豁免。style-src 维持基线 self 和既有 unsafe-inline。connect-src 仍为 self、ipc:、http://ipc.localhost，object-src、frame-src、base-uri 均为 none。
- 同一 83,161 B 合成 PNG，分别以资源 URL、fetch 后 createObjectURL、FileReader data URL 放进文档 img，等待 decode，再读取布局与 canvas。三次 naturalWidth/Height 均 192×144，布局宽均 192，首像素 RGBA 均 (0,37,74,255)。先前 8×8 对照亦得 (17,125,214,255)。跨源只用自有 127.0.0.1:48179 哨兵，收到 img-src 违规和 EncodingError，监听队列零连接，无外网请求。两次顶层 location.assign(blob/data) 后各等 400 ms，原页和 IPC 均存活，最终撤销 blob。另有 trust::allowed 双模式拒绝测试。
- 独立复读 51-code.png 和 58-dark-code.png，原图均 2880×1788，取左上 (1070,914) 的 464×100 正文区域。各 46,400 像素中 RGB 极差 >30 均为 0。冻结 [MarkdownBody](../../ui/src/components/MarkdownBody.tsx) 走 ReactMarkdown → CodeBlock → createHighlighter → codeToHtml → shiki-wrap，异步异常静默保留 shiki-fallback。Vite 生产模式执行该组件，Rust 围栏以 fn main 和 Hello, Hexagon! 复现。浅色 1.8 秒、切深色再 0.5 秒，均有 rust 标签、mono shiki-fallback、零带 style 的 token。计算前景分别为 `oklch(0.247 0.006 258.360992)`、`oklch(0.964 0.002 247.839005)`。
- 同一 WebView 另调 Shiki 4.4.1，传组件的 16 个语言项与 github-light/dark，默认引擎返回 `CompileError: Refused to create a WebAssembly object`，明确指出 script-src 无对应许可。组件自身吞错，异常来自独立对照。仅加入 `engine: createJavaScriptRegexEngine()`（shiki/engine/javascript），实际 Rust 输出 pre.shiki.github-light 或 github-dark，span 内联色生效，未观测 style-src 拒绝。浅色计算值 #D73A49、#6F42C1、#24292E、#032F62，深色 #F97583、#B392F0、#E1E4E8、#9ECBFF。只核验 Rust 着色，未把受控对照当作已修 UI 或原发布包实测。

## 分块、时限与压力

[分块回归](src/tests/wire_contract/w2a/chunks.rs) 用 [标准库 PNG 夹具](tests/frame_png.py) 生成 RGB8 扫描行、IDAT、CRC。经过 Desktop::request、Lane、持久双向证明 Mock UDS 和响应配对，按 next_offset 复用同一 socket，独立严格解码 Base64，逐字节比较 PNG，再解压比较全部扫描行。另用 Pillow 加载并用上述 WKWebView 解码同源图。SHA-256 `ded86566f5201d66999f0a026cb4e4a6b8de1e869ba2238032851fb709cd6c32`。不使用真实浏览器内容。

| 偏移 | 原始 B | Base64 B | ServerFrame UTF-8 JSON B | 含前缀 B | next_offset / done |
| ---: | ---: | ---: | ---: | ---: | --- |
| 0 | 32768 | 43692 | 43975 | 43979 | 32768 / false |
| 32768 | 32768 | 43692 | 43979 | 43983 | 65536 / false |
| 65536 | 17625 | 23500 | 23785 | 23789 | null / true |

- 36 字节 UUID 请求及会话 ID，sequence 7。52 KiB 限额适用实测正常 ID。首块 request_id 改为汉字「界」、换行和 9305 个 a，完整 JSON 为 53249 B。请求可编码，响应未超 UDS 硬限却超预览预算。实测 53248 通过，53249 和 65536 被预览门拒绝，65537 被 wire::encode 拒绝。硬限仍是 65536 JSON 字节外加 4 字节大端长度。后端也须按实际整帧预算发送。
- 拒绝错通道、空会话、错 ID/会话/序号/偏移、非 PNG MIME、零或超限请求、非法编码和 pad bits、空数据、不前进、溢出、错误终止、断代。对冻结协议 tests.rs:2137 的序列化样例，65536+8 ≠ 84210，不能作为有效终块。块仅回显 session_id、sequence、offset，没有 target_generation、document_epoch、daemon epoch 或跨请求总长证明。单次校验长度关系，Peer 隔离在途断代，不跨请求缓存像素。UI 须绑定完整摘要、连接代和总长，作废迟到块并撤销 URL。后端须保证同代序号不复用。
- `reopened_frame_not_found_then_sequence_two_on_same_peer` 实测同一会话同连接序号 1 完整 NotFound 后，2 的首块成功，Peer 仍活。协调方转述后端修订样本（msg_8e06c3dd54ff）为重开 1→2、旧块 NotFound、2560×1500、553852 B、17 块、最大 JSON 43982 B。本机未用该版本做端到端验证。
- `persistent_png_slices_and_independent_stop_and_reads` 连续 12 轮，每块只发一半响应，保持在途时并发普通诊断读和 Shortcut::on_event。全局快照驱动注册，原生回调到另一路鉴权 Mock UDS 完整解码急停，36 次，最近秩 p50/p95/max 为 **164/214/219 µs**。普通查询往返 36 次为 **76/89/100 µs**。两者完成后才放行块尾。未按物理键、冻结 UI 或占满所有读槽。可设置 HEX_W2A_REPORT_DIR 到已有私有目录复跑获取 chunks.txt。

### 导航拒绝与迟到

[浏览器回归](src/tests/wire_contract/w2a/browser.rs) 在修改前后均验证冻结 daemon wire/mod.rs:68–77 的 JSON 形状，来自源码还原和鉴权 Mock，无真实 CfT 抓包。Open 返回 validation_failed / ValidationFailed，随后同 socket 与第二条证明连接 Navigate 均返回 unauthorized / Unauthorized，request_id 各自关联，subscription_id、details 均 null，retryable 为 false，recovery_action.kind 为 none。合法 Error 不经过成功 ACK 的实体配对。未发现明确拒绝被改码。55-network.png 可见 Closed、ValidationFailed、Unauthorized，聊天区为 /demo 429、/demo code，未见 unknown_side_effect_in_flight，无法由该图判定未知写来自导航或聊天。

旧桥延迟 3.18 秒后得到 UnknownSideEffectInFlight，回归首次 1 过 1 败。按 msg_4ab0f2d74c26 在写完后给 Open/Navigate/Capture 分别 30/10/15 秒，外层覆盖首字节到整包，内层读余前缀与正文不再先以 3 秒截断。后端启动、CDP 操作、清理的 10/2/2 秒为分阶段参考，以上是预算，未实测端到端上界。握手、普通读写仍 3 秒，急停派发仍 200 ms。三条长写同时在途且查询和急停成功，分别延迟首字节、余前缀、余正文，收两次成功与一次完整 BrowserUnavailable（保留 details、retryable 和 250 ms 恢复提示）。10 秒导航超时后连接关闭，未自动重发。错 ID、错实体、EOF 保持未知写。

冻结 UI 的 BrowserCuaSidecar.tsx:153 请求 1280×800、DPR 2，合计 4,096,000 像素。前端应适配后端像素限制。tauriTransport.ts:628 和 store.ts:1257 直接使用规范错误，未见额外超时。宿主只传 HOME 和构造 PATH，cwd 是 daemon 所在目录，参数为 HOME 下 .hexagon/v2/run。浏览器安装点由 daemon 启动时解析到同一 v2 下的 Google Chrome for Testing.app。本票未安装、拉起浏览器或访问模型服务。

## 工作区信任与错误边界

- [workspace.rs](src/workspace.rs) 仅接受原生选择或受保护的单目录放下。[bridge.rs](src/bridge.rs) 仍在同连接 Ping 后绑定，复核 ListBoundWorkspaces 的类型、ID、摘要、代际。验证失败或失联保留未知写。只比较不可变身份，路径不会覆盖显示名。冻结 DTO 实名为 WorkspaceScope.display_name，另有 WorkspaceDebugLogUsage.display_name，未发现独立 WorkspaceSummary。daemon auth/workspace.rs:102–124 主动构造 dir/git 加摘要前八位。
- 嵌入 WKWebView 的真实 hex_command 直绑被拒。受控 WKWebView 拖放一次，绑定记录恰一条，原生事件顶层只有 scope，列表一项，ID 和显示名相同，实见 dir-摘要形式。事件和名单无唯一父目录标记，普通目录 ListWorktrees 的真实 hex_query 拒绝为 unauthorized，五字段齐全，未出现路径标记。测试壳日志关闭且无 JSONL，另在隔离的 full_host_idle_and_d20 开启日志，读取非空全局和两个工作区 current.jsonl、两个导出及状态，均无父目录随机标记和 raw_path。未扫描操作系统日志。
- [scope.rs](src/tests/scope.rs) 和 [rpc.rs](src/tests/wire_contract/w2a/rpc.rs) 覆盖 Desktop 实际路径及 tauri::ipc::InvokeResponse 成功 JSON 与拒绝对象。安全显示名「研发 · task-a」「主检出」、分支 qa/second、Hook 身份与审批标志、Conflict / Checkout busy / Active checkouts: 2、retryable 和 RetryAfterMs(500) 原样保留。无 detail 的 `{"kind":"rejected_shared_checkout"}` 和带计数的 rejected_active_turns 为成功回收应答中的拒绝结果，不能推断为绑定错误。切换、回收和 Hook 先依赖 daemon 记住同一 owner 与 generation 的 tree，未授权时 access 可先于共享检出判断失败。真实主仓切换与 Hook 执行未在本票重演。
- 保真冲突单列。绑定时只有匹配该 code 的冻结固定错误名可原样展示，未约定 details 一律清空。原文后拼路径、换行、file URL、百分号编码或疑似密钥时改为 Workspace binding failed，仍保留原码、重试位和安全恢复字段。含任意字符串的绑定恢复 ID 限 UUID。SCM 的可疑提示与详情分别替换或移除，不安全恢复动作归 None，回收说明与 Hook 预览可替换为 [redacted]，不能安全传递的身份或展示字段拒绝配对。对 SCM 自由文本的本地检查是补充，不能识别任意未知密钥格式，仍依赖 daemon 的脱敏契约。需要更细绑定原因时须约定精确安全标记。未新增授权判定、日志输出或执行入口。
- 曾将预览脱敏用于无关的 ExecuteApprovedScmHook 结果，导致旧 64 KiB 转义边界用例失败（31 过 1 败）。收窄到回收说明和准备计划的预览，原边界断言未改。只读路由与帧配对按 DTO 字段回归，无新增协议、权限判定器或依赖。

## 冻结门禁与清理

所有重型任务串行，D08 外盘独立 target、固定 sccache UDS、5 jobs、TMPDIR 为外盘 tmp，RUST_TEST_THREADS=6，Cargo 离线。表内墙钟按整秒采样，短命令同时列 Cargo 计时。最初系统 Python 3.9.6 缺 tomllib，DAG 退出 1，改用已安装的 Python 3.13.14 置于 PATH 前端，命令与脚本不变。首次工作区 check、clippy 各 38、13 秒通过。补 D20 标记断言后重跑全部门禁。

| 开始 | 命令 | 退出 | 墙钟 | 结果 |
| --- | --- | ---: | ---: | --- |
| 16:58:43 | `nice -n 15 cargo build -p hex-daemon --bin hex-daemon --locked` | 0 | 40 s | 基点离线构建，Cargo 39.63 s |
| 17:13:43 | `nice -n 15 cargo fmt -p hex-desktop -- --check` | 0 | <1 s | 一致 |
| 17:13:43 | `nice -n 15 cargo check --workspace --all-targets --locked` | 0 | 2 s | Cargo 2.05 s |
| 17:13:45 | `nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | 1 s | Cargo 1.37 s |
| 17:13:46 | `nice -n 15 python3 scripts/check-workspace-dag.py` | 0 | 1 s | workspace policy OK，resolved graph OK |
| 17:13:47 | `nice -n 15 cargo test -p hex-desktop --locked -- --test-threads=6` | 0 | 17 s | 原 88 加 12，100 通过，0 失败，8 忽略 |
| 17:14:18 | `nice -n 15 cargo test -p hex-desktop --locked -- --ignored --test-threads=6` | 0 | 3 s | 8 通过，0 失败，0 忽略，100 过滤 |

daemon 源树前后为 `ea9bf6e1ac27d9e3be01d81d901435667e2595d6`，Cargo.lock SHA-256 `9f4dcb3b8a6929a6190f7f03f353a04fdac76e09dd8f0283843e10fabad0bf4d`。源可执行 inode 2212955，独立副本 2213590，各 57,164,808 B。执行前后及夹具副本 SHA-256 均为 `8cf8881ea43cb1677223a86d69e9e16c45339f181e199625650c45e58dc51fa9`。HEX_TEST_DAEMON 仅指向私有可执行副本，清空继承环境后显式设置临时 HOME 与 CFFIXED_USER_HOME、离线工具链和 D08 参数。每个宿主独立临时 HOME、短 run、新库。实跑 real_sidecar、聊天回放、群草稿、默认模板取消、双工取消、隔离探测与会话切换、签名 true 空操作和 D20。未读取外部凭据或执行真实业务。

`git diff --check` 和越界检查通过，.cargo/config.toml 命中本地 exclude 且未跟踪。各次自有进程已退出，临时 HOME、探针、离线前端副本、sidecar 副本及生成的本地 schema 已清理，共享缓存保留。Mozilla.sccache 按常规文件统计首尾各 12 项、3,038,830 B，增量 0 B。

### 末次压力采样原值

```text
png=83161
offset=0 b64=43692 json=43975 wire=43979
offset=32768 b64=43692 json=43979 wire=43983
offset=65536 b64=23500 json=23785 wire=23789
stop us [140, 146, 147, 148, 150, 150, 151, 151, 153, 158, 158, 161, 161, 161, 162, 163, 163, 164, 164, 166, 166, 172, 174, 176, 176, 178, 179, 181, 183, 186, 187, 188, 191, 196, 214, 219]
read us [65, 66, 66, 66, 68, 68, 69, 70, 71, 72, 72, 73, 74, 74, 74, 74, 75, 76, 77, 78, 78, 79, 80, 80, 80, 81, 81, 82, 83, 83, 85, 86, 87, 87, 89, 100]
```
