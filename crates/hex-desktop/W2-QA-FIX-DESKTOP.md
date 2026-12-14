# W2-QA-FIX-DESKTOP · macOS 验证记录

2026-12-14，美东时间，macOS 26.6.2 (25G83) arm64，Rust/Cargo 1.98.1。分支 `w2/qa-fix-desktop`，基点 `aae829f9d64d482b3829e336bb2d97373e2bd3e2`。首轮门禁源码树（不含本报告）`0889ac601588264badda56d366dd80e206fdc6c0`。仅桌面 crate，未改清单、锁、协议、权限、CSP、daemon 或 UI。

> 最新结果见文末「第三次复验与结构化展示名」。本轮撤销了上一轮对独立展示名 `raw_path` 的保留字假设。历史证据保留，启动取消复查和部署盘首启交接见「第二次复验与字段校验」，WKWebView 实测见「冻结 UI 联测」。

## 首轮结论与交接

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

## 独立复核后的追加验证

2026-12-14 美东时间，在 `8d556da6ca29b3345912a5e4f181492f7b9b524c` 后追加，门禁源码树（含首轮报告、未加入本节）`4feb7a2cdd6b1aba52711c434658952e99922da3`。本轮没有更新配置、权限、清单、锁、协议或其他端代码。

### 三个阻塞的反例与复测

- 先在旧实现加入 [review.rs](src/tests/wire_contract/w2a/review.rs) 初始五项。17:26:35，`cargo test -p hex-desktop --locked review_ -- --test-threads=6` 返回 101，14 秒。五个新例全败，过滤词另外匹配一个通过的旧例。合法非空计划返回未知写，冻结协议的 `0/pre-push` 被拒，列树返回 InvalidFrame，认证中断代及对端发完证明即关闭都误报未知写。17:27:13，在 [D20 实物用例](src/tests/offline_sample/d20.rs) 末尾加入一次性 Git 检出，原实现也返回 UnknownSideEffectInFlight，退出 101，13 秒。仅修 SCM 后，三项结构回归通过，实物 D20 通过，两个写入回归仍失败。补写入判定后全绿。
- [pair.rs](src/pair.rs) 对照 daemon `scm/hooks.rs` 的 scan、snapshot 和 `transport/wire/worktrees.rs` 的 hook_command。工作树、动作、开关与请求逐项配对。区分 Push 远端名与 Setup 相对标签。长标签仅接受 `setup/<tag>:<path_digest>`、`<十进制目录序号>/<对应 Git hook 名>/<tag>:<path_digest>`、`hook.<name>.command/<tag>:<path_digest>`。两个标签摘要、文件 SHA 和组合摘要均要求 64 位小写十六进制。保留协议短例和旧单名样例。设备号、inode、期限和审批标志按 DTO 传递，预览仍经脱敏。桌面不复算授权，也不执行 Hook。
- `review_generated_inventory_reuses_authenticated_writer` 在同一条完成双向证明的 Mock UDS 上连续配对两次 Prepare。每份包含五种 Hook，按整个 ServerFrame 比较相等，没有第二次 accept，Peer 仍存活。实物 `full_host_idle_and_d20` 使用环境清空、无模板、禁用 Hook 的私有 Git 仓库，经原生绑定和列树取回 daemon 签发的身份。仅读取无执行位的七字节 setup.sh，两次 Prepare 均返回一个 WorktreeSetup、原样 offline 预览和强制人工审批。独立计算文件内容与路径字节的 SHA-256，均匹配，序列化计划无随机父目录标记。随后真实切换到 `fix/raw_path`，分支与显示标签相同，重新列树的完整记录与切换回执一致。实物验证同一 Peer，独立的 Mock 验证同一 socket。未执行回收、人工批准、推送或脚本，未在实物安装自定义 Hook。
- [workspace.rs](src/workspace.rs) 将结构化组件和诊断分开。分支允许 `fix/raw_path` 及 Unicode 标识符，独立的展示文本不能借用分支规则。Tauri 成功序列化覆盖列表和切换。绝对路径、盘符、主目录、空段、遍历、编码分隔符与点、反斜杠、控制字符、file URL、疑似密钥、raw_path 赋值仍拒绝。自由文本的 raw_path 与斜杠规则不变。拒绝错种类、错误索引、自定义名称越界和畸形摘要。
- [bridge.rs](src/bridge.rs) 的 dispatch 持有当次业务帧进度，渲染命令、私有绑定和原生向导共用。只有 send_tracked 的首次正写入才置位，首段长度前缀也算。认证、Ping 和前置检查不计。普通命令写前失联返回 BackendUnavailable，部分写入或完整写入后失联按未知写处理。明确关联的拒绝仍保留诊断与恢复字段。原快捷键活动周期撤销的保守行为仍由 `native_press_cannot_cross_idle_during_proof_or_reply` 约束。
- `review_retired_before_command_during_proof_or_bind_ping` 覆盖认证和原生 Ping 两道屏障。`review_zero_bytes_on_parked_writer` 先半关闭已鉴权租约的写端，再复用，服务端读到 0 字节。另测认证后关闭和完整收帧后关闭。`review_partial_write_retired_before_ack` 在 macOS 接收首字节即断代，读到 EOF 后断言为合法帧的非空严格前缀，未放大通道。以上均检查无重连重放。迟到、错 ID、确定拒绝和原生绑定回执继续由 browser、scope 和 rpc 原测试覆盖。17:34:41 `::review::` 七项退出 0，10 秒，随后同一测试二进制六线程重复 20 轮，140/140 通过。半关闭验证业务零字节，不断言内核具体 errno。

