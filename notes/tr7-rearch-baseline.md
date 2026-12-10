# TR7 重构事实底座：Hexagon 现状测量报告

状态：调研交付稿（只读测量，不改产品代码）
日期：2026-12-10
基线：`main` HEAD `16d9456`（tag rev19-gate-r4 同一快照）；分支 `zxzAndyMAC/tr7-rearch-baseline`
测量机：Apple M3 Pro，11 核，18 GB，macOS Darwin 25.6；磁盘 460 GB 剩 33 GB（92% 满）
调研者：技术调研与竞品研究员（bot-14）；委托：项目经理 TR7

> 纪律声明：本文数字分三档标注——**实测**（本次或 72h 内同源日志直接测得）、**史测**（`.scratch/` 历史运行记录原样引用）、**缺口**（现有 instrumentation 测不到，给重开条件）。凡无标注即实测。本报告不含方案推荐，只提供重构合同的事实输入。

---

## 0. 结论先行（事实摘要）

1. **代码体量：Rust 生产代码约 7.2 万行 + UI 生产约 5.5 万行 + Tauri 壳 6.5 千行；测试代码约为生产代码的 1.6 倍**（core 总行 189,421 中测试约占 61%）。"代码减半"若指生产代码，面对的是 7.9 万行量级的 Rust+壳和 5.5 万行 UI；若指仓库总文本，测试文化本身是最大单块（11.7 万行 Rust 测试）。
2. **测试套件是当前最硬的可测性能事实：`npm test` 全链墙钟 65 分钟**（2026-12-09 权威日志，同一 HEAD），其中 core libtest 2328 个测试单执行阶段 3,701 秒（61.7 分钟）。对照史测：2026-10 初为 986–1,521 秒。**两个月膨胀 2.4–3.8 倍，斜率本身是最重要的事实**。"性能百倍"若含开发者反馈环，测试执行时间是第一靶子。
3. **模块化程度低、门面极厚**：`api/`（88 文件 5.7 万行，含测试）+ `api.rs`（5,921 行）是全仓最大缝合面；生产代码痛点密度最高的三处是 `turn.rs/turn/`（每千行 15–24 处事故/裁决出处注释）、`provider*.rs`、`permissions.rs`——病历指向哪里反复疼与代码量分布一致。
4. **运行时性能基线大面积是缺口**：现有 diag  instrumentation 只覆盖判定分支且 ms 多为 0；冷启动到可输入、首指令到首 token、IPC 往返**均无现存测量面**（§2.4）。这不是数字小，而是"现在无法回答"——重构前必须先立测量，否则"百倍"无从证伪。
5. **串行化是架构级的**：同步 ureq + 每回合一条 OS 线程 + sleep 切片等待 + 工具调用逐串 + 单项目工作台 + SQLite 单写者。其中一部分是负责人裁决过的真约束（ADR 0025/0036 编排脊柱、权限 fail-closed），一部分是同步模型的历史连带（线程睡眠轮询、串行只读工具）。
6. **依赖面已属克制但有明确重量级**：core 直连依赖仅 30 个键且刻意无 async runtime；但锁文件 549 包，`jsonschema` 一家拉 74 个传递包；UI 侧 monaco（约 12 MB 产物）+ shiki 双高亮栈并存，`dist` 27 MB/404 chunk，固定 Chromium 资源 725 MB，`ui/node_modules` 560 MB。
7. **核心功能面比"编排层"自我叙事宽得多**（§5）：除团队/流程/权限/用量主干外，evaluation 平台、managed 托管 agent、发布链、桌面操控、浏览器、经验系统、hooks 全是已落地的功能面——重构合同的"不破坏面"清单必须显式取舍，不能默认真核很小。

---

## 1. 代码量解剖

### 1.1 分层总量（实测，2026-12-10，`wc` 物理行）

