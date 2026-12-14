# 无障碍

> 目标 WCAG 2.2 AA。每条附原型出处或依据。

## 1. 对比度

- 正文 `--ink` 对 `--surface` / `--page` / `--canvas`：两主题均 > 7:1。
- `--ink-2` 用于次文字：两主题对 `--surface` ≥ 4.5:1，可用于 12px 以上正文。
- `--ink-3` 只用于辅助信息（元信息、占位符、时间戳）；不得承载唯一的必需信息。承载状态时必须同时有文字或图标。
- 语义色文字（chip 内 `--green`/`--orange`/`--red`/`--accent-ink`/`--violet` on tint）：12px/500 的胶囊在实施时逐对测量；不足 4.5:1 的组合改用 `--accent-ink` 同理的深一档文字色前**先改 foundations.md**，不得就地造色。基础票验收必须附两主题对比度测量表。
- 主按钮白字对 `--accent`：浅色 62.6% L 需实测；不足时按钮文字加粗到 500（已是）并以 ≥14px 大字标准评估，记录结果。
- 非文本对比（3:1）：输入框环线、复选框描边、焦点环、分割线命中后的可见态、刻度（视口内刻度 `--ink-2`）。
- 状态不只靠颜色：用量入口用「形状 + 文字」升级（usage#quick）；节点轨颜色之外预览卡写明状态（workbench#rail）；决策卡类别色之外标题写卡种；导入预检三档（可继续警告 / 必须选择 / 阻断）与已有项目路由卡必须同时提供图标 + A4 文字胶囊 + 语义底色，确认页写盘承诺三问同时以图标与短标题区分（components E10b，SPEC-18 §13.2 #7）。

<!-- fusion-p1-s8-accessibility:start -->
- **执行体绑定与可观测无障碍（补设计，FUSION-P1-S8-UI）**：
  - **状态不只靠颜色**：能力三值（`supported`/`unsupported`/`unknown`）、连续性等级（`C0`/`C1`/`C2`/`C3`）、失败置信度等级（`confirmed_provider`/`confirmed_executor`/`agent_reported`/`inferred`/`unknown`）均同时提供语义底色 + 文字标签/图标胶囊，不以颜色单独传达。
  - **声明与告警语义角色**：`ACP_PROBE_FEATURE_NOTICE` 与 `SWITCH_CONTINUITY_NOTICE` 标记 `role="note"` 并与相关表单/按钮建立清晰阅读顺序；读取或提交失败使用 C5 `InlineError`（`role="alert"`）；加载态使用 `aria-busy="true"` 与 `role="status"`。
  - **切回确认与禁用按钮焦点**：切回内置执行器使用 A17 `AlertDialog`，首焦落于取消钮，忙态锁 Esc；Feature Off 时保存按钮使用 A1 `aria-disabled="true"` 保持可聚焦并可读出原因与 tooltip。
<!-- fusion-p1-s8-accessibility:end -->

## 2. 焦点

- 所有交互元素 `:focus-visible` 显示焦点环（components §0），鼠标点击不出环。
- 焦点不被遮挡（2.4.11）：待决坞、托管细条、回到底部、toast 不得盖住获得焦点的元素；对话滚动时 `scroll-padding-bottom` = 输入条 + 坞高度。
- 焦点顺序：侧栏 → 头部 → 对话 → 节点轨 → 坞 → 输入条 → 画布。
- 模态焦点困住，关闭后回到触发元素；破坏性 / 放权确认首焦取消（composer#broad、managed#enable）。
- 打开画布焦点进页签，关闭回触发处。
- 时间线滚动容器（Virtuoso scroller，tabindex=0，供键盘滚动）聚焦时显示内嵌焦点环（`--focus-ring` 两层的 inset 版，外环会被列边裁掉）。虚拟化重挂把聚焦行移出 DOM 时，焦点按「行 key + 行内第几个可聚焦元素」放回原处，行已不在渲染范围则退回滚动容器，不落到 body（`timelineFocus.ts`，票 16c）。
- 可读名包含可见文字（2.5.3）：带 `aria-label` 的按钮，名里必须含按钮上可见的全部文字（项目块「项目名 · 副标 · 项目菜单」、审批模式「审批模式: <模式> | 托管」、键位录制「<键位> · 为「…」录制新键位」），票 16c。
- 启动页与导入流程焦点（补设计，SPEC-18 §13.2 #7）：启动页 Tab 顺序为「一句话输入 → 输入底栏 → 导入既有项目… → 打开项目… → 空白新建 → 最近项目」；「导入既有项目…」以 `aria-describedby` 关联防复制联想副说明，确认步「确认导入」以 `aria-describedby` 关联写盘承诺摘要。导入预检加载完成后焦点落在步骤标题或首个阻断/必选交互项，不落回 `body`；初始化失败或取消回退后，焦点移至错误恢复块主行动钮或预检页标题。

