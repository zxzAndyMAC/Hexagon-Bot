# TR8 重构竞品对标调研：Orca / T3 Code / CUA 生态 / AI-native 架构前沿

状态：调研交付稿（只读研究，不改产品代码）
日期：2026-12-10
基线：`main` HEAD `16d9456`；分支 `zxzAndyMAC/tr8-competitive`
调研者：技术调研与竞品研究员（bot-14）；委托：项目经理 TR8
素材复用：TR1–TR6 报告（`/Users/andyzheng/.orca/bots/bot-14/research/`）、`/tmp/orca-repo`（stablyai/orca 开源克隆）、`/tmp/t3code-repo`（pingdotgg/t3code 开源克隆）、本进程即运行于 Orca 内（内部观察）、公开一手文档（检索日期 2026-12-10）

> 批判性纪律：本报告主动证伪一个朴素假设——"竞品门槛低是因为代码少"。**测量证据表明恰恰相反**（§1.4）：门槛低是架构所有权选择的结果，不是体量结果。每条结论附证据，营销与真实架构进步在 §3 显式分栏。

---

## 0. 结论先行（事实摘要）

1. **Orca 与 T3 Code 门槛低的第一原因不是"小"，而是"不拥有"**：两者都不拥有自己的 agent loop、模型调用层、权限判定器、工具执行语义。它们拥有的是编排、会话/工作区生命周期、多表面 UX 与交付链路。T3 自称 "a minimal GUI for coding agents"（AGENTS.md 首行），Orca 自称 "Bring your own everything"。Hexagon 则同时拥有了全部四层（L0 模型直连 + L1 执行内核 + L2 编排 + L3 治理），这是 TR7 测得 13.4 万行生产代码与 65 分钟门禁的结构根因。
2. **但两者都不小**：Orca `src/` 约 445 万行（renderer 170 万，其中 components 130 万行/1 万+ 文件；为对比，hexagon UI 全部 8.1 万行）；T3 排除 vendored `.repos` 后约 239 万行（server 74 万）。**"简单"是架构概念不是规模概念**——它们把复杂度换成了"编排外部执行体"这一种形态，而 Hexagon 把复杂度花在"自己成为执行体+治理者"上。
3. **电脑操控"不抢鼠标"在 macOS 已有至少五个独立开源实现，技术路线高度收敛**：CGVirtualDisplay 虚拟显示器 + Accessibility 优先注入 + `CGEventPostToPid` 逐进程输入 + 激活管理。其中一个（`waterkit_automation`）是 **Rust crate**，与 hexagon 技术栈直接兼容。共享桌面抢输入在 2026 年已不是必要代价，而是未做选择。
4. **GUI agent 可靠性天花板是硬事实**：OSWorld 人类 72.36%，最佳专有模型 Claude 4 Sonnet 约 43.9%（50 步）、UI-TARS 42.5%、OpenAI CUA 约 31–38%、开源 OpenCUA-32B 34.8%。**任何以电脑操控为主执行面的产品承诺都必须面对"成功率约为人的一半"这个测量事实**——云厂答案一致：隔离环境+受限任务+人类接管回路，而不是提高自治承诺。
5. **AI-native 架构的真实进步可归纳为三条，其余多为营销**：(a) 异步"fire-and-forget PR"执行面收敛（Devin/Codex/Cursor/Jules/Copilot 架构趋同到同一台机器）；(b) 权限治理从逐动作审批转向 OS 级沙箱边界（Anthropic sandbox-runtime 开源、Claude Code sandboxed bash、Codex 三档模式），"approval fatigue"是被业界命名并解决的问题；(c) 事件溯源/持久化编排内核成为严肃产品的标配（T3 的 Orchestrator/EventSink/EffectWorker 是公开可读的最佳参考）。**"本地优先 vs 云执行"不是二选一——成熟产品全部走向混合：控制面随处（手机/Slack/web）、执行面在拥有工作区的环境里。**

---

## 1. 线 1：Orca 与 T3 Code 的架构性优势

### 1.1 T3 Code：把"不拥有"写成纪律

证据： `/tmp/t3code-repo/AGENTS.md`、`docs/internals/01_architecture.md`、`03_providers.md`、`docs/user/install.md`、`permission-modes.md`（2026-12-10 读）。