| 层 | 总行 | 生产（估） | 测试（估） | 口径 |
| --- | ---: | ---: | ---: | --- |
| `crates/hexagon-core/src` | 189,421 | ≈72,110 | ≈117,311 | 测试 = 独立 `*_tests.rs` 文件全文 + 同文件 `#[cfg(test)]` 起至文末（上界估） |
| `src-tauri/src` | 6,506 | — | — | 壳，只转发 IPC |
| `ui/src`（ts/tsx/css） | 81,054 | ≈55,203 | ≈24,310 | `.test.` 后缀计测试；含 i18n 13,561 行与 `gen/` 生成绑定 2,190 行 |
| `native/`（Swift computer-use） | 另有独立 Swift 包 | — | — | 本次未计行数，测试 42 个（史测） |

Rust 生产+壳合计约 7.86 万行；UI 生产约 5.5 万行（含 i18n 七语言文本 1.36 万行——是内容不是逻辑）。**生产代码真实量级 ≈ 13.4 万行；测试+生成物再加约 14 万行。**

### 1.2 hexagon-core 模块分布（生产/测试分行，取生产行 Top 20）

| 模块 | 生产行 | 测试行 | 初判价值密度 |
| --- | ---: | ---: | --- |
| `api/`（88 文件） | 9,313 | 47,435 | **混合**：门面应用服务（领域核心）+ evaluation/managed/release 大功能面；测试/生产比 5:1 全仓最极端 |
| `tools/` | 5,910 | 2,499 | 核心（工具执行层） |
| `evaluation/`（core 内部） | 5,585 | 3,131 | **功能面**（评估平台，非编排主干） |
| `trace/` + `trace.rs` | 5,920 | 888 | 核心（事实/轨迹层） |
| `hooks/` | 3,670 | 2,969 | 功能面（生命周期钩子） |
| `setup.rs` | 1,931 | 1,988 | 核心（项目向导/物化） |
| `turn/` + `turn.rs` | 5,750（合计） | 7,069 | **核心中的核心**（回合内核），也是疤痕密度最高处 |
| `experience/` + `experience.rs` | 2,180（合计） | 2,141 | 功能面（经验/记忆） |
| `permissions.rs` | 1,558 | 1,151 | 核心（权限判定） |
| `desktop/` + `desktop.rs` | 1,500（合计） | 2,000 | 功能面（电脑操控） |
| `orchestra/` + `orchestra.rs` | 2,620（合计） | 1,987 | 核心（团队/阶段编排） |
| `provider.rs` + `provider_config.rs` + `provider_admin.rs` + `provider/` | ≈4,300 | ≈3,500 | 核心（模型直连链路） |
| `usage.rs` | ≈1,300 | ≈1,000 | 核心（用量事实源） |
| `subagent.rs` + `subagent/` | ≈2,100 | ≈2,000 | 核心（嵌套研究代理） |
| `browser.rs` 等 | 732+ | — | 功能面（浏览器） |
| `mcp.rs` + `mcp/` | ≈1,900 | — | 核心（MCP 接入） |
| `open_with/`、`release*.rs`、`artifacts/`、`design/`、`push*.rs`、`stallwatch.rs`、`sandbox.rs`、`skills.rs`、`search_route.rs`、`semsearch.rs`… | 各 200–1,500 | — | 混合：search/permissions 近核心，release/push/design 是功能面 |

### 1.3 价值密度初判（四分类）

分类口径：**领域核心** = 没有它产品定义不成立（CONTEXT.md 的编排/权限/事实源主干）；**功能面** = 已交付的完整产品能力但非编排主干；**架构间接层** = 为接缝而存在的传递/适配；**防御修补层** = 由事故/复审倒逼产生的兼容性逻辑。

