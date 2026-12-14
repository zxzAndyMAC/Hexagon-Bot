# Hexagon v2 零门槛 4 视图 IA 与交互规范（Z0-UI 终版）

> 来源：`UX/UI 规范设计师` (`msg_c4d05d270084`, 2026-12-14)
> 用途：替代 `zero-base/v2` 中旧版 `docs/design/spec/interaction.md`。
> PM 补充对齐注：视图 ④ 的非抢占 CUA 状态胶囊同时覆盖「内置浏览器操控」与「macOS 原生桌面应用后台操控」（含原生窗口缩略预览/焦点保护与 `shift+mod+.` 200ms 急停）。

## 一、核心取舍与废除项
- 彻底废除：7 步新建/导入项目向导、独立 Launcher、开局强选目录/角色/工作流、顶栏五页签、旧审批墙与待决卡队列。
- 100% 保留：OKLCH 深浅双套 Token（`foundations.md` + `ui/src/index.css`）、Inter/JetBrains Mono、Lucide + Radix/shadcn 原语、WCAG AA 对比度门禁。

## 二、三段式极简壳层
- **左侧栏**（默认 `240px`，`200-340px`，下限 40px 吸为 `56px` 图标列，`mod+B`）：
  1. 品牌标 + `+ 新对话`（`mod+N`）+ 折叠钮
  2. 主视图导航（仅 3 项）：`即时对话 (mod+1)` / `Bot 与群组 (mod+2)` / `引擎与用量 (mod+3)`
  3. 平铺会话历史（搜索过滤；已绑目录显示 `Folder`+仓名 chip；运行中 `--accent` 脉冲点；CUA 运行中 `Monitor` 标）
  4. 底部常驻：**实时用量微卡**（`XX.X tok/s` + 主力引擎额度% + 3px 进度条，点击直达视图 ③）+ 主题切换 + `mod+K` 命令面板 + 轻量设置
- **中间主工作面**（`≥ 480px` 不可压缩，阅读列 `720px` / 侧栏展开 `560px`）
- **右侧按需非抢占侧栏**（默认关闭，`44%`，`≥ 360px`，`alt+mod+B` 开关，`mod+\` 并排↔全宽）

## 三、4 大主工作面
1. **视图 ①：即时对话 / 工作台**
   - 冷启动 0 弹窗，居中简短问候 + 3 起手芯片 + 常驻悬浮输入条。
   - 输入条顶部 Inline 胶囊栏：对话对象（单 Bot/群组快切，`@` 点名）+ 目录/Git 仓库胶囊（可选 `+ 绑定目录` / 已绑显示仓名+分支+脏点数+`×`解绑；支持全局拖放文件夹直接绑定）。
   - 底栏：`↵` 发送、`#` 路径补全、`@` Bot、`+` 附件（`mod+U`）+ 当前引擎/模型胶囊（可临场切或看 Fallback 顺位）+ 上下文占比微环 + 发送钮。
   - 流式时间线：三级信息密度（读工具 `code-chip` / 写与命令折叠卡 / 思考过程折叠带耗时与 `tok/s`）；Fallback 切换行内透明展示（如 `Claude 429 → 自动顺延 Codex CLI`）；全链耗尽出 `InlineError`（`role="alert"`）。
2. **视图 ②：Bot 与群组工作台**
   - 页顶常驻 AI-Native 创生条（`mod+G`）：一句话描述 -> 流式生成可就地修改的 Bot/群草稿（名称/确定色/Soul/智能推荐已就绪 Fallback 链/群协作规则）-> 「确认创建并开始对话」；旁留低调 `+ 手动建 Bot` / `+ 手动建群`。
   - Master-Detail（左 `260px` 分群组/Bot，右 3 张扁平卡）：
     - 卡 A：身份 + Soul Markdown 编辑器（含「AI 润色/精简」diff 预览与 Token 估算）
     - 卡 B：有序多引擎/模型 Fallback 链（拖拽 + 键盘 `Alt+↑/↓` + `aria-live="polite"` 播报，满足 WCAG 2.5.7；含在线三态标与顺延条件）
     - 卡 C：双层记忆（`全局记忆` | `项目记忆(<repo>)`，明确提示 `项目记忆 > 全局记忆；代码库本身即长期记忆`，来源 `手动/自动沉淀`，支持行内编辑、置顶、删除 5s Toast 撤销）。
   - 群组详情：成员芯片池 + 协作策略（`智能路由` / `按 @点名` / `指定主控 Bot`）+ 群共享记忆 + 「发起群对话」。