**架构本体**：Node WebSocket server 包装 provider CLI（Codex/Claude Code/Cursor/Grok/OpenCode/Antigravity/Kiro/Pi/Muse/fx），web/desktop(Electron)/mobile(RN) 三端全是同一 server 的客户端。"T3 Code is a minimal GUI for coding agents"（AGENTS.md 第一句）。其定位自述："open source bring-your-own-subscription alternative to Claude Desktop / Codex App / Cursor Glass / Conductor"。

**对重构最有参考价值的一块——事件溯源编排内核**（`docs/internals/01_architecture.md` 原文事实）：

- `Orchestrator` 串行化命令并**在无 I/O 的情况下决定事件**；`EventSink` 把事件、持久投影、命令回执、outbox 副作用**在一个数据库事务里提交**；`EffectWorker` 在提交之后跑副作用并把结果作为新命令喂回。
- 命令 ack 的语义是"意图已提交"，不是外部工作已完成；丢失 provider 进程关联的 effect 在恢复时退役而非重放。
- checkpoint 用隐藏 git refs，不在用户分支产生提交；provider 不能回滚对话时**先拒绝 revert 再碰文件系统**。
- 回合结束与收尾（checkpoint/diff/PR 同步）是两个分离里程碑，迟到的收尾不得延长 provider 活跃态展示。

对照 hexagon：turn.rs 是把 I/O、判定、副作用、轨迹写库全部内联在单控制流里的 3207 行内核（TR7 §1.4 疤痕密度 24/kloc 全仓最高）。T3 证明了"决定/提交/副作用"三段分离在同类产品里是可运行的事实，不是理论奢侈。

**权限模型：透传+诚实降级**（`permission-modes.md`、`03_providers.md`）：

- 四档（Supervised / Auto-accept edits / Auto / Full access），**新线程默认 Full access**——与 hexagon 的严格默认正相反。
- 纪律原文："Never emulate missing permission modes. Expose only modes the provider enforces natively; do not fake a mode by auto-answering approvals in T3"；"A misleading permission guarantee in T3 is a T3 bug"。
- provider 没有等价能力就回落 Supervised 并明说；每种 provider 的差异在文档逐家列出。
- 权限边界在哪执行？**在 agent CLI 自己的沙箱里**（如 Grok 的 SDK sandbox、Claude 自己的 settings），T3 只是如实中介。

**零配置路径**（`install.md`）：`curl | sh` 装一个 `t3` 命令 → 首次启动打印配对 URL → provider CLI 在 PATH 上自动探测、每 5 分钟重探。没有向导物化、没有角色模板、没有流程包。**门槛低的代价面也清晰：流程治理、角色分工、用量治理全部不存在**——它服务的是"给我一群 agent 终端"的用户，不是"给我一支按流程交付的虚拟团队"的用户。

**测试哲学对照**（`docs/internals/15_testing.md` 与 AGENTS.md）："zero new tests is valid, and almost never add a new standalone test file for a single bug fix"；重端到端 Scenario 与真实客户端走查，CI 拥有全量。对照 hexagon 测试占 core 61%、全链 65 分钟（TR7 §2.1）——**两种文化对"信心"的购买方式完全不同**：T3 用真实场景抽查买，hexagon 用全量回归矩阵买。这不是谁对谁错，是重构决策必须显式选择的成本模型。

**Theo 的口味条款**（AGENTS.md "A note from Theo"）："Do not preserve complexity just because it already exists. Do not introduce machinery because it looks architecturally impressive. Understand the real constraint, then fight for the smallest model that makes the correct behavior unsurprising."——这句话本身就是 T3 架构答案的浓缩。

### 1.2 Orca：worktree-native + 渐进集成深度

证据：`/tmp/orca-repo`（stablyai/orca，MIT）、`docs/site/content/docs/agents/supported.mdx`、`hibernation.mdx`、`model/worktrees.mdx`、`cli/orchestration.mdx`、本进程内部观察。

**集成地板极低、深度渐进**："Orca works with any CLI agent — the agent combobox just launches a process in a terminal"（supported.mdx 原文）。任何 CLI 立即可用；深度集成（usage/hot-swap/hooks/status/account switching）逐 agent 渐进叠加，Claude Code/Codex/Cursor/Antigravity 为深，其余 auto-setup 为中，纯终端为零。支持清单 30+ agent。**集成的floor是零成本，ceiling 按价值付**——这是 hexagon 融合 ACP 时最值得抄的分层姿态（对照 fusion 决策文档的 capability matrix 思路，互证）。