- **领域核心**（粗估生产 2.5–3 万行 Rust）：turn 内核、orchestra 编排、permissions、usage、trace、cards、proposals、stage/stageop、session_host、sandbox、db/迁移。
- **功能面**（粗估生产 3 万行+ Rust，是"代码减半"唯一有肉的压缩空间）：evaluation 全栈（core 5,585 + api/evaluation_* 大部 + UI EvaluationHub 等）、managed 托管 agent（api/managed*）、release/push 发布链、desktop/computer-use、browser、experience、hooks、design/artist、open_with、websearch/semsearch。**注意：功能面不等于可删——§5 清单化后须逐面裁决。**
- **架构间接层**：`api.rs` 门面本体（5,921 行单文件）+ `api/` 应用服务层 + ts-rs DTO 导出链路（`ui/src/gen/` 2,190 行生成物）+ src-tauri 壳 6,506 行纯转发。**壳+门面+绑定合计约 1.5 万行只为把 core 接到 WebView**——这是"Tauri 2 壳只转发 IPC"架构决定的直接代价，属真约束还是可压缩，取决于重构是否换壳/换 IPC 形态。
- **防御修补层**：以出处注释密度为 X 光（下表）。注释本身是纪律产物（AGENTS.md 注释纪律），不应删；但**密度分布指出哪些模块的行为是"事故堆出来的"而非"设计出来的"**——重构时这些模块的语义只能整体移植理解，不能凭接口猜测重写。

### 1.4 病历热点：出处注释密度（实测，852 处命中 `负责人裁决|被否决|QA \d|票 \d|incident|REV\d|日期` 于生产代码）

| 模块 | 命中数 | 密度（每千行） |
| --- | ---: | ---: |
| `turn.rs` | 77 | 24.0 |
| `api.rs` | 94 | 15.9 |
| `provider_config.rs` | 24 | 15.9 |
| `open_with/` | 24 | 15.5 |
| `turn/` | 91 | 15.4 |
| `provider.rs` | 58 | 14.9 |
| `permissions.rs` | 40 | 14.8 |
| `mcp.rs` | 28 | 12.9 |
| `trace.rs` | 22 | 12.0 |
| `setup.rs` | 45 | 11.5 |
| `tools/` | 93 | 11.1 |

**解读**：turn 内核（回合生命周期/恢复/权限交互）每千行 15–24 处伤疤，是全仓最"疼"的模块——REV19 四轮独立复审（`.scratch/agent-runtime-hardening-2026-10-22/issues/08` 回填记录）、GATE-REV19-R1→R4 反复冻结，与这里的密度互为印证。其次为 provider 链路与权限。重构风险最高的重写对象也正是这三块。

### 1.5 过程病历（`.scratch/` 一手记录）

- **执行批成本**（史测，`.scratch/agent-execution-2026-10-23/efficiency-review.md`）：owner-followups-1015 审计记"每票实现者 15–25 万 token、35–55 分钟，大头花在重复门禁与重读上下文"；51+3 票的批次化改造本身就是对"逐票全量"失控的修复。
- **门禁膨胀**：2026-10-06 史测 core 测试执行 985.89s；另一批 1,520.70s；2026-12-09 同 HEAD 权威 3,701.03s。**门禁时间斜率 > 代码量斜率**。
- **返工实证**：`runs/W3-I01-*` 一票留 12 份日志（flake-rerun、threads6、fixture-final、recheck…），是"测试不稳定→反复重跑"的直接物证；W16-R04 记录四项废纸篓测试跨轮失败需 REV19-R4 行级对齐才闭合。
- **评审轮次**：fusion 决策文档（`.scratch/acp-fusion/decision-doc.md`，771 行）自述八轮复审+REV19 方收敛；ADR 总数 103 篇、迁移 79 代、glossary 2,075 行——**治理文本的增殖速度本身也是门槛的一部分**（新贡献者/新 agent 进入须读的法律文本体量）。

---

## 2. 性能现状基线

### 2.1 已测得的关键数字