### 冻结 UI 联测

从本地对象 `56cd8ba4dc55a2b58004d42e16bb3a5db26211f1`（父提交 `aae829f9`）导出 ui、packages 到外盘临时副本。MarkdownBody.tsx、codeHighlight.ts、index.css、store.ts、BrowserCuaSidecar.tsx 及锁文件与 Git 对象逐字节一致。仅在副本更换 React 入口，挂载实际组件和 TooltipProvider，注入受控 client，包装原生 URL 方法计数并调用原方法。测试壳 protocol_version 收集定值指标。系统 PATH、临时 HOME、CFFIXED_USER_HOME，沿用原策略与来源校验，TAURI_CONFIG 仅覆盖标识。无外部内容、真实 Chromium 或新 daemon 构建。

| 观察点 | 浅色 | 深色 |
| --- | --- | --- |
| Rust 代码块 | hx-shiki，宽 1438，无 fallback 或内联 style | hx-shiki，宽 1438，无 fallback 或内联 style |
| hx-tk-k 的 fn | oklch(0.55 0.17 300) | oklch(0.76 0.13 300) |
| hx-tk-f 的 main、println! | oklch(0.55 0.16 250) | oklch(0.78 0.11 250) |
| hx-tk-s 的字符串 | oklch(0.55 0.13 150) | oklch(0.78 0.12 150) |