**worktree-native 是第一等架构决定**（worktrees.mdx）："every task gets its own on-disk copy of the repo via git worktree. This is what makes parallel agents safe — they never step on each other's files."并行安全性不来自锁或审批，而来自**文件系统隔离**——这是用 git 原语消灭一整类并发治理问题的典范。对照 hexagon：单项目单 Workbench 槽（`src-tauri/src/lib.rs:64`），并行靠角色在同一目录内受权限约束共存——治理成本内化进权限系统，而 Orca 把它外化给文件系统。

**编排层薄而正交**（orchestration.mdx）：Run（命名空间+收件箱）/Task/Dispatch/Message/Decision gate 五原语；worker 是任意外部 agent CLI；"After starting workers, end your turn. Orca wakes the coordinator when a worker reports"——**事件唤醒而非轮询**。对照 hexagon 的流程包/阶段/盖章重型状态机：Orca 的编排不预设软件工程流程语义（没有"评审""盖章""阶段推进"），它只提供所有权与完成追踪。流程语义留给 coordinator agent 的提示词与纪律——**编排知识在数据（提示词）里，不在代码里**。

**权限：诚实委托+明示非沙箱**（supported.mdx 原文）：默认给各 CLI 传权限绕过旗标（`--dangerously-skip-permissions` 等），同时明示"A worktree is an isolated checkout, not a security sandbox"；Yolo/Manual 全局切换，自定义覆盖不动。权限的执行者是 agent CLI 自己，Orca 的角色是默认配置与诚实披露。

**休眠/恢复借力 agent 原生能力**（hibernation.mdx）：hibernation 不自己序列化会话状态，而是用 `claude --resume <id>`、`codex resume <id>` 等各家原生会话恢复——**状态连续性的所有者是 agent，Orca 只记 resume 句柄**。这正是 TR1 item 24"虚拟角色身份连续性"问题的业界答案之一：身份连续性层可以薄到只存一个恢复令牌，前提是你接受执行体私有状态不可移植。

### 1.3 它们砍掉了什么、Hexagon 不砍什么（对照清单）

| 面 | Orca/T3 | Hexagon | 谁在付代价 |
| --- | --- | --- | --- |
| 自有 agent loop/tool-loop | **无**（外部 CLI） | 有（turn.rs，ADR 0036） | Hexagon 付内核+恢复+协议回放成本；买到的是管控粒度与事实源 |
| 权限判定器 | **无**（委托 CLI/沙箱） | 有（permissions.rs+globs+待决卡） | Hexagon 付判定器维护与审批 UX 成本；买到逐动作治理 |
| 模型直连/用量硬事实 | 无（agent-reported） | 有（usage.rs reserve/settle） | Hexagon 付 provider 适配成本；买到硬用量事实源 |
| 流程状态机（阶段/盖章） | **无** | 有（orchestra+流程包） | Hexagon 独有差异化资产，竞品完全没有 |
| 角色/团队语义 | 无（worker 匿名） | 有（角色模板/实例化） | 同上 |
| 多项目并行 | 原生（worktree 阵列） | **无**（单 Workbench 槽） | Hexagon 用户付吞吐天花板 |
| 移动/远程/多表面 | 原生（mobile/web/tunnel） | 无 | Hexagon 用户被钉在桌前 |
| 零配置接入外部 agent 生态 | 原生 | fusion 才起步（main 未合入） | Hexagon 错过全部外部执行体生态 |
| 异步"fire-and-forget"入口（Slack/Linear/Issue） | 原生（bots/connectors） | 无（session host 触发是雏形） | 见 §3.2 |

**批判性平衡**：竞品的"砍"不是免费的——T3/Orca 用户拿不到流程治理、角色分工、硬用量事实、逐动作权限。这些正是 Hexagon 的差异化资产（fusion 决策文档 §1.2 已证）。**重构的正确问题不是"如何变成它们"，而是"哪些它们不拥有的面是 Hexagon 必须继续拥有的，哪些我们拥有的是可以卸载给生态的"。**

### 1.4 规模事实（破除"竞品小而美"假设）