| 指标 | 数值 | 来源/口径 |
| --- | --- | --- |
| `npm test` 全链墙钟 | **65 分 10 秒**（10:02:49→11:07:59Z） | 史测但同一 HEAD：`~/.orca/bots/qa/gate-rev19-r4-evidence-20261209T095509Z/logs/npm-test.meta`（nice -n 15，热缓存，2026-12-09） |
| core libtest 执行段 | **3,701.03s，2,319 过/9 忽略/2,328 总** | 同上 npm-test.log `test result` 行 |
| src-tauri 测试 | 7.33s / 32 个 | 同上 |
| 三个集成目标 | 1.59s(10) + 2.28s(2) + 3.46s(6) | 同上 |
| vitest | **65.0s**（169 文件 1,429 过/2 跳过） | 同上日志内 `Duration` 行 |
| 浏览器运行时测试 | 12/12 过 | 同上（时长未单列） |
| computer-use（Swift） | 3/3 + Swift 42/42 | 同上 |
| `npm run check` 全链 | **5 分 02 秒**（09:56:53→10:01:55Z） | 同目录 npm-run-check.meta |
| `test:visual` 43 张 | **89 秒**（workers=4） | 同目录 visual-workers4.meta |
| 冷编译（test profile，无 target/） | **3 分 10 秒**（cargo 自报 `Finished in 3m 10s`） | 本次实测 2026-12-10，单样本，产物 `target/` 6.9 GB / deps 3,386 文件 |
| vite 生产构建 | **7.46s**（CPU  contention 下单样本） | 本次实测 `/tmp/tr7-measure/vite-build.log` |
| UI 产物体积 | `dist/` 27 MB，404 个 JS chunk；主 index **3.5 MB**；monaco 族 ≈12 MB（ts.worker 5.9M + editor.api 2.3M + css/html/json workers + monacoFile）；shiki 按语言分包（cpp 785K、emacs-lisp 790K…惰性加载） | 本次实测 |
| git 仓库 `.git` | 66 MB / 692 commits | 实测 |
| `docs/`（不进 git） | 2.1 MB；`.scratch/` 21 MB | 实测 |

### 2.2 数字解读（批判性）

1. **测试时间不是均匀分布的税**：libtest 3,701s 占全链 95%。日志中多个 evaluation 系测试单跑超 60 秒（本次运行中亲见 `evaluation_human_tests::*` 三个用例同时 `has been running for over 60 seconds`）——它们走 scripted provider 模拟回合但含真实睡眠/等待路径，疑似少量慢测试主导总量。**未做逐测试耗时分布测量（缺口，重开条件：libtest `-Z unstable-options --report-time` 或 cargo-nextest 引入评估）。**
2. **编译不是当前瓶颈**：冷编译 3m10s 对 M3 Pro 属健康；热编译增量更小。开发者反馈环之痛在执行不在编译。
3. **UI 构建/视觉门禁已便宜**（vite 7.5s、视觉 89s），不是重构靶子。

### 2.3 典型 turn 的端到端拆解（结构性事实，非测量）

回合内时间花在哪，代码结构给出确定答案（`turn.rs`）：

1. **模型网络等待**（主导）：同步 ureq 阻塞调用（`provider.rs:1656` 明记"同步 ureq 叶子调用…本层不引入运行时依赖"），流式经 SSE 逐 delta 回吐；等网重试用 `std::thread::sleep` 切片循环（`turn.rs:954` 附近，按 `probe_interval/tick` 切片以便响应叫停）。
2. **工具执行**：同一回合内模型一次返回的多个 tool_use **逐个串行执行**（`turn.rs:2630` `for (id, name, input) in tool_uses`），只读工具（fs_read/fs_find/fs_grep）亦不并行。
3. **权限等待**：走 `TurnOutcome::AwaitingPermission` 挂起为持久待决卡（`turn.rs:2902`），不占线程——**这是设计上正确的非阻塞点**。
4. **每次发送/重试前的重校验**：搜索路由冻结重验（`turn.rs:525` 附近）、桌面授权重验、权限重评估——fail-closed 纪律使每个 retry 边界都有同步 DB/文件系统检查。
5. **stalled 检测粒度**：stallwatch 生产预算 60 秒（`stallwatch.rs:25`）——负责人感知"卡住"的最短周期即 60s 量级。