- 生产 Vite 资产，Shiki 4.4.1，同一 Rust 围栏，两次切换 html 的 data-theme 后各等 400 ms。四个有类 token，各主题三种 getComputedStyle 前景色。无脚本或样式策略报错。只验 Rust 和实际计算样式，未逐语言验收或重拍原 QA 整页。
- 真实 Sidecar 发起 Open 时记录为 1280×750、dpr_milli 2000。受控帧使用前述 83,161 B PNG。实际 store 分块请求 max_bytes 全为 32768，共 13 次。序号 2、3、5 各按 0、32768、65536 取完，三个 Blob 逐字节匹配原图。每次实际 `img[data-browser-frame-img]` 均为 blob，decode 成功，192×144，布局宽 1376，canvas 首像素 (0,37,74,255)。换帧时撤销前两个 URL，关闭后第三个也撤销，图片节点消失，状态 closed、URL 为空。
- 序号 1 的第二块滞留至序号 2 成图后才拒绝 NotFound，图仍为 2、错误为空。序号 4 的第二块在手动将 store 的 daemonInstanceEpoch 从 7 改为 8 后才成功返回，无新图、无错误、无后续块。序号 5 正常成图。此处验证受控 client 返回值到真实组件的路径，未将上述 UI 场景与真实 UDS、重连或浏览器采集串成端到端测试。
- 同一壳另验 self、blob、data 三张本地图，均 192×144、布局宽 192、同一首像素。唯一策略违规为自有 127.0.0.1:49386 跨源哨兵的 img-src，EncodingError，监听零连接。originalPolicy 中 img-src 仅 self、data、blob，script-src 为 self 和三个哈希，未加脚本豁免。两次顶层 blob、data 导航尝试后仍在 tauri://localhost/，IPC 版本均为 1。
- 离线 npm ci、npm --prefix ui run build 各退出 0，40、29 秒。构建提示既有 ::highlight 伪元素和包体大小警告。首次壳运行 8 秒，最终同源码壳重新构建 7 秒、运行 5 秒，均为 0，两个运行结果除 CSP 指令顺序和二进制哈希外一致。最终壳 SHA-256 `4a5d21420a84ca25b2e24930b68c73b7b65e27fa8f1471c305aff9e518e27dbf`。配置哈希与首轮相同。

### 追加门禁与资源核对

沿用首轮 D08，所有构建、测试、夹具及 Git 临时仓库串行使用外盘临时目录，Cargo 离线，测试线程 6，nice 15。下表取整秒墙钟。