| 仓 | 口径 | 量级 |
| --- | --- | --- |
| hexagon | 生产代码（Rust 生产 7.2w + 壳 6.5k + UI 生产 5.5w） | **≈13.4 万行**（TR7） |
| orca | `src/` 全部 ts/tsx 物理行（含测试与 fixtures） | ≈445 万行（renderer 170w，main 150w+；components 目录 102 个一级子域、1w+ 文件） |
| t3code | 排除 vendored `.repos`（上游 provider 测试 fixture）后 | ≈239 万行（server 74w、web 48.5w、mobile 23.6w+12.6w、desktop 8w；测试类 68.7w） |

解读：竞品代码量是 hexagon 的 17–33 倍。**但它们的代码几乎全部是"编排+UX+集成适配"**，不含执行内核、权限判定、协议回放、用量账本。Hexagon 的问题不是"绝对行数多"——是**行数密度压在错误的位置**（执行内核与治理面），且测试结构使每次变更的边际成本高于竞品（TR7 §2）。

---

## 2. 线 2：电脑操控开源生态与"不争抢鼠标"方案

### 2.1 可靠性天花板（先立这个事实）

OSWorld（arxiv 2404.07972，真实 OS 环境 369 任务基准）：**人类 72.36%**。最新公开成功率（OpenAdaptAI/OpenCUA 仓库榜单与 UI-TARS 文献，2026-12-10 检索）：Claude 4 Sonnet 43.9%（50 步）/41.5%（100 步）、UI-TARS 42.5%、OpenAI CUA 31.4–38.1%（OpenAI 官方 system card 自报 OSWorld 38.1% 并明说"not yet highly reliable, human oversight recommended"）、开源最佳 OpenCUA-32B 34.8%。**结论：无监督 GUI 自动化今天约等于半个操作员。所有成熟产品的架构都围绕这个事实设计：隔离环境、限定任务域、人类接管回路——而不是假装可靠性够用。**

### 2.2 架构分歧：虚拟环境 vs 共享桌面

**路线 A：独立环境（云 VM/容器/虚拟显示）**——agent 操控一台"不属于用户"的机器：
- OpenAI Operator/CUA：OpenAI 托管远端浏览器/桌面，用户可随时接管，模型被训练为在登录/支付/CAPTCHA 时主动交还（Operator System Card, 2025-01-23）。API 侧 computer-use-preview；官方集成菜谱明确要求 caller-managed Docker/VM、egress 限制、per-session auth。
- Claude computer use 参考实现（anthropics/anthropic-quickstarts computer-use-demo）：Docker 容器内 Xvfb 虚拟 X11 + Mutter + x11vnc + noVNC，screenshot 回灌 agent loop。**注意官方提示**：该 demo 是"deliberately minimal"，生产模式见 macOS 原生 best-practices quickstart（不跑容器）。
- 代价面：环境准备成本（镜像/依赖/登录态）、与用户真实工作现场断裂（agent 看不见用户的实际应用状态）、跨 OS 桌面生态有限（Linux X11 成熟，macOS/Windows 桌面 VM 化成本高）。
- 收益面：输入隔离免费获得（物理上就是两台机器）、安全边界粗而硬、可并行多实例、用户零打扰。

**路线 B：共享桌面输入注入**——agent 在用户机器上操作但不抢输入：
- 这是 hexagon 现状（desktop/computer-use）所在的路线，也是"抢鼠标"问题的来源。
- 2025–2026 年 macOS 开源生态已把这条路的关键技术做完，见 §2.3。

**关键洞察：两条路线在 macOS 上正在合流**——"虚拟显示器"就是在用户机器上造一个微型"路线 A"：显示/输入/激活全部隔离，但应用还是本机应用、文件还是本机文件、登录态还在。它兼有 A 的隔离与 B 的现场性。

### 2.3 macOS 不抢鼠标的技术收敛（五个独立实现互证）

检索日期 2026-12-10，全部为开源/公开文档一手证据：