### 2.4 测量缺口（"测不到"清单，每条附重开条件）

| 指标 | 现状 | 重开条件 |
| --- | --- | --- |
| 冷启动到可输入 | diag 仅记 `startup/app_start` 单点（ms=0），无 webview-ready/首帧/可交互里程碑；日志实证启动序列本身毫秒级完成，但**用户感知口径不存在** | 在壳层加 boot 里程碑 diag（webview ready、first paint、idb/项目恢复完成）后实测；或重构时把启动测量列为一等验收 |
| 首指令到首 token（TTFT） | `request_timing`（迁移 0072）+ usage 账本有字段，但本机项目库几乎全是 scripted fixture 探针，**无真实模型流量分布**；owner 真实使用时开 log_enabled 才落盘 | 用真实 provider 跑 N 个标准回合并直接读项目库 request_timing；或等 fusion 证据链（0081 acp_evidence 已在 probe 库出现）落地后回收真实分布 |
| IPC 往返延迟 | 265 个 Tauri command，无任何一侧的时间锚点 | 壳层统一 instrument invoke 入口（Tauri 层一行拦截）即可测；属小工程但当前不存在 |
| 逐测试耗时分布 | libtest 默认不报 | 见 §2.2.1 |
| 内存/常驻体积 | 未测（release 包体积也未测——本仓库 release 构建链含 lto，构建代价高，本次未跑） | `npm run build` release + `ps`/hyperfine 一次即可，建议重构前补 |

---

## 3. 串行化与等待清单（架构层）

判定列口径：**真约束** = 有裁决/ADR 背书或领域必要性；**历史偶然** = 同步模型或演进连带，无证据表明重新裁决过。

| # | 串行点 | 证据 | 判定 | 理由 |
| --- | --- | --- | --- | --- |
| 1 | 单项目工作台：全 app 一个 `wb: Mutex<Option<Workbench>>`，开新项目先关旧的 | `src-tauri/src/lib.rs:64`、`:373`、`:3609` | **产品决定（准真约束）** | 单窗口单项目是产品形态选择；但它使"多项目并行/后台项目继续跑"在结构上不存在——对照 Orca/T3 的多会话并行，这是门槛与吞吐的双重天花板 |
| 2 | 同步阻塞 HTTP + 每回合一条 OS 线程 | `provider.rs:8`（"spawn_blocking 包装即可，本层不引入运行时依赖"）、`:1656`；`turn.rs:954` sleep 切片 | **真约束（初判）但连带成本未计价** | 无 async runtime 是刻意的极简决策且注释在案；连带成本：等网/等待期整条线程睡眠占用、不能廉价并发 N 个请求、取消靠 tick 轮询粒度 |
| 3 | 回合内工具调用逐一串行（含只读工具） | `turn.rs:2630` for 循环 | **历史偶然偏设计未再访** | 有副作用保序的正当性，但 fs_read/fs_grep 类只读批量并行是业界标配（aider/claude-code 均并行只读）；未见重新裁决记录 |
| 4 | SQLite 单写者 + 5s busy_timeout，控制面开 peer 连接绕行 | `db.rs:466-470`（WAL）、`:403`（peer 250ms）、`open_control_peer` | **真约束** | 嵌入式 sqlite 物理约束；WAL+peer 已是正确缓解；但所有编排写仍漏斗进单写者，回合高频写轨迹时控制/读面靠第二连接绕 |
| 5 | 进程内散点 sleep 轮询 | `browser.rs:204/337/707`（1–15ms）、`mcp.rs:777/1234/1766/2165`（5–10ms）、`sessions.rs:254/791/1268`、`tools/writeguard.rs:120`、`tools/deps.rs:346`（50ms）、`model_failure.rs:156` | **历史偶然** | 无统一等待/事件原语，每处自造 sleep 循环；响应延迟=轮询间隔，CPU 空转与延迟双输 |
| 6 | 子代理上限 4 且不排队 | CONTEXT.md「同一时刻最多四个，再派就拒绝、不排队」 | **真约束（负责人裁决）** | 明确裁决，勿动 |
| 7 | 失速监视 60s 起报 | `stallwatch.rs:25` ADR 0074 | **真约束** | 明确裁决；但它定义了"用户感知卡顿"的检测下限 |
| 8 | 阶段串行推进（流程包阶段指针） | ADR 0002/0025 | **真约束** | 编排语义本身，勿动 |
| 9 | 权限/裁决等待不阻塞线程（持久卡） | `turn.rs:2902` | **已是正确设计** | 列出以防重构倒退：该面必须保留 |
| 10 | 重型门禁串行锁（一次一个全量） | AGENTS.md「重型构建/全量测试串行」+ efficiency-review | **过程约束（真）** | 机器只有一台时的物理约束；但 65 分钟套件的串行意味着每人每天全量次数有硬上限 |
| 11 | MCP 工具调用同步经 stdio 子进程 | `mcp.rs` spawn+轮询证据 | **混合** | stdio 是 MCP 协议约束；轮询等待方式是实现选择 |
| 12 | 模型槽/协议回放的协议绑定 | ADR 0094 | **真约束** |  Replay 纪律本身；注意它使跨协议 failover 必然有损 |