| 开始 | 命令 | 退出 | 墙钟 | 观察 |
| --- | --- | ---: | ---: | --- |
| 17:25:37 | `nice -n 15 cargo build -p hex-daemon --bin hex-daemon --locked` | 0 | 3 s | 冻结版，Cargo 2.75 s，仅一次 |
| 17:35:16 | `nice -n 15 cargo fmt -p hex-desktop -- --check` | 0 | 1 s | 通过 |
| 17:35:17 | `nice -n 15 cargo check --workspace --all-targets --locked` | 0 | 6 s | Cargo 5.85 s |
| 17:35:23 | `nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | 4 s | Cargo 4.04 s |
| 17:35:27 | `nice -n 15 python3 scripts/check-workspace-dag.py` | 0 | <1 s | workspace policy OK，resolved graph OK |
| 17:35:27 | `nice -n 15 cargo test -p hex-desktop --locked -- --test-threads=6` | 101 | 14 s | 106 通过，1 超时，8 忽略 |
| 17:35:41 | `nice -n 15 cargo test -p hex-desktop --locked -- --ignored --test-threads=6` | 0 | 4 s | 原 8 项实物全部通过，107 过滤 |
| 17:36:27 | `nice -n 15 cargo test -p hex-desktop --locked cancel_during_bootstrap_reaps_only_owned_child -- --test-threads=6` | 0 | 1 s | 单测 0.47 s |
| 17:36:28、17:36:46 | `nice -n 15 cargo test -p hex-desktop --locked -- --test-threads=6` | 0、0 | 各 11 s | 各 107 通过，0 失败，8 忽略，原 100 加 7 |

首次全量的 `cancel_during_bootstrap_reaps_only_owned_child` 在 [tests.rs](src/tests.rs) 等待临时子进程创建 started 文件时返回 Elapsed。未改时限或该用例，单测及原参数两轮全量均未复现。未确定首次调度或启动延迟的原因，现场未见残留子进程。

末轮分块压力的 36 次原生回调到 Mock UDS 收帧最近秩 p50/p95/max 为 **192/472/571 µs**，36 次并发普通读为 **85/180/246 µs**。最大 JSON 43,979 B，含前缀 43,983 B。与首轮相同的非物理按键边界。部分写入实测使用本机 macOS 流式 UDS 默认 8192 B 缓冲与约 63 KiB 业务帧，依赖接收端施加背压。

```text
png=83161
offset=0 b64=43692 json=43975 wire=43979
offset=32768 b64=43692 json=43979 wire=43983
offset=65536 b64=23500 json=23785 wire=23789
stop us [129, 138, 143, 146, 148, 148, 149, 153, 154, 165, 168, 169, 171, 173, 174, 181, 184, 192, 194, 197, 200, 205, 210, 214, 218, 229, 230, 249, 278, 282, 315, 324, 352, 422, 472, 571]
read us [68, 69, 69, 71, 71, 72, 73, 75, 78, 78, 80, 81, 82, 82, 83, 83, 85, 85, 85, 85, 88, 89, 90, 90, 93, 95, 97, 98, 98, 100, 101, 110, 121, 123, 180, 246]
```

daemon 源树前后均为 `ea9bf6e1ac27d9e3be01d81d901435667e2595d6`，Cargo.lock 哈希与首轮一致。源、私有 HEX_TEST_DAEMON 副本、测试壳邻接副本 inode 分别为 2333937、2333948、2401499，均为 57,164,808 B，源和私有副本运行前后、壳副本的 SHA-256 均为 `8cf8881ea43cb1677223a86d69e9e16c45339f181e199625650c45e58dc51fa9`。实物仅使用私有副本、空继承环境、临时 HOME 与 CFFIXED_USER_HOME，每个宿主单独短 run 和新库。

`git diff --check` 及范围检查通过。已清理本轮私有壳、Git 检出、UI 副本、临时 HOME 和可执行副本，无自有进程或套接字遗留。保留共享缓存与已忽略的 .cargo/config.toml。Mozilla.sccache 首尾均为 12 文件、3,038,830 B，增量 0 B。

## 第二次复验与字段校验

2026-12-14 美东时间。父提交 `9afa6550b1926c0b209b8e13b4c45a11715947d8`，本轮门禁源码树 `8e24c3fc93835099fbda690c31cb22ae01806711`（含上轮报告，不含本节）。本轮仅改桌面两处生产文件、三处测试及本报告。所有测试使用原 D08 的外盘、离线工具链、5 jobs、6 测试线程及 nice 15。

### 复现与修复证据

- 17:43:21 在原实现上运行 `cargo test -p hex-desktop --locked review_ -- --test-threads=6`，11 秒退出 101。七项通过，五项失败。列树和名单返回 InvalidFrame，分支切换、非空 Hook 计划和原生绑定返回 UnknownSideEffectInFlight。17:43:50 实物 D20 在 `fix/raw_path+1` 切换应答处失败，11 秒退出 101。只改相对标签校验后，17:44:21 实物切换和回列全部通过，继续到 `hook.check-api-key.command` 计划处再次报未知写，12 秒退出 101。完成字段拆分后，17:45:00 同一过滤词 12 项均通过，其中一项由 preview_ 命中。17:45:11 D20 退出 0。
- **分支和相对标签**。本机 `/usr/bin/git check-ref-format --branch` 接受 `fix/raw_path+1`、`fix/raw_path+2`、`fix/raw_path@v2`、`raw_path+v3`，拒绝 `dev/../unsafe`。对照 daemon 的 scm/mod.rs、transport/wire/worktrees.rs 与 [workspace.rs](src/workspace.rs)，取消由字段名触发的额外字符限制。检查相对组件、转义、赋值及 Git 引用禁用语法。独立展示文本仍按原诊断规则检查，仅当 display_label 与已校验的分支相同才可复用分支语法。[review.rs](src/tests/wire_contract/w2a/review.rs) 中 `review_branch_labels_in_list`、`review_branch_labels_after_switch` 各复用同一条双向鉴权 UDS 连续五次，逐帧相等，Peer 保持存活。绝对路径、遍历、file URL、敏感赋值、控制符和编码分隔符分别在新连接检验，读拒绝、写保留未知结果。
- **Hook 标识**。[pair.rs](src/pair.rs) 继续按种类、前缀、后缀和两段摘要配对。自定义配置名限定非空 ASCII 字母、数字、下划线和连字符，保留疑似密钥前缀拦截。标识内的 api-key、API_KEY 不等同于携带值的赋值。`review_generated_inventory_reuses_authenticated_writer` 在同一写连接比较五次完整非空回执，覆盖 check-api-key、lint_API_KEY 和 raw_path。空名、额外点号、斜杠、赋值、凭据前缀和控制字符仍拒绝。UI `56cd8ba4` 的 WorktreeGitHubPanel.tsx:107–113、321–334、488 展示相对标签和分支，将 display_label 用作 setup_label。只读核对 `7b980c0d` 的 transport/wire/worktrees.rs:380–391，当前分支名走 ReviewSetup。`review_branch_as_setup_label` 以 `fix/raw_path+2` 和非空 Git 清单核验该 DTO，未把分支当作可执行文件。
- **真实 Git 与计划**。[D20](src/tests/offline_sample/d20.rs) 仍由本工作区冻结 daemon 签发绑定和工作树 ID。在私有仓内真实切换 `fix/raw_path`、`fix/raw_path+1`、`fix/raw_path+2`，逐次断言回执与重新列树一致。所有切换结束后才添加无事件的自定义配置，文件无执行位，仅 Prepare。实收两个条目的计划，强制人工审批，校验自定义标签、路径字节摘要和文件 SHA-256，序列化不含临时父目录标记。未批准、执行脚本或推送。
- **展示名**。只读 Git 对象 `7b980c0de40fcd1d6f30859e3944cc50bb11f479` 的 auth/workspace.rs:102–141、156–158、204–225 从规范路径取末段，按绑定代保存并在名单中重验，不合格时回退摘要。账号、HOME、private 及内容检查由 daemon 执行，桌面不读取本机用户资料。UI 的 workspaceScope.ts 用 display_name 或本地化回退。桌面检查非空、最多 64 UTF-8 字节、无首尾空白、非点开头、无 .env 后缀及末段字符集。此轮保留既有中点展示形式和疑似密钥前缀检查，仍拒绝独立的 `raw_path`，允许名称中出现该子串。独立字面量的误拒已在第三次复验修复。自由文本、标识 ID、同主体与摘要比对、原生入口以及未知写不重放规则不变。
- [scope.rs](src/tests/scope.rs) 的 `review_workspace_leaf_binding_and_registry_reuse` 在同一条绑定连接和同一条名单连接逐次 Ping、绑定和复核，四次 Tauri 返回保留 draw_path、draw_path lib、研发 draw_path.2 和 normal，未带父目录。绑定回执含敏感赋值或随后名单含 file URL 时均关闭，错误不含标记。`review_workspace_leaf_registry` 另测 GitRepo 名单的成功与不安全字段。此处使用按新规则构造的 Mock DTO，未构建或运行 `7b980c0d`，未触及其他工作区。未重跑上轮 UI 夹具。

### 最终门禁与启动取消复查

| 开始 | 命令 | 退出 | 墙钟 | 结果 |
| --- | --- | ---: | ---: | --- |
| 17:42:26 | `nice -n 15 cargo build -p hex-daemon --bin hex-daemon --locked` | 0 | <1 s | 原冻结版，Cargo 0.73 s |
| 17:46:48 | `nice -n 15 cargo test -p hex-desktop --locked -- ::review bind_requires_proof bound_workspace_labels cancel_during_bootstrap --test-threads=6` | 0 | 9 s | 15/15 |
| 17:47:15 | `nice -n 15 cargo fmt -p hex-desktop -- --check` | 0 | 1 s | 通过 |
| 17:47:16 | `nice -n 15 cargo check --workspace --all-targets --locked` | 0 | 2 s | Cargo 2.14 s |
| 17:47:18 | `nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | <1 s | Cargo 0.26 s |
| 17:47:18 | `nice -n 15 python3 scripts/check-workspace-dag.py` | 0 | <1 s | workspace policy OK，resolved graph OK |
| 17:47:18 | `nice -n 15 cargo test -p hex-desktop --locked -- --test-threads=6` | 0 | 12 s | 原 107 加 5，112 通过，0 失败，8 忽略 |
| 17:47:30 | `nice -n 15 cargo test -p hex-desktop --locked -- --ignored --test-threads=6` | 0 | 3 s | 私有 HEX_TEST_DAEMON 8/8 通过 |