3. **视图 ③：引擎与用量中心**
   - 上半区：统一引擎探活（`全部/本地 CLI/ACP/云端 API` + `一键检测全部引擎`）；引擎卡四态（已就绪/未登录/未安装/额度耗尽，颜色+图标+文案三合一）+ 情境化一键安装引导（内置终端运行或复制命令并自动重探）/ OAuth 登录 / Keychain 存 Key。
   - 下半区（对标 `token-monitor`）：`1h/24h/7d/30d` + CSV/JSON 导出；4 KPI 卡（实时吞吐 `tok/s` 含 24 点趋势 / 周期总消耗+估算费用 / 主力引擎剩余额度+重置倒计时 / 缓存命中率）；Recharts 堆叠趋势图（`--chart-1/2/3`）；归因明细表（按引擎模型 / Bot群组 / 会话目录，点击会话直跳视图 ①）。
4. **视图 ④：内置浏览器与非抢占 CUA 侧栏**
   - 默认关闭，不弹脸打断打字；顶栏导航 + 地址栏 + 元素批注模式（`alt+mod+E`）+ DevTools 调试抽屉（`alt+mod+I`）+ 全宽/关闭。
   - 元素批注：悬停 `2px solid var(--accent)` 高亮 + 点击弹轻浮层（局部截图 + 精简 CSS/DOM 选择器 + 单行批注）-> 插入对话输入条为**明确标注不可信的网页元素引用卡**（不触发自动授权或自动发送）。
   - DevTools 抽屉（高 35%，最小 160px）：`Console` / `Network` / `Elements`，报错行一键「发给 Agent 排查」。
   - **非抢占 CUA 状态胶囊**（独立于侧栏开合悬浮右上角/侧栏顶沿，覆盖浏览器与 macOS 原生应用）：
     - `后台运行中`（查看画面 + 实心红钮暂停 `shift+mod+.`）
     - `已暂停/待决策`（继续 / 我来接管 / 终止）
     - `人工接管中`（2px `--accent` 呼吸环 + 操作完成交回 Agent / 终止）
     - 全局 `shift+mod+.` 在任何焦点下 200ms 内冻结 CUA 并 `aria-live="assertive"` 播报。

## 四、统一快捷键（`ui/src/keymap.ts`）
`newChat (mod+N)`、`viewChat/viewBots/viewUsage (mod+1/2/3)`、`toggleSidebar (mod+B)`、`toggleBrowserSidecar (alt+mod+B)`、`toggleSidecarFullWidth (mod+\)`、`focusMode (mod+.)`、`aiCreateBotOrGroup (mod+G)`、`toggleElementAnnotate (alt+mod+E)`、`toggleDevTools (alt+mod+I)`、`pauseCua (shift+mod+.)`、`commandPalette (mod+K)`。

## 五、验收硬判据
1. 冷启动 0 弹窗 0 向导，无目录直接可聊，拖入目录即时绑定；
2. `npm run tokens`（`check-tokens.mjs` + `contrast.mjs`）100% 通过深浅 WCAG AA；
3. 所有拖拽/重排具备完整键盘替代（`Alt+↑/↓`）与读屏播报；
4. 视图 ② AI 一句话创生 Bot/群草稿闭环可用；
5. 视图 ③ CLI/ACP/API 一键检测与安装登录引导 + `tok/s` / 剩余额度归因与左侧微卡联动；
6. 后台 CUA 运行不抢占左侧打字焦点，`shift+mod+.` 200ms 内冻结并支持人工接管交回。