---

## 4. 依赖与体积审计

### 4.1 Rust（实测 `cargo tree --offline` + Cargo.lock）

- 锁文件 **549 包**；hexagon-core normal 传递闭包 **219 包**；含壳全链（hexagon-bot）**390 包**（tauri/wry/objc 系贡献大头）；**37 个 crate 存在多版本**（windows-sys 5 版、base64/getrandom/hashbrown/syn/toml 各 3 版）——多版本主要是 tauri+windows 平台链连带，非 core 自招。
- core 直连依赖 30 个键，风格克制且注释在案（image 只开 png/jpeg/webp/gif 四格式、不带 rayon）。重量级传递闭包实测：

| 直连依赖 | 传递子树包数 | 备注 |
| --- | ---: | --- |
| `jsonschema` | **74** | core 内最大单一依赖税；用途为 schema 校验，值得重构时问"是否需要全功能 jsonschema" |
| `ureq`（含 rustls 14） | 41 | 同步 HTTP，设计选择 |
| `image` | 25 | 仅头像裁方/截图等局部用途 |
| `zip` | 19 | |
| `tiktoken-rs` | 16 | token 估算（pinned =0.12.0） |
| `rusqlite`（bundled） | 12 | 内嵌 sqlite 编译成本在构建期 |

- **无 tokio/reqwest/scraper/html5ever** 于 core——异步运行时缺席是刻意的，也意味着"性能百倍"若要求大规模并发 IO，引入 runtime 是结构性决断而非渐进优化。

### 4.2 UI / 前端（实测）

- 25 个运行时依赖；`ui/node_modules` **560 MB**；`dist` 27 MB / 404 chunk。
- **双高亮栈并存**：monaco（约 12 MB 产物，FileEditor 惰性 `import()`，正确）+ shiki（`highlight.ts` 静态入 Md/ArtifactTab/FileEditor 的 langFor；语法按语言惰性分包，设计正确）——两个引擎服务相近场景，是"重复能力"候选而非重复代码。
- 启动时装载链（结构事实）：壳 boot 即 spawn stall_watch + managed_watch 两条线程（`lib.rs` setup 尾部）、钥匙串/凭据探测、sandbox 探测、diag 初始化；UI 首屏加载主 index 3.5 MB。**七语言 locales 全部静态 import 首屏加载**（`ui/src/i18n/index.ts:2-8` 静态引入 en/zh-CN/zh-TW/ja/es/pt/fr 全部七包，无按需分包）——13,561 行 i18n 文本是全量进主 bundle 的启动重量。
- 固定浏览器资源 `src-tauri/resources/browser/` **725 MB**（pinned Chromium+Node 运行时，不入 git 但入分发/开发盘）。