| 实现 | 形态 | 关键技术事实 |
| --- | --- | --- |
| `agent-sh/agent-workspace-macos` | daemon+MCP | `CGVirtualDisplay`（私有 API，DeskPad/BetterDisplay 同款）按工作区一个；应用以 `open -g -n` 后台新实例启动；watcher 每 100ms 把窗口约束在虚拟显示器；输入 Accessibility 优先，键鼠事件只 post 到目标进程 |
| `ParthJadhav/SpaceO` | Swift app+CLI+MCP | 每 agent 一个 headless 虚拟显示器，可多 agent 分 tile 共享；动作回执分 confirmed/unconfirmed/refused 三级；"An inactive Mission Control Space can stop an app from drawing. A virtual display keeps its windows available to the compositor"——回答了为什么不能用 Space 而用 display |
| `andrewfitz/backstage` | 后台守护 | 隐藏虚拟显示器 + `CGEventPostToPid` 窗口局部坐标；**tagged events + event tap 反 Direction 保护**：发往 backstage 应用的未标记输入（即用户的键）被改路由回用户前台应用——双向隔离而不只是单向 |
| `akshithio/backseat` | 注入库 | 从不激活目标应用；AX 覆盖不了的画布/拖拽用 `NSEvent.mouseEvent(windowNumber:)` + `CGEventPostToPid`，WindowServer 不参与路由，遮蔽/屏外窗口也能命中 |
| `agentscreen.app`（商业但架构公开） | 每会话虚拟显示器 | 输入经 SkyLight 私有框架直送进程；**Input Queue 混合模式**：后台注入做不到的操作（某些 web 拖拽），agent 申请借用用户指针，弹卡显式 Allow，用户动鼠标/按键即夺回——降级到共享输入是显式裁决而不是默认 |
| **`waterkit_automation`（docs.rs）** | **Rust crate** | 与 hexagon 同技术栈：`CGVirtualDisplay` 封装、`Input` 直发窗口所在进程（不过 HID tap）、AX 元素引用按控件操作（press/focus/set_value 无需截图坐标）、`LaunchedApplication` 后台启动并移窗。权限需求明示：Accessibility 授权 |

**技术收敛点（五个实现一致）**：
1. 虚拟显示器用 `CGVirtualDisplay` 私有 API——私有但已被 DeskPad/BetterDisplay 等多年量产使用，风险可控但须钉版本验证。
2. **输入两级制**：Accessibility 动作优先（按钮/菜单/设值/文本插入 caret——稳定、免坐标、窗口移动后仍命中）；坐标事件兜底且只走 `CGEventPostToPid` 逐进程注入，**永不走 HID 层**——用户光标与焦点在物理上不可能被抢。
3. 激活管理：应用后台启动（`open -g`），自我激活时守护进程把焦点交还用户。
4. 权限三角：核心授权只有 Accessibility（读 AX 树+注入）；截图走 ScreenCaptureKit 按窗口/显示器采集需 Screen Recording 授权；**不需要输入监听/完全磁盘访问**。
5. 安全/体验三角的取舍明示：隔离强于共享桌面、弱于真 VM（agent 进程仍在用户机器上，文件系统层面无隔离——须与 §3.3 的 OS 沙箱组合）；体验优于 VM（本机应用、本机登录态、用户可随时接管同一应用）。

**对 hexagon 的事实含义**（不越界做决策）：现状 hexagon desktop/computer-use 走共享桌面+前台操控（`desktop/` 1.5k 生产行 + Swift native），TR4 已记录"与负责人抢输入"是体验级痛点。macOS 生态证据表明：**不抢鼠标是已解决的工程问题，且有 Rust crate 可直接评估**；其代价是引入私有 API 依赖、激活管理守护、双向输入保护逻辑——预估量级参考五个实现的规模（均为千行级 Swift/Rust，不是大工程）。

### 2.4 GUI agent 框架生态位（简表）

- **OpenAdapt**（OpenAdaptAI 系）：三分相架构 Demonstrate→Learn→Execute，重心在从人类演示学习（retrieval/finetune），不是运行时操控框架；文献综述确认 UI-TARS 为开源 SOTA。
- **self-operating-computer**（OthersideAI）：早期框架，多模型后端，直接共享桌面输入——代表 2023–24 的第一代路线，在"不抢鼠标"问题上没有答案，生态位已被 §2.3 的第二代取代。
- **OSWorld**（xlang-ai）：不是框架是基准——369 任务真实 OS 环境+执行式校验脚本，是测量事实来源；其环境本身（Ubuntu VM+setup/evaluate 脚本）也是各家训练/评估 CUA 的基础设施。
- **OpenCUA**（OpenAdaptAI）：开源数据+模型全栈（AgentNet 数据集 200+ 应用、32B 模型 OSWorld 34.8%）——证明开源模型与专有差距在缩小（34.8 vs 43.9），但"一半于人"的总量级判断不受影响。