首次定向命令将多个过滤词放在 Cargo 参数区，退出 1，未执行测试。上表已改由测试程序接收。末轮分块在途时各采 36 次，原生急停回调至 Mock UDS 收帧最近秩 p50/p95/max 为 184/314/447 µs，普通查询为 80/121/144 µs。最大 JSON 43,979 B，含前缀 43,983 B。

上轮 17:35:27 全量仅 `cancel_during_bootstrap_reaps_only_owned_child` 在等临时脚本创建 started 标记时 Elapsed，之后单测和两轮六线程全量通过。本轮 17:47:10 用本次编译的测试二进制按 `--exact tests::cancel_during_bootstrap_reaps_only_owned_child --test-threads=6` 连续启动 20 个独立进程，串行 20/20 通过。单调时钟统计整个测试进程，最近秩 p50/p95/max 为 258/430/449 ms。本轮定向及全量也通过。该脚本写标记后运行 sleep，测取消和回收，未测真实 daemon 的认证耗时。首次超时原因仍未确定。

**下次打包 QA** 应在实际部署盘测单实例首次启动与同 HOME 重启，分别记录进程启动、首次读取、认证完成、数据库初始化、浏览器预验和后续就绪阶段，保留原有启动诊断与 3 秒认证预算。浏览器 Open、Navigate、Capture 的 30、10、15 秒仅为 RPC 等回包预算。后端独立外盘新 inode 对照由协调方转述，含浏览器包单实例认证 2.802 秒，同 HOME 重启 16.42 毫秒。四路无包并发冷启到 3 秒均未首次读取，约 3.79 秒完成认证，延迟在数据库及浏览器预验之前。这组数据不能推断部署包耗时、旧 ENOENT 或上述测试超时根因。