### 4.3 磁盘与分发体积背景

开发机盘 92% 满（剩 33 GB）；单份 `target/` debug 6.9 GB；`.scratch` 21 MB、`docs` 2.1 MB 本地不进 git——多 worktree 并行开发时（owner 实际工作方式）每份都要复制 target/构建缓存，体积本身就是门槛。

---

## 5. 核心功能清单（重构合同的"不破坏面"输入）

来源：CONTEXT.md 词表、glossary.html 30 个功能节、ADR 0001–0103、测试守门节的黄金路径。**"核心度"列为初判，最终取舍权在负责人/架构师。**

### 5.1 主干（缺了产品不成立）

1. 项目=目录+团队+流程；向导物化团队（角色模板复制、定制即生效 ADR 0091）
2. 群聊时间线（一项目一条）+ 工作台注记 + 阶段分隔
3. 阶段推进/流程包/盖章（负责人稀疏盖章，ADR 0003/0059）
4. 项目经理派活与封闭选择决策回路
5. 回合内核：装配简报→模型→tool-loop→轨迹（ADR 0036）
6. 权限判定 + 待决卡 + 授权规则/globs（fail-closed）
7. 用量账本 reserve/settle + 预算超限团队睡眠（ADR 0012）
8. 轨迹/事件溯源（trace/events，恢复的事实源）
9. 崩溃恢复语义（不重放模型调用、恢复卡 continuation，ADR 0019）
10. 模型槽/服务商/密钥（BYOK、回环免钥裁决）
11. 自治档位与审批模式
12. 设置/界面七语言 i18n/主题

### 5.2 已落地功能面（重构必须显式决定去留，默认不能默默消失）

| 面 | 证据锚 | 体量感 |
| --- | --- | --- |
| evaluation 评估平台（计划/批次/隔离/人声/计费对账） | `evaluation/`、`api/evaluation_*`、DB 中 24 张 evaluation_* 表 | 全仓最大单一功能面 |
| managed 托管 agent（act/report/routes/push） | `api/managed*`（14+ 文件） | 大 |
| 发布链 release/push（push≠publish ADR 0093） | `release*.rs`、`push*.rs` | 中 |
| 桌面 computer-use（Swift SDK、审批 lease、checkpoint） | `desktop/`、`native/`、42 个 Swift 测试 | 中 |
| 浏览器运行时（pinned Chromium） | `browser.rs`、725MB 资源 | 中 |
| 经验系统（experience 条目/装载收据/适用性证据 ADR 0097） | `experience/` | 中 |
| hooks + skills 生命周期（ADR 0092） | `hooks/` 3.7k 生产行 | 中 |
| 子代理（嵌套只读研究，上限 4） | `subagent.rs` | 中 |
| session host 外部触发/定时/worktree 绑定 | `api/session_*`、session_hosts 表 | 中 |
| websearch/搜索路由（ADR 0095）+ semsearch | `websearch.rs`、`search_route.rs`、`semsearch.rs` | 中 |
| 出图/设计方向（artist/design） | `design/`、`artist*`、`image_gen.rs` | 小-中 |
| open_with 外部 CLI 集成 | `open_with/` | 小 |
| 文件编辑/FileTree/Monaco 编辑器面 | UI FileEditor 等 | 中（UI） |
| 归来摘要/失速监视/任务板/任务进度 | stallwatch/taskboard 系 | 中 |
| 诊断记录/日志页/support bundle | diag.rs、I11/I13 票 | 小 |
| **ACP/fusion 执行体融合** | **main 尚未合入**（迁移只到 0079；probe 项目库出现 0080–0083 系fusion worktree 构建所为） | 进行中，重构口径必须声明与之的先后关系 |

### 5.3 验收底线的现存抓手