---

## 3. 线 3：AI-native 架构前沿（2025–2026）——营销与真实进步分栏

### 3.1 真实进步一：异步"fire-and-forget PR"执行面收敛

证据（2026-12-10 检索，dreaming.press 对比文 + 各家官方文档）：Devin（Devbox 云 VM，Slack @Devin 唤起）、Codex Cloud（OpenAI 托管容器，环境预制+网络安装后关闭）、Cursor background agents（**Firecracker microVM**，独立 AWS 账户，`.cursor/environment.json` 预制环境）、Google Jules（GCP VM）、GitHub Copilot coding agent（GitHub Actions VM，assign issue 即派发）——**五家架构趋同到同一台机器**：隔离 VM 克隆仓库→工作→跑测试→开 PR→人在 PR 层验收。原文"They have all converged on the same machine"。

判别：这不是营销。趋同本身就证明架构收敛——异步执行的验收点统一收敛到 **git PR 这一既有事实源**，不需要发明新的信任界面。hexagon 的"待决卡+盖章"是同步在场治理；异步世界的答案是把治理搬进 PR review 与 CI 检查。两者不是优劣，是在场/离场两种人机关系——但**离场模式的市场覆盖面证据是压倒性的**（五家全做）。

### 3.2 真实进步二：控制面随处、执行面在拥有工作区的环境

"本地优先 vs 云"在成熟产品里已经不是对立面：T3（server 在拥有工作区的机器，web/mobile/tunnel 客户端随处）、Orca（同构：桌面+mobile+Slack/Linear/GitHub 入口+remote hosts）、Cursor（cloud VM 与 My Machines 并存，"agent loop 在云但命令在用户机器执行"的混合档也存在）、Codex（cloud 与 CLI 并存）。**真实的架构答案是分层：执行必须在状态所在处，控制必须在人所在处。**Hexagon 目前两者都绑死在同一台 macOS 桌面——这是门槛问题的结构性部分（TR7 §3 串行点 1 的姊妹事实）。

### 3.3 真实进步三：权限治理从"逐动作审批"转向"OS 级边界+审批瘦身"

一手证据：
- **Anthropic 官方研究博客**（2025-10-20, "Making Claude Code safer with sandboxing"）：命名了敌人——"approval fatigue, where users might not pay close attention to what they're approving, and in turn making development less safe"；答案是 `sandbox-runtime`（开源，anthropics/sandbox-runtime）：macOS 用 `sandbox-exec` 动态生成 Seatbelt profile、Linux 用 bubblewrap+netns、Windows 用专用低权账户+WFP 出站栅栏；**文件系统+网络双重隔离缺一不可**（原文论证：无网络隔离可偷 SSH key，无文件隔离可逃逸拿网络）。效果：权限提示大幅减少且安全性上升。
- **Codex 三档**（Read Only/Auto/Full Access，pierce.dev 实测拆解）：Auto 档经 Seatbelt/seccomp 执行写限工作区+禁网；批准是会话级 trust list。
- **隔离层级谱**（handsoffdevelopment.com 对 Cursor/Codex 的评估）：seatbelt/landlock < docker 共享内核 < gVisor < Firecracker microVM（约 125ms 启动、逃逸须穿越 hypervisor）——自主 agent 处理对抗性输入时，云厂统一选择最右端。
- **Orca 的诚实条款**反方向印证：明示"worktree is not a security sandbox"——不做假保证也是治理答案的一部分（与 T3"never emulate missing permission modes"同一条纪律）。

对照 hexagon：权限治理是**逐动作判定器+人工待决卡**（permissions.rs+授权规则+requests 挂起）。这是粒度最细的形态，也是审批疲劳风险最高的形态；且因无 OS 级沙箱兜底，判定器漏一个就等于没设防（fail-closed 设计已意识到这点，但成本是审批量大）。**业界答案不是替代审批，而是把审批面收缩到边界配置：边界内自治、出界才问。**

### 3.4 同步 turn vs 异步事件流