daemon 源树前后均为 `ea9bf6e1ac27d9e3be01d81d901435667e2595d6`。源和私有副本 inode 分别为 2438442、2438444，均 57,164,808 B，执行前后 SHA-256 均为 `8cf8881ea43cb1677223a86d69e9e16c45339f181e199625650c45e58dc51fa9`。实物只运行私有副本，临时 HOME、CFFIXED_USER_HOME、独立短 run、新库，未接触外部凭据。已清理自有进程、临时副本及目录，保留共享缓存。Mozilla.sccache 首尾均为 12 文件、3,038,830 B，增量 0 B。格式、diff、范围检查通过，.cargo/config.toml 已忽略且未跟踪。

## 第三次复验与结构化展示名

本轮从 `0b69e2dd98effdecd36062aadaa28a66712c9b9a` 追加，门禁对应 Git 树 `7ca14d0b706abd8319b8c4b89ee77fde2d56850e`（报告更新前）。[README.md](README.md) 第 38 行要求保留安全展示名。上轮误将协议字段名当作保留目录名，导致合法绑定回执和含该项的整份名单无法通过配对。现在 [workspace.rs](src/workspace.rs) 的 display_name 仅删除该字面量否决，保留长度、末段字符、点开头、.env、控制符和疑似密钥检查。原生选目录入口、页面直绑拒绝、主体、ID、摘要及复核流程原样保留。public_text 对自由文本的限制未变。

### 签发规则与证据范围