- 黄金标准手测路径（AGENTS.md）：启动→向导→首指令→首卡→裁决→推进→归来摘要——重构合同的最低用户旅程验收可由此形式化。
- 门禁矩阵：`npm run check`（fmt/clippy/check-arch/oxlint/tsc/tokens/i18n）+ `npm test` 全链 + `test:visual` 43 基线——**现状验收成本 70 分钟级/轮，这本身是重构要同时解决的对象**（否则重构后的每次验收都要付同样的税）。
- 行为契约最硬的部分：79 代迁移（从空库可重放）+ ts-rs 绑定一致性 + proptest 判定器属性 + glossary 术语锚。迁移链与消息/轨迹形状是事实上的持久化契约，重构"不破坏数据"的成本集中于此。

---

## 6. 不确定项与重开条件汇总

1. TTFT/回合真实延迟分布——无真实流量数据（§2.4）。
2. 冷启动用户感知分解——无测量面（§2.4）。
3. IPC 往返成本——无测量面（§2.4）。
4. libtest 内部慢测试分布——需 nextest/report-time 一轮（§2.2）。
5. release 包体积/内存常驻——未测（构建代价高）。
6. ~~i18n/locales 是否首屏全量加载~~（已闭环：确认七语言全量静态加载，见 §4.2）。
7. `api/` 内部各测试文件与生产文件的精确行数切分——本报告按文件名与 cfg(test) 启发式，非精确 AST 统计（偏差方向：测试高估、生产低估，量级不变）。已抽验：`api/` 内 evaluation+managed+release 三面合计 12,471 行，其中生产仅 2,320、测试 10,151；加 core `evaluation/` 8,716 行，**evaluation 平台一处即占 core 总量约 9%**。
8. 本报告未覆盖 Swift/native 侧行数与构建时间细拆（史测 Swift build 40s 级）。

---

## 附录 A：测量 artifacts

### A.0 本机确认跑（2026-12-10 收尾回填，同 HEAD `16d9456`）

冷缓存全量 `cargo test --workspace --no-fail-fast` 在本机（M3 Pro 18GB，跑程中被资源调度升至 NI 19、与 fusion probe 等负载并发）完成：

- **libtest 执行 2,889.08 秒（48.2 分钟）**，2,318 passed / **1 failed** / 9 ignored（总数 2,328 与权威跑一致）；含编译总墙钟约 51 分钟
- 对照权威热缓存跑 3,701s：执行阶段快约 22%——**单样本，方差本身即事实**：同一 HEAD 两次全量执行时间差达 800 秒级，机器负载/缓存态影响显著，任何"测试提速"声明必须同机多次对照才有效
- **失败测试：`api::tests::experience_repeated_submission_never_reactivates_a_revoked_identity`（proptest）**，panic 于 `crates/hexagon-core/src/api/tests.rs:16189`，错误为 `Proposal(Io(WouldBlock, "repository has an active writer; stop/wait for terminal sessions before writing"))`——权威跑（同 HEAD）全绿，故为**时序/环境敏感的不稳定测试**。批判性注记：单样本无法区分 flake 与负载诱发；但失败形态本身值得记录——单写者守卫的 WouldBlock 拒绝直接穿透为测试 panic，正是 §3 串行化清单中"写者独占"约束在测试面的显现，且该测试的失败意味着 proptest 用例库对此类竞争无确定性回放保护

### A.1 artifacts 清单

- 本次 cargo test 冷编译+执行日志：`/tmp/tr7-measure/cargo-test.log`（易失，关键数字已摘入本文）
- vite build：`/tmp/tr7-measure/vite-build.log`
- 2026-12-09 权威门禁日志（同一 HEAD）：`~/.orca/bots/qa/gate-rev19-r4-evidence-20261209T095509Z/logs/{npm-test,npm-run-check,visual-workers4}.{log,meta}`
- 诊断/日志实证：`~/Library/Logs/dev.hexagon.bot/{diagnostics.jsonl,hexagon.log}`（2026-12-08–10，含启动序列与迁移应用实录）
- probe 项目库（fusion worktree 构建产生，含 0080–0083 迁移）：`/private/tmp/fusion-p1-probe-project/.hexagon/state.db`（81 表）