证据见 §1.1（T3 事件溯源内核）与 §3.1。判别：
- **真实进步**：严肃编排层普遍改为事件/命令/投影内核（T3 公开可读）；唤醒模型从轮询改为事件驱动（Orca"wakes the coordinator"；hexagon 自身失速监视也是事件萌芽）。hexagon 的同步 turn（TR7 §3：每回合一 OS 线程+sleep 切片）属于上一代形态——但注意，turn 同步本身不是错，**错在等待语义用线程睡眠表达**。
- **营销面**：「多 agent  swarm 自主协作」类叙事（2025 年大量发布会口径）——公开可验证的严肃采用面仍然单薄；五家云 agent 全部选择了"单 agent+隔离环境+PR 交付"而不是多 agent 角色扮演。Hexagon 的角色团队编排在这个意义上是**逆共识的差异化**——批判性问题应当是"这是洞察还是负担"，而答案取决于流程治理是否产生可测量的交付质量差（这正是 ARCH-MEM/收益 eval 已列为一等命题的问题，互证）。

### 3.5 本地优先的真实成本面（反营销平衡）

本地优先叙事（T3/orca/hexagon 共有）的未营销成本：依赖地狱（T3 依赖外部 CLI 版本矩阵，hexagon 依赖 549 crate）、测试矩阵爆炸、重型门禁只能本机串行（TR7 §2）。云执行叙事的未营销成本：环境预制是隐性门槛（Cursor 文档原话"not setting up a dev environment is like not giving your engineers a computer"）、冷启动分钟级、断网即死、秘密分发风险。**两边的营销都不会提的部分才是架构决策的真实输入。**

---

## 4. 不确定项与重开条件

1. **waterkit_automation crate 的成熟度未实测**（docs.rs 文档完整但 crate 年龄/采用面未核实；重开条件：fusion/重构涉及 desktop 面时做一个 2 小时 spike：虚拟显示器创建+AX 读+注入一个 click）。
2. `CGVirtualDisplay` 私有 API 在最新 macOS（26.x/27.x）的可用性未逐版本核实；DeskPad/BetterDisplay 的持续维护状态是先行指标。
3. Orca/T3 行数含测试与生成物的精确切分未做（报告给的是物理行总量级，结论"不小"在任何合理切分下成立）。
4. 五家云 agent 的定价/配额经济学未核实（影响"云执行真实成本"判断，与重构架构无关但与产品定位有关）。
5. Agent Screen/backstage 等实现的生产事故记录不可得（均为个人/小团队项目，无运维公开数据）；其架构概念的可靠性由多实现收敛间接支撑，不由单实现背书。

---

## 附录：主要一手来源

- T3 Code 仓库克隆 `/tmp/t3code-repo`：AGENTS.md、docs/internals/{00,01,02,03,04,05,15}.md、docs/user/{install,permission-modes,workflows}.md（2026-12-10 读）
- Orca 仓库克隆 `/tmp/orca-repo`（stablyai/orca）：README、docs/site/content/docs/agents/{supported,hibernation,session-history}.mdx、docs/model/worktrees.mdx、docs/cli/orchestration.mdx；bot 进程内部观察（编排 mail/items/automations 行为）
- macOS 输入隔离实现：github.com/agent-sh/agent-workspace-macos、ParthJadhav/SpaceO、andrewfitz/backstage、akshithio/backseat、agentscreen.app、docs.rs/waterkit-automation（均 2026-12-10 检索）
- CUA：OpenAI Operator System Card（cdn.openai.com/operator_system_card.pdf）、developers.openai.com computer-use 指南、github.com/anthropics/anthropic-quickstarts（computer-use-demo）、platform.claude.com computer-use-tool 文档
- 基准：OSWorld arxiv 2404.07972v2、OpenAdaptAI/OpenCUA 榜单、OpenAdapt 文献综述（UI-TARS）
- 云执行与隔离：help.openai.com Codex Cloud、cursor.com 安全页引述（sidehub.io 2026-10-27 核对）、handsoffdevelopment.com 隔离评估（2026-11-06）、dreaming.press 五家对比（2026-06-26）
- 权限治理：anthropic.com/research/claude-code-sandboxing（2025-10-20）、github.com/anthropics/sandbox-runtime、code.claude.com sandboxing 文档、pierce.dev agent sandboxes 深潜