只读比对 `a42a17197d0d7e3d3b0779186a35458a66e9dd13` 与 `7b980c0de40fcd1d6f30859e3944cc50bb11f479`。两者的 daemon auth/workspace.rs、memory/redact.rs 及 hex-core/src/memory.rs 分别为相同 Git 对象。以下行号按 a42a1719。

- daemon src/transport/wire/mod.rs:551–572 经 select、注册、名单容量检查和绑定代记录后返回 WorkspaceBound。auth/workspace.rs:79–105 要求输入绝对路径、无控制符，规范化后核对权限、目录指纹和代，再取末段。直接传相对路径 `raw_path` 失败。合规绝对目录的末段可以是 `raw_path`。
- auth/workspace.rs:117–141 允许最多 64 UTF-8 字节的字母数字、空格、点、下划线、连字符。首尾无空白，首字符非点，不含 private，无 .env 后缀。须能查得有效用户，转小写后不能含用户名或可取的 HOME 末段，还须通过 memory::validate。195–226 按绑定代保存首次 PickedLeaf，冲突不覆盖。名单和 current（257–266）都经 named（146–163）重验。对合法 ID，叶名缺失、为空值或不通过时，显示 dir- 或 git- 加摘要前八位。非法 ID 仍报错。
- daemon src/memory/redact.rs:5–81 先调用 SecretRedactor，再检查折叠大小写、去空白前后的子串，另查长串与熵。含 sk-、ghp_、github_pat_、xox（含 xoxb-、xoxp-）、akia、glpat- 等即不能签发原叶名，短尾也回退。hex-core/src/memory.rs:347–360、440–480 的已知前缀检测单独要求大小写匹配、位于开头或前一字节非 ASCII 字母数字、连续尾随至少四个 ASCII 字母数字或 `-_.` 字符。例如单独的 AIza 或 ASIA 不满足该尾长，也没有对应的 daemon 子串规则，仍可能通过其余检查。不能把所有前缀都推定为必然回退。
- 本轮仅运行原基点 aae829f9 的实物。它在 auth/workspace.rs:103–125 只生成摘要标签。新版展示名按冻结源码构造 DTO，以持久双向鉴权 Mock UDS、Desktop 和 Tauri 序列化验证。未构建或运行新版 daemon，未重测前端。

### 账户归属和回归

`ScmAccountScope.account_id` 是可选工作树元数据的一部分。hex-protocol/src/scm_github.rs:18–22 定义 host 与 account_id，hex-core/src/scm_worktree.rs:59–88 对账户标识去首尾空白，要求非空、无控制符，保留大小写和内部空格。a42a1719 的 transport/wire/worktrees.rs:203–226 对可选字段调用 records.rs:21–23 的 clean，随后经 managed_summary（136–161）返回。列树（165–194）可以传 None，不保证持久回显。旧版 worktrees.rs:186–217 也在创建时回传。UI 56cd8ba4 的 store.ts:1748–1756 创建时传 null，本次使用协议直接构造。

[pair.rs](src/pair.rs) 仅在 public_tree 的账户标识位置使用独立校验，host 校验和创建回执的完整账户、工作区、分支及类型匹配不变。未变更 GitHub 账户选择逻辑。接受 draw_path，保留路径、遍历、编码分隔符、敏感赋值、疑似密钥、控制符等拒绝条件。未向其他自由文本开放该规则。