## 3. 拖动的替代操作（2.5.7）

- 分割线：键盘 ←→（16px）/ Shift（64px）/ Home / End / ↵ 收起展开；单击侧栏分割线 = ⌘B（workbench#resize）。
- 向导流程阶段：拖拽排序 + 键盘上下移（entry#wz-flow）。
- 文件树拖路径进输入条：替代为输入 # 路径，或右键菜单（A16b，键盘 Shift+F10 / Menu 键）「插入到输入条」。
- Agent Screen 浮窗拖动：替代为展开 / 隐藏按钮，位置有默认锚点（control#screen）。

## 4. aria-live 与读屏

- 回到底部计数：`aria-live="polite"`，节流 ≥2s，读「3 条新消息」（workbench#jump）。
- 待决坞：新卡到达 polite 播报「新的待决：<标题>」；不 assertive，不抢焦点。
- 托管细条：处理件数变化 polite。
- 模型恢复：状态变化（重试中 → 已恢复 / 已停止）polite；失败 `role="alert"` 只用于负责人刚触发的操作失败。
- Toast：成功 polite，失败 `role="alert"`。
- 加载：容器 `aria-busy`；像素格 `role="status"` + 可读文字「正在思考，4 秒」。导入慢 Git 预检与创建进度容器置 `aria-busy="true"` 并以 `role="status"` 播报进度（创建期播报「正在创建项目，通常只需几秒」）；预检结果就绪与预检取消完成用 `aria-live="polite"`；导入预检阻断与初始化失败块用 `role="alert"` 播报人话标题与目录现状（不朗读裸技术栈，SPEC-18 §13.2 #6–#7、DSPEC-18-FU2）。
- 节点轨：每道刻度 `button` + 可读名（「产物交付 src/TodoList.tsx，前端，14:02」）。
- 分割线：`role="separator"` + `aria-orientation="vertical"` + `aria-valuenow/min/max` + `aria-label`（「侧栏宽度」「画布宽度」）。
- 图标按钮必有可读名；图标 `aria-hidden`。

## 5. 键盘可达

- 每个新动作进 keymap，tooltip 显示当前绑定，设置「键盘」可重映射（ADR 0051）。
- 不用裸 Escape 承载关键动作（收坞用 ⌘Esc；导入慢预检取消由显式按钮与可自设键位 `cancelImportPreflight` 承载，不绑裸 Esc；创建期按 DSPEC-18-FU2 无取消出口）。
- 菜单、列表、页签、分段控件与导入预检非 Git 必选单选组（`role="radiogroup"`）用 roving tabindex + 方向键。
- 答问卡数字键 1–9；节点轨 ⌘J + ↑↓ + ↵ + Esc。
- 裁决快捷键只作用于顶卡，modalScope 外不生效。

## 6. 动效与缩放

- `prefers-reduced-motion: reduce` 关闭所有动画（foundations §6）。
- 无闪烁超过 3 次/秒的内容。
- 200% 缩放下：侧栏自动收为图标列，画布改 Sheet，对话主区 ≥ 480 CSS px 的规则按缩放后像素计算；文字不截断主操作。
- 命中目标 ≥ 24×24（2.5.8）：图标按钮 sm 24 为下限；刻度命中区按行扩到 24 高的透明热区（补设计）。