- **先红**。17:54:01 测试代码先行，4 项中 3 项失败，退出 101。独立展示名被判 false，原生绑定未返回 Bound，账户创建回执变为 UnknownSideEffectInFlight。17:54:36 独立混合名单回归返回 InvalidFrame，退出 101。实物 17:54:12 首次 D20 在 3.00 s 时 bootstrap 返回 BackendUnavailable，未到达账户断言。17:54:25 同一私有副本换新 HOME，3.08 s 明确在 account echo 处报 UnknownSideEffectInFlight，两次退出均为 101。首启原因未定，沿用上一节部署盘复验要求，保留 3 秒认证预算。
- **再绿**。17:55:01 四项通过，17:55:06 单独 D20 通过（3.22 s）。[scope.rs](src/tests/scope.rs) 的 review_workspace_leaf_binding_and_registry_reuse 使用一条绑定连接和一条名单连接逐次加入 draw_path、draw_path lib、研发 draw_path.2、normal、raw_path。五次绑定返回精确 Tauri JSON，均无标记父目录。随后经 Desktop 先后切换到 raw_path、normal，按名单替换页面提供的展示名，两次收到准确回执，原连接再取完整名单，Peer 存活。
- [review.rs](src/tests/wire_contract/w2a/review.rs) 的 review_workspace_leaf_registry 混合 Directory 与 GitRepo，含非法字段的名单仍拒绝。account_identifier_is_data_only_in_worktree_scope 覆盖创建与列表、账户错配及 14 个不安全或畸形值。[d20.rs](src/tests/offline_sample/d20.rs) 的 full_host_idle_and_d20 在隔离本地仓库确认实物创建托管工作树原样返回 offline.invalid / draw_path，未请求远端或使用凭据。

### 本轮门禁与清理

2026-12-14 美东时间，墙钟以整数秒采样。D08 外盘 target、TMPDIR 与 sccache，离线执行，RUST_TEST_THREADS=6。

| 开始 | 命令 | 退出 | 墙钟 | 结果 |
| --- | --- | ---: | ---: | --- |
| 17:52:44 | `nice -n 15 cargo build -p hex-daemon --bin hex-daemon --locked` | 0 | 1 s | 原冻结版缓存命中，Cargo 0.54 s |
| 17:57:19 | `nice -n 15 cargo test -p hex-desktop --locked -- bound_workspace_labels review_workspace_leaf account_identifier bind_requires_proof session_uses_only native_binding renderer_cannot_grant workspace_replies_bind --test-threads=6` | 0 | 11 s | 9/9 |
| 17:57:30 | `nice -n 15 cargo fmt -p hex-desktop -- --check` | 0 | <1 s | 通过 |
| 17:57:31 | `nice -n 15 cargo check --workspace --all-targets --locked` | 0 | 7 s | Cargo 7.78 s |
| 17:57:38 | `nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | 3 s | Cargo 2.44 s |
| 17:57:41 | `nice -n 15 python3 scripts/check-workspace-dag.py` | 0 | <1 s | workspace policy 与 resolved graph 均 OK |
| 17:57:41 | `nice -n 15 cargo test -p hex-desktop --locked -- --test-threads=6` | 0 | 12 s | 113 通过，0 失败，8 忽略，含启动取消 |
| 17:57:55 | `nice -n 15 cargo test -p hex-desktop --locked -- --ignored --test-threads=6` | 0 | 6 s | 隔离实物 8/8，测试本身 4.19 s |

全量后首次调用隔离包装函数时，当前 shell 未定义该函数，退出 127，未执行 Cargo。加载同一隔离函数后完成表中实物运行。分块并发样本各 36 个，原生急停回调至 Mock UDS 收帧最近秩 p50/p95/max 为 397/1360/1607 µs，普通查询为 113/357/579 µs，最大 JSON 43,979 B，含前缀 43,983 B。

daemon 源树首尾均为 `ea9bf6e1ac27d9e3be01d81d901435667e2595d6`，原件与私有副本 inode 2461777、2461779，各 57,164,808 B，执行前后 SHA-256 均为 `8cf8881ea43cb1677223a86d69e9e16c45339f181e199625650c45e58dc51fa9`，末次逐字节比较一致。HEX_TEST_DAEMON 仅指向私有副本，每次新临时 HOME 和 CFFIXED_USER_HOME、短 run、新库。无本轮残留进程，已删除自建临时目录与副本，保留共享缓存。内盘 Mozilla.sccache 首尾 12 文件、3,038,830 B，增量 0 B。清单、锁、协议、daemon、UI 未改，.cargo/config.toml 已忽略且未跟踪。
