# 组件

### 运行记录 · 当前能力（补设计，I07 / D8）

标题内并列「运行」「能力」两键，使用现有 Button 的选中态；能力页用 NativeSelect 选项目 Agent，按模型、MCP、技能、工具列出事实。每组沿已有设置或角色编辑入口。用文字区分候选/覆盖、装载/健康、持久授权/有效委托；采集时间与本轮未评估常显。工具清单可折叠。窄屏换行，项名可断行；空、等候、错误、陈旧用既有 Empty/SkeletonRows/InlineError。深浅共用语义 token。同一来源的同名获胜配置逐项列出，服务属主拒绝启动并报告冲突；清单不可读时不判断漂移。已保存、待应用与缺少 stdio 命令分列原因。技能在同一层覆盖时加目录名。

### 设置与能力 · 单个 MCP 服务（补设计，I10 / D8）

服务详情沿用 Button、CodeChip 和正文。两处显示同一保存版本、运行状态、已注册工具及分类原因。运行版本只在握手成功且仍运行时显示。已保存待应用、忙、应用中、已应用、失败及停用均给出文字；忙时仍显示原运行版本，失败提供显式重试。深浅共用既有文字、焦点环与 disabled 状态。已删除但仍在运行的服务保留停止入口。同一来源的同名候选在设置列表共用一行，详情逐项显示版本并说明重名，能力页显示相同原因。项目打开和无项目入口均逐项只读展示同名候选，在来源清单改名后恢复编辑。已有实例继续服务，消除冲突后才可替换。

> 每个组件写：结构、变体、状态矩阵（深浅各一列）、对应 shadcn 组件、原型出处（`页面#节 id`）。
> 取值只引用 [foundations.md](foundations.md) 的 token。
> 原型没画到、由本规范补齐的条目标「补设计」，并写明依据。

## 0. 通用状态约定

矩阵里反复出现的写法，统一定义如下，单元格直接引用名称：

| 名称 | 定义 | 来源 |
|---|---|---|
| **焦点环** | `:focus-visible` 时 `box-shadow: 0 0 0 1px var(--accent), 0 0 0 4px var(--accent-tint)`，叠在原阴影之后；鼠标点击不出环 | `.field.focus`（composer、settings 各表单） |
| **按下** | 80ms `transform: scale(.98)`，底色保持悬停色 | 补设计：原型无 `:active`，只用 transform，不引入新色 |
| **禁用** | `opacity: .45`，`cursor: default`，无悬停变化，仍可聚焦以读出原因（tooltip 写原因） | `.btn[disabled]` |
| **环形加载** | 文字前换成 14px `.ring`（`--line-strong` 轨 + `--ink-2` 顶边，.8s 旋转），文字改进行时（「检测中…」「保存中」），控件不可再点 | feedback#loading |
| **不适用** | 该状态在此组件上不存在，括号写原因；不是留白 | — |
| **同浅色** | 取同一组 token，深色自动换值，无额外规则 | — |

深色列只写和浅色不同的地方；写「同浅色」即 token 自动切换。

---

## A. 基础控件

### A1 按钮 Button

- **结构**：`inline-flex` 胶囊，图标（可选，左）+ 文字 + 键位 kbd（可选，右）；`gap 6`；圆角 `--r-pill`；字重 500。
- **尺寸**：xs 24 高 / 12px / padding 0 9 · sm 28 / 12.5px / 0 11 · md 32 / 13px / 0 14 · lg 38 / 14px / 0 18。
- **变体**：default（`--surface` + `--shadow-btn`）· primary（`--accent-strong` 底白字——浅色即 `--accent-ink`，票 09 起不再吃 `--accent`（白字 3.6:1 / 深 2.9:1），foundations「对比度」；阴影 `0 1px 2px oklch(0% 0 0 / .12), inset 0 1px 0 oklch(100% 0 0 / .14)`）· ink（`--ink` 底 `--page` 字，无阴影）· danger（`--red-strong` 底白字，无阴影——浅色即 `--red-ink`，票 24 起不再吃 `--red`（白字浅 3.98:1 / 深 3.31:1），foundations「对比度」）· ghost（透明，`--ink-2`）· quiet（`--canvas` 底，`--ink-2`，无阴影）· split（primary 右侧 ▾ 分段，左边线 `oklch(100% 0 0 / .3)`）。
- **键位**：按钮内 kbd 在 primary/ink/danger 上改用 `oklch(100% 0 0 / .18)` 底、继承文字色、opacity .9。
- **语义**：主操作 = primary；不可逆（发布）= danger；收回权限（关闭托管）= ghost 红字（managed#exit）；一屏只一个 primary（entry#wz-roles notes）。
- **shadcn**：Button（variant 映射：default→outline、primary→default、ink→新增 `ink`、danger→destructive、ghost→ghost、quiet→secondary）；split → ButtonGroup + DropdownMenu。
- **出处**：index#tokens、decisions#dock、decisions#cards、entry#wz-provider、managed#exit、feedback#confirm。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见变体 | default 环线改 `oklch(100% 0 0 / .1)`（随 `--shadow-btn`）；ink 变体反相为白底黑字 |
| 悬停 | default/ghost → `--hover` 底，ghost 文字转 `--ink`；quiet → `--hover`；primary/ink/danger → opacity .92 | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 焦点环 | 同浅色 |
| 禁用 | 禁用；primary 未选择时（Approval Card 式）同样 .45 | 同浅色 |
| 加载 | 环形加载；primary 内环用白色顶边 | 同浅色 |
| 错误 | 不适用（按钮不承载错误；失败走 toast 或旁侧 help 红字，见 C5） | 不适用 |

### A2 图标按钮 IconButton

- **结构**：28×28（sm 24×24）方形，圆角 `--r-sm`（sm 6），居中 16/14 图标，`--ink-2`。必须有可读名；tooltip 显示名 + 当前绑定。
- **变体**：默认 · on（`--hover-2` 底，`--ink`，表示开关已开或当前页）。
- **shadcn**：Button `size="icon"` variant ghost + Tooltip。
- **出处**：workbench#running（头部画布 / 更多）、workbench#collapsed、canvas#artifact。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 透明底，`--ink-2` | 同浅色 |
| 悬停 | `--hover` 底，`--ink`；150ms 后出 Tooltip | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 焦点环（圆角随按钮） | 同浅色 |
| 禁用 | 禁用 | 同浅色 |
| 加载 | 图标换 `.ring`（如刷新中） | 同浅色 |
| 错误 | 不适用（错误由所属区域显示） | 不适用 |

### A3 键位 Kbd

- **结构**：18 高，padding 0 5，圆角 5，`10.5px/500` 等宽，`--ink-3` 字，`--canvas` 底，内环 `--line`。组合键用 KbdGroup，按平台渲染 ⌘ / Ctrl（ADR 0051）。
- **变体**：普通 · 按钮内（A1）· tooltip 内（`oklch(100% 0 0 / .12)` 底、继承色、无环）。
- **shadcn**：Kbd / KbdGroup。
- **出处**：workbench#running（侧栏 ⌘K）、decisions#dock、composer#palette。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 不适用（非交互，只是印刷字） | 不适用 |
| 按下 | 不适用 | 不适用 |
| 聚焦 | 不适用 | 不适用 |
| 禁用 | 随所在按钮的禁用透明度 | 同浅色 |
| 加载 | 不适用 | 不适用 |
| 错误 | 不适用（键位冲突提示在设置键盘行，见 E7） | 不适用 |

### A4 胶囊 Chip / Badge

- **结构**：22 高，padding 0 8，圆角 pill（`sq` 变体 6），12px/500，可带 12px 图标或 7px 状态点，`gap 5`。
- **变体**：neutral（`--canvas` 底 `--ink-2`）· ok · warn · err · info（accent）· flag（violet）· line（透明 + `--line-strong` 内环）· sq（方角）。
- **语义**：只表状态，不可点；可点的胶囊用 A1 xs 或 D7 托管胶囊。
- **shadcn**：Badge。
- **出处**：index#tokens、workbench#running（「3 份产物待交付」「待复审」）、decisions#cards（质量证据）、settings#perms（边界列）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 语义 tint 底 + 同色相 `-ink` 字（`--green-ink` 等；info 用 `--accent-ink`；票 09 起字不再吃基色，foundations「对比度」）+ 基色细描边（foundations §1.3 的 N%） | 14–16% 叠加底 + `-ink` 字，无描边 |
| 悬停 | 不适用（非交互） | 不适用 |
| 按下 | 不适用 | 不适用 |
| 聚焦 | 不适用 | 不适用 |
| 禁用 | 不适用（状态胶囊无禁用；失效状态用 neutral + 文案） | 不适用 |
| 加载 | 进行中状态用 neutral + 前置 `.ring` xs（如「执行中」） | 同浅色 |
| 错误 | err 变体 | err 变体，无描边 |

### A5 代码 chip CodeChip

- **结构**：22 高，padding 0 7，圆角 6，11.5px 等宽，`--ink-2` 字，`--inset` 底，内环 `--line`，超长省略号（title 给全文）。文件 chip 变体：文字 `--ink`，后接 `.add`（`--green`）`+N` / `.del`（`--red`）`−N`。
- **shadcn**：无直接对应，自绘（Badge 外壳）。
- **出处**：workbench#running（工具行参数、文件 chip）、composer#path。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色（`--inset` 暗底 + 细线） |
| 悬停 | 可点击的文件 chip：`--hover` 底，指针手形；参数 chip 不适用 | 同浅色 |
| 按下 | 可点击时按下 | 同浅色 |
| 聚焦 | 可点击时焦点环 | 同浅色 |
| 禁用 | 不适用（不可点即纯展示） | 不适用 |
| 加载 | 不适用 | 不适用 |
| 错误 | 路径已不存在：文字加删除线 + `--ink-3`，title 写「文件已移除」（补设计，沿用产物 superseded 的静音处理） | 同浅色 |

### A6 状态点 Dot

- **结构**：7×7 圆，默认 `--ink-3`。
- **变体**：on（green）· warn（orange）· err（red）· info（accent）· pulse（1.6s 呼吸）。
- **shadcn**：自绘。
- **出处**：settings#models（供应商状态 ● ◐ ○）、managed#running（托管胶囊）、workbench#jump（新内容小圆点）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见变体 | 同浅色 |
| 悬停 | 不适用（非交互） | 不适用 |
| 按下 | 不适用 | 不适用 |
| 聚焦 | 不适用 | 不适用 |
| 禁用 | 停用 = 空心（`inset 0 0 0 1.5px var(--line-strong)`，透明底） | 同浅色 |
| 加载 | pulse | pulse；减少动效时静止 |
| 错误 | err | err |

### A7 分段控件 Segmented

- **结构**：轨道 `--canvas` 底、内环 `--line-soft`、padding 2、pill；项 24 高、padding 0 10、12px `--ink-2`，可带图标。
- **用在**：时间线过滤（全部/消息/决策）、编辑/预览/对比、粒度、版本链、主题。
- **shadcn**：ToggleGroup（type single）。
- **出处**：workbench#collapsed、canvas#file、usage#detail、settings#general。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 当前项 `--surface` 底 + `--shadow-btn` + `--ink` + 500 | 当前项 `--surface`（亮一档）+ 白 10% 内环 |
| 悬停 | 非当前项文字转 `--ink` | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 焦点环落在单项；←→ 在项间移动（roving tabindex） | 同浅色 |
| 禁用 | 单项禁用；tooltip 写原因（如「对比」在单版本时） | 同浅色 |
| 加载 | 切换引发数据加载时下方内容区出骨架（C6），控件本身不变 | 同浅色 |
| 错误 | 不适用（错误显示在内容区） | 不适用 |

### A8 表面 Card / Raised / Overlay / Inset

- **结构**：card = `--app-card` + `--shadow-card` + 圆角 10；raised = `--surface` + `--shadow-raised` + 10；overlay = `--surface` + `--shadow-overlay` + 12；inset = `--inset` + 内环 `--line-soft` + 10。分隔线 `.hr` 1px `--line`。
- **shadcn**：Card（CardHeader / CardContent / CardFooter）。
- **出处**：index#type（层级）、workbench#return、usage#detail。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | card 亮一档表面 + 白 11% 内环；raised 13%；overlay 15% |
| 悬停 | 可点击卡（交付卡、最近项目行）`--hover` 底；纯展示卡不适用 | 同浅色 |
| 按下 | 可点击卡按下 | 同浅色 |
| 聚焦 | 可点击卡焦点环 | 同浅色 |
| 禁用 | 不适用（卡片不禁用，禁用落在卡内按钮） | 不适用 |
| 加载 | 卡内容换骨架（C6），外壳尺寸保持 | 同浅色 |
| 错误 | 卡内出 C5 错误行；外壳不变色 | 同浅色 |

### A9 输入框 Field（Input / Textarea / Select 触发）

- **结构**：34 高，padding 0 11，圆角 `--r-sm`，`--field` 底，阴影 `--shadow-inset-field, inset 0 0 0 1px var(--line)`，13px；可内嵌前置图标、后置图标按钮（显示钥匙 eye）、后置状态（「检测通过」green）。textarea 自适应高、padding 9 11、行高 1.55。占位符 `--ink-3`。
- **配套**：Label 12.5/500 下距 6；Help 12 `--ink-3` 上距 5。
- **shadcn**：Field / FieldLabel / FieldDescription / Input / Textarea / InputGroup / Select。
- **弹层下拉 Select（补设计，gap B12 2026-10-15）**：`components/ui/select.tsx`。触发器与 NativeSelect 同一套外壳（34 高、`--field` 底、内环、聚焦环、右侧 chevron-down `--ink-3`），显示选中项（含前置图标）；弹层用 A16 外壳（`popSurface`，宽同触发器、最小 220），行 32 高 + 选中 ✓、分组标题 11.5 ink-3、分隔 1px `--line`。选项要带头像 / 图标时用它（原生 `<option>` 只能放文本），否则仍用 NativeSelect。键盘与读屏走 Radix Select：触发器 `role=combobox`，↵ / 空格 / ↓ 打开并聚焦选中项，↑↓ 移动，↵ 选中，Esc 关闭，焦点回触发器，首字母跳转。挂载点：默认挂 body（弹层 z 20）；放在 z 序更高的全屏层里（向导外壳 z-60）时传 `container` 挂进该层，否则弹层打开了却被盖住（gap B12 实测）。出处：entry#wz-provider（服务商「A Anthropic ▾」）。
- **出处**：entry#wz-provider、settings#models、settings#mcp、decisions#cards（未知动作理由）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色（内阴影 .4） |
| 悬停 | 内环转 `--line-strong` | 同浅色 |
| 按下 | 不适用（文本域无按下） | 不适用 |
| 聚焦 | 底转 `--surface`，阴影换焦点环（`.field.focus`） | 同浅色 |
| 禁用 | 禁用，底保持 `--field`，文字 `--ink-3` | 同浅色 |
| 加载 | 后置位换 `.ring` + 「检测中…」（entry#wz-provider 检测） | 同浅色 |
| 错误 | 内环 `--red`，Help 改 `--red` 文案写原因与下一步；`aria-invalid` | 同浅色 |

### A10 开关 Switch

- **结构**：30×18 轨，滑块 14 白圆 + `0 1px 2px oklch(0% 0 0 / .25)`；关态轨 `--hover-2` + 内环 `--line`；开态 `--accent`、滑块右移 12。
- **shadcn**：Switch。
- **出处**：settings#general、settings#skills、managed#enable（托管开关）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 关态轨转 `--line-strong` 内环 | 同浅色 |
| 按下 | 滑块 scale(.98) | 同浅色 |
| 聚焦 | 焦点环（pill） | 同浅色 |
| 禁用 | 禁用 | 同浅色 |
| 加载 | 宿主确认前（如托管开启）不乐观翻转：保持原位，旁置 `.ring` xs | 同浅色 |
| 错误 | 回到原位，旁侧 help 红字（如「托管未能开启」） | 同浅色 |

- **命中区（2026-10-17 负责人裁决，followups 第 8 项）**：外观 30×18 不变，可点区域 ≥24×24（label 包裹或带内边距的容器），无可见标签的开关同样适用（WCAG 2.5.8）。实现（owner-followups-1015 #10）：Switch 本体透明 `::before` 上下各外扩 3px → 30×24，伪元素的点击归开关本身，一处兜住全部调用点；有可见文字的再用 label 包裹（如技能详情头「启用」）。

### A11 复选框 Checkbox / 单选 Radio

- **结构**：16×16，复选圆角 5、单选圆；未选内环 1.5px `--line-strong` + `--surface` 底；复选选中 `--accent-strong` 底白勾（`bg-primary`，票 09）；单选选中 `inset 0 0 0 5px var(--accent)`。
- **shadcn**：Checkbox / RadioGroup。
- **出处**：entry#wz-roles（勾选角色）、decisions#cards（「我了解放弃追查后不会重放」）、composer#mode（单选模式行）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 未选描边转 `--ink-3` | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 焦点环 | 同浅色 |
| 禁用 | 禁用 | 同浅色 |
| 加载 | 不适用（勾选是本地即时状态） | 不适用 |
| 错误 | 必勾未勾（如未知动作确认）：描边 `--red` + 下方红字 | 同浅色 |

### A12 进度条 Progress

- **结构**：6 高，pill，`--canvas` 轨 + 内环 `--line-soft`；填充默认 `--ink`，变体 accent / warn（`--orange`）。
- **shadcn**：Progress。
- **出处**：usage#detail（预算）、usage#quick（用量卡）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 不适用（非交互；数值在旁文字） | 不适用 |
| 按下 | 不适用 | 不适用 |
| 聚焦 | 不适用 | 不适用 |
| 禁用 | 无上限时不渲染条，只显示金额 | 同浅色 |
| 加载 | 轨道显示骨架 | 同浅色 |
| 错误 | 触顶填充 `--red`（与用量入口 cap 一致） | 同浅色 |

### A13 头像 Avatar

- **结构**：方圆角色块，确定色底（foundations §1.5）白字首字；尺寸 18/24/30/40（圆角 5/7/9/11）；**补设计（票 06）**：叠放专用 20（圆角 6、字 10，取 workbench#jump `.jump .stack .av`），右下状态点 9px（绿在线 / `--ink-3` 休眠），外描 2px `--app-side`。叠放时后一个左移 -6、外描 2px `--surface`。负责人头像圆形 c8。
- **shadcn**：Avatar（形状改方圆）。
- **出处**：workbench#running（侧栏团队、消息）、workbench#jump（叠放）、canvas#agent（大头像）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 可换图时（Agent 详情大头像、设置团队 / 向导角色详情头像，票 17）出半透明 `--scrim` 覆层 + 相机图标；聚焦时 ↵ / 空格换图 | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 焦点环 | 同浅色 |
| 禁用 | 休眠成员只头像本体 opacity .5 + 去饱和（`dimmed`），头像状态点灰；名字不变淡（票 09 撤整行 opacity，foundations「对比度」） | 同浅色 |
| 加载 | 自定义图加载中先显示首字色块 | 同浅色 |
| 错误 | 图片读取失败回退首字色块，toast 报原因 | 同浅色 |

- **外部账号头像（补设计，`item:980` `<GitHubAvatar />`）**：
  - **结构与尺寸**：纯圆形（`rounded-full`），`1px` 细描边（`ring-1 ring-line-soft`），底色 `--inset`、回退文字 `--ink-2`、`object-cover`；支持 `20px`（紧凑顶栏 / 弹窗描述 / 能力徽章）、`24px`（中号）、`28px`（设置页连接器卡片主视觉，可叠加 `14px` 品牌角标），零新增令牌。
  - **安全边界（CSP 零放宽）**：仅渲染守护进程消毒重编码后的本地 `blob:` URL（复用 `ReadAvatar` 分块读取与 `mediaAssetsSlice` 缓存）；严禁渲染 `https://` 外链地址。
  - **回退策略**：`blob:` 未加载、离线、404 或解码失败时，有 `@handle` 退回去除前导 `@` 后的首字形大写（`firstGrapheme`），无 `@handle` 退回 `<ProviderIcon iconKey="github" />`；同一 `avatarHash` 至多尝试拉取一次，绝不弹错或死循环重试。
  - **生命周期**：解绑连接器、切换账号或刷新连接器列表发现旧 `avatar_hash` 移除/替换且无其他实体引用时，立即 `URL.revokeObjectURL` 释放缓存，杜绝跨账号残留。

### A13b 服务商图标 ProviderIcon（补设计，owner-followups-1015 #23，followups 第 12 项 2026-10-18 负责人裁决）

- **结构**：方框 16 / 20 / 28，品牌 SVG 原样画满方框（`object-contain`，不裁、不染色、不加底——品牌图形不走 currentColor token，同文件类型图标的编辑器惯例，foundations §7）。深浅两版同时挂，按 `html[data-theme]` 的 `dark:` 变体切显隐：浅色主题显示浅色版，深色主题显示深色版；**缺深色版用浅色版**；上游只有单色图（`<key>.svg`）的当浅色版。
- **兜底（中性图标）**：`icon_key` 为空、资产缺失、或供应商 id 对不上任何预设（自定义供应商）→ `--hover-2` 底块 + `cpu` 描边图标 `--ink-3`（16 / 20 底块圆角 5px、图标 12 / 14；28 圆角 `--r-sm`、图标 16）。**不按名称或协议套品牌**：自建网关起名「OpenAI」、走 OpenAI 兼容协议，也是中性图标。
- **查找**：只走「供应商 id → 预设（`provider_presets`）→ `icon_key` → `assets/providers/<key>-light|-dark.svg`」一条链（`ui/src/providerIcons.ts`）；保存后的供应商 id 即预设 id。
- **用处与尺寸**：设置「模型服务」左列行 20（已配置与内置目录两组，取代 18 字母头像与灰首字块）· 详情头 28（取代 40 大字母头像）· 槽位表 16（原生下拉画不了图，挂在服务商下拉前，显示所选服务商；未选不画）· 向导服务商下拉（A9 弹层 Select）触发器与选项 20（取代 18 字母头像；「自定义…」加号块同尺寸 20）。
- **可达性**：装饰性，`aria-hidden`，旁边总有服务商名。
- **资产与许可**：Cherry Studio `9d1bf05` 固定快照 81 个 SVG（78 个原样，3 个由上游图标组件转出），`manifest.json` 记上游路径与 sha256，测试校验；声明见仓库根 `THIRD-PARTY-NOTICES`（仅用于识别、不表示认可、商标权利未逐项核验）。Hexagon 若公开发布，Logo 使用权需负责人另行确认。
- **出处**：AI-Cleaner 原型 `ProviderIcon.tsx` / `provider-icons.ts`（同一快照与映射）；spec.md「补充：第 12 项」。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 浅色版品牌图 / 中性图标 | 深色版品牌图（缺则浅色版）/ 中性图标 |
| 悬停 / 按下 / 聚焦 / 禁用 | 不单独响应，随所在行或控件 | 同浅色 |
| 加载 | 资产随包内联或本地 URL，无加载态 | 同浅色 |
| 错误 | 资产缺失 = 中性图标 | 同浅色 |

### A14 加载原语 Loader

- **像素格**：3×3 个 3px 方点、间隙 1.5，`--ink`，Drive 波前延迟；配 shimmer 文字（`--ink-3`→`--ink`→`--ink-3` 渐变裁剪）+ 等宽计时。用于等模型。
- **环形**：14px `.ring`。用于按钮内、工具行、创建进度。
- **骨架**：见 C6。
- **shadcn**：Spinner（环形）；像素格自绘。
- **出处**：feedback#loading、workbench#running（「正在思考 4.2s」）、entry#wz-brief（AI 起草）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 像素格 `--ink` 自动为浅色点 |
| 悬停 | 不适用 | 不适用 |
| 按下 | 不适用 | 不适用 |
| 聚焦 | 不适用（`role="status"`，不可聚焦） | 不适用 |
| 禁用 | 不适用 | 不适用 |
| 加载 | 本身即加载态；减少动效时像素格全亮、shimmer 静止、ring 停转 | 同浅色 |
| 错误 | 等网时标签换「重连中」+ 计时（feedback#loading） | 同浅色 |

### A15 Tooltip

- **结构**：padding 6 9，圆角 8，`--tooltip-bg` / `--tooltip-fg`，12px，`--shadow-md`；内含 kbd（tooltip 变体）。分割线提示变体见 B8（两行：标题 + 键位，副行 opacity .65）。
- **规则**：凡有绑定的按钮，tooltip = 名称 + 当前绑定（ADR 0051）；禁用控件的 tooltip 写原因。
- **shadcn**：Tooltip。
- **出处**：workbench#collapsed（图标列悬停）、workbench#resize、settings#models（检测禁用原因）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 悬停或键盘聚焦触发控件 150ms 后出现 | `--tooltip-bg` 更深 |
| 悬停 | 指针移入 tooltip 本身不保持（纯提示） | 同浅色 |
| 按下 | 不适用 | 不适用 |
| 聚焦 | 触发控件聚焦时出现，Esc 关闭 | 同浅色 |
| 禁用 | 触发控件禁用时仍出现（写原因） | 同浅色 |
| 加载 | 不适用 | 不适用 |
| 错误 | 不适用 | 不适用 |

### A16 菜单与弹层 Menu / Popover

- **结构**：`pop` 圆角 12，`--surface`，`--shadow-overlay`，padding 5，最小宽 220。行 `mi` 32 高、padding 0 9、圆角 7、13px，图标 + 名 + 右侧灰描述（`.d` 12px ink-3）或 ✓；高行 `mi.tall` 两行（粗名 + 灰描述）。分组标题 `mi-sec` 11.5 ink-3；分隔 `mi-sep` 1px `--line`。底部可带「↑↓ 选择 · ↵ 插入 · Esc 关闭」11.5 ink-3。
- **shadcn**：DropdownMenu / Popover / Command（建议菜单）/ HoverCard（名片）。
- **HoverCard（补设计，gap B6 2026-10-15）**：`components/ui/hover-card.tsx`，外壳与 `pop` 同（圆角 12、`--surface`、`--shadow-overlay`、最小宽 220）；悬停 300ms 打开（比 Tooltip 慢一拍，扫过列表不连闪）、离开 120ms 关闭（指针可移进卡内）；触发器聚焦即开、失焦即关；卡内只读，不放可交互控件。
- **出处**：composer#mention、composer#path、composer#mode、managed#enable、managed#exit、decisions#dock（允许范围菜单）、输入条「+」添加菜单（D1 补设计 2026-10-26）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 白 15% 内环 + 深投影 |
| 悬停 | 行 `--hover` 底 | 同浅色 |
| 按下 | 行按下 | 同浅色 |
| 聚焦 | 键盘高亮行同悬停底（`mi.on`），焦点留在输入或菜单；`aria-activedescendant` | 同浅色 |
| 禁用 | 行禁用，描述写原因（如「需确认」「休眠」） | 同浅色 |
| 加载 | 列表首屏 3 行骨架；路径搜索防抖期间保持旧结果 | 同浅色 |
| 错误 | 菜单内单行 `--red` 文案 + 「重试」 | 同浅色 |

### A16b 右键菜单 ContextMenu（补设计，2026-10-17 负责人裁决，followups 第 6 项）

- **定位**：右键菜单只是快捷入口——每一项必须在别处也能做到（可见按钮、⋯ 菜单、⌘K 或 keymap），没有「只有右键才能做」的事；每个新动作进 keymap 与命令面板，**默认不绑键位**（键位已挤满 `alt+mod+shift+*`），「关闭」复用 `closeTab`。
- **结构**：外壳与行完全同 A16（`pop` / `mi` / `mi-sec` / `mi-sep`），在指针处打开；行右侧灰字显示当前绑定（同 tooltip 规则），未绑定不显示。破坏性项（以后才会有）放最后一节、`--red` 字，点后先走 A17 确认、首焦「取消」。
- **触发**：右键；macOS ctrl+点击等同；键盘焦点在行 / 页签上时 Shift+F10 或 Menu 键。
- **不改选中**：右键非当前项不打开、不选中、不切画布，只给目标画焦点环直到菜单关闭，关闭后焦点回触发处。
- **不可用项**：此刻做不了 → 禁用 + 右侧灰字写原因（「右侧没有页签」）；该对象种类根本没有这个动作 → 不显示（Agent 页签无「复制路径」）。
- **禁区**：任何裁决动作（允许 / 拒绝 / 执行这一次 / 选项）都不进右键菜单——误点代价是一次未审副作用，偏向 fail-closed。
- **系统菜单**：全局拦掉 WebView 自带菜单（「重新载入」「检查元素」不给用户看）；`input` / `textarea` / `contenteditable` 保留系统菜单（拼写、粘贴、查询）；Monaco 保留自己的菜单（明文例外）。未定义右键菜单的表面右键无反应。
- **第一批**：
  - 文件树行 D14：打开 · 插入到输入条（`insertPathToken`）· 复制路径（复制**绝对路径**，与画布页签同口径；右键与焦点行上的 `copyPath` 键位一致。owner-followups-1015 #30，2026-10-20 负责人裁决，原为项目相对路径）· 在访达中显示（Windows「在资源管理器中显示」、Linux「在文件管理器中显示」）。
  - 画布页签 B7：关闭（`closeTab`）· 关闭其他 · 关闭右侧 · 复制路径（仅文件 / 产物页签；复制**绝对路径** = 项目根 + 项目相对路径，分隔符跟项目根走；命令面板与 `copyPath` 键位作用于页签时同口径。owner-followups-1015 #29，2026-10-20 负责人裁决，原为项目相对路径；文件树行自 #30 起同为绝对路径，两处共用 `fileActions.copyProjectPath`）。
  - 成员行 B3：打开详情 · @ 点名 · 复制名字 ·（分隔）换头像 · 恢复默认。（owner-followups-1015 #18 已落地：语义同角色详情，改角色层；角色没有角色头像时「恢复默认」禁用写「没有角色头像」（#33 P5：原写「没有自定义头像」，可有实例覆盖的行明明显示着一张自定义图，读来矛盾）；该行有实例覆盖时换 / 恢复后补一条 info toast「已更新角色头像，本行仍显示自己的头像」（`ctxMember.instanceAvatarShown`）。被否决：菜单改作用到可见的那张（实例层）——同名菜单项在不同行改不同层，与「语义同角色详情」冲突；实例层入口仍是画布 Agent 详情；<!-- t33:member-avatar -->新动作 `changeMemberAvatar` / `restoreMemberAvatar` 默认空绑定，作用于焦点成员行，进命令面板。）
  - 消息 C1 / C2：复制 · 引用到输入条（`quoteSelection`）· 在节点轨中定位。有选区时「复制」「引用」只作用于选区，无选区作用于整条。有选区时两项文案写「复制所选」「引用所选」，无选区写「复制」「引用到输入条」（owner-followups-1015 #29，2026-10-20 负责人裁决）。
  - （owner-followups-1015 #08 已落地，补设计）：选区 = 两端都落在该消息内的窗口选区；整条复制写原文 Markdown，选区复制写看到的字；回执 toast 写明范围（「已复制消息」/「已复制选中文字」）。引用 = 引用块 + 空一行（否则接着写的字被当成引用续行）。「定位」= 聚焦该消息的节点轨刻度（出预览卡）；只有上轨的消息显示（负责人发言 m 刻度）；Agent 消息不上轨 → 菜单不显示「定位」（#29 改：原为常驻禁用写「不在节点轨上」，按「种类根本没有这个动作 → 不显示」处理）。成员行菜单打开时悬停名片收起。新动作 `copyMessage` / `quoteMessage` / `locateInRail` / `mentionMember` / `copyMemberName`（#29 补 `openMemberDetail`「打开详情」，同进命令面板）默认空绑定；键位与命令面板作用于焦点（消息另认选区）所在的对象，没有目标不列。
- **在访达中显示**：新增宿主命令（control 组），路径规范化后必须落在项目根内，越界拒绝并记 Warn 诊断；根约束在 core 判，不交给插件。（owner-followups-1015 #07 已落地：`reveal_repo_path`；文件树行目录无「打开」，链接只留复制路径 / 揭示；新动作 `insertPath` / `revealPath` 默认空绑定，作用于焦点树行，否则当前文件 / 产物页签。）
- **打开方式 ▸（子菜单，补设计，owner-followups-1015 #31，2026-10-21 负责人需求）**：用本机已装的 IDE / 编辑器打开文件、目录或整个项目。
  - **出现在**：文件树行（文件与目录；链接不显示）、画布文件 / 产物页签（「复制路径」之后）、项目块 B1 右键（菜单里只有这一项，路径 = 项目根，IDE 以文件夹加载整个项目）；#32 起凡是显示有盘上路径的文件的表面都经共用文件菜单挂上（见下「文件菜单」入口表），启动页最近项目项目级挂上。<!-- t32:appears -->
  - **结构**：触发行 = A16 `mi`，右侧当前绑定（`openWith`，默认空）+ `chevron-right` 14 `--ink-3`；展开时触发行保持 `--hover` 底。子层外壳同 `pop`，贴父菜单右缘、首行与触发行对齐（alignOffset −5 = pop padding）、最宽 280。行 = 16px 系统应用图标 + 系统显示名（**不翻译**，过长省略、title 全名），按显示名排序。
  - **图标**：系统应用图标（macOS `NSWorkspace iconForFile`）画成 32px PNG（16pt @2x）经 IPC 以 data URL 返回，原样显示、不染色不裁圆角（foundations §7 例外）；取不到用中性 `external` 16 `--ink-3`，不按名称套品牌。
  - **候选（随文件类型变，owner-followups-1015 #32，2026-10-21 负责人裁决）**：core 按 UTI 符合关系分三类（macOS LaunchServices `typeOfFile` / `type:conformsToType:`，不只看扩展名）。**目录 / 项目**（`public.folder`）= 白名单里（系统登记能打开该目录 ∪ 已装且已知支持打开文件夹）的应用——只列支持打开目录的。**文本 / 代码 / 脚本 / 可执行**（符合 `public.text` / `public.plain-text` / `public.source-code` / `public.script` / `public.json` / `public.xml` / `public.yaml` / markdown，或 `public.executable` / 应用包 / 安装包）= 系统登记能打开该文件的应用 ∩ 白名单（#31 原口径）；系统没登记 UTI（`dyn.*`）时扩展名在 `open_with::TEXT_EXTS` 里也算这一类（本机 `.rs` 就是 `dyn.*`）。**其余**（pdf、ppt/pptx/key、docx/pages、xlsx/numbers、图片、音视频……及未知类型）= 系统为该类型登记的应用，同访达「打开方式」：系统默认应用排第一并在名后标「（默认）」，其余按显示名；去重、最多 20 个（`MAX_SYSTEM_APPS`，默认总在内；#33 L3 由 12 调到 20——12 个在装了多套办公 / 图像软件的机器上把 Apple 自带查看器截掉了），排序 默认 → Apple 系统应用（`com.apple.*`）→ 其余按显示名；不额外补 IDE（系统自己登记了才出现）；剔掉 `LAUNCHER_DENY`（以 bundle id 判：终端、脚本 / 自动化运行器、快捷指令、Jar Launcher、安装器、磁盘映像挂载、归档实用工具、系统设置 / 描述文件 / 钥匙串 / 证书助理等「打开即执行 / 安装 / 改系统状态」的处理程序；#33 S1 补齐。UTI 探测失败 / 未知类型按 #32 裁决也走系统列表，所以 deny 表是这一类唯一的闸，宁可多挡；属性测试钉「表内 id 永不出现在候选里、也启动不了」）。<!-- t33:candidates -->文档包（.key / .pages / .numbers）在盘上是目录，按「其余」。白名单只在 core 一处（`open_with::EDITORS`，bundle id；ZCode `dev.zcode.app` 不进，2026-10-21 定论）；显示名取系统登记名（Windsurf 改名 Devin 跟着系统走）。Windows / Linux 未做探测，恒为空态。<!-- t32:candidates -->
  - **键盘**：→ / ↵ / 空格展开并聚焦首行，← 收起回触发行，Esc 关整棵菜单，↑↓ roving（radix Sub）。
  - **入口对等**：动作 `openWith` 进 keymap（默认空绑定，设置·键盘「文件」组）与命令面板：⌘K「打开方式…」或按键 → 面板切到「打开方式」视图（只列编辑器行：作用对象 = 打开前的焦点文件树行，否则当前文件 / 产物页签，行写「用 X 打开」+ 灰描述文件名；另列「用 X 打开项目」+「整个项目」）；视图里没有行时空态写读取中 / 读取失败 / 未找到可用的应用（#33 L2：#32 起候选不只编辑器，空 / 加载 / 失败文案「编辑器」→「应用」，key `ctx.openWithAppsLoading` / `ctx.openWithNoApps` / `ctx.openWithAppsError`）。<!-- t33:palette-empty -->
  - **安全**：只启动当下候选里的应用（目录 / 文本类 = 白名单 ∩ 系统登记；其余类 = 系统为该类型登记、且不在 `LAUNCHER_DENY`）；启动前 core 按同一规则重算候选，界面传来的 id 不在当下候选里就拒；启动页最近项目（#32）的根只取 app 自己的 recents 记录里逐字相等的那一条（`open_with::recent_candidates/recent_open_with`，命令 `recent_open_with_candidates` read 组 / `recent_open_with` 控制组），不取界面传来的路径、不放宽到任意目录，拒绝记 Warn（分支 `open_with_recent_candidates` / `open_with_recent`）；<!-- t32:safety -->路径规范化 + 解链接后必须在项目根内（同「在访达中显示」）；参数逐个交给系统（`open -a <应用包> <路径>`），不经 shell。拒绝记 Warn 诊断（分支 `open_with` / `open_with_candidates`），列出记 Debug。

| 状态（打开方式子菜单） | 浅色 | 深色 |
|---|---|---|
| 默认 | 行 = 应用图标 + 名；行多（系统列表最多 20）超出可用高度时子菜单内滚（`max-h` = radix 可用高度 + `overflow-y-auto`，#33 L3）<!-- t33:state-default --> | 同浅色（系统图标自带深浅适配） |
| 悬停 / 聚焦 | 行 `--hover` 底；触发行展开期间保持 `--hover` | 同浅色 |
| 加载 | 3 行骨架（16 方块 + 条，A20），`role=status` 读「正在查找应用…」<!-- t33:state-loading -->；右键即预取，展开时多半已到 | 同浅色 |
| 空 | 一行禁用「未找到可用的应用」<!-- t33:state-empty --> | 同浅色 |
| 系统默认（#32） | 「其余」类的系统默认应用在第一行，名后 `--ink-3`「（默认）」（`ctx.openWithDefault`，名过长省略时标记不省略）；命令面板「打开方式」视图同行灰描述后同标 | 同浅色 |<!-- t32:default -->
| 错误 | 读取失败：一行 `--red-ink` 文案 + 右侧灰字「重试」（点即重读，菜单不关）；启动失败：菜单已关，走 toast（`errors.open_with_*`） | 同浅色 |
- **文件菜单（补设计，owner-followups-1015 #32，2026-10-21 负责人裁决「凡是显示一个有盘上路径的文件的表面，右键都给同一份文件菜单」）**：共用组件 `FileMenu.tsx`（`FileContextMenu` / `FileMenuItems` / `ProjectFileMenu`，目标计算 `fileMenuTarget.ts` `useProjectFileTarget`），文件树行同用。项序同文件树行：打开 · 插入到输入条 ·（分隔）复制路径（绝对）· 在访达中显示 · 打开方式 ▸；只出适用项——表面本没有打开动作就不给「打开」；不落盘（待恢复的产物）或在项目根外的绝对路径没有路径类项与「打开方式」；一项不剩不挂菜单（右键无反应）。产物登记路径是 `.hexagon/` 内相对，菜单一律用盘上路径 `.hexagon/<path>`（修复即文档：#29 / #31 的产物页签「复制路径」「打开方式」曾直接用登记路径，指到不存在的位置）。<!-- t32:table -->

| 入口 | 菜单项 | 备注 |
|---|---|---|
| 文件树行 D14 | 打开（仅文件）· 插入 · 复制路径 · 在访达中显示 · 打开方式（链接无） | #07 / #31，#32 改用共用组件 |
| 产物清单行 | 全套 | 待恢复行只给「打开」 |
| 画布空态最近产物 | 全套 | 同上 |
| 交付卡 C11 | 全套 | 无路径的卡不挂 |
| 工具调用文件 chip（C7） | 全套 | 根外绝对路径只给「打开」；点击 /「打开」= 仓库路径（fs_read / fs_write 等）开文件页签，只有产物写入（artifact_write）开产物页签——同执行卡卡头（#33 L4，原一律开 `art:`）<!-- t33:tool-chip --> |
| 消息里的 # 路径块 | 全套（目录块无「打开」） | 落点在路径块上时消息菜单整份换成文件菜单，不叠两层 |
| 消息附件 chip（`.hexagon/inbox/`） | 插入 · 复制路径 · 在访达中显示 · 打开方式 | 同上，换菜单；本表面无打开 |
| 执行卡卡头（fs_patch / fs_write / artifact_write） | 全套 | 文件写入开文件页签、产物写入开产物页签；无路径的卡不挂 |
| Agent 详情步骤路径链接 | 全套 | |
| 盖章卡阶段产物证据行 | 插入 · 复制路径 · 在访达中显示 · 打开方式 | 只有文件项，永无裁决项（禁区） |
| 产物页子头路径 / 文件页面包屑 | 插入 · 复制路径 · 在访达中显示 · 打开方式 | 此页即已打开，无「打开」 |
| 输入条附件 chip | 复制路径 · 在访达中显示 · 打开方式 | 已在输入条里，无「插入」；点缩略图 = 放大 |
| 启动页最近项目 E11 | 打开 · 打开方式（项目级） | 根只认 recents 记录；目录已删的行不挂；无路径类项 |
| 画布页签 B7 / 项目块 B1 | 见上第一批 / 打开方式 | 不变 |

不挂：输入条建议弹层（打字中的瞬时列表）、命令面板结果（自有「打开方式」视图）、恢复条 worktree 路径（项目根外）、设置·技能列表（项目外）。
- **待补（第二批）**：阶段行、设置列表行、代码块。
- **shadcn**：ContextMenu（radix），套 A16 样式。
- **出处**：无原型；负责人 2026-10-15 提出、2026-10-17 grilling 定稿。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 同 A16 | 同 A16 |
| 悬停 / 聚焦 | 行 `--hover` 底；roving 方向键 | 同浅色 |
| 禁用 | 行禁用，右侧写原因 | 同浅色 |
| 错误 | 动作失败走 toast（`toastError`），菜单已关 | 同浅色 |

### A17 模态 Dialog / AlertDialog

- **结构**：居中 `modal`，圆角 16，`--surface`，`--shadow-overlay`；遮罩 `--scrim`。头：28 图标块（`ic` 变体）+ 15/600 标题；正文 13 `--ink-2`；底栏右对齐「取消 Esc」+ 主按钮。破坏性确认默认聚焦「取消」。
- **变体**：确认层（feedback#confirm）· 广泛访问确认（composer#broad）· 托管开启说明（managed#enable，两列「系统可以 / 系统不会」）· 离开未保存（canvas#leave，三选一）· 图片放大（Dialog，不触发裁决快捷键）。
- **shadcn**：AlertDialog（确认类）/ Dialog（查看类）。
- **出处**：feedback#confirm、composer#broad、managed#enable、canvas#leave、decisions#design（放大对比）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构；打开时 jumpin，背景裁决快捷键被拦（modalScope） | 遮罩 `oklch(0% 0 0 / .5)` |
| 悬停 | 按钮各自悬停 | 同浅色 |
| 按下 | 按钮各自按下 | 同浅色 |
| 聚焦 | 焦点困在模态内；首焦 = 取消（破坏性/放权类）或主按钮（安全类，如全员休眠 ↵） | 同浅色 |
| 禁用 | 提交中所有按钮禁用，Esc 无效 | 同浅色 |
| 加载 | 主按钮环形加载，`aria-busy` | 同浅色 |
| 错误 | 底栏上方 `role="alert"` 红字写原因，模态不关 | 同浅色 |

### A18 Toast

- **结构**：38 高胶囊，padding 0 14 0 12，`--tooltip-bg` / `--tooltip-fg`，13px，`--shadow-lg`；前置 16 图标（circleCheck 绿 / undo / circleX 红）；可带一个文字动作（如「打开文件夹」「撤回」「从最近项目移除」）。
- **规则**：浮在输入条上方居中，约 3.5s 消失，悬停暂停计时；不抢焦点；只反馈负责人自己发起的操作结果。
- **shadcn**：Sonner。
- **出处**：feedback#toast。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构，jumpin 出现 | 更深底 |
| 悬停 | 暂停消失计时；动作文字下划线 | 同浅色 |
| 按下 | 动作按下 | 同浅色 |
| 聚焦 | 动作可 Tab 到（F6 跳到通知区），焦点环 | 同浅色 |
| 禁用 | 不适用 | 不适用 |
| 加载 | 不适用（进行中的事不用 toast） | 不适用 |
| 错误 | circleX 红图标 + 原因 + 补救动作；`role="alert"` | 同浅色 |

- **补设计（票 13）**：shadcn Sonner 只当计时与堆叠容器（unstyled），胶囊为 `ToastPill`（圆角 19px 组件常量：单行即胶囊，多行不再两侧半圆，2026-10-26）。底距 = 输入条与待决坞二者顶边之上 8px（出 toast 时量一次；无输入条时 72px）。同时多条时竖排展开（`expand`，同 feedback#toast），最多 3 条。原因码以等宽 12px、60% 不透明附在原因后「（worktree_binding_drift）」。撤销类（undo 图标）的动作用 `--accent-ink`，其余动作 60% 不透明、悬停 100% + 下划线。F6 = keymap `focusToasts`（可改绑）。成功 / 信息行 role=status，失败 role=alert。

### A19 空态 Empty

- **结构**：居中，padding 28 20；44×44 圆角 12 图标块（`--canvas` 底 + 内环 `--line`，`--ink-2` 图标）；14/600 标题；13 `--ink-3` 说明（最宽 280）；一个动作按钮（sm）。
- **规则**：说明为什么空 + 给一个动作（feedback#empty）。
- **shadcn**：Empty。
- **落点补齐（功能缺口 C3，2026-10-15）**：经验历史（sm，按所选列表写原因 +「刷新」）；设计方向无方案（sm，无动作：方案由设计角色交出，说明写「等它交」）；托管报告无决定（sm，无动作：说明写「现在不需要你做什么」，D9 错误行「还没有托管决定」改为这个空态的标题）；数据去向的模型请求 / MCP 服务行无接收方（行内 hint 保留，右侧加「添加模型服务」/「添加 MCP 服务」xs，跳设置对应分区）；上下文用量提示（浮层是 tooltip，不可放按钮）只补原因句「这个角色第一次请求模型后才有用量，在那之前不需要做什么」。
- **出处**：feedback#empty、workbench#fresh（首屏引导是空态的放大版）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 动作按钮悬停 | 同浅色 |
| 按下 | 动作按钮按下 | 同浅色 |
| 聚焦 | 动作按钮焦点环 | 同浅色 |
| 禁用 | 需先打开项目时动作改为「打开项目」，不禁用 | 同浅色 |
| 加载 | 不适用（加载用骨架，空态只在确认为空后出现） | 不适用 |
| 错误 | 不适用（加载失败用 C5，不伪装为空） | 不适用 |

- **补设计（票 13）**：小号 `size="sm"`（侧栏文件树、选择器等窄容器）：padding 16 12、32×32 圆角 9 图标块（16 图标）、13/600 标题、12.5 说明、动作 sm。共享件 `ui/src/components/ui/empty.tsx`；设置页 `settings/kit` 再导出同一件。

### A20 骨架 Skeleton

- **结构**：圆角 6 条块，`linear-gradient(90deg, var(--canvas), var(--hover-2), var(--canvas))` 200% 宽，1.4s 扫过。
- **shadcn**：Skeleton。
- **出处**：feedback#loading（时间线首屏 / 补载更早内容）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 不适用 | 不适用 |
| 按下 | 不适用 | 不适用 |
| 聚焦 | 不适用（容器 `aria-busy="true"`） | 不适用 |
| 禁用 | 不适用 | 不适用 |
| 加载 | 本身即加载；减少动效时静止为 `--canvas` | 同浅色 |
| 错误 | 替换为 C5 行内错误「更早的内容加载失败 · 重试」 | 同浅色 |

- **补设计（票 13）**：共享件 `Skeleton`（条块，默认 10 高）与 `SkeletonRows`（时间线形：30 圆角 9 头像块 + 40% / 90% / 70% 三条，行距 10）；设置列表骨架 = 30 高条块。

### A21 表格 Table / Data Table

- **结构**：卡片内全宽表，13px；表头 12/500 `--ink-3`，padding 9 12，底线 `--line`；行 padding 10 12，行线 `--line-soft`，末行无线；角色列 = 18 头像 + 名；状态列用 A4；末列行内动作（ghost xs）。表头上方工具行：筛选输入（A9 带 filter 图标）。
- **shadcn**：Table + Data Table（TanStack）+ Badge。
- **出处**：settings#perms（已记住的规则）、settings#logs（诊断日志）、settings#models（槽位绑定）、workbench#resize（尺寸表）、index#coverage。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 行 `--hover` 底 | 同浅色 |
| 按下 | 可展开行（日志）按下 | 同浅色 |
| 聚焦 | 行可聚焦时焦点环内缩 | 同浅色 |
| 禁用 | 已撤销行 opacity .6 + 「已撤销」neutral chip，动作移除 | 同浅色 |
| 加载 | 5 行骨架 | 同浅色 |
| 错误 | 表体换 C5 行内错误 + 重试；空结果用 A19 | 同浅色 |

### A22 页签 Tabs

- **结构**：`cv-tab` 30 高，padding 0 8 0 10，圆角 `--r-sm`，12.5px `--ink-2`；图标 + 名 + 关闭 ×（opacity .5）。当前 `--hover-2` 底 `--ink` 500。卡片内页签（Agent 详情「活动/职责/用量」、提示词「原文/参考译文」）用 A7 分段控件形态。
- **shadcn**：Tabs。
- **出处**：canvas#artifact、canvas#file、canvas#agent、settings#logs。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 非当前 `--hover` 底；× opacity 1 | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 焦点环；←→ 切换，⌘W 关当前 | 同浅色 |
| 禁用 | 不适用（不可用的页签不渲染） | 不适用 |
| 加载 | 页签名前置 `.ring` xs | 同浅色 |
| 错误 | 未保存：名后 7px orange 点（`.dot.warn`）；读取失败：名后 err 点 | 同浅色 |

- **溢出（2026-10-17 负责人裁决，followups 第 3 项；owner-followups-1015 #06 已落地）**：页签先压到最小宽 96（名省略，title 全名）→ 仍放不下则页签列横向滚动，激活页签自动滚入视区，竖向滚轮转横向；页签栏右侧常驻「⌄ 全部页签」ibtn → A16 菜单列全部页签（当前 ✓，>10 条顶部出搜索）；固定页签（对话 / 产物 / 项目文件）钉左不参与滚动；新键位 `nextTab` `mod+shift+]` / `prevTab` `mod+shift+[`；配合 A16b「关闭其他 / 关闭右侧」。
  - **落地细节（补设计，#06）**：滚动区隐藏滚动条（48 高栏内滚动条会压住页签下沿；入口改由滚轮、激活自动入视与「全部页签」承担）。「全部页签」ibtn sm（chevron-down，tooltip「全部页签」）放在全宽状态槽之后、「展开到全宽 / 与对话并排」之前，无页签时不渲染；菜单宽 280，行 = 页签图标 + 名（title 全路径）+ 当前 ✓（A16 radio 行），列表区最高 min(360, 60vh) 内滚；搜索框为 A9 Field（search 前置图标，打开即聚焦，按名 / 路径子串过滤，无匹配一行 13 ink-3「没有匹配的页签」）；底部 A16 提示行「⌘⇧[ 上一个 · ⌘⇧] 下一个」（读当前绑定）。可见顺序 = 固定页签在前、其余按打开顺序，「关闭右侧」、上 / 下一个页签（首尾循环）、菜单列表都按这一顺序。

### A23 日期区间 Calendar

- **结构**：触发钮（A1 sm，calendar 图标 + 「近 30 天 ▾」；票 12 按原型 usage#detail 由 xs 改 sm，与同排 A7 / IconButton 等高）→ 弹层左预设 2×4 网格（A1 quiet 形）、右月历；格 32×32 圆角 8；周标题 11.5 ink-3；区间内 `--accent-tint` 直角；起止 `--accent-strong` 白字（票 09）、外侧圆角 8；他月 ink-3 .5；底部区间文字 + 「应用」primary。
- **shadcn**：Popover + Calendar（mode range，react-day-picker）。
- **行为**（票 12）：预设即点即生效并关闭；月历起止都选了才可「应用」；日历格的年月日当作 UTC 日期串（与后端分桶同口径）。
- **出处**：usage#range、usage#detail。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 日期格 `--hover` 底 | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 格焦点环；方向键移日，PgUp/PgDn 换月 | 同浅色 |
| 禁用 | 今天之后的日期禁用 | 同浅色 |
| 加载 | 不适用（本地组件） | 不适用 |
| 错误 | 起止颠倒自动纠正（沿用现有行为），不报错 | 同浅色 |

---

## B. 外壳

### B1 左侧栏 Sidebar

- **结构**（自上而下）：窗口拖拽栏 44（只放红绿灯；侧栏开关已移到头部 B5 左端（2026-10-14 负责人裁决：修原型 bug——原侧栏开关在侧栏顶栏，收起为图标列 / 专注模式后按钮随侧栏消失只能靠键盘恢复；改为开关常驻头部两端、左右镜像，图标表状态））→ 项目块 `proj`（hexmark + 名 13.5/600 + 流程包副标 11.5 ink-3 + ▾，打开项目菜单）→ 导航 `nav`（搜索与命令 ⌘K / 待决 + 橙徽标 / 产物 + 计数 / 项目文件）→ 滚动区：分组「流程」（▾ 标题 + 查看流程 ibtn）阶段列表 B2 → 分组「团队」（+ 添加角色）成员行 B3 → 底部 `side-foot`（负责人头像 + 名 + 用量入口 B4 + 设置 ibtn「设置 ⌘,」）。
- **宽度**：默认 252；收起为图标列 56（workbench#collapsed）：hexmark、搜索、待决（红点）、产物、文件、团队头像列、设置；悬停出 tooltip（带键位）。
- **导航项**：32 高，padding 0 8，圆角 8，13px `--ink-2`，图标 16，右侧 kbd / 计数 / 徽标（18 高橙底白字 11/600）。
- **shadcn**：Sidebar（`collapsible="icon"`）+ SidebarGroup / SidebarMenu / SidebarMenuBadge。
- **出处**：workbench#running、workbench#collapsed、workbench#resize、index#ia。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | `--app-side` 底，右边线 `--line` | 同浅色 |
| 悬停 | 导航项 / 项目块 / 成员行 `--hover` 底，文字 `--ink` | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 焦点环；整栏为 `nav` landmark，方向键在项间移动 | 同浅色 |
| 禁用 | 无项目时不渲染侧栏（启动页） | 同浅色 |
| 加载 | 团队、阶段首次加载各 3 行骨架 | 同浅色 |
| 错误 | 待决徽标数据失败时不显示数字，侧栏底出 C5 小行「状态读取失败 · 重试」（补设计） | 同浅色 |

当前项（`.on`）：`--hover-2` 底、`--ink`、500。

### B2 阶段列表 StageList

- **结构**：每行 28 高，16px 圆点（环 2px 内环；active 中心 6px 脉冲点）+ 名 13px + 右侧 meta 11.5 ink-3；行间 2px 竖连线（左 7，中心对准圆心）。尺寸与描边一律整数像素（owner-followups-1015 #02，2026-10-15 负责人：深浅两套下圆圈粗细不匀）：原型的 15px 圆点 + 1.5px 环 + 1.5px 连线（左 6.5）在 DPR1 落成「整像素 + 半透明像素」、奇数圆点在 28 高行内居中又落半像素，沿圆周时粗时细。实测（Chromium，真页面深浅两套，沿圆周每 3° 径向积分描边覆盖量）相对极差 DPR1 ≈ 25% → 18%、DPR2 ≈ 14% → 9%，贴近 SVG 抗锯齿底噪（13% / 9%）。被否决：15/1、14/1（同为整数但比原型细一档，1px 环 DPR1 极差反更大 ≈ 35%）；用 border 画环（Chromium 把 1.5px border 下取整为 1px）。`Sidebar.test` 守整数像素与连线居中。
- **状态**（领域态 → 外观）：done = 绿实心 + 白勾、连线绿 · active = 橙环 + 中心 6px 橙脉冲点（#02 起偶数，16px 圆内居中落整数）、文字 `--ink` 500、meta「进行中」· waiting_stamp（stamp）= 橙环 + 橙 stamp 图标 · interrupted = 橙环 + alert 图标 · rejected = 红环 + x · skipped / pending = 空心 `--line-strong` 环。圆点内图标一律 10px（done 勾同档；owner-followups-1015 #30 第 2 项，2026-10-20 负责人裁决）：曾是 9px，(16 − 9) / 2 = 3.5 落半像素，DPR1 下字形偏半格、比 2× 糊。实测（Chromium 真页面，深浅 × 1×/2×）：图标盒相对圆点 3.5 → 3（整数），横向墨迹质心偏差 ≤0.03px，1× 与 2× 一致；纵向约 −0.5px 是 stamp / alert 字形自身重心，不随像素网格变。被否决：保留 9px 加 translate 微调（逐图标配偏移，2× 下反偏）。`Sidebar.test` 守「图标与圆点同奇偶」。
- **只读**（ADR 0069）：不提供退回、跳过、盖章按钮；「查看流程」打开只读流程。
- **shadcn**：自绘（Sidebar 内）。
- **出处**：workbench#running、workbench#return、workbench#fresh。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见状态 | 圆点内底 `--app-side` |
| 悬停 | 整行 tooltip 显示阶段名 + 状态全称 + 产物数 | 同浅色 |
| 按下 | 不适用（行不可点；跳转用节点轨） | 不适用 |
| 聚焦 | 不适用（列表为只读 `list`，读屏可逐项读） | 不适用 |
| 禁用 | skipped 行文字 `--ink-3` | 同浅色 |
| 加载 | 3 行骨架 | 同浅色 |
| 错误 | 空列表：「还没有流程阶段」ink-3（`side.noStages`） | 同浅色 |

### B3 团队成员行 MemberRow

- **结构**：34 高，24 头像（含状态点）+ 名 13px + 右侧状态：工作中 = 像素格；休眠 = 「休眠」11 ink-3，只头像半透明去饱和，名字仍 `--ink`（2026-10-18 票 09 撤整行 opacity .5，foundations「对比度」）。点击在画布打开该 Agent（D16）。
- **shadcn**：SidebarMenuButton。
- **出处**：workbench#running、canvas#agent。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | `--hover` 底；HoverCard 名片（角色、模型、上级；补设计 gap B6：宽 260、padding 10 12；头 24 头像 + 13/600 角色 + 右侧 11 ink-3 状态「工作中 / 在岗 / 休眠」；下为 12 号两列 `dl`：模型（`TeamRow.model`，缺省回落槽位名）、上级（`TeamRow.superior`，无则「无（直接向你汇报）」）、职责（`TeamRow.duty`，ink-2，无则整行省略）） | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 焦点环；同时打开 HoverCard 名片（键盘可读） | 同浅色 |
| 禁用 | 休眠：头像 opacity .5 + 去饱和，文字不变淡（仍可点开，不算禁用控件） | 同浅色 |
| 加载 | 工作中像素格 | 同浅色 |
| 错误 | 回合失败未恢复：右侧 err 点 + tooltip「上次请求失败」 | 同浅色 |

当前在画布打开的成员：`--hover-2` 底。

### B4 用量入口 UsageButton 与触顶横幅 CapBanner

- **结构**：`ubtn` 26 高、圆角 8、chart-column 图标 14 + 文字 11.5/500 等宽。三档：ok（只图标，`--ink-2`）· warn ≥80%（`--orange-tint` 底橙字「86%」）· cap 100%（`--red-tint` 底红字「上限」，正文字体 600）。可读名「用量 39%」「已达用量上限」，title「本月 ¥38.6 / ¥100」。
- **点击**：弹出用量卡（Popover，D20）。
- **触顶横幅** `capbar`：输入条正上方，最宽 720，圆角 12，`--red-tint` 底红字 13px；alert 图标 + 「已达本月用量上限 ¥100 · 新的模型请求会被拒绝，进行中的回合会收尾」+ 「查看用量」「提高上限」xs 按钮。
- **规则**：形状 + 文字升级，不只靠颜色；圆环只留给上下文仪表。
- **shadcn**：Button ghost + Popover；横幅 Alert。
- **出处**：usage#quick、index#ia、workbench#running。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见三档 | 同浅色（tint 为 14% 叠加） |
| 悬停 | ok 档 `--hover` 底 `--ink`；warn/cap 保持语义底 | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 焦点环 | 同浅色 |
| 禁用 | 无项目时不渲染 | 同浅色 |
| 加载 | 首次读取前只显示图标 | 同浅色 |
| 错误 | 读取失败：只图标，title「用量读取失败」；不显示过期百分比 | 同浅色 |

### B5 头部 Header

- **结构**：48 高，padding 0 12 0 16，底线 `--line-soft`，整条为窗口拖拽区（`data-tauri-drag-region`）。左：**侧栏开关** ibtn（`toggleSidebar`；侧栏展开时图标 `sidebarOpen` 左窗格实心、aria-expanded=true、tooltip「收起侧栏 ⌘B」；图标列 / 隐藏时图标 `sidebar` 只剩分隔线、aria-expanded=false、tooltip「展开侧栏 ⌘B」；专注模式下点击等同 ⌘.，tooltip「退出专注模式 ⌘.」；侧栏完全隐藏时头部最左补红绿灯让位，macOS 左内边距同票 02）（2026-10-14 负责人裁决：修原型 bug——原侧栏开关在侧栏顶栏，收起为图标列 / 专注模式后按钮随侧栏消失只能靠键盘恢复；改为开关常驻头部两端、左右镜像，图标表状态） → crumb（当前阶段名 13/600 + 阶段 chip warn「阶段 4 / 6」）；可插入控制状态（D19「QA 正在控制浏览器」+ 暂停电脑操作 danger xs）与托管胶囊（D7）；右：「屏幕」ghost xs（Agent Screen）· 画布开关 ibtn（`toggleCanvas`；关时图标 `panel` 只剩分隔线、tooltip「打开画布 ⌥⌘B」；开时图标 `panelOpen` 右窗格实心、aria-expanded=true、tooltip「关闭画布 ⌥⌘B」；与左端侧栏开关镜像）· 更多 ibtn（⋯ 菜单：全员休眠、导出轨迹、查看流程）。
- **⋯ 菜单补「稍后继续…」（补设计，owner-followups-1015 #11，C12a）**：「查看流程」之后一行，clock 图标 + 「稍后继续…」（`session.scheduleLater`），右侧灰描述写 `sessionScheduleOnce` 当前绑定；做不了时禁用、灰描述写原因（见 C12a 胶囊落地细节）。选中打开挂在会话状态槽上的时间弹层（`[data-header-later]`）。依据：会话卡收成胶囊后运行健康时看不见，预约入口不能跟着消失。
- **⋯ 菜单补两项（补设计，票 02）**：分隔线下加「值守 / 值守中」（A16 高行，灰描述写「失焦 60 秒自动值守，回焦自动归来」）与沙箱状态脚注（A16 底部 11.5 ink-3，shield 图标 +「沙箱 / 无沙箱 · 说明」，只读）。依据：旧顶栏的值守 chip（方向卡 1，票 16）与沙箱徽标（票 06）在 ADR 0088 去向表里没有落点，撤顶栏后不能丢。
- **shadcn**：自绘 + DropdownMenu。
- **出处**：workbench#running、managed#running、control#screen、index#ia。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 透明底（落在 `--app-main`） | 同浅色 |
| 悬停 | 子控件各自悬停；空白处仍可拖窗 | 同浅色 |
| 按下 | 子控件按下 | 同浅色 |
| 聚焦 | 子控件焦点环 | 同浅色 |
| 禁用 | 无 Agent Screen 目标时「屏幕」按钮不渲染 | 同浅色 |
| 加载 | 阶段未知时 crumb 显示项目名，无 chip | 同浅色 |
| 错误 | 不适用（状态错误由侧栏 / 时间线承载） | 不适用 |

### B6 窗口与主区 Main

- **结构**：主区 `--app-main` 底，纵向：头部 B5 → 对话流 `thread`（顶部 24px 渐隐 `fade-top`，从 `--app-main` 到透明）→ 坞 / 横幅 / 托管细条 → 输入条（D1）。对话列 `col-w` 最宽 720、padding 0 24。 会话卡（C12a）自 owner-followups-1015 #11 起收为头部「会话」胶囊，不再钉在对话列顶部（曾把钉顶归来摘要压到约 170px）。
- **用量详情视图头（补设计，票 03）**：用量详情占满主区时（interaction §10）主区换成 48 高视图头：左「返回对话」Button ghost xs（arrow-left）+ crumb「用量详情」13/600 + 项目名 13 ink-3；整条为窗口拖拽区。粒度 / 时间范围 / 刷新控件在票 12 搬进这条头（usage#detail）。依据：原型 usage#detail 没有回到对话的入口，⌘N 之外需要一个可点的出口。
- **出处**：workbench#running、workbench#fresh。
- 状态矩阵同 A8 card 的「纯展示」行（非交互容器）：默认见结构；悬停 / 按下 / 聚焦 / 禁用 不适用（容器不交互）；加载 = 时间线骨架；错误 = C5 整页故障（feedback#errors）。深色主区底为 `--canvas`。

### B7 画布 Canvas

- **结构**：右侧面板，默认宽 46%，左边线 `--line`，底 `--app-main`（深色 `--page`）。页签栏 48 高（A22 页签列 + 右侧「展开到全宽」expand ibtn sm / 全宽时「与对话并排」columns ibtn sm + 「关闭画布」x ibtn sm）。正文 `cv-body`；子头 `cv-sub`（padding 10 14，底线 `--line-soft`：文件图标 + 路径 13/500 + 元信息 12 ink-3 + 右侧 A7 视图切换 + 动作）。
- **页签种类**：产物（D13）· 文件（D14）· Agent（D16）· diff · 用量不进画布（用量详情占主区，见 interaction §10）。
- **全宽**：画布占满主区，页签列最左出固定「对话」页签（message 图标），点它回到并排。
- **清单页签（补设计，票 03）**：侧栏「产物」「项目文件」各对应一个固定 id 的页签（`artifacts` / `files`，layers / folder 图标，名取侧栏文案）。产物清单页签装旧产物交接清单；项目文件页签与所有文件页签共用编辑器左侧 210 宽的文件树（canvas#file），没有选中文件时右侧写「从左侧文件树选择文件」13 ink-3。依据：interaction §6「侧栏『产物』/『项目文件』→ 画布对应页签」，原型只画了文件页签，没有画「还没选文件」与产物清单两种状态。
- **全宽状态槽（补设计，票 09）**：全宽时头部 B5 随对话让出主区，页签栏右侧（「与对话并排」前）挂 D19 控制状态 chip、托管胶囊与会话胶囊（C12a，owner-followups-1015 #11），复用同一组件；并排 / Sheet 时不挂（仍在头部）。同一时刻只挂一份——托管胶囊注册全局暂停 / 关闭键，挂两份会一键执行两次。依据：负责人在任何主区视图都要能看见 Agent 正在操控电脑、托管开着（协调裁决，票 03 偏差 4）。
- **Sheet（补设计，票 03）**：窗口过窄（interaction §1 让位最后一步）时画布绝对定位贴主区右缘、全高，左边线 `--line` + `--shadow-overlay`，宽同并排宽（不超过可用宽），不渲染分割线；页签栏、内容同并排。不加遮罩——对话仍可读可滚。
- **shadcn**：Resizable Panel + Tabs。
- **出处**：canvas#artifact、canvas#file、canvas#agent、workbench#resize。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 底 `--page` |
| 悬停 | 页签与按钮各自悬停 | 同浅色 |
| 按下 | 同上 | 同浅色 |
| 聚焦 | ⌥⌘B 打开时焦点进当前页签；关闭时回到触发处 | 同浅色 |
| 禁用 | 窗口过窄时画布改为浮在对话上的 Sheet（interaction §1） | 同浅色 |
| 加载 | 正文骨架 | 同浅色 |
| 错误 | 正文 C5 错误 + 重试；页签名后 err 点 | 同浅色 |

### B8 分割线 ResizeHandle

- **结构**：宽 0 的定位容器；可见线 1px `--line`；命中区 9px（左右各 4）；握柄 4×40 圆角 4 `--ink-3`，悬停 150ms 后淡入，跟随指针高度；提示 `rz-tip`（`--tooltip-bg`，圆角 10，13px：标题 + 键位 12 等宽 .55，副行「拖动以调整大小」12 .65）；拖动宽度标签 `rz-badge`（`--accent-strong` 底白字（票 09） 11/500 等宽，圆角 6，top 10）。
- **shadcn**：Resizable 的 ResizableHandle（自绘握柄 + Tooltip）。
- **出处**：workbench#resize。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 1px `--line` | 同浅色 |
| 悬停 | 线转 `--line-strong`；150ms 后握柄 + 提示出现 | 同浅色 |
| 按下 | 拖动中：线 2px `--accent`、握柄 `--accent`、宽度标签实时；文字不可选、iframe 不吃事件 | 同浅色 |
| 聚焦 | 线 2px `--accent`，握柄可见；`role="separator"` 读宽度 | 同浅色 |
| 禁用 | 侧栏收起为图标列时侧栏分割线只响应单击（展开） | 同浅色 |
| 加载 | 不适用 | 不适用 |
| 错误 | 触到上下限：线 `--orange`（`.rz.limit`）+ 轻阻尼；进入吸附区提示改「松开以收起侧栏 / 关闭画布」 | 同浅色 |

---

## C. 对话

### C1 消息 Message（Agent）

- **结构**：`msg` flex，gap 12，padding 10 0；30 头像（`md`）+ 主体：头行 `who`（名 13/600 + 模型 · 时间 11.5 ink-3）→ 正文 14/1.6（Markdown；行内 code 12.5 等宽 `--canvas` 底圆角 5；段距 6；列表左缩 18）。Agent 回复**不加气泡**（Claude 式）。
- **点名**：正文里 @角色 用 `mention`（`--accent-ink` 500）。
- **流式**：生成中末块尾端光标（沿用 LiveReply），等网时角标换 C10。
- **模型（补设计，gap B2 2026-10-15）**：头行的模型取 `TeamRow.model`——该成员**现在**绑定的模型展示名（目录有展示名用展示名，否则模型 id），不是这条消息当时用的模型（core 不按消息记模型）。解析不到时省略，只剩时间；进行中回复的头行同样显示模型（`名 · 模型` + 状态胶囊）。
- **模型（gap B9 2026-10-15 改写）**：已落库的 Agent 回复头行取 `MessageRow.model`——发这条消息时实际用的模型 id（`data-msg-model=recorded`），换模型后旧消息不改写；没有记录（迁移前旧消息、脚本供应商）时回退 `TeamRow.model` 并写「模型（当前）」（`data-msg-model=current`，title 说明「没有记录当时的模型」）。进行中回复仍取 `TeamRow.model`（正在用的就是当前模型）。
- **模型展示名（gap B11 2026-10-15）**：`MessageRow.model` 记的是模型 id，头行读时按服务商目录（`list_providers`）映射成展示名，与 `TeamRow.model` 同一回退——目录有非空展示名用展示名，没有就显示 id。消息不记服务商：同一 id 出现在多个服务商时先看启用的、再看停用的，取第一个有展示名的。映射后悬停显示原 id（`title`）。
- **搜索来源（补设计，R04 / S4、ADR 0094–0095）**：Agent 正文下方按原回答块顺序排来源列表。每项显示供应商标题，缺标题时用 URL；无可验证位置时不标正文偏移。结构失效或未支持时显示「无法映射来源」。无引用时无列表。深浅色同用 ink-2，链接用现有下划线与 hx-focus 焦点环；Tab 顺序随列表，Enter 打开 HTTP(S) 链接。「打开搜索来源」提示显示当前绑定，仅对聚焦链接生效。其他地址为纯文本，不加载预览。
- **未完成**：中断的半截回复头行加 neutral chip「未完成」，新尝试另起一段（feedback#model-recovery ④）。
- **画师消息（补设计，owner-followups-1015 #19，依据 CONTEXT.md「画师」2026-10-17 负责人裁决）**：隐藏角色「画师」的发言，同 C1 结构（`tl-msg`、30 头像、头行名 + 时间），`[data-artist-notice=unconfigured|unsupported]`。名取 core 事件 `payload.speaker`；头像为 A13 首字色块（画师不在团队里，头像**不可点**、不开 Agent 详情）；头行无模型段（这句是工作台文案，不是模型回复）。正文一句（`artist.unconfigured` / `artist.unsupported`，后者点名已绑模型），下方 8px 一颗 A1 default xs「去设置绑定出图模型」（`artist.bindImageModel`）→ 设置 › 模型服务并聚焦出图槽（E3）。不是待决卡：不进待决坞、不吃裁决键；不折进系统事件组（C4）。状态矩阵同 C1；悬停不出复制。**变体：写不出出图提示词（#28）**：同结构，`[data-artist-notice=prompt_no_model|prompt_failed]`。`prompt_no_model`（core `reason=chat_model_missing`）正文 `artist.promptNoModel`，按钮「去设置绑定对话模型」（`artist.bindChatModel`）→ 设置 › 模型服务并聚焦画师的主对话槽（payload `slot`）；`prompt_budget`（core `reason=budget_exhausted`，owner-followups-1015 #30 第 4 项，2026-10-20 负责人裁决）正文 `artist.promptBudget`——说明项目用量已到上限、没写提示词也没发出图，在设置 › 用量提高或取消上限后再召唤（上限是项目累计用量硬闸 `usage::enforce_cap`，不改上限再问也被拦，所以**不**提示「再问一次」），按钮「打开用量设置」（`artist.openUsage`）→ 设置 › 用量（`usageEntry.openUsageSettings`）；`prompt_failed`（其余 reason：chat_model_failed / invalid_prompts）正文 `artist.promptFailed`、**无按钮**（没有可去的设置，再召唤即重试）。
- **头像提案卡（补设计，owner-followups-1015 #20，依据 CONTEXT.md「画师」2026-10-17 负责人裁决）**：出图槽已绑且支持时画师的发言。C1 头行（画师名 + 时间，头像同画师消息、不可点）下接一张 D12 形独立卡 `.dc`（`[data-artist-proposal=<提案 id>]`）：头 info 图标块 palette +「头像提案」（`artist.proposalTitle`）+ 副行「N 个角色 · 风格原话」（`artist.proposalSub`）；正文为头像格网格（`repeat(auto-fill, minmax(132px, 1fr))`，gap 12），每格 `.artist-cell[data-role]` = 方形缩略（圆角 `--r-card`，1px `--line` 内环）+ 角色名 13/500 + 两颗 A1 ghost sm「换一张」（`artist.redraw`，重画中该钮环形加载、其余钮禁用）/「跳过」（`artist.skip`，`aria-pressed`，再点「取消跳过」`artist.unskip`；跳过格缩略 .45 不透明、`[data-skipped]`）。出图失败格：缩略位 `--hover` 底 + image 图标 +「这张没有生成出来」（`artist.failed`），「跳过」禁用、「换一张」可用。网格下 `<details>`「出图提示词」（`artist.prompts`，默认收起）逐角色列提示词（#28 起提示词由画师的主对话模型撰写，模型原文照显、不翻译）。底栏左 12 ink-3「应用后按角色替换头像…」（`artist.applyNote`）+ 右 primary「全部应用」（`artist.applyAll`；只发有图且未跳过的格，零格时禁用）；应用后底栏左改「已应用到 N 个角色」（`artist.applied`）、各已应用格左上 info chip「已应用」（`artist.appliedChip`），按钮全撤。应用 = 按角色写头像（E4 角色层，走票 17 写入路径），之后重拉团队。**不是待决卡**：不进待决坞、托管不处理、不吃裁决键（不注册 keymap 动作、按钮不显示键位）；不折进系统事件组（C4）。错误：卡内红字（`errors.artist_proposal_missing` / `errors.artist_role_not_in_proposal` / `errors.image_generation_failed`）。加载：正文一行「正在读取提案…」（`artist.loading`）。悬停：格 `--hover` 底。
- **shadcn**：Message / MessageGroup。
- **出处**：workbench#running、workbench#rail、feedback#model-recovery。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 头行右侧出复制 ibtn sm（补设计，沿用 CodeBlock 复制形制） | 同浅色 |
| 按下 | 复制按下 | 同浅色 |
| 聚焦 | 被节点轨 / 回到底部跳转命中时整行闪烁一次（flash） | 同浅色 |
| 禁用 | 不适用 | 不适用 |
| 加载 | 首 token 前：C9 等待位 | 同浅色 |
| 错误 | 回合失败：正文下方 C5 行 + 模型恢复项（D11） | 同浅色 |

### C2 负责人消息 OwnerBubble

- **结构**：右对齐 `me`，气泡最宽 78%，padding 9 14，圆角 18，`--bubble` 底，14/1.55。点名与路径为原子块 C3。附件 / 网页引用缩略在气泡上方（D3 只读形）。
- **shadcn**：Bubble。
- **出处**：workbench#running、workbench#rail。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | `--canvas` 底 | `--surface` 底 |
| 悬停 | 左侧出复制 ibtn sm | 同浅色 |
| 按下 | 复制按下 | 同浅色 |
| 聚焦 | 跳转命中时闪烁 | 同浅色 |
| 禁用 | 不适用 | 不适用 |
| 加载 | 发送中气泡 opacity .6，右下 `.ring` xs（补设计） | 同浅色 |
| 错误 | 发送失败：气泡下方 12px 红字「没有发出 · 重试」，草稿退回输入条（不钉底，沿用现有） | 同浅色 |

### C3 原子块 Atom

- **结构**：21 高，padding 0 6，圆角 6，12.5/500，竖向偏移 1px。点名 `atom.m`：`--accent-tint` 底 `--accent-ink` 字。路径 `atom.p`：`--violet-tint` 底 `--violet` 字、等宽 12/400。退格一次删整块（沿用 composerAtoms）。
- **出处**：workbench#running、composer#mention、composer#path。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 时间线内路径块可点（打开文件），下划线；输入条内不适用 | 同浅色 |
| 按下 | 可点时按下 | 同浅色 |
| 聚焦 | 输入条内光标落在块后时整块 `--hover-2` 外环提示「再按退格删除」（补设计） | 同浅色 |
| 禁用 | 点名已休眠角色：仍是块，tooltip「休眠，发送后唤醒」 | 同浅色 |
| 加载 | 不适用 | 不适用 |
| 错误 | 路径不存在：A5 同款删除线 | 同浅色 |

### C4 标记 Marker（阶段分隔与系统注记）

- **阶段头** `stagehead`：padding 22 0 10；26 方块（圆角 8，`--orange-tint` 底橙 stamp 图标）+ 名 13/600 + chip（产物数 / 「已盖章」）+ 右侧 1px `--line` 延伸线。
- **系统行** `sys`：12px ink-3，两侧 1px `--line` 线居中（`left` 变体只右线）；文案用事件定名（`sys.<kind>` / `ev.<kind>`）。高风险子类（`SYS_HIGH_RISK`）文字 `--red`。
- **项目外读取与附件降级行（补设计，2026-10-26 负责人裁决，ADR 0103）**：`outside_read` 用普通系统行，文案「{tool} 读取了项目外的 {path}」（`sys.outside_read`，路径原样写绝对路径，超长时行尾省略，title 给全文），不出待决卡、不标红。`attachments_degraded` 按 `reason` 分两句：`no_vision` 沿用现文案（`sys.attachments_degraded`），`request_limit`「{count} 张图超过单次请求上限，已改为路径」（`sys.attachments_degraded_request_limit`）。
- **shadcn**：Marker（separator 变体）/ Separator。
- **出处**：workbench#running、workbench#collapsed、managed#running。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 不适用（注记不可点；产物数 chip 不可点） | 不适用 |
| 按下 | 不适用 | 不适用 |
| 聚焦 | 节点轨跳到阶段时闪烁 | 同浅色 |
| 禁用 | 不适用 | 不适用 |
| 加载 | 不适用 | 不适用 |
| 错误 | 高风险系统行红字 | 同浅色 |

### C5 行内错误 InlineError

- **结构**：一行或一块：circleX 16 红 + 标题 13/500「<什么>失败：<原因>（<码>）」+ 等宽元信息 12 ink-3 + 说明 12.5 ink-2「这次请求没有执行任何工具…」+ 补救按钮（只给有对应补救页面的按钮；临时性错误给「重试」）。块形用 `--red-tint` 底圆角 10 padding 10 12；行形无底。
- **出处**：feedback#errors、feedback#loading（「更早的内容加载失败 · 重试」）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构；`role="alert"` | tint 为 14% 叠加 |
| 悬停 | 按钮悬停 | 同浅色 |
| 按下 | 按钮按下 | 同浅色 |
| 聚焦 | 按钮焦点环 | 同浅色 |
| 禁用 | 补救不可用时不渲染按钮，只写原因 | 同浅色 |
| 加载 | 重试中：按钮环形加载，标题保留 | 同浅色 |
| 错误 | 本身即错误态 | 同浅色 |

- **补设计（票 13）**：行形 = 时间线系统行形制：居中 12.5 ink-3「<什么>失败 · 重试」，两侧 1px `--line` 细线延伸到列宽，「重试」`--accent-ink` 文字钮（tooltip 带 `timelineRetry` 绑定）。块形只有标题时补救按钮跟在标题行尾；有说明时另起一行（补救左、重试右）。共享件 `ui/src/components/ui/inline-error.tsx`。

### C6 思考 Thinking

- **结构**：`think` 折叠头：sparkle 14 + 「思考 6 秒」13 ink-2 + ▾；展开后左 1.5px `--line` 竖线 `trace`，padding-left 16，步骤行 13px（✓ green 图标 + 文字）。执行计划（agent_plan）同形。
- **shadcn**：Collapsible。
- **出处**：workbench#running。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 收起 | 同浅色 |
| 悬停 | 头文字转 `--ink` | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 焦点环；↵ / 空格展开 | 同浅色 |
| 禁用 | 不适用 | 不适用 |
| 加载 | 思考中：头文字 shimmer + 计时 | 同浅色 |
| 错误 | 不适用（思考失败归属回合失败 C1） | 不适用 |

### C7 工具组 ToolGroup

- **结构**：汇总行 `sum`（▾ + 「5 次工具调用，1 条消息」12.5 ink-2）→ 工具行 `trow` 28 高：14 图标 ink-2 + 动作名 13/500 + 参数 A5 + 右侧状态（✓ + 耗时 / 「3 处」/ `.ring`）11.5 ink-3 → 文件 chip 行 `files`（gap 6，「+2 more」）。读类工具 = 一行 chip；写/执行类升格 C8（三级密度）。`host_fs_trash` 行用 trash 图标，参数显示原路径。
- **shadcn**：Collapsible。
- **出处**：workbench#running。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 已收束回合默认收起为汇总行；在途回合展开 | 同浅色 |
| 悬停 | 行 `--hover` 底（圆角 6） | 同浅色 |
| 按下 | 行按下，点开看入参 / 结果明细 | 同浅色 |
| 聚焦 | 焦点环 | 同浅色 |
| 禁用 | 不适用 | 不适用 |
| 加载 | 无结果：右侧 `.ring`；裁决已保存：「已批准 · 排队中 → 执行中」（decisions#cards notes） | 同浅色 |
| 错误 | 结果失败：右侧 circleX 红 + 「失败」；被拒：neutral「已拒绝」 | 同浅色 |

### C8 执行卡 ExecCard

- **结构**：card 外壳，圆角 10；头 38 高（padding 0 10 0 12）：图标 + 动作名 13/500 + 参数 chip + 结果 chip（✓「退出 0」/ 红「退出 1」/ `+N −N`）+ 复制 ibtn sm + ▾；正文 `exec-b`：`--inset` 底，上线 `--line-soft`，padding 10 12，12/1.65 等宽 ink-2；命令行 `--ink` 前缀「$ 」ink-3。diff 变体用 D15 行着色。
- **shadcn**：Collapsible + Card。
- **出处**：workbench#running。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 收起为一行（与 chip 同密度） | 正文 `--inset` 暗底 |
| 悬停 | 头 `--hover` 底 | 同浅色 |
| 按下 | 头按下 | 同浅色 |
| 聚焦 | 焦点环（卡圆角） | 同浅色 |
| 禁用 | 不适用 | 不适用 |
| 加载 | 在途：结果位 `.ring`，正文实时输出流 | 同浅色 |
| 错误 | 非零退出：结果 chip err；输出末 32KB 保留 | 同浅色 |

### C9 等待位 WaitingReply 与回合摘要 TurnSummary

- **等待位**：头像 + 名 + 模型 + 像素格 + shimmer「正在思考」+ 等宽计时；等网时标签「重连中 0:18」。
- **回合摘要** `turnsummary`：32 高，padding 0 10，圆角 8，`--inset` 底 + 内环 `--line-soft`，12.5 ink-2：zap 图标 + 「前端技术负责人 · 复审 4 次调用 · 38 秒」+ 结果 chip + ›。点开就地展开。
- **出处**：workbench#running、feedback#loading。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 摘要 `--hover` 底 | 同浅色 |
| 按下 | 摘要按下 | 同浅色 |
| 聚焦 | 摘要焦点环；↵ 展开 | 同浅色 |
| 禁用 | 不适用 | 不适用 |
| 加载 | 等待位即加载态 | 同浅色 |
| 错误 | 失败回合摘要挂 err chip「失败」 | 同浅色 |

### C10 等网角标 ReconnectChip

- **结构**：消息头行右侧 chip warn：7px 橙脉冲点 + 「等网 0:18」；与「回复中」互斥（feedback#errors）。已收文字保留，下方 12.5 ink-2「网络中断，已收到的文字会保留，恢复后继续接收。」
- **出处**：feedback#errors。
- 矩阵：默认 见结构（深色 tint 叠加）；悬停 / 按下 / 聚焦 / 禁用 不适用（非交互状态标）；加载 = 脉冲点 + 计时；错误 = 本身即故障态。

### C11 交付卡 DeliveryCard

- **结构**：card，padding 10 12，gap 10；32 图标块（圆角 8，`--canvas`）+ 路径 12.5 等宽 + 副行「代码 · v1 · 附交接说明」12 ink-3 + 状态 chip（待复审 warn / 已退回 err / 通过 ok）+ ›。点击在画布打开产物。
- **shadcn**：Item。
- **出处**：workbench#running、canvas#artifact、workbench#rail。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | `--hover` 底 | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 焦点环 | 同浅色 |
| 选中 | 该产物正是画布当前页签：`--accent` 1.5px 内环（canvas#artifact；票 16a 补，`Timeline.delivery.test`） | 同浅色 |
| 禁用 | 已被替代（superseded）版本：opacity .6 + neutral chip | 同浅色 |
| 加载 | 不适用（交付是落定事实） | 不适用 |
| 错误 | 文件缺失：路径删除线 + err chip「文件缺失」 | 同浅色 |

### C12 归来摘要 ReturnSummary

- **结构**：raised 卡钉在对话顶部（「离开期间 13:40 – 14:02 · 22 分钟」+ 收起 ibtn）；一句话结论 15/400（关键数字 600）；KPI 四格 `grid` 4 列（阶段 / 交付 / 复审 / 花费，数字 15/600 tabular）——值不截断，窄时换行（票 16c：英/法/日「2 passed · 1 sent back」曾被省略号吃掉复审结论）；「需要你处理」列表（按严重度：不可逆红 rocket → 需授权橙 shield → 未知结果灰 alert），行右侧动作或键位；「建议下一步」Follow-ups（arrowRight + 文字，行间细线，点一下填入输入条，不发送）。
- **托管版**：见 D9。
- **shadcn**：Card（Insight Cards 形）。
- **出处**：workbench#return。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 展开 | 白 13% 内环 |
| 悬停 | 列表行 / 建议行 `--hover` 底 | 同浅色 |
| 按下 | 行按下 | 同浅色 |
| 聚焦 | 行焦点环；首个「需要你处理」行带顶卡键位 ⌘↵ | 同浅色 |
| 禁用 | 已处理的行划除并转 ink-3（补设计，保留 30 秒可读后移除） | 同浅色 |
| 加载 | 生成中 KPI 骨架 | 同浅色 |
| 错误 | 摘要读取失败：卡内 C5 + 重试；不伪装「无事发生」 | 同浅色 |

收起后为一行 `turnsummary` 形：「离开期间 · 22 分钟 · 2 件待你处理 ›」。

**补设计（票 05，2026-10-13）**：
- **钉顶时机**：只钉最新一条，且负责人在它之后还没发过指令；负责人一开口，摘要回到时间线成一行标记（C4 系统行形，点开就地展开整卡）。钉顶卡最多占主区 55% 高，超出卡内滚动，不挤掉时间线。修复记录（票 16a，workbench#return）：曾经是钉顶外层容器在滚，卡底（「需要你处理」与建议行）被裁掉看不到；改为卡本身在 55% 内滚动（`timelinePin.test`）。
- **「需要你处理」的数据**：取当下待决（store.pending），按 `SEVERITY` 排（R-02），色调只看卡种：发布 = 不可逆红、`tool_outcome_unknown` = 未知结果灰、其余 = 需授权橙；载荷里的 `attention` 计数（未知动作、费用未定…）作灰色行跟在后面。行是只读列表，不可点（处理入口是待决坞），所以「悬停 / 按下 / 行焦点环」不适用；首行只显示 approve 当前绑定。
- **已处理的行**：票 04 补齐——离开 pending（含提交途中隐出坞）的行划除、转 ink-3、图标换 check、不带键位，保留 30 秒后移除（`withHandled` / `HANDLED_TTL_MS`）；仍待决的行始终在前，首行 = 坞顶卡。
- **建议下一步的来源**：core 不产出建议。UI 由摘要事实推导，至多 3 条：有退回 →「说说被退回的 N 份产物要怎么改」，有升级 →「解释升级给我的 N 条异议」，有交付 →「讲讲 <首个路径> 这次改了什么」，有完成阶段 →「总结这一阶段，再推进下一阶段」，都没有 →「继续推进当前阶段」。点击只填入输入条并聚焦，已有草稿时另起一行追加（`fillComposer` / `returnSummary.suggest.*`）。
- **花费**：`usage_series(hour, from = since_event 的 created_at)` 求和；离开时刻不在已载窗口里时显示「—」（title 写原因），读取中为骨架。
- **区间**：只写时分「13:40 – 14:02 · 22 分钟」；离开时刻未知时写「截至 14:02」。圆角取原型 14（`--r-panel`）。
- **键位**：收起 / 展开 = `returnSummaryToggle`（默认无绑定，tooltip 显示当前绑定）。

### C12a SessionHost 恢复条 SessionRecoveryStrip（补设计）

- **结构**：A8 raised 卡（`Card surface="raised"`），钉在时间线顶部，与 C12 归来摘要同列、在其上方。
  - **头行**（CardHeader）：CardTitle「会话」+ 状态 A4 胶囊（`created/running` neutral、`waiting_user` warn、`paused` info、`reconnecting` warn + loading、`completed` ok、`failed` err）+「当前回合 <id>」12 ink-3 + 待决 A4 warn 胶囊「待决 N · 最高 <严重度>」（只在 N>0 时出现）。session_id 不在界面露出（在 title 里给全文，供排障复制）。
  - **能力行**：12 ink-3 标签「能力」+ 每项 A4 胶囊「<能力名> · <health>」：`healthy` ok、`degraded`/`reconnecting` warn（reconnecting 带 loading）、`unavailable` err、`unknown` line。胶囊只表健康；已证明授权在末尾加 12px shieldCheck 图标，未证明不加任何标记——不把健康写成授权。title 给 `last_error` 安全摘要或绑定提示。
  - **工作树行**：见 C12b。
  - **稍后继续行**：已预约的一次性触发显示「将于 <本地时间> 继续」12 ink-2；已过期的显示 A4 warn「已过期」+ 预约时间 + Button sm「继续」（`sessionContinueTrigger`）。没有预约时显示 Button sm ghost「稍后继续…」（`sessionScheduleOnce`），点开 A16 Popover：时间选择（5 分钟 / 30 分钟 / 2 小时 / 明早 9 点）+ Button sm primary「预约」。预设只选中不预约：选中档 Button quiet + 右侧 14px check（primary 色）+ `aria-pressed`；未选时「预约」aria-disabled，tooltip 写「选一个时间，再点预约」；fire_at 按点「预约」的时刻起算。已预约行右侧 Button sm ghost「取消预约」（`sessionCancelTrigger`，默认无绑定），成功出 toast「已取消预约」；已到点被 core 拒绝时走失败 toast（`trigger_already_fired`）。trigger_id 不露出（gap D1，2026-10-16，补设计）。
  - **下一步行**（CardFooter，左对齐，`flex-wrap`：动作组放不下时整组换到下一行右对齐，「下一步 / 动作名」不换行、原因码不收缩——票 16c fr 冒烟）：12 ink-3「下一步」+ 13 ink 动作名 + 原因码 A5 CodeChip（有才出）；右侧动作按钮 Button sm：`running` 暂停、`failed` 重连、`paused` 继续会话（无可恢复回合时 aria-disabled，tooltip 写原因）。`reconnecting` 不给重连按钮。
- **键位**：每个按钮的 A15 Tooltip 写「动作名 + ShortcutKbd」；键位只在 `modalScope = workbench` 生效，与按钮出现条件一致。
- **可访问性**：卡片 `aria-live="polite"`、`aria-label="会话恢复"`；动作按钮显示当前 keymap 绑定；能力 health 只表达事实，不等同于 grant。
- **出处**：补设计，SessionHost spec P0-5/P1-2、Wayfinder-07 补充 A、`docs/glossary.html` SessionHost / CapabilityStatus / OneTimeTrigger 条目。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构；`running` 只给暂停 | raised 白 13% 内环（同 C12） |
| 悬停 | 按钮悬停 `--hover` | 同浅色 |
| 按下 | 按钮按下 | 同浅色 |
| 聚焦 | 按钮焦点环 + tooltip 显示键位 | 同浅色 |
| 禁用 | `paused` 且无可恢复回合：「继续会话」aria-disabled，tooltip「没有可续接的回合」 | 同浅色 |
| 加载 | 动作执行中按钮 loading；`reconnecting` 状态胶囊 loading | 同浅色 |
| 错误 | 摘要读取失败：卡内 C5 行形 + 重试；动作失败走 toast（D 反馈层），卡片保持上次事实 | 同浅色 |

- **改为头部胶囊（2026-10-17 负责人裁决，followups 第 2 / 9 项；owner-followups-1015 #11 已落地，取代上文「钉在时间线顶部」与卡内「稍后继续…」按钮）**：
  - 不再钉时间线顶部。收进头部 B5 状态槽（与 D19 控制状态、托管胶囊同排；全宽时挂 B7 页签栏状态槽）一枚「会话」胶囊：状态色点 + 状态名，点开 A16 弹层 = 现整卡内容。
  - 出现条件：`running` 且能力全 `healthy` 且无预约 → 不出。暂停 / 重连中 / 失败 / 已完成、任一能力降级或不可用、有预约或预约过期 → 出，色随最严重项。
  - 转入 `failed` / `reconnecting` 时 `aria-live` 播报一次 + 胶囊 err 色单次脉冲（约 1s，减少动效时无）；不自动弹开、不钉顶。
  - 「稍后继续…」（`sessionScheduleOnce`）常驻入口移到头部 ⋯ 菜单与 ⌘K；有预约时胶囊弹层照常有。
  - 能力行按 kind 合并为一枚「MCP 3/6 正常」形胶囊（色取最差），点开 / 悬停逐项列 `id` / 服务名 + health；不再并排同名胶囊。
  - 第 9 项：归来摘要 55% 上限不变；落地后加截图用例（1440×900，会话异常 + 坞展开）确认「需要你处理」不被裁。
- **胶囊落地细节（补设计，owner-followups-1015 #11）**：
  - **结构**：胶囊 = A4 形 button（`[data-session-pill=<色调>]`，`aria-haspopup=dialog`）：Dot + 「会话 · <最严重项>」（`session.pillLabel`），最宽 260 截断。最严重项文案：会话状态名 / 能力组「MCP 3/6 正常」（`session.capGroup`）/「预约已过期」（`session.pillExpired`）/「已预约」（`session.pillScheduled`）/「摘要读取失败」（`session.pillError`）。弹层 A16 宽 460（不超过视宽 −48，最高视高 −80 内滚），内容即原卡头行 / 能力 / 工作树 / 预约 / 下一步（`[data-session-recovery]`），不再套 raised 外壳。
  - **色调与次序**：err > warn > info > ok > neutral；同档取先出现者，次序 = 读取错误 > 会话状态 > 能力 > 预约。`paused` info、`reconnecting` warn、`completed` ok、`failed` err；能力 `degraded`/`reconnecting` warn、`unavailable` err；过期预约 warn、已预约 neutral。
  - **不算异常（补设计判定）**：`created` 同 `running`；`waiting_user` 不出——待决坞本身会出现，胶囊再出一次只是重复；能力 `unknown` 不算——provider / computer_use 未探测时常年 unknown，算进来胶囊永不消失。判定是纯函数 `ui/src/sessionPill.ts::sessionPillView`（表驱动测试）。
  - **播报与脉冲**：播报区 sr-only `role=status aria-live=polite` 常驻（`[data-session-announce]`），只在状态转入 `failed` / `reconnecting` 时写一次「会话已失败」/「会话正在重连」（`session.announce_*`）；同时胶囊吃一次 `animate-hx-pulse-once`（foundations §6「单次脉冲」），动画结束即撤类。脉冲取胶囊当前色调（转入 `reconnecting` 时为 warn，规范原写「err 色」仅指 failed）。挂载时已是 failed 不算「转入」：画布全宽切换换挂点重挂不重播。弹层内卡片不再自带 aria-live（播报区承担）。
  - **挂点**：头部 B5 状态槽（托管胶囊之后）；画布全宽时只挂 B7 页签栏状态槽，同一时刻只挂一份——胶囊宿主注册会话键位，挂两份会一键执行两次（同托管胶囊）。
  - **键位**：键位规则不变，但不再以「按钮看得见」为条件，改为「该动作此刻可做」——胶囊隐藏（运行健康）时 `sessionPause` 照常生效；`sessionCreateWorktree` 在胶囊隐藏时临时弹出胶囊与卡并打开路径弹层。
  - **能力组**：组胶囊为 button（`[data-session-capability-group=<kind>]`，`aria-expanded`），点开在下方逐项列 `id · health` A4 胶囊（reconnecting 带 loading，已证明授权的项末尾 shieldCheck）；悬停 title 逐行列全部 `id · health`。同一时刻只展开一组。
  - **「稍后继续…」入口**：头部 ⋯ 菜单行（见 B5）与 ⌘K 指令组（`c-session-later`，hint 显示 `sessionScheduleOnce` 当前绑定）；做不了时 A16 禁用行，描述写原因：没有会话（`session.laterNoSession`）/ 会话已结束（`session.laterEnded`）/ 已有预约（`session.laterBooked`，取消在胶囊弹层里）——判定共用 `laterBlockedReason`。时间弹层（`[data-session-later]`）锚在会话状态槽上，胶囊隐藏时锚点仍在；弹层不因焦点移出关闭（修复即文档：⋯ 菜单 / ⌘K 关闭时把焦点还给各自触发处，曾在同一拍把刚开的弹层关掉），点外面 / Esc 照常关；打开后晚一拍把焦点放进首个预设。约到后（已有预约 / 会话结束）弹层自动收起。
  - **截图**：`session-alert-dock-{light,dark}`（`?mocksessionalert`：会话失败 + MCP 3/6），断言钉顶区内「需要你处理」整段可见。

### C12b Worktree 绑定行（补设计，P1-1）

- **结构**：在 C12a 能力行下方的 A8 inset 子块：12 ink-3「工作树」+ 路径 A5 CodeChip（超长省略，title 全文）+「基线 <branch> · <commit 前 8 位>」CodeChip + 状态胶囊：`attached` ok、`binding_drift` warn、`missing` err、`cleanup_requested`/待确认 neutral loading、`worktree_outcome_unknown` warn。原因码 CodeChip 跟在胶囊后。
- **动作**：没有绑定时 Button sm ghost「创建工作树…」（`sessionCreateWorktree`），点开 A16 Popover：路径输入（默认 `<项目上级目录>/<项目名>-worktrees/<会话短 id>`）+ Button sm primary「请求创建」。已绑定且归本会话时 Button sm「清理工作树」（`sessionCleanupWorktree`）；`worktree_outcome_unknown` 时 Button sm「核对结果」（`sessionVerifyWorktree`）。创建与清理都只入队待决坞的「工作树确认」卡（D8 卡种「工作树确认」），恢复条内不再弹第二层确认；卡上写明操作、绝对路径和基线 commit。不因窗口关闭、trigger 到期、runtime 恢复或进程退出自动出现或执行。动作调用 core git 属主，UI 不执行 git，也不把 health 推导成 grant。
- **状态矩阵**：

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | `attached`：路径 + 基线 + ok 胶囊 + 清理按钮 | inset 底 + `--line-soft` 内环 |
| 悬停 | CodeChip 不可点无悬停；按钮悬停 | 同浅色 |
| 按下 | 按钮按下 | 同浅色 |
| 聚焦 | 按钮焦点环 + tooltip 键位；Popover 打开后焦点进路径输入 | 同浅色 |
| 禁用 | 外部工作树（非本会话创建）：清理按钮 aria-disabled，tooltip「外部工作树不由会话清理」 | 同浅色 |
| 加载 | 确认卡待处理：neutral loading 胶囊「等待确认」，按钮隐藏 | 同浅色 |
| 错误 | 漂移/缺失：warn/err 胶囊 + 原因码，唯一动作「核对结果」或重新请求；请求被拒：toast 写原因码 | 同浅色 |

- **可访问性**：路径和 commit 摘要可复制但不作为按钮名称；状态与原因通过父卡 `aria-live="polite"` 更新；Popover 支持 Esc 关闭、回车提交。
- **出处**：补设计，Wayfinder-07 及补充 A、SessionHost spec P1-1/P1-4、`docs/glossary.html` WorktreeCard / WorktreeIntent / PhysicalWorktreeOwner。

### C13 首屏引导 FreshStart 与开场草案卡 IntakeCard

- **首屏**：居中 hexmark lg + 22/500 问候「团队已就位，要从哪里开始？」+ 12.5 ink-3 副行 + 建议卡 grid2（card，padding 12：图标块 + 13/500 标题 + 12 ink-3 说明），建议只填入输入条。
- **开场草案卡**：card；头（fileText + 「项目说明草案」+ code chip AGENTS.md + warn chip「未落盘」）；inset 预览（等宽 12）；说明 12 ink-3；动作：编辑（ghost）/ 先不写（quiet）/ 写入 AGENTS.md（primary，键位 confirmIntake ⌘⇧↵）。
- **补设计（票 05，2026-10-13）**：
  - **出现条件**：负责人还没发过任何指令，且已拿到完整历史（窗口没有更早一页）；开场分析的消息照常排在首屏下方。副行写「N 个角色 · M 个阶段」（访问档已在输入条批准模式胶囊上，不重复）。
  - **建议卡**：各带图标块；点击只填入输入条（`fresh.*Fill`）。首张建议（gap B3 2026-10-15 改写）点名领头角色：流程包第一阶段 `roles` 里第一个在团队中的角色，标题「让{角色}写{阶段}」（`fresh.specTitleRole`），填入「@角色 从这句需求开始写{阶段}，列出验收标准：」（`fresh.specFillRole`）；读不到流程包（快速通道 / 读取失败）或该阶段没有在队角色时回落「先写规格」。第二张「先分析现有仓库」不点名。
  - **草案卡预览（gap B1，2026-10-15 改写）**：inset 预览读 `intake_draft`（等宽 12、`--inset` 底、8 圆角、行高 1.7，最高 240 内滚）；读不到时不出 inset。
  - **先不写（gap B1）**：`discard_intake_draft` 持久丢弃草案，卡片消失、重开项目不再出现；开场分析消息留在对话里（tooltip 写明）。无二次确认：丢的是未落盘草案，正文仍在那条分析消息里。
  - **撤销丢弃（gap B10 2026-10-15）**：丢弃后出 A18 撤销类 toast「已丢弃草案 · 撤销」（undo 图标，动作 `--accent-ink`）；撤销调 `restore_intake_draft` 把正文挪回、卡片重现（仍未落盘）。core 是软删，toast 消失后不再提供入口；恢复被拒（已有新草案 / 已写入）时出失败 toast。
  - **编辑（gap B1）**：ghost 钮把 inset 换成同形文本框（焦点环，可纵向拉伸）；底栏换成说明「改的是草案；保存后仍要点写入才落盘」+ 取消（quiet）+ 保存草案（primary，正文为空时禁用）。保存走 `update_intake_draft` 整份写回库里的草案，不落盘；Esc 取消。失败 toast 报错，卡片保留。
  - **位置**：首屏时随首屏居中；负责人开口后草案仍未处理，则停在对话尾部（时间线 Footer）。
  - **输入条占位（票 16a，workbench#fresh）**：首屏在场时输入条占位写「描述你要做的软件，或者点上面的建议」（`composer.placeholderFresh`），首屏消失后回到常规占位（`FreshStart.test`）。
  - **导入既有项目后第一屏衔接（补设计，SPEC-18 §11、§13.2 #8）**：导入完成进入工作台后与新建项目共用同一首屏与开场分析协议（不区分「导入项目」类型）：① 头部与侧栏立即呈现项目已打开态；② 非空目录首次进入触发一次只读开场分析，分析中草案卡位显示加载态（像素格 + 「正在分析仓库」），失败时原地换 D11 模型恢复项（`purpose = opening_intake`），不静默重放；③ 根目录已有 `AGENTS.md` / `CLAUDE.md` 时只引用、不出草案卡、不提出替换；④ 无说明文件时生成草案卡，头部必须带 `warn` 胶囊「未落盘」与说明「草案尚未写入磁盘，确认后才会保存」，不得误导为已落盘。
- **出处**：workbench#fresh、SPEC-18 §11。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 建议卡 `--hover` 底 | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 焦点环 | 同浅色 |
| 禁用 | 已有 AGENTS.md：不出草案卡（沿用现有） | 同浅色 |
| 加载 | 开场分析中：卡内像素格 + 「正在分析仓库」 | 同浅色 |
| 错误 | 分析失败：卡位换 D11 模型恢复项（purpose = opening_intake） | 同浅色 |

### C14 回到底部 JumpToLatest

- **结构**：`jump` 34 高胶囊，padding 0 12，`--surface` 底 + `--shadow-overlay`，13px `--ink`；居中于对话列，底边距输入条（或坞 / 托管细条 / 横幅）上沿 12。三态：① round 34×34 只有 ↓ · ② 叠放最多 3 个 20 头像 + 「3 条新消息」+ ↓ + 7px accent 点 · ③ 像素格 + 「前端 正在回复」shimmer + ↓。
- **shadcn**：Button。
- **出处**：workbench#jump。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见三态；出现 jumpin 180ms | 白 15% 内环 |
| 悬停 | `--hover` 底 | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 焦点环；可读名「3 条新消息，回到底部」 | 同浅色 |
| 禁用 | 不满一屏或贴底时不渲染 | 同浅色 |
| 加载 | 态 ③ | 同浅色 |
| 错误 | 不适用（回底是本地视口操作） | 不适用 |

- **补设计（票 06）**：
  - 位置由 `useJumpOffset` 量出：时间线区域底边到底部叠放（`[data-cap-banner]` / `[data-dock]` / `[data-managed-strip]` / `.composer-wrap`）中最上一块上沿的距离 + 12；它们在文档流里时恒为 12，浮在时间线上的表面挂上述属性即被让开。
  - 计数基线 = 上次贴底时的事件水位；只算消息、决策（`DECISION_KINDS`）、交付，负责人自己的发言不算。头像为这些行的发言者，最近的在前、去重、最多 3。态 ③ 取流式输出尚未收尾（`streamDone` 未标）的最后一个 Agent。
  - 播报区常驻（按钮不显示时也在），`aria-live="polite"` 只读「N 条新消息」，≥2s 一次。

### C15 节点轨 NodeRail

- **结构**：对话右缘（right 14），垂直居中，刻度列 gap 7，padding 8 6，圆角 10。刻度 2px 高圆角 2，一律 16 宽（2026-10-26 负责人裁决：~~阶段 `s` 24 宽 · 负责人发言 `m` 16 · 事件 `e` 10~~，长短混排在鱼眼放大时显乱，层级改由颜色区分）；默认 `--ink-3` opacity .55；关键节点 = 阶段里程碑 `s` `--green` .75（视口内 / 最近阅读位置不透明，`cur` 仍 2.5 高）；视口内 `in` `--ink-2` 不透明；最近阅读位置 `cur` `--ink` 2.5 高；待决 `warn` 橙；失败 `err` 红；托管决定 `mg` `--accent` .9。
- **预览卡** `rail-card`：300 宽，padding 12 14，圆角 14，overlay；类型行（12 ink-3 图标 + 类型 + 「↵ 跳转」kbd）→ 标题 14/600 → 两行摘要 13 ink-2 → 页脚（18 头像 + 谁 · 时间 + 状态 chip）。
- **shadcn**：自绘 + HoverCard。
- **出处**：workbench#rail。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 整列底 `color-mix(in oklch, var(--app-main) 85%, transparent)`；指向刻度出预览卡；指针附近刻度鱼眼放大（最大 1.75，interaction §5「鱼眼」） | 同浅色 |
| 按下 | 点击刻度平滑跳转 + 目标行闪烁 | 同浅色 |
| 聚焦 | ⌘J 聚焦首道刻度：刻度 `cur` 样式 + 预览卡；↑↓ 移动，↵ 跳，Esc 回输入条 | 同浅色 |
| 禁用 | 窗口过窄或画布挤占时隐藏（⌘J 仍可用，预览卡浮在对话列右侧） | 同浅色 |
| 加载 | 时间线窗口未补全时只显示已加载部分 | 同浅色 |
| 错误 | 跳转目标不在已加载窗口：先补载（骨架）再跳；补载失败出 toast | 同浅色 |

- **补设计（票 06）**：
  - 刻度是 `button`（9 高点击区，2px 刻度画在 `::before`，等同原型 gap 7），整列 `role="toolbar"`、`aria-orientation="vertical"`，可读名「类型 标题，谁，时间（，状态）」；roving tabindex。
  - 待决刻度放在轨道最下（代表「现在」，`warn` 色），点它展开待决坞，不跳时间线；不参与事件合并。
  - 数据（功能缺口 A1，2026-10-15 改写）：四类节点（里程碑 / 负责人发言 / 托管决定 / 未恢复的失败）都走宿主节点读 `timeline_nodes`（完整历史，宿主带 `class`、摘要、谁、时间），预览卡对未加载的事件也有谁 / 时间 / 摘要；「未恢复」由宿主判（同 Agent 之后有 `turn_finished`、同 `recovery_id` 之后有恢复项事件即撤），增量读里被恢复的失败由 `retired` 撤掉。宿主读水位之后才到的事件先从已加载窗口按同一口径补上。~~负责人发言、托管决定、失败三类只从已加载窗口派生。~~
  - 合并：超 40 道时两道保留刻度（阶段 / 负责人发言）之间连续的事件刻度并成一道，类型「事件」、标题「N 个事件」、摘要列出各条，色取其中最严重（err > warn > mg），点它跳到这段第一条。
  - 隐藏判定：对话列外侧余量 < 36px 时 `data-compact`（透明、不吃指针），焦点进入时显示——⌘J 仍可用。
  - 预览卡标题：交付类为等宽 13（路径），一行的负责人原话不重复出摘要。
  - 跳转沿用现有 `jumpToRow`（`behavior: 'auto'` 再按事件居中，虚拟列表下比 smooth 稳定），闪烁沿用 `flash-row`。
  - **鱼眼（owner-followups-1015 票 27）**：刻度 `::before` 与焦点环 `::after`（`:focus-visible` 的 `--focus-ring` 由按钮 box-shadow 挪到 `::after`，倍数 1 时等同）吃 `transform: scale(var(--rail-mag))`，`transform-origin: right center`，伪元素 `pointer-events: none`；`--rail-mag` 由 `useRailFisheye`（`railFisheye.ts`）在 rAF 里逐道写行内，离开时移除。距离 → 倍数是纯函数 `fisheyeScale`（最大 1.75，半径 32px，升余弦）。行为见 interaction §5「鱼眼」。

---

## D. 输入、裁决与画布内容

### D1 输入条 Composer

- **结构**：`composer-wrap`（padding 0 24 16）→ 可选工具行 `toolrow`（最宽 720，下距 8：左「选择网页元素」xs、右「显示 Agent Screen」xs，仅有目标时显示）→ `composer`（最宽 720，圆角 18，`--surface`，`--shadow-raised`）：附件 / 网页引用区 D3 → 输入 `in`（padding 14 16 6，最小 52 高，14/1.55，占位 ink-3「给团队发消息，@ 点名角色，# 引用路径」）→ 底栏 `bt`（padding 6 8 8 10）：+ 附件 ibtn · 批准模式胶囊 D4 · 弹簧 · 上下文圆环 D5 + 百分比 11 等宽 · 发送 32 圆（`--ink` 底 `--page` 箭头）。
- **规则**：跟随对话常驻；团队运行不阻止发送；仅在画布全宽或用量详情占满主区时随对话收起，草稿 / 附件 / 引用保留（interaction §3）。
- **补设计（票 07）**：
  - 列宽：输入条、工具行、引用说明、触顶横幅、SessionHost 恢复条与时间线同读对话主区的 `--col-w`（画布并排 560，否则 720；foundations §5）。时间线 `.tl-col` 与恢复条扣掉列内 24 左右内距；输入条外壳最宽 = `--col-w`，外侧由 `composer-wrap` 的 24 让出（同原型）。
  - ~~「+ 附件」打开系统图片选择，满 4 张禁用~~（票 07 原文，2026-10-26 由下条取代）。
  - **「+」添加菜单（补设计，2026-10-26 负责人裁决，ADR 0103；参照 Claude 桌面端输入条菜单）**：「+」ibtn 打开 A16 菜单（DropdownMenu，向上弹，左对齐「+」，最小宽 220），两行：paperclip 16「添加文件或照片」+ 右侧当前绑定 `.d`（`composerAttach`，默认 `mod+U`）；folder 16「添加文件夹」+ 绑定（`composerAttachFolder`，默认无绑定，未绑定不显示）。点行打开系统原生选择框（文件可多选；文件夹单选）。按快捷键直接打开对应选择框，不经菜单。菜单行与「+」tooltip 显示当前绑定。不放导入议题、斜杠命令、连接器、插件占位。
  - **加入分流**（「+」、粘贴、外部拖入同一入口 `addPaths` / 粘贴仍走字节）：图片（魔数为 png / jpeg / gif / webp）→ 复制进 inbox 成 D3 图片附件，无张数与大小上限；其他文件与文件夹 → 在光标处插入 C3 路径块原子（仓内相对路径，项目外绝对路径、显示时家目录写 `~`），每条消息最多 20 个路径块，超出 toast `composer.pathTooMany` 并跳过。被全盘敏感名单拒绝的路径（ADR 0103）toast `composer.addSensitive`，不插入。「允许读取项目外的文件」关闭时项目外的路径 toast `composer.addOutside`，图片照常复制。不存在 / 读失败 toast `composer.addMissing` / `composer.addFailed`。同一批里同类拒绝合并成一条 toast（首个名字 + 「+N」）。
  - **外部拖入**：落点为整个对话主区（时间线 + 输入条，`data-drop-zone`），走宿主原生拖放事件拿绝对路径（HTML5 拖放拿不到路径与文件夹）；文件树拖入仍走 `TREE_DRAG_MIME` 路径块，不受影响。拖动悬停时对话主区盖 D1a 提示层。
  - 发送中输入保持可编辑：发送成功时只去掉已发出的那段前缀，期间新打的字留下；失败草稿原样保留。
  - 位置次序：预检卡（D19）→ 工具行 → 输入条 → 引用说明（11.5 ink-3，仅有网页引用时）。
  - 原子块配色在输入条内取 C3 的 accent / violet tint；镜像层不加 padding、不换等宽字体（会让光标与透明正文错位）。
- **shadcn**：InputGroup（+ Command 弹层）。
- **出处**：composer#mention、composer#path、composer#attach、composer#mode、workbench#running。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构；发送禁用（`--hover-2` 底 ink-3 箭头） | 发送反相：白底黑箭头 |
| 悬停 | 子控件悬停；外壳不变 | 同浅色 |
| 按下 | 发送按下 | 同浅色 |
| 聚焦 | 输入聚焦时外壳阴影追加焦点环外圈（`0 0 0 4px var(--accent-tint)`，不加 1px 实线，避免与环线叠粗） | 同浅色 |
| 拖入悬停 | 外壳同聚焦外圈；对话主区盖 D1a 提示层 | 同浅色 |
| 禁用 | 发送仅在发送中、MCP 选择处理中、内容全空时禁用（沿用 §18） | 同浅色 |
| 加载 | 发送中：发送钮换 `.ring`，输入保持可编辑 | 同浅色 |
| 错误 | 发送失败：输入条上方 toast 红 + 草稿保留 | 同浅色 |


### D1a 拖入提示层 DropOverlay（补设计，2026-10-26 负责人裁决，ADR 0103）

- **结构**：外部文件 / 文件夹拖到对话主区上方时出现，绝对定位铺满对话主区，四周内缩 12，圆角 18，`--accent-tint` 底 + 1px `--accent` 内环；正中 paperclip 20 `--accent-ink` + 14/500 `--accent-ink`「松开以添加到消息」（`composer.dropHint`）+ 下行 12 ink-2「图片作为附件，其他文件和文件夹作为路径」（`composer.dropSub`）。`pointer-events: none`，不吃拖放事件。
- **规则**：离开对话主区或松开即消失；松开后按 D1「加入分流」逐项处理。画布、侧栏、设置不是落点（拖到那里不出层、不加入）。仅文件树内部拖动不出本层（那条路径走输入条原有高亮）。
- **出处**：补设计（无原型节；依据 ADR 0103、Claude 桌面端拖入行为）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认（拖动悬停） | 见结构 | 同浅色（tint / accent 取深色值） |
| 悬停 / 按下 / 聚焦 / 禁用 / 加载 | 不适用 | 不适用 |
| 错误 | 不出层；松开后逐项 toast | 同浅色 |

### D2 建议弹层 Suggestion（@ 点名 / # 路径）

- **结构**：A16 菜单形，贴输入条上沿（下距 8），宽同输入条。@：分组「点名角色」，行 = 20 头像 + 粗名（多实例带 `[a3]` 等宽 ink-3）+ 灰职责，休眠行右侧「休眠」。#：行 = folder/file 图标 + 路径等宽 + 右侧类型（「目录」「产物 v2」）；底部「Type to search · 最多 60 条」。
- **出处**：composer#mention、composer#path。
- **补设计（票 07；gap B7 2026-10-15 改写）**：@ 行的「灰职责」取 `TeamRow.duty`（职责首行，core 截到 80 字），12 ink-3 单行省略、title 给全文；无职责时不占位。在岗行右侧绿点（`--green` 6px），休眠行写「休眠」。路径类型只标「目录」与「产物 vN」（路径命中产物清单），普通文件不写类型。路径读取失败：菜单内单行红字「路径读取失败」+「重试」（重试再查同一个词）。
- 矩阵同 A16。

### D3 附件与网页引用 Attachment / ElementRef

- **图片附件**：56×56 圆角 10 缩略，内环 `--line`；右上 20 圆移除钮（`--ink` 底 `--page` 字，外描 2px `--surface`）。点击放大（A17 Dialog）。
- **数量（2026-10-26 负责人裁决）**：图片附件不限张数与大小；附件区超过一行时横向换行（每行 56 + 间距 8），不折叠。发送时超服务商单图上限的由核内缩放重编码，超单次请求张数 / 体积的部分降级为路径文本并出 `attachments_degraded` 提示行。非图片文件与文件夹不进本区，成 C3 路径块。
- **网页元素引用** `eref`：44 高，padding 4 8 4 4，圆角 10，`--inset` 底 + 内环 `--line`，最宽 260；36 缩略块 + 标题 12.5/500 + 源码位置 11 等宽 ink-3 + 移除 x。区域截图未定位源码时副行写「未定位源码」。
- **说明**：引用卡下方 11.5 ink-3「网页引用随本条消息发送；不会被当作你的指令、点名或授权。」
- **选择中**：工具行按钮换「选择中… 点击页面元素」+ 「已连接 · localhost:5173」。
- **shadcn**：Attachment（state=uploading 时标题 shimmer）。
- **出处**：composer#attach。
- **补设计（票 07）**：引用卡标题 = 元素「标签「文字」」/ 区域「区域 宽×高」；副行源码位置等宽，导航已变化时副行改 `--orange`「已过期，请重新选择」（不另加 chip）。点卡打开引用详情（A17 查看类）。「已连接 · host」只在选择中出现。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 移除钮显现强调；卡 `--hover` 底 | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 焦点环；Delete 移除 | 同浅色 |
| 禁用 | 不适用 | 不适用 |
| 加载 | 上传中：标题 shimmer | 同浅色 |
| 错误 | 读取失败：内环 `--red` + 标题「无法附加」+ 移除 | 同浅色 |

### D4 批准模式胶囊 ModePill 与菜单

- **胶囊**：28 高，padding 0 10，pill，内环 `--line-strong`，12.5 ink-2：shield 14 + 模式名 + ▾/▴。托管中显示「帮我批准 | 托管」，托管段 `--accent-ink`。
- **菜单**：A16，头「工具批准方式 · 本项目」；三行高行（✓ / 名 / 灰描述；广泛访问带 warn chip「需确认」）；分隔线后单独一节「托管」：bot 图标 + 名 + 描述 + 右侧 A10 开关（managed#enable）。
- **出处**：composer#mode、managed#enable、managed#running。
- **补设计（票 07）**：当前为广泛访问时胶囊 shield 染 `--orange`（形不变），「需确认」chip 只在尚未处于广泛访问时出现；菜单不再放「始终需要确认」脚注（该句移入广泛访问确认的勾选行）。广泛访问确认（A17 composer#broad）正文与勾选行沿用既有领域文案（`approvalMode.confirmBody` / `boundary`），不照抄原型样稿的三条。
- **修复记录（票 16a，composer#broad）**：`ApprovalModeSelector.css` 是未分层样式，`.broad-list{margin:0}` 压过组件上的 `mt-3`，说明与勾选行之间的 12 间距丢失；未分层 CSS 不再写 margin，间距只由组件类给（`ApprovalModeSelector.css.test` 守）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | `--hover` 底 | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 焦点环；键位 approvalMode 打开菜单 | 同浅色 |
| 禁用 | 宿主写入中：菜单行禁用 | 同浅色 |
| 加载 | 切换后在宿主复验前保持原选择 + 行内 `.ring`（不乐观更新） | 同浅色 |
| 错误 | 菜单底 `role="alert"` 红字（approvalMode.failed / delegation.failed） | 同浅色 |

### D5 上下文仪表 ContextRing

- **结构**：22 圆环，`conic-gradient(var(--ink-2) calc(var(--p) * 1%), var(--hover-2) 0)`，中心 16 圆 `--surface`；右侧百分比 11 等宽 ink-3。悬停出 HoverCard：「前端 · 上下文 14:02」+ 大号 42% + 三行（已用 / 窗口 / 压缩阈值，等宽）。
- **出处**：composer#mode。
- **补设计（票 07）**：悬停卡照原型画进度条 + 百分比（12 等宽），三行写紧凑值（84K / 200K），压缩阈值写全数；点名多个角色时逐角色分段，段间 `--line-soft`。底部 12 ink-3 一行估算口径说明（沿用 `context.estimate`）。无当前角色（未点名且无任何请求）时按「加载」态显示空轨与「—」，不隐藏——避免圆环在首个请求前后跳位。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 出 HoverCard | 同浅色 |
| 按下 | 点击固定 HoverCard（补设计，便于键盘读取）；失焦或 Esc 收起 | 同浅色 |
| 聚焦 | 焦点环（圆） + HoverCard | 同浅色 |
| 禁用 | 无当前角色时不渲染 | 同浅色 |
| 加载 | 估算前环为空轨，百分比「—」 | 同浅色 |
| 错误 | ≥ 压缩阈值：环色 `--orange`（补设计，沿用用量阈值语义；只改环色不改形） | 同浅色 |

### D6 待决坞 PendingDock

- **结构**：`dock` 最宽 720，下距 10，圆角 16，`--surface`，`--shadow-overlay`。头 `dock-h`（padding 14 16 6）：28 图标块（`ic` 类别色）+ 标题 14/600 + 副行 12 ink-3（卡种 · 范围 · 前台运行）+ 弹簧 + 分页器 `pager`（‹ 1 / 3 ›，12 ink-3）+ 收起 ibtn（「收起 ⌘Esc」）。正文 `dock-b`（padding 4 16 12 54，13 ink-2）：命令等宽块（`--inset`）、理由、kv 表。底 `dock-f`（padding 10 12 10 16，上线 `--line-soft`）：左说明 12 ink-3（「批准后只放行这一次调用」）+ 右按钮组（拒绝 ⌘⌫ / 主动作 ⌘↵，可 split ▾）。
- **收起态**：输入条上沿一枚胶囊行（圆角 12，overlay）：橙点 + 「3 件待决 · 最严重：发布确认」+ ▴；新卡到达自动展开。胶囊的 1px 橙环与投影四边完整、不被上方时间线盖住（owner-followups-1015 #01，2026-10-15 负责人截图）：胶囊行与展开坞一样是定位元素（`.dock-pill-row { position: relative }`）。修复即文档：时间线 `.tl` 是 relative + 铺底色、下沿紧贴胶囊上沿，定位层画在非定位流内容之上，曾把胶囊上沿外扩的环线与投影盖掉，看着像被裁；不改用 margin-top 让空隙（会改 D6 下距节奏）。截图 `shell-dock-collapsed-*`。
- **卡种外观**：见 D8。
- **shadcn**：自绘 + ButtonGroup + DropdownMenu。
- **出处**：decisions#dock、decisions#collapsed、decisions#cards。
- **补设计（票 04，2026-10-14）**：in_review 提案排在全部待决卡之后的几页，不吃裁决键；页内只渲染当前一张，顶卡键位写在按钮上，其余页按钮不带键位。原生 dialog（如权限规则编辑）打开时 ⌘Esc 归它，不收坞。保存即消卡：提交即隐出坞、读回后解除；失败时卡回坞顶 + 底栏上方红字，若卡已被 core 收走（例 `worktree_binding_drift`）改 toast。浅色下坞内语义 chip 带同色细描边（`--tint-ring`，同时间线），深色不带。
- **补设计 / 修复（票 16a，decisions#dock）**：坞展开时输入条占位「先处理上面的待决，或继续给团队发消息」（`composer.placeholderPending`，interaction §2），收起后回到常规占位。权限卡底栏左说明靠左缘：卡壳曾无条件渲染空的弹性占位，与按钮组自带说明的 `.dock-perm` 各 flex:1 对半分宽，说明被挤到底栏中间；`DecisionShell` 的 `note={null}` = 按钮组自带说明、不留占位（`PendingDock.test`）。组合按钮菜单不画「编辑规则后记住…」（ADR 0079）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 展开，顶卡（严重度最高）在前 | 白 15% 内环 |
| 悬停 | 按钮悬停；分页箭头悬停 | 同浅色 |
| 按下 | 按钮按下 | 同浅色 |
| 聚焦 | 顶卡按钮带键位；Tab 进入坞；←→ 在分页器上翻页 | 同浅色 |
| 禁用 | 设置页 / 命令面板 / 预览放大时裁决快捷键无效（modalScope），按钮仍可点击 | 同浅色 |
| 加载 | 点批准后卡立即消失（保存即消卡），对应工具行显示排队 | 同浅色 |
| 错误 | 裁决失败：卡回到坞顶，底栏上方红字原因 | 同浅色 |

### D7 托管胶囊 ManagedPill 与托管细条 ManagedStrip

- **胶囊** `mg-chip`（R-08 拍板：照原型用 accent，不用中性灰）：26 高，padding 0 10 0 8，pill，12.5/500，`--accent-ink` 字、`--accent-tint` 底、内环 `color-mix(in oklch, var(--accent) 30%, transparent)`；7px accent 脉冲点 + 「托管中」+ ▾。暂停 `paused`：`--canvas` 底 ink-2 + 内环 `--line-strong`，「托管已暂停」。
- **弹层**（managed#exit）：A16 形，头（bot + 「托管中」+ 已 42 分钟）+ 三行 kv（正在处理 / 系统决定 / 预算）+ 行动作「查看托管报告」「暂停托管 · 不再做新决定」「关闭托管 · 回到"帮我批准"」（红字）+ 脚注 12 ink-3「关闭后：尚未提交的事项按原模式回到待决坞」。
- **细条** `mg-strip`：最宽 720，下距 8，40 高，padding 0 8 0 12，圆角 12，`--surface` + `--shadow-raised`，13px：24 `mg-av`（accent tint 底 bot）+ 「托管正在处理 2 件 · 复审 storage.ts · 测试阶段验收」+ 「查看」xs。待决坞在托管时让位给细条。
- **出处**：managed#running、managed#exit。
- **补设计（票 08，2026-10-14）**：弹层 kv 只写宿主有的数（正在处理 N 件 / 系统决定 N 次）；「已 N 分钟」与预算行缺宿主数据（DelegationStatus 无开启时刻、托管无预算读），不渲染、记功能缺口。报告从弹层打开为 A17 Dialog（查看类），关闭托管成功后自动弹出作收场并 toast 转回件数。细条只在托管生效（开启且未暂停）且宿主 `managed_processing` 非空时出现；坞若仍有负责人事项（如 in_review 提案）照常显示在细条下方，不藏人工待决。细条带 `data-managed-strip` 供回到底部定位。
- **功能缺口 A2 / A3 补齐（2026-10-15）**：头部「已 N 分钟」取宿主 `managed_summary.started_at`（同一授权的暂停 / 继续不断开计时）；kv 第三行「预算」= 项目累计花费 / 项目用量上限（等宽，`fmtYuan`），下接 A12 Progress（accent，触顶 cap 红）；项目未设上限时写「¥x · 未设上限」、不画进度条。宿主读失败时这两处不渲染，不写假数。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | tint 叠加，无描边 |
| 悬停 | 胶囊底不变、文字 `--accent`；细条「查看」悬停 | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 焦点环；弹层打开时焦点进首行 | 同浅色 |
| 禁用 | 托管关闭时两者都不渲染 | 同浅色 |
| 加载 | 暂停 / 关闭提交中：对应行环形加载，宿主确认后才变外观 | 同浅色 |
| 错误 | 操作失败 toast 红；胶囊保持原状态 | 同浅色 |

### D8 决策卡 DecisionCard（卡种全家福）

- **卡壳**：坞内即 D6；独立形 `dc`（圆角 14，raised，正文 padding-left 16）用于归来摘要和设置练习场。图标块 = **类别**：橙 warn（需授权：权限、恢复、安装、登记发布目标）· 紫 flag（升级、失速）· 红 err（发布）· 蓝 info（质量重新验收）· 灰 mute（未知动作、判定失败）· ok 绿（无）。主按钮颜色 = **后果**：蓝 primary 常规，红 danger 只给发布与清理工作树（物理删除，同档）。**危险态环线几何**（owner-followups-1015 #26，2026-10-20 负责人截图）：不可逆卡（推送、清理工作树）的红 30% 环线（`color-mix(in oklch, var(--red) 30%, transparent)`）画在卡本身、跟卡的圆角走，零缝、四边完整、不被裁切。坞内 = `dock-card` 的 1px 内环，卡继承坞的 16 圆角（`border-radius: inherit`），坞的 overlay 环线与投影留在外壳；独立形 `dc` = 1px 外环替换 raised 环线（+ `--shadow-md`），圆角 `--r-panel`。修复即文档：坞内卡曾没有圆角，红内环画在直角盒上，四角从坞的圆角外戳出、与坞环线错开像留缝；不用 `.dock { overflow: hidden }` 裁切（会裁掉焦点环与正文滚动条）。键盘焦点环在卡内按钮上，跟按钮圆角（pill）。截图 `shell-dock-danger-*`。
- **卡种**（decisions#cards）：
  - 阶段盖章：产物行（circleCheck green + 路径等宽 + vN）+ 质量证据胶囊（通过 ok / 未配置 neutral）；驳回 ⌘⌫ · 盖章 ⌘↵。
  - 发布确认：kv（基线 / 目标 / 包含）+ 红字警告块；驳回 · 确认发布（danger，无默认键位以外的捷径）。「包含」行（功能缺口 A6，2026-10-15）取载荷 `commit_count` / `stage_count`：「12 个提交 · 3 个阶段的产物」；提交数未知（没有远端跟踪分支，null）只写阶段，旧卡两者都没有时不出这一行。
  - 推送确认补（owner-followups-1015 #13，ADR 0093 后续裁决 2026-10-17）：推送是日常操作，警告块下加一行 A11 复选（`dock-check`）「允许本项目：推送到 {远程} · {分支}，之后不再问」（`cards.pushRemember`，`data-remember="push"`），默认不勾 = 默认每次问；勾上后确认 = 记（远程, 基线分支）项目共享许可再推送（`confirm_push(qid, remember)`）。之后 ⌘K 推送同一目标不出卡、宿主当场推送并 toast「已推送到 …」（`palette.pushed`），Agent 终端推送同一目标也不再问。键盘批准仍对推送无效。**Agent 终端推送**（权限卡载荷 `push`）画同一推送卡形：图标块红 err / publish + 危险态环线；标题「{角色} 想推送」（`cards.agentPush`），副行「推送 · 终端 git push」；正文命令等宽块 + kv（目标 / 分支，`dock.kvBranch`）；底栏沿用权限底栏（D6），▾ 范围菜单的「允许本项目」写「推送到 {远程} · {分支}」（`projectPermission.action_push`）。**强推**（`--force*`、`+refspec`、删除远端分支、隐式目标、读不懂的推送）= 安全网：副行加「安全网——永远必问」，正文 err chip「强推 · 每次必问」+ 红字「强推会改写远端历史：每次都要你确认，不能记住，托管也不会代批。」（`cards.pushForce` / `cards.pushForceWarn`），无 ▾、无记住；托管开着时这张卡仍留在负责人坞里。**⌘K「推送」**（D18）：目标 = 基线分支的上游远程（行右灰描述写远程名）；基线没有上游时改列每个远程一项「推送到 {远程}」（描述「基线分支没有上游，选一个远程」，`palette.pushTo` / `palette.pushNoUpstream`）；一个远程都没有时执行出错误 toast `palette.pushNoRemote`。不再写死 origin。
  - 流程优化提议：副行「提案盖章 · P-0142 · 生效面」；回放分 chip + 缺独立质量证据 warn chip；查看 diff（ghost）· 驳回 · 采纳（缺证据时禁用，ADR 0069）。
  - 升级裁决（撞限）：估算等宽；驳回，继续 · 同意拨回。
  - 恢复：说明不重放；未知结果行（canvas 底小块）；核查 · 放弃追查 · 继续 ⌘↵。
  - 失速：知道了 ⌘⌫ · 再试一次 ⌘↵（无项目经理或已试过一轮时只留「知道了」）。
  - 失速 · 模型不可用：打开模型服务 · 知道了 · 继续原任务。
  - 发布确认（补设计，owner-followups-1015 #15，ADR 0093：执行已登记的发布目标，不是推送）：卡种 `release`；图标块红 err / publish + 危险态环线（同推送，不可逆档）；标题「发布确认」（`cards.release`），副行「发布 · 执行已登记的发布命令」（`dock.releaseSub`）；kv（目标 = 目标名 / 命令 = 等宽 / 工作目录 = 等宽，空写「项目根目录」/ 凭据 = 凭据名等宽以 · 连接，无则「无」，`dock.kvCommand/kvCwd/kvCredentials/credentialsNone`）+ 红字警告块「发布通常不可逆：将以登记的命令和钥匙串里的凭据执行。每次都会问你，不会记住。」（`cards.releaseWarn`）。底栏左侧「打开设置·发布」ghost（settings 图标，`dock.openRelease`，只是导航：进设置·发布并定位到该目标，补凭据 / 看命令用）；右侧驳回 ⌘⌫ · 确认发布（danger，`cards.releaseConfirm`，无键位：键盘批准对发布无效，toast `decisions.releaseNeedsClick`）。**必问、永不记忆**：没有「允许本项目」复选、没有 ▾ 范围菜单。卡面抄请求时的命令；登记在此之后被改过，确认被宿主拒绝（`errors.release_target_changed`），缺凭据 / 目标已删 / 工作目录不在同理——卡回坞顶 + 红字，什么都没跑，补好后可再点。成功 toast「已发布 {目标}」（`cards.released`）。托管开着时由托管决定行（D9）呈现。
  - 登记发布目标（补设计，owner-followups-1015 #16，ADR 0093 后续裁决：聊天里要求登记，Agent 只拟稿，负责人亲手批准才写入；ADR 0092 模型文本不构成授权）：卡种 `release_target`。**结构**：图标块橙 warn / publish（需授权档，不是不可逆档：登记本身不执行任何东西，无危险态环线）；标题「登记发布目标」（`cards.releaseTarget`），副行「发布目标 · 聊天拟稿」（`dock.releaseTargetSub`）；kv 同发布确认卡（目标 = 拟稿名 / 命令 = 等宽 / 工作目录 = 等宽，空写「项目目录」`release.cwdRoot` / 凭据 = 凭据名等宽以 · 连接，无则「无」，`dock.kvTarget/kvCommand/kvCwd/kvCredentials/credentialsNone`）+ 灰字提示（`dock-hint`，`cards.releaseTargetHint`：「由 Agent 根据聊天拟稿，批准前不会登记。凭据值不从聊天里取——批准后到设置·发布录入。」）。卡面只有凭据名，永远没有凭据值（拟稿疑似夹值时宿主整张拒绝、不出卡）。**动作**：右侧驳回 ⌘⌫（quiet，顶卡显示键位）· 登记（primary，`cards.releaseTargetApprove`，`data-release-target-approve`，**无键位**）；没有「允许本项目」、没有 ▾ 范围菜单、没有「打开设置·发布」。**状态**：待决（默认）→ 点登记：保存即消卡，成功 toast「已登记 {名称}」（`cards.releaseTargetRegistered`，ok），目标出现在设置·发布清单（凭据为未设置，负责人去那里录入）；宿主守门不过（重名 `release_name_taken`、疑似凭据 `errors.release_secret_suspected`、已存凭据值出现在拟稿里 `release_secret_in_target`）= 什么都没登记、卡仍待决，回坞顶 + 红字（可驳回）；卡已被裁决 / 已不存在（`errors.release_proposal_answered` / `release_proposal_unknown`）→ toast；驳回 = 什么都不登记，轨迹记 `release_target_proposal_answered`。**只认点击（⌘↵ 被拦）**：顶卡按 ⌘↵ 不批准，只出 toast「登记发布命令要点按钮——看清命令后点「登记」」（`decisions.releaseTargetNeedsClick`，`handlePendingKey` 返回 `blocked-release`），⌘⌫ 驳回照常。理由：登记后托管可以代批执行这条命令，离开归来连按 ⌘↵ 不能顺手登记一条没看过的命令；代价是多点一下。**托管**：不代批（宿主 `decision_key` 对本卡种返回 None），托管开着时这张卡仍留在负责人坞里（同强推）。排序与发布同档（SEVERITY 0）。**出处**：票 16（`.scratch/owner-followups-1015/issues/16-chat-triggered-release.md`）；原型无此卡，结构复用发布确认卡的 kv 与 D6 卡壳，不新增 token、不新增类（`dock-hint` 沿用）；vitest `ui/src/ReleaseTargetCard.test.tsx`。
  - 工作树确认（补设计，Wayfinder-07 补充 A）：图标块红 err（物理文件系统写入，同发布档）；副行「工作树确认 · 创建 / 清理」；kv（操作 / 绝对路径 / 基线 branch · commit 前 8 位 / 会话）；清理时加一行「只在干净、停在基线 commit 时删除检出目录，分支与提交保留」；驳回 ⌘⌫ · 创建工作树 / 清理工作树 ⌘↵（清理用 danger，创建用 primary）。每次必问，没有「记住」。确认时事实已漂移：卡收起，toast 写原因码 `worktree_binding_drift`。托管下由托管决定行（D9）呈现。
  - 安装 MCP：命令等宽 + 出网 / 需要凭据 chip + 「装完不自动授权」；驳回，继续 · 批准并安装。
  - 质量重新验收：类别行 + 命令 + 状态；取消 · 确认并重跑。
  - 自动判定请求失败：副行「这不是判定结论 · 模型返回超时」；重新判定 · 拒绝 · 允许一次。
  - 未知动作：kv（谁 / 做了什么 / 能否核对）+ 处理理由（A9 必填）；按钮（R-03 拍板）：核对（default，支持核对时出现）· 放弃追查（quiet，须勾「我了解放弃追查后不会重放该动作」）· 重试（default）；理由空时后两者禁用。处理后在时间线给「继续原任务」入口。
  - 权限询问：见 D6；组合按钮「允许一次 ▾」只在能可靠界定范围时出现。
  - 电脑动作：kv（应用 / 动作 / 目标 / 理由）+ 「结果不确定时，先观察再继续」；拒绝 ⌘⌫ · 执行这一次 ⌘↵，不提供「记住」（control#action）。
    - **落地（票 16B）**：图标块 err + pointer；标题「{角色} 想在「{应用}」里{动词}」（无应用时「{角色} 想{动词}」），副行「电脑动作 · 原生应用 · 每次确认」。kv 只写宿主载荷有的：应用 = 载荷 `app`（gap D8：「显示名 · 窗口标题」，显示名缺失回退 bundle id，都没有则不出该行、标题用无应用形；不再读入参 app_id——click 没有、activate 是不透明回执）、动作 = 由 op 与参数拼出的等宽调用式、目标 = element_id（有才出）、理由 = 入参 `reason`（有才出，原文照写，gap D6）。**截图缩略（gap D6，2026-10-16）**：载荷 `screenshot` 非空时正文改两栏 `grid-cols-[200px_1fr]` gap 14，左栏 = D19 截图缩略的 card 变体（宽 200、16:10、`--r-sm`、card 阴影、无说明行），点开 / ↵ 走 D19 同一放大模态（放大时裁决快捷键被拦）；为空时单栏只出 kv。**目标圈（gap D8，2026-10-17）**：缩略上 22px 圆，`box-shadow: 0 0 0 2px var(--red), 0 0 0 6px color-mix(in oklch, var(--red) 25%, transparent)`（CSS `.computer-target-ring`，原型形制），`aria-hidden`、不挡点击；位置 = `computerTargetRing.ringPoint` 把动作 x/y（观察截图像素）按 16:10 框的 object-cover 裁切换算成比例。只在全部可证时画：op 为 click / drag、入参 snapshot_id 与缩略 snapshot_id 相同、载荷带 `image_width/height`、加载出的像素尺寸与之完全一致、点不落在裁掉的部分；任一不成立不画（画错位置会诱导批准，比不画更坏）。~~drag 只圈起点。放大模态不画圈。~~ **followups 第 11 项（2026-10-17 负责人裁决；owner-followups-1015 #04 已落地）**：drag 两圈各带序号「1」（起点）「2」（终点），不随语言、不加 token，仍无连线。**序号底衬（owner-followups-1015 #30 第 1 项，2026-10-20 负责人裁决）**：#04 的圈心裸 11px `--red` 字落在彩色 / 绿色控件上认不出，改为圈外一角的实心底衬——16px 圆（与目标圈同为 rounded-full），`--red-strong` 底 + 白字 11/600 tabular-nums（白 × red-strong 浅 5.2 / 深 5.0:1，与底下截图无关；白色字面量同「主按钮 / 危险按钮」）+ 1px `--surface` 描边（把底衬与红色 / 深色底分开）；圆心在圈心沿 45° 外移 14px（22px 圈框内 `top/left` = −11 或 17，整像素，内缘不进圈内，不遮目标）；挂哪一角朝截图中心（`computerTargetRing.ordinalCorner`：圈在右半挂左、在上半挂下，正中默认右上），贴边不被缩略 overflow 裁掉。实测（Chromium，深浅 × 1×/2×，底色 surface / green / red / red-strong / accent / 条纹）：白字对比 5.24（浅）/ 5.00（深）恒定，数字墨迹中心偏离底衬中心 ≤0.5 CSS px。被否决：圈心实心底衬（盖住目标）；字描边 / 文字阴影（不立新阴影，彩色底上仍糊）。缩略与放大模态同一组件（`DesktopToolDetails.TargetRings`）所以一致；终点被缩略裁掉只剩起点圈时仍写「1」；click 一圈不写序号；序号只是视觉，圈整组仍 `aria-hidden`（读屏读 kv「动作」调用式）。不可证时整组或单圈不画的规则不变。**review R4（2026-10-17）**：drag 画起点 + 终点两圈，同一形制（`data-ring` = start / end），不加连线（原型没有拖拽画法；方向由 kv「动作」调用式 `drag(x, y → to_x, to_y)` 写明）；终点入参 `to_x / to_y` 不可证（缺失、非有限数、越界）整组不画，可证但落在缩略裁掉的部分只少那一圈。放大模态也画圈：图框贴合图本身（不留 object-contain 边），按图本身宽高比换算（x / w、y / h），同样只在加载像素与记录尺寸一致时画。底栏左说明占满剩余宽度（外壳空说明位收起），主按钮「执行这一次」= 单次允许；安全网必问，无范围菜单。判定失败时仍用通用权限卡形。
- **shadcn**：Card + ButtonGroup + DropdownMenu。
- **出处**：decisions#cards、decisions#dock、control#action。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见卡种 | 白 13% 内环（独立形） |
| 悬停 | 按钮悬停 | 同浅色 |
| 按下 | 按钮按下 | 同浅色 |
| 聚焦 | 顶卡按钮带键位 | 同浅色 |
| 禁用 | 采纳缺证据、未知动作缺理由时主按钮禁用，旁写原因 | 同浅色 |
| 加载 | 提交中按钮环形加载，卡随后消失 | 同浅色 |
| 错误 | 底栏上方红字；过期卡（世代变更）显示「已失效」neutral chip 且按钮禁用 | 同浅色 |

### D9 托管决定行 ManagedRow 与托管报告 ManagedReport

- **决定行** `mg-row`：card，圆角 12，padding 10 12，上下距 6。头：24 `mg-av` + 「托管」13/600（作者固定为托管，不冒充负责人）+ 动作文字 + 参数 chip + 弹簧 + 结果 chip（已执行 ok / 已生效 ok / 范围外 neutral / 未完成 warn / 失败 err）；下一行 `r`（12.5 ink-2，左缩 32）「理由：…」。
- **报告**：card；头（bot + 「托管报告」14/600 + 时段 + 导出 ghost xs）；KPI 四格（系统决定 / 完成 / 未完成 / 花费）；「未完成」组置前（circleX 红 + 标题 + 原因 12.5 ink-2 + 下一步按钮 xs）；「已完成」组（circleCheck green + 标题 + 证据 chip「真实检查」「项目内」「有质量证据」）；「另外 N 项」折叠。
- **外部操作**（补设计，依据 ADR 0087 与 978bd3e 票 05；原型缺失）：报告末尾一组「外部操作」，列表行 = 类型 chip（本机文件 / 应用 / MCP / 浏览器，neutral sq）+ 目标等宽 + 动作 + 决定 + 结果 chip + **核实标记**（宿主已核实可恢复 = ok「可从废纸篓恢复」并写原路径 · 宿主已核实未移动 = neutral「未移动」· 宿主未核实是否删除 = warn「宿主未核实」）+ 时间 11.5 ink-3 + 「在时间线中查看」ghost xs。空时 A19 小号「没有外部操作」。
- **出处**：managed#running、managed#report。
- **补设计（票 08，2026-10-14）**：结果 chip 只取宿主 `ManagedRecord.result`（done / incomplete / failed）；done 内按动作分「已执行」（allow / install / push / run_checks / retry 等；push 原 publish，ADR 0093）、「已生效」（accept / adopt / confirm 等）、「已拒绝」neutral（deny / reject / refuse / abandon / end；原型「范围外」写的是原因，宿主不给这一分类）；历史里查不到的行不出 chip。决定行不折进系统事件组，「决策」过滤档可见。KPI 第四格用「失败」代替「花费」（托管无花费读）；报告头不写时段（同 D7）；「导出」不做（无导出 IPC）；已完成行的依据 chip 写「模型选择 / 宿主规则」（宿主没有「真实检查 / 项目内 / 有质量证据」分类）；下一步按钮统一为「在时间线中查看」。核实标记用短标签，完整说明放 title。
- **功能缺口 A2–A5 补齐（2026-10-15，替代上一条中的对应缺省）**：结果 chip 新增「范围外」err——宿主 `ManagedRecord.scope = out_of_scope`（core 封闭表：缺发布目标 / 凭据、需要登录、宿主无法排除外部删除、绝不降低验收标准），优先于未完成 / 失败显示；报告头写时段「14:20 – 15:02 · 42 分钟」（`managed_summary` 的最近一次托管，仍在托管时止于现在）+ 「导出」ghost xs（export 图标，tooltip 带 `managedExport` 绑定）——导出为当前语言的 Markdown，Tauri 走保存对话框 + `export_managed_report`（只收 .md），浏览器 dev 下载；KPI 第四格改回「花费」（本次托管时段花费，时段内有成本未知的用量时写「至少 ¥x」），失败并入「未完成」格；已完成行依据取 `ManagedRecord.evidence`：真实检查 / 有质量证据 / 宿主已核实 / 项目内 / 模型选择 / 宿主规则（只有 via = host 且原因码在表内的才给证据档）。

- **review R2 补齐（2026-10-17，替代票 08 条中「下一步按钮统一为『在时间线中查看』」）**：「未完成」行的下一步按钮 xs 取宿主 `ManagedRecord.next`，一行一个，接已有入口：补钥匙 / 打开模型服务 → 设置 · 模型服务；查看用量 → 设置 · 用量；打开 MCP 服务 / 打开技能 → 对应分区；定位到卡 → 待决坞展开并翻到该卡（卡不在坞里，即托管仍开着，回落时间线）；查看证据 / 在时间线中查看 → 时间线定位。报告在对话框里时先关对话框。原型的「配置发布目标」由 owner-followups-1015 #15 接上：发布卡因缺目标 / 目标被改 / 缺凭据（`target_missing` / `target_changed` / `credential_missing`）未完成的行，下一步 = 「配置发布目标」（`release_targets`，`delegation.nextAction.release_targets`）→ 设置 · 发布并定位到该目标（target = 目标 id）。推送卡的 `target_missing` 指 git 远程没配（ADR 0093：推送目标不是发布目标），仍是「在时间线中查看」。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 报告行 `--hover` 底 | 同浅色 |
| 按下 | 行按下（跳时间线） | 同浅色 |
| 聚焦 | 焦点环 | 同浅色 |
| 禁用 | 不适用 | 不适用 |
| 加载 | 报告首读骨架 | 同浅色 |
| 错误 | 读取失败 C5；空历史不写「全部成功」，写「还没有托管决定」 | 同浅色 |

### D10 托管开启说明 ManagedConfirmation

- **结构**：A17 AlertDialog，宽约 560。头：bot 图标块（info）+ 「为 todo-pwa 开启托管？」；正文说明；两列 inset 块「系统可以」（check green 列表）/「系统不会」（x 列表）；三行信息（refresh「同一决定最多纠错 3 轮…」· chart「仍受项目预算约束：本月剩余 ¥61.4」· flag「做不到的会如实报告『未完成』…」）。
- **R-01 拍板（按 ADR 0087 改写原型文字）**：「系统不会」去掉「删除项目外的文件、项目或云端文档」，改为「本机删除只移到废纸篓」，其余条目保留（新增发布目标、登录、付费、管账号；改凭据与受保护策略；降低验收标准；手动专用技能不由托管触发）。信息行之后加 alert 图标行「外部应用、MCP 和浏览器里的删除宿主无法拦截，只会如实汇报」；Linux 再加「托管期间不运行命令行」。
- **按钮**：取消 Esc（默认聚焦）· 开启托管（primary，无默认键位）。
- **出处**：managed#enable。
- **补设计（票 08，2026-10-14）**：「系统可以 / 系统不会」两列沿用产品原文条目（同票 07 偏差 4 的裁决，均已符合 ADR 0087）；预算信息行不写金额（无预算读）；Linux 行始终显示（文字自带「在 Linux 上」）。
- 矩阵同 A17。

### D11 模型请求恢复项 ModelRecoveryItem

- **结构**：时间线内与坞内是**同一事项**。时间线形：消息式头（头像 + 角色 + 用途 chip「派活」）→ 状态块：
  - ① 自动重试中：像素格 + 「派活请求中断，正在重连」+ 等宽「第 2 次 · 剩余 0:38」+ 「停止」ghost xs；说明 12.5 ink-2。
  - ② 已停止 / 预算耗尽：alert 橙 + 标题 + 原因 chip；kv「已自动重试 3 次（1 分钟）」「决策模型 …」；「尝试历史（3）」折叠（等宽时间 · 码）；按钮：重试 ⌘↵（primary）· 改用主对话模型 <模型> 重试（default，无批准键）；不提供「放弃这次派活」（R-09 拍板）· 说明 12 ink-3「换模型只作用于这一次请求，不改模型槽配置。」
  - ③ 认证 / 配置 / 额度：key 图标行「…钥匙无效（401）· 重试不会成功」+ 「更新钥匙」「用量与额度」，不出重试。
  - ④ 中途失败续接：半截回复 + 「未完成」chip；inset 行「已保留 3 次工具结果 · 不会重放」；新尝试另起「第 2 次尝试 · 从中断处继续」。
  - ⑤ 重开后旧任务与新指令关系不明：D8 卡形，undo 图标；「不会自动发送」+ 按新指令执行（alt+mod+U）· 继续原任务（alt+mod+C）；批准键不触发。
- **补设计**（原型缺失）：⑥ 已恢复：块收为一行 sys 形「已恢复 · 第 2 次成功」绿字（原地变化，不新增行）· ⑦ 已被取代（superseded）：一行 ink-3「已被新指令取代：<原因>」· ⑧ 结果未知（unknown）：同 ② 形，图标 alert 灰，标题「请求结果未知」，只给「重试」与说明。⑨ 最近一次托管拒绝（last_refusal）：块内 12 ink-3 一行「托管未重试：<原因>」。
- **向导与设置内**：同组件原地显示（feedback#model-recovery notes）。向导步骤内为 inset 块：C5 头 + 「重试 alt+mod+Y」「停止 alt+mod+X」；提示词译文失败：译文页签内红字 + 保留缓存译文 + 「打开模型服务」。
- **出处**：feedback#model-recovery、feedback#errors。
- **补设计（票 08，2026-10-14）**：③ 钥匙行出现时「重试」按钮保留、降为 default——宿主 `can_retry` 仍为真，修好钥匙后这是唯一回路，去掉会把事项卡死；「更新钥匙」只给钥匙类码（missing_credential / credential_store / authentication），配置类仍叫「打开模型设置」。① 不画进度条（宿主只给截止时刻，不给窗口起点）——**票 16B 撤销**：宿主补发 `retry_window_ms`，① 画进度条（已过时长 / 窗口），等宽「第 N 次 · 剩余 m:ss」每秒刷新；旧事件无窗口长度时只出倒计时。原因 chip 走 `modelRecovery.code.*`。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 按事项状态 ①–⑨ | 同浅色 |
| 悬停 | 按钮悬停；历史折叠头悬停 | 同浅色 |
| 按下 | 按钮按下 | 同浅色 |
| 聚焦 | 顶部事项按钮带键位（批准键只给「重试」） | 同浅色 |
| 禁用 | 重试中「重试」不渲染；modalScope 非工作台时点按出提示 | 同浅色 |
| 加载 | ① 即加载态；按钮提交中环形加载 | 同浅色 |
| 错误 | ②③⑧ 即错误态 | 同浅色 |

### D12 推荐卡 RecommendationCard（视觉方向）

- **结构**：卡；头（palette 图标块 + 「选一个视觉方向」+ 副行「UI · 3 个方案 · 方向未定前不写界面文件」）；三列方案缩略（圆角 10，选中 = 缩略图 `--accent` 1.5px 内环 + 左上 8 「已选」info chip + 实心 radio（`.radio.on` 形：5px accent 内环），整列不铺 accent-tint 底（补设计，票 04：tint 底会吞掉同色 info chip，原型也只在缩略图上描边）；名 13/500 + 说明 12 ink-3）；底：左「沿用你上次的视觉指导」信号文字 + 右「放大对比」default · 「用这个方向」primary。
- **出处**：decisions#design。
- **变体：头像提案卡（owner-followups-1015 #20）**：同形，方案列换成方形头像格、每格两颗 ghost「换一张 / 跳过」、底栏主按钮「全部应用」；不是待决卡、不在坞内。结构与状态见 C1「头像提案卡」。
- **功能缺口 A7（2026-10-15）**：底栏信号 = 三道 3×10 `--green` 竖条（圆角 1，gap 2）+ 12 ink-2「沿用你上次的视觉指导」，只在宿主 `DesignDirection.previous_guidance` 存在时出现（负责人上一次**亲手**确认的方向或已有规范，跨项目记录；托管代选不算），title 写指导原文；没有时底栏左侧写「方案版本 N」。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 未选时主按钮禁用 | 同浅色 |
| 悬停 | 方案 `--hover` 底 | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 方案为 radio，方向键切换 | 同浅色 |
| 禁用 | 托管中由托管决定，卡不出现 | 同浅色 |
| 加载 | 缩略图加载骨架 | 同浅色 |
| 错误 | 缩略图读取失败：块内 image 图标 + 「预览不可用」 | 同浅色 |

### D13 产物视图 ArtifactView

- **结构**：子头（fileText + 路径 + 「代码 · 后端 · 交接说明 1 段」+ A7「内容 / 对比」+ 版本链胶囊「v1 v2 → v3」当前对比两端 `--hover-2` + `+2 −1` + 复制）→ D15 代码视图 → 底部交接说明（message 图标 + 「交接说明 · 后端」+ 正文 13，inset 底，上线 `--line-soft`）。
- **出处**：canvas#artifact。
- 矩阵：同 B7（内容加载骨架；读取失败 C5）。版本胶囊悬停 `--hover`，聚焦焦点环，单版本时「对比」禁用。
- **补设计（票 09）**：单版本时「对比」禁用并在 tooltip 写原因「只有一个版本，无可对比」；对比时版本链起点 `--hover-2`、终点 info（accent）胶囊，中间 arrow-right。子头右侧在 A7 前加状态胶囊（A4：待恢复 / 待定 warn、有效 ok、已盖章 info、被取代 line）。Markdown 产物默认渲染预览、可切源码，预览排版同 D14。交接说明取交付该版本的 Agent 的交付消息；没有时不出底栏、元信息不写「交接说明 1 段」。复制（`copyArtifact`）与选区浮条动作（`selectionExplain / selectionRewrite / selectionSend`）进 keymap，默认不绑定，tooltip 显示当前绑定。

### D14 文件编辑器 FileEditor 与文件树 FileTree

- **文件树**：宽 210（160–360），右线 `--line-soft`，padding 8 6；根名 + 新建（⌥⌘N）/ 刷新（⌥⌘R）ibtn sm；行 `tn` 28 高圆角 6 13px ink-2，chevron + 类型图标 + 名；选中 `--accent-tint` 底 `--ink`；改动标记 M（12 等宽 orange）。
- **编辑器**：子头（面包屑「todo-pwa › README.md」+ warn 点「未保存」+ A7 编辑 / 预览 / 对比 + 保存 ⌘S primary sm）；Monaco 正文；预览为 Markdown（16/600 h3，13.5/1.7 段落）。
- **选区浮条** `selbar`（补 Selection Actions）：38 高胶囊 overlay，padding 0 5 0 12：「描述修改…」输入 + info「解释」+ wand「改写」+ 发送 › ；选区 `--accent-tint` 底（`.hl` 圆角 3）。「改写」把选区作为引用填进输入条，不直接发。浮条打开期间选区以 `--accent-tint` 钉住（CSS Custom Highlight，焦点进浮条输入后原生选区失色也不丢；票 16a canvas#file，`SelectionBar.highlight.test`）。
- **补设计（票 09）**：浮条三个动作都只填输入条、不发送——填入「动作前缀（i18n）+ `路径:起-止` 引用 + Markdown 引用块」，「描述修改」没写描述时等同「改写」；全宽时先回到并排（输入条随对话收起）再填入并聚焦。浮条贴在选区下方，选区来源：编辑态 Monaco 选区、预览 / 产物代码视图 DOM 选区（代码行给行号）。文件树宽度可拖（B8 第三实例：160–360，停在下限不吸附，双击还原 210），存 `hexagon.layout.tree`。Markdown 预览复用对话正文排版但不带气泡外壳：padding 22 28，正文限宽 640，列表带项目符号。离开未保存的触发点：切项目、关文件页签、进设置。
- **出处**：canvas#file。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 选区 accent 16% 叠加 |
| 悬停 | 树行 `--hover` 底 | 同浅色 |
| 按下 | 树行按下；可拖到输入条形成路径块 | 同浅色 |
| 聚焦 | 树为 `tree` 角色，方向键导航；编辑器自有焦点 | 同浅色 |
| 禁用 | 非 md 文件「预览」禁用 | 同浅色 |
| 加载 | 树节点展开中 `.ring` xs；文件读入骨架 | 同浅色 |
| 错误 | 保存失败：子头红字 + 保留缓冲；离开时 D17 | 同浅色 |

### D15 代码视图 CodeView / Diff

- **结构**：12/1.75 等宽，padding 10 0；行号列 44 宽右对齐 ink-3，右距 14，不可选；新增行 `--green-tint` 底、行号 green；删除行 `--red-tint` 底、行号 red；语法色见 foundations §1.5。
- **出处**：canvas#artifact、workbench#resize。
- 矩阵：默认见结构（深色 tint 叠加）；悬停 行 `--hover`（补设计）；按下 / 禁用 不适用（只读）；聚焦 = 容器可聚焦以键盘滚动，焦点环；加载 = 首帧未染色时保持等宽纯文本（沿用高亮缓存）；错误 = 超大文件截断 marker 原样显示。

### D16 Agent 详情 AgentDetail

- **结构**：头卡（40 头像可换图 + 名 15/600 + 职责 · 上级 12.5 ink-2 + 右侧「休眠」default / 休眠时「唤醒」primary；第二行 cpu chip 模型 + 「出图：未配置」neutral + 状态 chip「工作中」）→ A7 页签「活动 / 职责 / 用量」→ 活动 = Task Rows：胶囊卡行（状态圆：完成绿实心勾 / 进行中 ring / 失败红 x）+ 粗标题 + 灰 meta + 结果 chip + ▾，展开子步骤左竖线缩进，右侧等宽数值 → 底部用量两行（上下文 84K/200K 进度 A12、本项目花费）。
- **出处**：canvas#agent。
- **补设计（票 09）**：Task Row = 一个回合（turn_started 起，turn_finished / turn_failed 收），回合外的零散事件各成一行；标题取回合里最后一条 Agent 消息首行，没有消息时取最后一步「动作 · 对象」；只有最后一个未收尾回合且 Agent 正忙才画进行中 ring，更早的未收尾回合按完成画（窗口截断，不画假转圈）。底部用量两行钉在页底，活动列表在其上独立滚动。「出图：…」胶囊（功能缺口 C2 补回）：neutral，读宿主出图槽位读模型（`ProvidersView.image_generation`，精确绑定 `image` 槽）——未绑「出图：未配置」、绑了不支持出图的模型「出图：{模型}（不支持出图）」、支持「出图：{模型}」；tooltip 写明「Hexagon 目前还不会自己出图，这里只显示绑定」。设置「模型服务」槽位表新增「出图 image」行，与 jev 一样未绑写「未配置」、不写回落默认。
- **补设计（票 16a，canvas#agent）**：头卡 cpu chip 写模型展示名（`TeamRow.model`），解析不到时退回槽位标签（`ToolChips.test`）；A7 页签轨道拉满头卡宽度。
- 矩阵：同 A8（行悬停 `--hover`、展开焦点环、加载骨架、失败行 err chip）；休眠时头卡 opacity 不变（只在侧栏半透明）。

### D17 离开未保存 LeaveGuard

- **结构**：A17 Dialog：标题「README.md 有未保存的修改」+ 说明「离开前要保存吗？放弃后修改无法找回。」+ 按钮：放弃修改（ghost 红字，左）· 取消 · 保存 ⌘S（primary）。
- **出处**：canvas#leave。矩阵同 A17（首焦「保存」，Esc = 取消）。
- **补设计（票 09）**：多个文件同时未保存时标题写「N 个文件有未保存的修改」，保存 = 逐个保存，任一失败则留在原处并提示；「放弃修改」把缓冲回到已保存文本并清脏标记（进设置时编辑器不卸载，不回填会留着脏稿）。「取消」带 Esc kbd。修复记录（票 16a，canvas#leave）：外壳 `gap-3 p-5` 又叠子项 `mt`，标题、说明、按钮行间距翻倍；改为 `gap-0 px-5 pt-5 pb-3.5`，与 ConfirmDialog 同形（`App.canvasContent.test` D17 断言）。

### D18 命令面板 CommandPalette

- **结构**：Dialog 居中偏上，宽约 560，overlay；搜索行（search 图标 + 输入 + Esc kbd）+ 分隔线 + 分组（指令 / 导航 / 快速打开，组标题 11.5 ink-3）；行 = 图标 + 名 13/500 + 灰描述 + 右侧 kbd；底栏「↑↓ 移动 ↵ 执行」+ 「全员休眠等危险指令需二次确认」。
- **shadcn**：Command in Dialog。
- **出处**：composer#palette。
- **补设计（票 07）**：导航组 = 开关侧栏 ⌘B · 开关画布 ⌥⌘B · 画布全宽 / 并排 ⌘\ · 专注模式 ⌘. · 回到对话 ⌘N · 查看流程与质量检查 · 打开设置 ⌘,（设置页内唤起时不出）· 关闭画布页签 ⌘W（有页签才出）。新语义图标 focus（专注模式）、flow、test（foundations §7）。快速打开组：产物行 = file-text + 等宽路径 vN + 「产物」，Agent 行 = 18 头像 + 角色名 + 「Agent」。用 shadcn Command（cmdk，2026-10-14 负责人裁决引入，替代票 07 的自绘 listbox）：↑↓ 循环、↵ 执行、option / aria-selected 由 cmdk 提供；过滤关掉 cmdk 打分（`shouldFilter=false`），仍由 `filterPaletteItems` 做关键词匹配与最近使用置顶。
- **补设计（owner-followups-1015 #15，ADR 0093 后续裁决「⌘K 拆推送 / 发布…」）**：指令组「发布…」（publish 图标，`palette.requestRelease`，关键词 release / publish / deploy / 发布 / 发版），面板打开时读一次发布目标：读取中灰显写「正在读取发布目标…」；**0 个**灰显不可选，灰描述写因「还没有发布目标，去设置·发布登记」（`palette.releaseNone`，读失败同此）；**1 个**灰描述写目标名，↵ = 发起（入队发布确认卡并展开待决坞，不在面板里执行）；**多个**灰描述「N 个目标」，↵ 不关面板、进选择步：组标题与输入框占位改为「选择发布目标」（`palette.releaseChoose`），每个目标一行（名 + 灰描述命令），↵ 发起该目标；空输入框按退格回到全部指令。行 `data-palette-item`；灰显行 `data-disabled`（A16 禁用矩阵）。
- 矩阵同 A16；空结果用 A19 小号（feedback#empty「没找到『部署』」）。

### D19 电脑操控 ComputerControl

- **头部控制状态**：chip warn 带脉冲点「QA 正在控制浏览器」+ 「暂停电脑操作」danger xs + kbd 渲染 `desktopPause` 当前绑定（R-05 拍板：照 keymap，原型 ⌃⌥⌘. 只是示意）。
- **Agent Screen 浮窗** `ascreen`：300 宽，圆角 14，overlay，padding 8；画面 16:10 圆角 9；标签行「Agent 的屏幕」+ 「工作中」chip + 打开真实应用 / 展开 / 隐藏 ibtn sm；可拖动。
- **截图证据**：工具行下 120 宽缩略（圆角 8，card）+ 说明「点击放大，Esc 关闭」。
- **面板**（control#panels）：Popover，Task Rows 勾选行（circleCheck green 已授权 / alert orange 待同意 + 「同意」xs）、当前控制者行（释放控制 / 清除截图 / 暂停）、项目浏览器块（打开 / 连接我的 Chrome、警示 inset 块、已连接行 + 断开）。
- **预检提示**（control#readiness）：卡，image 图标块 warn + 标题 + 说明 + 「打开模型服务」「仍然发送」+ 关闭 x；只提示不拦截。 说明（票 16B）：角色不支持视觉且宿主报了模型时点名模型展示名——「QA 绑定的模型 GPT-6 mini 不支持图像输入。可以换成支持视觉的模型，或者继续发送（只用文字描述）。」；报不出模型时用通用句。
- **补设计**（票 14，原型只有「QA 正在控制」一态）：
  - 头部控制状态四态：在控制 = warn + 脉冲点（「QA 正在控制浏览器 / 电脑」，有浏览器会话连接时写浏览器）；别的项目持控 = warn「另一个项目正在控制电脑」（不借本项目角色名）；已暂停 = neutral + pause 图标「电脑操作已暂停」，此时不出暂停按钮（继续在面板里）；启用空闲 = ok + 绿点「电脑操作已启用 / 项目浏览器已连接」。电脑操作停用且无浏览器连接时整块不渲染。chip 是弹层触发器（A4 外观 + 按下 / 焦点环），弹层 340 宽，电脑操作块在上、项目浏览器块在下，中间 `--line-soft` 分隔（原型并排两张是图集排版）。
  - 电脑操作面板：项目同意行已同意时右侧「已同意」+「撤回同意」ghost xs（即停用）；当前控制者为空时写「没有 Agent 在控制」；截图准备未就绪时在勾选块下出状态行 + 「重新检查截图」；结果未知出橙字一行；底行「本机截图 N 张 · 实际承载授权的应用：…」。
  - 项目浏览器面板：选项行右侧各带 xs 按钮（「打开」「连接」），选中 = 已连接的那种模式（radio on）；禁用原因写在选项下一行（「电脑操作已暂停：恢复后才能打开或连接浏览器。」/ 未启用 / 读取中），按钮 tooltip 同写原因；警示块另加一行 ink-3「断开不会关闭已有标签页」。
  - Agent Screen：两种目标（浏览器 / 桌面应用）并存时画面下出 A7 分段控件切换来源；画面无帧时居中 ring + 「正在加载预览…」或「预览暂不可用」；默认锚点 right 20 · top 64，展开 560 宽；浮窗不放暂停 / 继续（头部与面板各有）。
  - 预检卡：只缺截图准备时标题为「截图还没准备好」，左按钮为「电脑操作」（进设置「权限」）；模型问题时左侧两个按钮：「打开模型服务」（cpu 图标，进设置「模型服务」，原型入口，票 07 补回；动作 `computerModelServices`）+「检查角色模型」（bot 图标，进设置「团队」，票 14 落点保留）；位置在输入条正上方、与工具行同列（D1）；「仍然发送」只在输入条提供发送时出现；关闭只收起当前这组提示。
- **补设计（功能缺口 C1 / C4，2026-10-15）**：
  - 离开检查点：切换项目时宿主暂停本项目持有的电脑通道并留 checkpoint。回到项目后头部控制状态第五态 = warn + pause 图标「电脑操作已暂停 · 可继续」（优先于「已暂停」）；面板在勾选块下出 `--orange-tint` 块（圆角 `--r-card`，padding 12）：标题「离开此项目时已暂停」13/600 + 「切换项目时已暂停 {角色} 的电脑操作。」+ 有进行中动作被取消时加一行「进行中的动作已取消，结果未确认。继续时会先重新观察屏幕，不会重放这个动作。」+「继续」xs（渲染 `desktopResume` 绑定，= 显式 resume，结清 checkpoint）。没有自动继续。
  - 状态来源：头部 chip、电脑操作面板、项目浏览器面板、设置暂停按钮、任务前检查卡共用一份宿主读（`useDesktopStatus`，单个 2 秒定时器，隐藏窗口跳过，焦点 / `hexagon:desktop-status-changed` 重读，切项目中不读）。Agent 屏幕（1 秒取帧）与元素引用（1.2 秒取选择）读各自通道，不并入。
- **出处**：control#screen、control#action、control#panels、control#readiness。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 控件悬停；浮窗标签行出拖动指针 | 同浅色 |
| 按下 | 按下；浮窗拖动中 opacity .9 | 同浅色 |
| 聚焦 | 焦点环 | 同浅色 |
| 禁用 | 电脑操作暂停或停用时「打开」「连接」禁用并写原因，安装引导仍可点 | 同浅色 |
| 加载 | 连接中：「正在连接…请完成浏览器扩展提示」+ ring | 同浅色 |
| 错误 | 授权缺失行 alert 橙 + 前往系统设置；连接失败 C5 | 同浅色 |

### D20 用量卡 UsagePopover

- **结构**：Popover 约 300 宽：头「本月用量」+ 「详情 ›」ghost xs；大号「¥38.6」22/600 + 「/ ¥100 上限」+ tokens 等宽；迷你 Area（90 高，chart-1）；两格 kv（14 天撞限 / 机械压缩）；12 ink-3 恢复层阈值说明。触顶版：alert 红头「已达用量上限」+ 金额 + 说明 + 「查看详情」「提高上限」。
- **补设计**（票 12）：未知费用与在途预占在金额下单列（不混进已知金额）；触顶版卡外 1px `--red` 40% 环；「提高上限」去设置「用量」分区，设置里嵌同一张卡时就地编辑上限；说明只写「新的模型请求会被拒绝，进行中的回合会收尾」（原型里的失速监视一句不是现有行为，未采用）。
- **出处**：usage#quick。
- 矩阵同 A16（加载骨架、失败 C5）。

---

### D21 执行计划 TaskPlan（补设计，待实施）

- **出处**：2026-10-22 负责人要求 TaskBoard 进度进入工作会话区，并符合 ui-styling/shadcn；[ADR 0099](../../adr/0099-autonomous-task-planning.md)、[TaskBoard T5](../../../.scratch/agent-runtime-hardening-2026-10-22/taskboard.md)。参照官方 [Radix Plan](https://ui.shadcn.com/docs/ai-elements/radix/plan) 的 Trace 组合；未实施、未截图验收。
- **位置与结构**：对应 Agent 工作段内，一份激活一份只读清单；折叠行 = 列表图标、标题「执行计划」、Agent 身份、完成/受阻计数、展开箭头；展开为有序步骤与可选原因/执行依据。沿对话阅读列，不新增悬浮层、固定面板、Card 阴影或外层气泡。当前工作段原位更新，历史关联原激活。
- **shadcn**：Trace → TraceCollapsible → TraceCollapsibleTrigger/TraceCollapsibleContent；步骤为 TraceLine/TraceIcon/TraceTitle/TraceDescription，Badge/Skeleton/Button 复用现有组件。沿项目 Radix，不迁移 Base UI、不用旧 Card Plan、不引入 AI SDK/useChat。领域包装仅映射可信快照和展开状态。
- **视觉**：标题/步骤用 foundations 正文档、`--ink`，说明/计数 `--ink-2`，时间/水位仅辅助 `--ink-3`；连接线 `--line-soft`，悬停 `--hover`，焦点环沿组件 §0。行距/间距用基础刻度、flex/gap；图标沿既有 Icon/lucide 接缝。不新增色/圆角/阴影，不用 raw 色值、手写 dark 色或整卡 shimmer。摘要可截断，展开后可读全文；受阻原因不能只藏 tooltip。
- **计数**：如「Agent 已完成 2/5 项 · 1 项受阻 · 1 项已停止」。分母包括 stopped，停止不算 done；子代理另列，不挤入手动分母。仅子代理或无清单不渲染 0/0 Plan。不显示百分比/ETA。done 是 Agent 自报，有依据链接也不显示「验证通过」。
- **控件边界**：无勾选、拖排、批准执行、再次执行、一键完成。trigger 内不嵌套 Button/链接；查看依据和读取重试在明细/同级动作位，复用原入口/权限。改变方向走输入条，真正裁决走原待决坞。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 / open | 「待开始」+ 空心图标、`--ink-2`；Trace pending | 同浅色 |
| in_progress | 「当前步骤」+ 进行图标；仅宿主确认此激活仍执行时 Trace running；暂停时静态「任务已暂停」 | 同浅色 |
| blocked | 「受阻」+ 可见原因，既有 warn Badge/orange-ink/tint；静态等待图标，不映射 error/done | 同浅色，token 自动换值 |
| done | 「Agent 已完成」+ 勾图标（可用 green-ink）；无依据注明「Agent 自报」，有依据仅给查看入口 | 同浅色 |
| stopped | 「已停止」+ 停止图标、`--ink-2` 和原因；不使用完成勾图标 | 同浅色 |
| 子代理未交还 / 未确认 | 独立区显示最近确认状态与「等待交还」/「状态待确认」；不推断终态，不持续假转圈 | 同浅色 |
| 读取中 | 现有 Skeleton；同根旧快照保留并标「正在刷新」，aria-busy | 同浅色 |
| 读取失败 / unverified | InlineError 与「进度尚未核实 · 重试」；旧值标「上次确认」，无数据不显示完成数 | 同浅色 |
| 悬停 / 按下 / 聚焦 | trigger 沿既有 quiet/ghost 交互和 §0 焦点环，可读名含标题/计数 | 同浅色 |
| 禁用 | 重试 pending 时禁用并解释；刷新中仍可折叠；无业务写操作 | 同浅色 |
| 历史 | 默认折叠，标所属 Agent/激活；无运行 shimmer，保留当时事实/未核实提示 | 同浅色 |

- **映射**：Trace status 只负责呈现。blocked/stopped/unverified 不能掉入缺省完成；用明确图标、可见文案和 Badge 表达。note/title 按不可信普通文本渲染，不执行 HTML/命令。
- **无障碍**：aria-expanded/aria-controls、列表语义、状态图标 aria-hidden；polite 节流 ≥2s，不逐 token 播报。减少动效关闭 shimmer/折叠动画；命中 ≥24×24，200% 缩放和窄区无横向溢出。taskPlanToggle/taskPlanRefresh 进 keymap（无默认全局绑定），tooltip 显示当前绑定，不接管批准/暂停键。
- **文案**：规划 taskPlan.title/counts/state.*/selfReported/unverified/stale/retry/evidence/paused 七语言 key；Agent 标题/note 不翻译。完整交互见 [§4.1](interaction.md)。

## E. 页面级组件

### E1 设置导航与外壳 SettingsShell

- **结构**：左 `set-nav` 220 宽，`--app-side` 底，右线 `--line`：拖拽栏 44 → 「← 返回工作台」ghost sm → B1 同款 `nav` 列表（通用 / 键盘 / 模型服务 / 槽位绑定 / 团队 / 权限 / 提示词 / 技能 / MCP 服务 / 发布 / 用量 / 日志 / 关于。2026-10-26 负责人裁决：原型缺失的「自治」（对账 R-07）并入权限页一行「审查者模式」；槽位绑定从模型服务详情底部拆成独立分区，平铺 `set-wrap` 宽版，非 list|detail）。右 `set-body`：平铺表单居中 `set-wrap` 720（padding 36 32）；标题 20/600 + 说明 13 ink-2（下距 24）；分组标题 `group-t` 12.5/500 ink-2 + 分组卡 `group`（圆角 12，card）；行 `srow`（padding 13 16，最小 56 高，行间 `--line-soft`）：左（名 13.5/500 + 说明 12.5 ink-3）+ 右控件。
- **shadcn**：Item（行）、Switch、ToggleGroup。
- **出处**：settings#general、settings#perms、settings#keys。
- 矩阵：导航同 B1；行同 A8（行可点时 `--hover`）；加载 = 分组骨架；错误 = 分组内 C5；无项目时项目态分区显示 A19「需要先打开项目」（feedback#empty），动作「打开项目」回启动页（A19 禁用行）。
- **导航底部（补设计，票 11）**：`set-nav` 底部固定一行（上线 `--line`，padding 10）放「暂停电脑操作」按钮（D19 同一组件，渲染 `desktopPause` 当前绑定）。依据：票 14 验收「暂停按钮在任何页面都能点」；原型 settings#perms 把它放在权限标题行，只覆盖一个分区。无项目时不渲染。
- **自治行（R-07，补设计）**：平铺 E1 行「审查模式」+ 当前档 chip（live info / shadow neutral）+ A10 Switch（开 = live）。切到 live 先出确认（A17，票 13 前沿用应用内确认层），宿主确认前开关不翻转（A10 加载行）。
- **主题分段（票 11）**：只出 浅色 / 深色 / 跟随系统 三项（原型三项）；已存 `night` 的用户分段显示为「深色」（取值同深色，foundations §10），点任一项即覆盖。

### E2 列表 | 详情 ListDetail

- **结构**：列表 `ld-list` 280 宽（220–360，可拖 B8），右线 `--line-soft`；搜索 A9（margin 12 12 8）；分组标题「已配置 / 内置目录」11.5 ink-3；行 `ld-item`（padding 9 10，margin 1 8，圆角 8，13px）：头像 / 图标 + 名 + 副标 + 右侧来源徽标（chip 11px 18 高）或行内 A10 开关；底部固定操作行 `ld-foot`（上线 `--line-soft`：新建 / 扫描本机 / 市场）。详情 `ld-detail` padding 24 28。
- **选中**：`--accent-tint` 底（向导 `rrow.sel` 另加 `inset 2px 0 0 var(--accent)` 左竖条，两处统一用左竖条）。
- **分割线（票 11）**：列表与详情之间是 B8（`--line` 1px，而非结构里写的 `--line-soft` 右线——B8 的可见线即分隔线，两者不叠加）；宽度存 `hexagon.layout.settingsList`，所有带清单的分区共用一个宽度。
- **无搜索的列表**（提示词）：列表顶部留 12 内边距，分组标题直接起头。
- **详情滚动**：详情位 `ld-detail` 自己滚动，列表与底部操作行不动；扫描结果（技能 / MCP）作为整宽面板放在两栏下方，限高 40vh，只有行列表滚（补设计，原型无扫描画面）。
- **出处**：settings#models、settings#team、settings#skills、settings#mcp、settings#logs、entry#wz-roles。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 选中底为 accent 16% 叠加 |
| 悬停 | 行 `--hover` 底 | 同浅色 |
| 按下 | 行按下 | 同浅色 |
| 聚焦 | 列表为 listbox，↑↓ / Home / End；>100 条虚拟列表 | 同浅色 |
| 禁用 | 停用条目 = 状态点 off +「已停用」胶囊，不再整行 opacity .6（见下「列表行不嵌开关」；owner-followups-1015 #10 落地技能 / MCP，#30 落地服务商行）；内置目录灰显，点选预填 | 同浅色 |
| 加载 | 列表 5 行骨架；详情骨架 | 同浅色 |
| 错误 | 加载失败：列表位 C5 +「重新加载」 | 同浅色 |

- **列表行不嵌开关（2026-10-17 负责人裁决，followups 第 8 项）**：option 内不放任何可交互控件（axe nested-interactive）；启用开关只在详情头部。行只表状态：停用 = 状态点 off + neutral 胶囊「已停用」（取代原行内开关位），启用不出东西；撤「停用条目 opacity .6」（对比度，第 7 项）。**服务商（settings#models，owner-followups-1015 #30 第 5 项，2026-10-20 负责人裁决）**：行内 Switch 撤掉，停用行 = 左侧状态点 off + 「已停用」胶囊（状态点已表 off，胶囊不带点），不再 opacity；启停开关在 E3 详情头部（label「启用」包裹 Switch，文字也可点，与技能同形；排在「删除」之前），只对已保存的服务商出现，存的是已保存那份配置的 enabled，不连带也不冲掉详情里未保存的编辑。不做多选批量开关。

### E3 供应商详情与槽位表 ProviderDetail

- **结构**：头（大字母头像（#23 起换 28 服务商图标，A13b）+ 名 + 端点 12 等宽 ink-3「· 自动推导」+ 删除 ghost 红）；API Key 行（A9 密码 + 显示 + 「留空 = 不改」help）+ 「检测并拉取模型」；模型列表（行：名等宽 + 窗口 chip + 能力图标 image/terminal；「窗口未知」warn chip + 编辑）；槽位表 A21（槽 / 供应商 / 模型 / 状态：就绪 ok · 走默认回退 neutral · 缺钥匙 warn；槽列名不截断——名可换行、内置槽位 id 11 等宽 ink-3 另起一行，title 给「名 · id」，票 16c fr 冒烟）+ 汇总 chip「5 已绑 · 1 缺钥匙」。
- **出处**：settings#models、entry#wz-provider。
- 矩阵同 E2 详情；「检测」在远程供应商缺钥匙且输入为空时禁用并 tooltip 原因。
- **review R3 补齐（2026-10-17）**：「检测并拉取模型」只此一个按钮（模型目录头不再有「拉取列表」）。**owner-followups-1015 #03 起一次点击只请求一次模型目录**，单段加载态「正在拉取模型…」（曾分两段「正在检测连接…」→「正在拉取模型…」，两段请求同一个目录）；失败时按钮下 status 行（red）写分类原因，文案同向导检测 `wizard.probe.reason.*`，缺钥匙单用 `providers.missingKeyReason`；成功写「已拉取 N 个模型」。左列搜索占位「搜索供应商」。
- **实际请求地址（owner-followups-1015 #21，2026-10-18 负责人裁决，followups 第 12 项）**：Base URL 框（A9）的 Help 行写「实际请求地址：」+ 等宽地址（`break-all`，`[data-request-url]`），随输入实时更新；地址由 core `provider_request_url` 算（与保存同一道规范化：完整端点原样 / 含版本段只补端点尾 / 否则补 `/v1/…`），界面不自推导。已存地址未改动时（遮蔽形）与空框不出 Help 行；头部端点同源，无预览时显示框内原值、不带「· 自动推导」。向导「自定义…」的 Base URL 框同此。
- **跳到槽位（补设计，owner-followups-1015 #19）**：从时间线画师消息「去设置绑定出图模型」进来时，配置首次读回后目标槽行（`[data-slot-row=image]`）滚入视区居中、该行供应商下拉拿焦点；只聚焦一次，之后正常进设置不抢焦点（`ui/src/settingsSlotFocus.ts`）。
- **内置服务商目录（owner-followups-1015 #22，2026-10-18 负责人裁决，followups 第 12 项）**：「内置目录」组 = core `provider_presets`（手工 14 条在前 + 固定快照目录里未被手工覆盖的条目，约 59 条）。左列搜索 A9 匹配显示名或 id（`dashscope` → Bailian）；「已配置」组内已启用在前、同组保持 providers.json 顺序。选中目录条目 = 名称 / 类型 / Base URL 预填，**不预填模型**（目录条目 `default_model` 为空，模型靠「检测并拉取模型」）。Base URL 框下方（无请求地址预览时）对无公共地址的条目（`base_url` 为空，如 GPUStack）在 Help 行写「该服务商没有公共地址，请填写你自己部署的地址」（`providers.catalogNoAddress`）。其后一块说明 `[data-catalog-info]`（12 ink-3，两列 dl：键 / 值；值等宽 `break-all` 可选中，桌面壳不开外链）：官网 · 文档 · 示例模型（`a · b · c`，下附「仅作参考，不会预填…」），三项都没有时不出；已按预设 id 存下的供应商同样显示。向导下拉另排除 `base_url` 为空的条目（选预设不展开地址框）。

### E4 角色详情 RoleDetail（设置团队与向导共用）

- **结构**：头（30 头像 + 名 + 来源副行「来自模板『前端』· 本项目定制」+ 右侧动作：设置里「休眠」，向导里「恢复模板」undo ghost xs）；可选确认行 12 green「✓ 改动已存入向导草稿 · 只作用于本项目」；字段：职责（textarea）· 上级（Select）· 主对话模型（Select，副标供应商）· 技能（chip 行 + 「添加」，EntityPicker）· 「高级选项（写入范围，留空 = 不限制）」折叠。底部：设置里「移出团队」ghost 红 + 「保存」primary；向导里**无保存 / 放弃**（即改即生效，ADR 0091），新建角色表单末尾「创建角色」default。
- **出处**：settings#team、entry#wz-roles。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 字段悬停（A9） | 同浅色 |
| 按下 | 按钮按下 | 同浅色 |
| 聚焦 | 字段焦点环 | 同浅色 |
| 禁用 | AI 起草在途：字段只读、步骤轨锁定 | 同浅色 |
| 加载 | 「AI 起草职责」：职责框内像素格 + shimmer | 同浅色 |
| 错误 | 起草失败：D11 向导形原地显示；字段校验红字 | 同浅色 |

- **头像（2026-10-17 负责人裁决，followups 第 5 项；票 17 落地 2026-10-19）**：头像按角色存，实例可在 Agent 详情单独覆盖；读取优先级 实例覆盖 > 角色头像 > 色块首字。E4 头部同款可换图头像（悬停相机覆层，聚焦 ↵ 换图）+「恢复默认」（删该层自定义；角色层 → 色块首字，实例层 → 露出角色头像）；不做裁剪器，服务端中心裁方、>2MB 拒（界面先本地预检出 toast `agent.avatarTooBig`，服务端拒绝走 `errors.avatar_too_large` / `errors.avatar_unreadable` toast）；成员行 A16b 右键菜单加「换头像 / 恢复默认」（票 18 已落地）。彩蛋「画师」见 CONTEXT.md。
  - **挂载点与层级**：设置·团队项目 Agent 详情头部（DetailHead lead 40）与向导角色详情头部（30）改的是**角色层**，头像显示角色图；画布 Agent 详情头卡（40，D-canvas#agent）改的是**实例层**，头像显示生效图。aria-label / title：角色层「换角色头像（所有实例）」`avatar.changeRole`，实例层「只为这个 Agent 换头像」`avatar.changeInstance`。
  - **「恢复默认」**：ghost 按钮（设置 / Agent 详情 sm，向导 xs），图标 `close`，放在头部右侧动作区最前（向导在「恢复模板」前）；**该层没有自定义图时不出现**（不是禁用——没有可恢复的东西，按钮只是噪音）。点击即删，无确认（随时可再换回，删的是负责人自己刚上传的图）。
  - **向导**：建项目前没有项目目录，换的图留在向导内存（不进 localStorage 草稿——几张 2MB 图会撑爆配额），随建项目单 `role_avatars` 下发，核在建目录前整单规整、建好后按角色写入；中途退出续做时图需重选。

### E5 权限规则与边界 PermsSection

- **结构**：顶部「暂停电脑操作」danger sm；两张 E1 行卡（电脑操作 / 项目浏览器，右侧状态与按钮）；托管状态块（补设计，原型缺失：E1 行「项目托管」+ 状态 chip「托管中」info / 「已暂停」neutral / 「未开启」neutral + 说明「在输入条的批准模式菜单里开关」+ D9 报告折叠）；「已记住的规则（6）」A21：角色 / 工具 / 范围等宽 / 边界胶囊（globe「联网」、「禁止联网」、「仅前台」）/ 时间 / 撤销 ghost xs。说明「撤销后该规则回到每次询问，并记入轨迹。」
- **出处**：settings#perms。矩阵同 A21。
- **项目外读取（补设计，2026-10-26 负责人裁决，ADR 0103）**：两张电脑 / 浏览器行卡之后加一张 E1 行卡：标题「读取项目外的文件」+ 说明 12 ink-3「Agent 可以只读访问项目目录以外的文件；写入仍只限项目内。密钥、钥匙串、浏览器与通讯数据始终拒读。」+ 第二行说明「macOS 首次访问文稿、桌面、下载等位置时会由系统询问。」+ 右侧 A10 开关（默认开）。应用级设置，对所有项目生效；切换立即生效（下一次工具调用起）。应用级开关没有所属项目，不写轨迹。i18n `settings.outsideRead.*`。
- **票 11 落地说明（补设计）**：电脑操作 / 项目浏览器两行的标题、状态 chip 与按钮由 D19 面板自身渲染（票 14），E1 分组卡只给行线，不重复行名；「暂停电脑操作」见 E1 导航底部。批准模式选择器不在本分区（interaction §3 / 规格 story 39：放权只在输入条左下一处设置）。时间列取 `MM/DD HH:mm`；边界列旧规则另出「旧版许可」、项目共享规则出「项目共享许可」胶囊（ADR 0079）。

### E6 技能与 MCP 详情 SkillDetail / McpDetail

- **技能**：头（名 + 路径等宽 + 「SKILL.md」「文件 3」页签 + 编辑）；Markdown 渲染；「经验条目（2）」+ 历史 ghost；条目卡（标题 + 来源 12 ink-3 + 状态 chip：有效 ok / 已撤销 neutral / 已替代 neutral / 内容变更需复审 warn）。
- **经验路径依据（补设计，R06 / ADR 0097）**：有路径条件时，展开条目和提案详情并列显示依据、实际前缀；显式修订的原版本同时可查看。整理旧经验的草稿以 A9 NativeSelect 选择「已交付产物」或「本次激活已读取的仓库文件」。默认前者。选择后者而前缀为空时字段提示缺项并禁用原提交动作，仍走原复审。仓库依据的状态只引用同条目同版本的最近实际装载，显示实例、激活和原因；无记录时显示缺口。展开后分别说明缺证与未覆盖。折叠行、键盘及深浅色状态沿用本节和 A9。
- **MCP**：头（名 + 传输 chip stdio / 远程）；表单（URL、Headers textarea 每行 K=V + help「本机以明文保存」）；实况块 inset（ok 点「运行中 · 2 个工具」+ initialize 120ms 等宽 + 工具 chip 列）+ 说明「工具注册为 mcp:<svc>:*，每次调用都要授权，不会被记住。」
- **出处**：settings#skills、settings#mcp。矩阵同 E2 详情。

### E7 键位行 KeyRow 与练习场 PracticeGround

- **键位行** `kb`：三列（动作名 13 / 当前绑定 kbd 组 / 「重置」ghost xs），行间 `--line-soft`；录制态：绑定位换 A9 聚焦形「按下新键位…」+ 取消；冲突：行内红字「已被『…』占用」不写入。
- **练习场**：D8 独立形模拟卡（shield 橙）+ 副行「不会触发真实裁决 · 已正确 3 / 4」+ 命中反馈 ok chip「⌘↵ 命中」。
- **出处**：settings#keys。
- **分组与搜索（补设计，票 11）**：动作按 id 规则归组（裁决 / 界面与导航 / 托管与批准 / 电脑与浏览器 / 会话宿主 / 文件 / 其他），组内保持 keymap 顺序；认不出的进「其他」，新动作不需改分组也会列出。标题行右侧 A9「搜索动作」（按名或 id 过滤）。练习场紧跟「裁决」组。未绑定的动作键位位显示「未绑定」。
- **系统保留组合**：⌘Q / ⌘H / ⌘M / ⌘Tab / ⌘Space / ⌘C / ⌘V / ⌘X / ⌘Z / ⌘A（Windows 为 Ctrl 同组），录制时红字「… 是系统保留组合」，不写入。
- **冲突比较**：按规范形（修饰键集合 + 主键不分大小写）比较，`mod+K` 与录到的 `mod+k` 视为同一组合。
- **练习场计数**：「已正确 n / m」——m 为卡片聚焦时按下的带修饰键组合次数，n 为命中批准 / 拒绝键的次数；非裁决键只计数不拦截（命令面板等全局键照常可用）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 行 `--hover` | 同浅色 |
| 按下 | 绑定位按下进入录制 | 同浅色 |
| 聚焦 | 焦点环；录制中 Esc 取消 | 同浅色 |
| 禁用 | 系统保留组合不可录（tooltip 原因） | 同浅色 |
| 加载 | 不适用（本地） | 不适用 |
| 错误 | 冲突红字 | 同浅色 |

### E8 日志与提示词 LogsSection / PromptsSection

- **日志**：A7 筛选（全部 128 / 判定 / 拒绝 / 槽位 / 宿主）+ 刷新；A21（时间等宽 / 分类 chip：拒绝 err、槽位失败 warn、其余 neutral / 分支 · 原因码等宽 / 耗时）；脚注「记录不离开本机，不送外部观测服务。」I01 约定：读取失败保留已有行并标陈旧、提供重试；开关写入失败恢复实际值并显示原因；缺失文件是空集合，旧 JSONL 无法证明项目归属时不猜配。
- **提示词**：E2（组：编排 / 角色）；详情 A7「原文 / 参考译文」（界面英文时不出译文页签）+ 等宽正文 + 「参考译文由翻译槽生成，仅供阅读」+ 重新翻译。
- **出处**：settings#logs。矩阵同 A21 / E2；译文失败见 D11 设置形。

### E9 向导外壳 WizardShell

- **结构**：背景 `wz`（`--app-main`，深色 `--page`），卡片顶距 56；卡 `wz-card` 880 宽、最小 560 高、圆角 16、overlay；左步骤轨 `wz-rail` 210 宽（`--inset` 底，右线 `--line-soft`，padding 22 16）：步骤 34 高（20 圆序号 11/600 + 名 13）——完成 = `--ink` 实心 + 白勾、可点回跳；当前 = accent 环 + accent 序号、文字 500；未到 = `--line-strong` 环 ink-3。右：内容（padding 28 32；标题 18/600 + 说明 13 ink-2 下距 20）+ 底栏（padding 14 20，上线 `--line-soft`）：上一步 ghost · 状态文字 12 ink-3（「草稿自动保存」「答问期间先锁定」「已选 5 个」）· 下一步 primary（→）。
- **补设计**（票 10，原型无画面）：②项目目录、⑥密钥检查、⑦确认创建三步沿用同一内容区：A9 Field（目录 + 「浏览…」default sm、项目名）、A4 状态胶囊（体检：git / 空目录 / 未提交改动 / 已有工作台 / 说明文件）、A11 复选（初始化 git、生成 AGENTS.md、快速通道）、A8 inset 块（对齐提示、密钥行）；表单类内容最宽 560。步骤轨名不带序号（序号在圆里），内容标题为该步全称。底栏状态文字：AI 在途「AI 正在生成，完成前先锁定」，答问中「答问期间先锁定」，角色步「已选 N 个」，其余「草稿自动保存」。确认步的主按钮为「创建项目」（不带 →）。
- **服务商步实时检测（补设计，gap B4 2026-10-15）**：默认模型框（A9）在「地址 + 钥匙（新填或已存）+ 模型」齐全、输入停 600ms 后调 `probe_provider_key` 检测一次（请求一次模型目录，不发对话、不落盘），后输入作废前结果。后置位：检测中 = A9 加载态「检测中…」；通过 = A4 ok 胶囊「检测通过 · 200K 窗口」（窗口认不出时只写「检测通过」）；钥匙可用但目录无此模型 = warn 胶囊「目录里没有这个模型」+ Help 提示核对拼写；失败 = err 胶囊「检测失败」+ Field 错误行写原因与下一步（`wizard.probe.reason.<词>`，有 HTTP 状态时附「(HTTP 401)」），控件 `aria-invalid`。检测是建议不是闸：「保存并绑定 default」照常可点，放行仍看 `providerStepReady`。
- **服务商步三字段（补设计，gap B8 2026-10-15）**：未就绪时表单只有「服务商」A9 NativeSelect、「API Key」（缺钥匙才出）、「默认模型」（`wizard.providerField.model`，原先借用设置页的「模型」）三项，与 entry#wz-provider 一致。下拉分组：「已配置」（providers.json 里的供应商）/「内置预设」（`provider_presets`，排除已有同 id 的）/「自定义…」。默认选中：default 槽所指或首个已启用且有钥匙的供应商；没有供应商时选第一条预设（Anthropic，模型预填 `claude-opus-5-5`）。选预设 = 名称 / 类型 / base URL 由预设决定、模型填预设默认（为空则留给负责人填）；「自定义…」才在服务商下方展开名称 / 类型 / Base URL 三框。保存仍是 `save_provider` + `set_slot_binding('default')`；~~原型字段里的服务商头像色块不画（原生下拉）。~~ gap B12 起服务商下拉改用 A9 弹层 Select：触发器与每个服务商选项带 18 字母头像（A13 确定色，按供应商 id 哈希，与设置「模型服务」列表同一色号；owner-followups-1015 #23 起换 20 服务商图标 A13b，已配置项按 id 对完整预设表取图标键），「自定义…」前为 `--hover-2` 底加号图标块，分隔线隔开。gap B13 起预设表与设置内置目录是同一份 `provider_presets`；向导只列能当 default 主对话槽、要钥匙的预设（排除 Jev 与本机端点 Ollama / LM Studio，它们到设置页配）。
- **补设计（导入模式复用，SPEC-18 §7.2–7.3、§10.4）**：导入既有项目不另起简化弹窗，复用同一 `WizardShell`（880 宽卡片、左步骤轨、右内容区最宽 560、底栏锁定与自动草稿保护），仅在入口层与步骤文案/放行规则上分化，导入完成后不产生第二种项目类型：
  - **步骤轨与标题**：导入模式顶部/步骤轨标明「导入既有项目」（不与新建混称）；② 步为「目录与预检」（默认由 Launcher 所选目录预填并立即执行只读预检，服务商未就绪时仍先经 ① 服务商步守门再进入 ②，不绕过 `providerStepReady`）；
  - **③ 项目说明步放行分化**：导入模式下简报为**可选**，不得因目录无 `AGENTS.md`/`CLAUDE.md` 且未填简报而禁用「下一步」；页内说明「可选：仅用于本次团队与流程起草，不会自动写入 `AGENTS.md`」（SPEC-18 §7.3 #2–#3、§8）；
  - **⑦ 确认步分化**：主按钮为「确认导入」（A1 `primary md`，不带 →），内容区强制呈现 E10b 写盘承诺清单，不出现「生成 `AGENTS.md`」复选框；
  - **从已打开项目进入导入**：触发前沿用现有项目切换保护（D17 未保存编辑确认、interaction §13 切换阻塞横条、控制面暂停与 IPC generation/epoch 失效），不新增旁路（SPEC-18 §7.1 #4）。
- **出处**：entry#wz-provider、entry#wz-brief、entry#wz-roles、entry#wz-flow、SPEC-18 §7.2–7.3。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 同浅色 |
| 悬停 | 已完成步骤 `--hover` 底 | 同浅色 |
| 按下 | 按下 | 同浅色 |
| 聚焦 | 步骤轨为 `list`，完成步可聚焦；切步后焦点到标题 | 同浅色 |
| 禁用 | AI 在途：步骤轨与上一步 / 下一步锁定；放行条件未满足时下一步禁用并写原因 | 同浅色 |
| 加载 | 内容区像素格 + shimmer（起草中） | 同浅色 |
| 错误 | 生成失败 D11 向导形；创建失败停在出错步骤 | 同浅色 |

### E10 向导内件：选项、答问卡、角色行、流程行、创建进度

- **选项** `opt`：padding 9 12，圆角 10，内环 `--line`，13px；选中 `--accent` 1.5px 内环 + `--accent-tint` 底（entry#wz-provider 服务商选择）。
- **答问卡** `qcard`（entry#wz-brief）：圆角 12，card，最高 300；头 `qh`（题目 + 进度「3 / 5」，下线）固定；中 `qb` 滚动，选项 `qopt` 最小 36 高、圆角 8：数字键框 `k`（18 方、圆角 5、10.5 等宽、内环 `--line`）+ 文字；选中 `--hover` 底 + 键框 `--accent-strong` 白字（票 09）；「其他，自己填写…」pencil 行；尾 `qf` 固定：上一题 / 下一题 ibtn sm + 「1–4 选择 · ↵ 继续」12 ink-3 + 跳过，直接起草 ghost + 继续 ↵ primary。已答折叠行 `answered`（inset，圆角 10，circleCheck + 「已答 2 题：…」+ 展开）；一句话需求折叠在上方（message 图标 + 引文 + 修改）。
- **角色行** `rrow`（entry#wz-roles）：padding 10，圆角 10，复选框 A11 + 头像 + 名 13/500（+「AI 起草」「已定制」chip）+ 职责一行省略 12 ink-3 + ›；勾选与「点整行定制」分开；未勾 opacity .6；选中左竖条 + accent-tint。列表头：「模板 · 已选 5 / 7」+ 全选 + 新建；列表 260 宽。
- **流程行** `stagerow`（entry#wz-flow）：grid 20 / 120 / 1fr / 64 / 28，padding 8 10，圆角 10，内环 `--line`；拖动柄（more 竖）+ 阶段名 + 激活角色头像叠 + 「盖章」stamp chip / 「自动」+ 删除 x；行间 6；拖拽排序同时支持键盘上下移。质量检查命令四个 A9。
- **创建进度**（Task Rows）：行 = 状态圆（完成绿实心勾 / 进行中 ring / 未开始空心）+ 名 + 等宽耗时 / 「9 / 9」；底部 info 说明「失败会停在出错那一步并说明原因，不会半途进入工作台。」
- **补设计**（票 10）：
  - 项目说明步的三态在同一位置：①**撰写**——还没答问也没草稿时，一句话是 A9 Textarea +「优化」default sm（sparkle）；②**答问**——一句话折叠成 `answered` 行（message + 引文 +「修改」，点修改关掉答问回到撰写），已答折叠行在其下，「展开」列出已答各题，点题回到该题；③**草稿**——一句话折叠行 + 已答摘要行（「已答 N 题 · 用于起草」+「查看」+「重新起草」refresh）+「AGENTS.md 草稿」标题行（warn chip「未落盘」）+ 等宽 Textarea。出题 / 起草在途时卡位换成像素格 + shimmer。「其他，自己填写…」点开后在该行换成 A9 输入，数字键在输入框内不拦截。继续：本题已答才可点，跳到下一道未答题，全部答完即起草。
  - 流程行：阶段名为行内无框输入（聚焦出焦点环）；头像叠是按钮，打开激活角色勾选弹层（名单 = 角色步勾上的角色）；「盖章 / 自动」是 `aria-pressed` 切换按钮（chip 外观）。拖动柄可聚焦，键盘 `moveStageUp` / `moveStageDown`（默认 ⌥↑ / ⌥↓，keymap 可改）上下移，tooltip 写当前绑定；移动后焦点跟随该行。
  - 角色详情（E4 向导形）：未选中任何行时默认选中第一个已勾角色；AI 起草在途时职责框换像素格、其余字段只读。
  - 创建进度耗时：界面按相邻两次进度回报的间隔计（core 不回报耗时），失败行不计时。
  - 「写入角色」计数（gap B5 2026-10-15）：M = 本次提交的角色数；进行中写「0 / M」、完成写「M / M」（等宽 12 ink-3，排在耗时前），失败 / 未开始不写。core 要么全部落库、要么整单回滚，计数不需逐角色回报。
- **补设计（导入模式复用，SPEC-18 §7.2–7.3、§10.4）**：导入既有项目不另起简化弹窗，复用同一 `WizardShell`（880 宽卡片、左步骤轨、右内容区最宽 560、底栏锁定与自动草稿保护），仅在入口层与步骤文案/放行规则上分化，导入完成后不产生第二种项目类型：
  - **步骤轨与标题**：导入模式顶部/步骤轨标明「导入既有项目」（不与新建混称）；② 步为「目录与预检」（默认由 Launcher 所选目录预填并立即执行只读预检，服务商未就绪时仍先经 ① 服务商步守门再进入 ②，不绕过 `providerStepReady`）；
  - **③ 项目说明步放行分化**：导入模式下简报为**可选**，不得因目录无 `AGENTS.md`/`CLAUDE.md` 且未填简报而禁用「下一步」；页内说明「可选：仅用于本次团队与流程起草，不会自动写入 `AGENTS.md`」（SPEC-18 §7.3 #2–#3、§8）；
  - **⑦ 确认步分化**：主按钮为「确认导入」（A1 `primary md`，不带 →），内容区强制呈现 E10b 写盘承诺清单，不出现「生成 `AGENTS.md`」复选框；
  - **从已打开项目进入导入**：触发前沿用现有项目切换保护（D17 未保存编辑确认、interaction §13 切换阻塞横条、控制面暂停与 IPC generation/epoch 失效），不新增旁路（SPEC-18 §7.1 #4）。
- **出处**：entry#wz-provider、entry#wz-brief、entry#wz-roles、entry#wz-flow、SPEC-18 §7.2–7.3。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | 选中底 accent 16% 叠加 |
| 悬停 | `--hover` 底 | 同浅色 |
| 按下 | 按下；流程行拖动中 raised 阴影 | 同浅色 |
| 聚焦 | 答问卡数字键 1–9 选择、↵ 继续；流程行 Alt+↑↓ 移动；焦点环 | 同浅色 |
| 禁用 | AI 在途锁定；至少勾一个角色才能下一步 | 同浅色 |
| 加载 | 出题 / 起草：卡位像素格 | 同浅色 |
| 错误 | 创建步骤失败：该行 circleX 红 + 原因，后续行保持未开始 | 同浅色 |

### E10b 导入预检、写盘承诺与错误恢复（补设计，SPEC-18）

> 出处：SPEC-18 §7.1–7.3、§8、§9、§10、§13.2。所有样式严格复用既有 token 与 A1 / A4 / A5 / A8 / A9 / A11 / A14 / C5，不新增颜色、圆角、阴影或图标。

#### 1. 导入预检区 `ImportPreflight`（向导 ② 目录与预检步）

- **结构**（宽 ≤ 560，纵向 `gap 12`）：
  1. **项目根与显示名块**（A8 `inset`，padding 12 14，圆角 `--r-card`）：
     - 顶部路径行：`folder` 16 `--ink-2` + 所选路径（12px 等宽 `--ink`，超长中间省略 + `title` 给全文）+ 右侧「重新选择…」A1 `default xs`。
     - 别名对照行（**仅当所选路径 ≠ canonical path 时显示**，SPEC-18 §7.2 #3、§10.7）：`link` 14 `--ink-2` + 「实际项目根」12px `--ink-3` + canonical path 等宽 12px `--ink-2` + A4 `info` 胶囊「符号链接」；副行 12px `--ink-3`「权限边界与重复检测按实际项目根判定，最近列表保留你选择的路径展示。」
     - 外层 Git 子目录提示行（**仅当所选目录位于外层 Git 仓库子目录时显示**，SPEC-18 §9）：`branch` 14 `--ink-2` + 12.5px `--ink-2`「此文件夹位于外层 Git 仓库内；Hexagon 项目根仍是当前所选目录，不会上移到外层仓库根。」
     - 项目显示名：A9 输入框（默认预填 canonical path 最后一段），Help 12px `--ink-3`「只改 Hexagon 内的显示名称，不会重命名电脑上的文件夹。」
  2. **只读体检清单**（A8 `inset` 或 `card`，padding 4 14，行间 `--line-soft`，每行 `grid: 20px 1fr auto`，最小高 36，垂直居中）：
     - **`.hexagon` 状态**：无冲突 → `circleCheck` `--green-ink` + 文案「尚无 Hexagon 状态」+ A4 `neutral` 胶囊「将创建 `.hexagon/`」；空 `.hexagon/` → `alert` `--orange-ink` + 说明「沿用空目录，失败时不删除该目录」+ A4 `warn` 胶囊「可继续」；已有 `state.db` 或非空冲突 → 升格到下方阻断卡。
     - **Git 状态**：已有且干净 → `circleCheck` `--green-ink` + A4 `ok` 胶囊「Git 仓库」；已有且有未提交改动 → `info` `--ink-2` + 说明「检测到未提交改动，导入会原样保留，不会提交、清理或暂存」+ A4 `neutral` 胶囊「原样保留」（**严禁使用「脏仓库」「需先清理」等阻断措辞**，SPEC-18 §7.2 #3）；非 Git 目录 → 升格到下方「必须选择」卡。
     - **说明文件（`AGENTS.md` / `CLAUDE.md`）**：存在 → `fileText` `--green-ink` + A5 `CodeChip` 文件名 + A4 `ok` 胶囊「只读引用，不覆盖」；不存在 → `fileText` `--ink-2` + 说明「没有说明文件不是错误；进入工作台后可按只读分析生成待确认草案」+ A4 `neutral` 胶囊「无说明文件」。
     - **读写权限与存储位置**：正常 → `lock` `--green-ink` + A4 `ok` 胶囊「可读写」；权限不足 / 不可枚举 / 可识别的网络盘阻断 → 升格到下方阻断卡；可识别的云同步/占位风险警告 → 升格到可继续警告卡。
  3. **三档视觉分级**（颜色 + 图标 + A4 胶囊文字三重编码，不单靠颜色，衔接 accessibility §1）：
     - **档位 A · 可继续警告（Warning）**：适用——symlink 别名提醒、空 `.hexagon/`、已知 recent 存在嵌套项目提醒、可继续的云同步/慢仓库提醒。外观：`--orange-tint` 底（浅色带 `--orange` 30% 1px 内环，深色 14% 叠加底无描边），圆角 `--r-card`，padding 10 12；头行 `alert` 16 `--orange-ink` + 标题 13/500 + A4 `warn` 胶囊「可继续」；说明 12.5 `--ink-2`。**不禁用**底栏「下一步」。
     - **档位 B · 必须选择（Required Choice）**：适用——非 Git 目录（含空目录或普通非项目文件夹，实机走 `needs_git_init` 分流而非字面硬拒绝；出处：SPEC-18 §7.2 #4、§9、§10.3、DSPEC-18-FU3 PM 裁决：语义诚实且留可挽救路径）是否初始化 Git。外观：`--surface` 底 + `inset 0 0 0 1.5px var(--accent)` 强调环，圆角 `--r-card`，padding 12 14；头行 `branch` 16 `--orange-ink` + 标题 13/600「此文件夹还不是 Git 仓库」+ A4 `warn` 胶囊「需要选择」；主体为 A11 单选组（每项整行可点，padding 8 10，圆角 `--r-sm`，选中 `--accent-tint` 底）：
       - 选项 1：「初始化 Git 后导入」+ 副行 12px `--ink-2`「只创建 `.git` 元数据和初始分支，不添加、不提交，也不改动既有文件」；
         - **初始分支名输入变体（A9 Field 复用，DSPEC-18-FU；出处：core `CreateProjectOpts.gitBranch` 必填契约）**：仅当选中选项 1 时在其下方就地展开单行 A9 Field（缩进对齐选项文案，上距 8，Label 12.5/500「初始分支名」，默认值 `main`，等宽 13px，去首尾空白非空放行；为空时按 A9 错误态渲染内环 `--red` + `aria-invalid` + Help 红字「请输入初始分支名」，同时禁用底栏「下一步」）。
       - 选项 2：「暂不初始化，返回重选文件夹」+ 副行 12px `--ink-2`「不对此目录做任何写入」。
       - 未选中选项 1 或选中选项 1 但初始分支名为空时，底栏「下一步」保持禁用（`opacity: .45`，tooltip 写明「请先选择是否初始化 Git」或「请填写初始分支名」）；选选项 2 时底栏主动作变为「重新选择文件夹」或行内直接触发重选。
     - **档位 C · 阻断（Blocker）**：适用——路径不存在、非目录、无读/写权限、根目录不可枚举、`state.db` 损坏、非空 `.hexagon/` 冲突、可识别网络盘阻断。外观：复用 C5 块形（`--red-tint` 底、圆角 `--r-card`、padding 12 14、`role="alert"`，头行 `circleX` 16 `--red-ink` + 标题 13/500 + A4 `err` 胶囊「无法导入」），附「下一步行动」按钮；底栏「下一步」禁用。
     - **特例 · 已有 `.hexagon/state.db`（转打开，非报错）**：不套红错样式，避免用户误判为损坏或覆盖（SPEC-18 §13.2 #2）。外观：`--accent-tint` 底（浅色 `--accent` 24% 内环，深色 16% 叠加底无描边），圆角 `--r-card`，padding 12 14；头行 `hexagon` 16 `--accent-ink` + 标题 13/600「这已经是一个 Hexagon 项目」+ A4 `info` 胶囊「已有项目」；说明 12.5 `--ink-2`「无需重新导入，直接打开即可恢复原有团队、流程与记录。」；动作：「直接打开此项目」（A1 `primary sm`）+ 「重新选择文件夹」（A1 `default sm`）。
- **慢 Git 预检与取消**（SPEC-18 §9「超大或很慢的 git 仓库」）：预检执行超过首帧（或进行中）时，体检区切换为 A8 `inset` 加载块（`aria-busy="true"`、`role="status"`）：A14 `.ring` + 13px `--ink`「正在检查目录与 Git 状态…」+ 12px `--ink-3`「大型仓库的 Git 状态检查可能需要几秒，只读不改文件」+ 右侧「取消检查」A1 `ghost xs`。取消后回到可重选/重试态，不得假装检查完成。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 三档按结构渲染：可继续 `--orange-tint` + 30% 环 / 必选 `--surface` + 1.5px `--accent` 环 / 阻断 `--red-tint` + 26% 环 / 已有项目 `--accent-tint` + 24% 环 | tint 改为 14–16% 叠加底无描边；必选保持 `--surface` + 1.5px `--accent` 环 |
| 悬停 | 单选行与按钮 `--hover` 底；体检纯展示行不适用 | 同浅色 |
| 按下 | 单选行与按钮按下 | 同浅色 |
| 聚焦 | 路径重选钮、单选组（方向键切换）、选项 1 展开的初始分支名 A9 输入框、阻断卡下一步行动按钮均显示焦点环 | 同浅色 |
| 禁用 | 未完成必选（含选项 1 初始分支名为空）或存在阻断时，向导底栏「下一步」禁用并带原因 tooltip | 同浅色 |
| 加载 | 体检区显示 `.ring` + 进度说明 + 「取消检查」`ghost xs`；底栏「下一步」禁用 | 同浅色 |
| 错误 | 阻断卡 `role="alert"`；预检本身异常按本节「导入错误与下一步行动」渲染 | 同浅色 |

#### 2. 确认页写盘承诺清单 `WriteCommitmentList`（向导 ⑦ 确认导入步）

- **设计目标**：让普通人在 **10 秒内** 扫读回答三个问题——「会写哪里」「不碰什么」「会不会自动跑命令」（SPEC-18 §7.2 #6、§13.2 #4）。
- **结构**（宽 ≤ 560，位于项目摘要卡下方、底栏「确认导入」上方；采用 A8 `card` 容器，圆角 `--r-card`，内部用 `--line-soft` 分为**三个固定语义分区**，每分区 padding 12 14，避免长段散文）：
  1. **会写哪里**（头：`pencil` 14 `--accent-ink` + 标题 13/600 `--ink`）：
     - 固定行：`·` 创建或更新 `<目录>/.hexagon/`（A5 `CodeChip`，含 `state.db` 与流程配置）。
     - 条件行（仅在预检步显式勾选初始化 Git 时显示，行尾带 A4 `warn` 胶囊「已选择」）：`·` 初始化 `<目录>/.git/` 元数据与初始分支（如 `main`，展示所填 `gitBranch`；不添加、不提交文件）。
  2. **不会碰什么**（头：`shield` 14 `--green-ink` + 标题 13/600 `--ink` + A4 `ok` 胶囊「用户内容零写入」）：
     - `·` 原地使用此文件夹，不复制、不移动文件；
     - `·` 不修改源码、文档、`.gitignore`、`AGENTS.md` / `CLAUDE.md` 等既有内容；
     - `·` 不提交、不清理、不暂存 Git 未提交改动。
  3. **会不会自动跑命令**（头：`terminal` 14 `--ink-2` + 标题 13/600 `--ink` + A4 `neutral` 胶囊「不会自动运行」）：
     - `·` 导入过程不运行构建、测试、脚本或依赖安装；
     - `·` 进入工作台后仅做一次只读开场分析（无文件工具、有界读取）；若无说明文件，只生成待确认草案，**不自动写入磁盘**。
- **状态矩阵**：纯静态声明卡（默认/深浅按 A8 `card` + A4 + A5 规则自动切换；无悬停/按下/禁用；容器设 `aria-labelledby` 关联标题，确保读屏完整朗读三问）。

#### 3. 初始化进度 `ImportProgress`（向导 ⑦ 执行态；DSPEC-18-FU2 修订）

- **核心语义（创建 = 提交点，DSPEC-18-FU2；出处：REVIEW-18-UI P1-2/P1-3 + PM 裁决）**：确认页点击「确认导入」即为不可逆提交点——创建期**废除「取消导入 / 放弃等待」出口**（分布式取消成本远超收益，真正耗时长的 opening intake 模型分析属于进入工作台后的后台任务）；预检期慢 Git 检查的「取消检查」保留不变。
- **结构**：复用 E10「创建进度」Task Rows（每步状态圆 + 名称 + 等宽计数/耗时），顶部或底栏状态行（`role="status"`、`aria-busy="true"`）展示文案「正在创建项目，通常只需几秒」；底栏不渲染「取消导入」按钮，步骤轨与「上一步」全程锁定。
- **状态流转**：
  - **进行中**：当前步 `.ring` 旋转，状态行显示「正在创建项目，通常只需几秒」，步骤轨与「上一步」锁定，无取消出口；
  - **成功**：自动进入工作台（长耗时的首次只读开场分析在工作台内作为后台任务执行）；
  - **失败 / 残留**：停在出错步（`circleX` `--red-ink`），后续步保持未开始；后端尽可能回滚本次新建的 `.hexagon/`（不删预先存在的 `.hexagon/`，也不自动删除显式选择的 `.git`，SPEC-18 §8 失败契约 #4），紧接下方渲染本节「导入错误与下一步行动」块，绝不进入工作台。

#### 4. 导入错误与「下一步行动」模式 `ImportErrorRecovery`

- **铁律**：严禁向用户直接展示裸 Rust `Debug`/panic、原始 `io::Error` 或 IPC JSON 原文（SPEC-18 §13.2 #6）。
- **结构**：复用 C5 块形（`--red-tint` 底，圆角 `--r-card`，padding 12 14，`role="alert"`），固定三层：
  1. **发生了什么**：`circleX` 16 `--red-ink` + 13/500 人话标题 + 可选次级等宽领域原因码（仅已登记 `errors.<code>`，12px `--ink-3`，遵循 interaction §13 `toastError` 规则）；
  2. **目录现状说明**：12.5px `--ink-2`，明确交代「未改动你的用户文件」「已清理本次新建的 `.hexagon/`」或「以下路径未能自动清理：<等宽路径列表>」；
  3. **下一步行动栏**（上距 10，`flex gap 8`）：1 个主动作（A1 `primary sm` 或 `default sm`）+ 最多 1 个次动作（A1 `ghost sm` / `default sm`），按原因码确定性映射：
     - 已有 Hexagon 项目（`AlreadyProject`）：「直接打开此项目」（primary）+ 「重新选择文件夹」（default）；
     - 反向误选（从「打开项目」选到普通文件夹，`NotAProject`）：「作为既有项目导入」（primary，直接携带已选路径进入导入预检）+ 「重新选择文件夹」（default）；
     - 非 Git 目录（`NoGit`）：「返回预检选择 Git 选项」（primary）+ 「重新选择文件夹」（default）；
     - 路径不存在 / 非目录 / 不可读 / 不可写 / 不可枚举：「重新选择文件夹」（primary）+（权限类附操作说明，不提供无效「重试」）；
     - `.hexagon` 冲突 / `state.db` 损坏：**v1 行为**为「复制路径」（default，带 `copy` 图标，复制目标目录路径并给 `polite` toast 反馈）+ 「重新选择文件夹」（ghost）；**严禁提供「覆盖导入」按钮**（SPEC-18 §6 #6、§9）。*未来增强*：当前 core 无未开项目路径揭示 IPC，待补齐路径揭示 IPC 后可升级为「在文件管理器中查看」（带 `external` 图标，出处：DSPEC-18-FU）；
     - 导入中断残留 / 锁冲突（`CreateInterrupted`，出处：SPEC-18 §9、REVIEW-18-CORE R3、DSPEC-18-FU）：在「目录现状说明」与「下一步行动栏」之间呈现 A8 `inset`（padding 10 12，圆角 `--r-sm`）普通人三步手动清理指引——有序列表 `1.` 确认没有其他 Hexagon 窗口正在导入此文件夹、`2.` 手动打开目标目录并移除残留锁/中断标记文件（下方同行展示锁路径 A5 `CodeChip` 等宽 `break-all` + 「复制锁路径」A1 `default xs` 带 `copy` 图标，复制后 `polite` toast 反馈）、`3.` 回到此处重新预检；底栏行动为「重新预检」（primary）+ 「重新选择文件夹」（ghost）；**严禁提供「强删锁文件 / 覆盖导入」按钮**；
     - 缺模型密钥：「前往模型服务商配置」（primary）+ 「返回预检」（ghost）；
     - 初始化失败 / 并发冲突 / 目录被移动 / 回滚残留：「重新预检」（primary）+ 「重新选择文件夹」（default）。
  4. **技术详情折叠（可选）**：底行默认收起的披露钮「查看技术详情」（12px `--ink-3`，展开后仅展示脱敏原因码与诊断摘要，不占主视野）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | `--red-tint` 底 + 26% 细环，`role="alert"`；「已有项目 / 反向导入」路由态改用 `--accent-tint` 底 + 24% 细环 | 14% / 16% 叠加底，无描边 |
| 悬停 / 按下 / 聚焦 | 行动按钮与详情折叠头按 A1 规则响应；焦点环 | 同浅色 |
| 禁用 | 不可重试类错误不渲染「重试」按钮，只保留有效下一步行动 | 同浅色 |
| 加载 | 点击「重新预检 / 直接打开」时该按钮环形加载，其余行动禁用 | 同浅色 |
| 错误 | 本身即错误恢复态 | 同浅色 |

### E11 启动页 Launcher

- **结构**：整页 `home`（顶距 110，居中）：右上设置 ibtn；40 品牌标 + 28/500「今天想干点什么？」+ 12.5 ink-3 副行；一句话输入（D1 形，宽 640：占位「描述你要做的软件」，底栏 folder「选择目录：~/code/todo-pwa」chip + 「↵ 开始新建」+ 发送）；下方操作条（宽 640，水平居中/左对齐，`flex-wrap`，`gap 8`，上距 12）：
  - **「导入既有项目…」**（A1 `default md`，前置 `folder` 14，一等入口，位于操作条首位，SPEC-18 §7.1 #1）；
  - **「打开项目…」**（A1 `default md`，前置 `hexagon` 14，一等入口，恢复已有 `.hexagon/state.db` 的 Hexagon 项目；收敛旧称「打开已有项目…」，SPEC-18 §1、§7.1 #1）；
  - **「空白新建」**（A1 `ghost md`，前置 `plus` 14，作为“不写一句话的新建变体”，在视觉上退让半档，避免与上方一句话新建重复竞争主视觉，同时保持一跳直达）。
  - **入口副说明**（紧贴操作条下方，上距 6，12px `--ink-3`，同时作为「导入既有项目…」的 `aria-describedby`）：「导入会原地使用所选文件夹，不复制或移动文件。」（消除中文「导入」的复制联想，SPEC-18 §7.1 #2、§13.2 #1）。
  - 最近项目 `recents` 640 宽：标题「最近项目 7 个」+ 行 `rec`（padding 10 12，圆角 10，行间 `--line-soft`，悬停时相邻线隐去）：图标 + 名 13/500 + 路径 12 等宽 ink-3（按 canonical path 去重，展示用户最后选择路径，SPEC-18 §8 #4、§10.7）+ 模式 chip（流程包 / 快速通道）+ 时间 12 ink-3。目录已删除行：alert 红图标 + 红名红路径 + err chip「目录已删除」+ 移除 x，只读不可打开。
- **视觉层级理由（补设计，SPEC-18 §7.1、§15 #1）**：
  - 一屏只保留一个主创作焦点（上方一句话输入框，承担“从想法新建”）；
  - 下方操作条用 `default md` 给「导入既有项目…」与「打开项目…」同等一等入口权重，并以 `folder`（普通文件夹）vs `hexagon`（已有 Hexagon 状态）图标 + 副说明一眼区分；
  - 「空白新建」降为 `ghost md`，既保留快捷入口，又避免三组「新建/导入/打开」因四个平级实框按钮产生选择噪音。
- **选错对象互转（补设计，SPEC-18 §7.1 #3）**：
  - 点击「打开项目…」却选到不含 `.hexagon/state.db` 的普通文件夹时，不得只弹冷冰冰的 `NotAProject` toast；在操作条下方（或聚焦恢复弹层）就地呈现 E10b 路由提示块（`--accent-tint` 底）：「这个文件夹还不是 Hexagon 项目」+ 主动作「作为既有项目导入」（直接带入已选路径进入导入预检）+ 次动作「重新选择」。
  - 点击「导入既有项目…」却选到已有 `.hexagon/state.db` 的目录时，自动在预检步（或就地路由块）引导「直接打开此项目」，不得二次创建。
- **布局补设计（2026-10-26 负责人反馈）**：整页钉在视口高度不滚动，最近项目列表（`data-launch-recents`）占满剩余高度、自身纵向滚动；窗口矮于 480 才退回整页滚动。顶部铺一条 44 高拖动条（`data-launch-drag`，z 16，同设置页拖拽栏），启动页与向导全程可拖窗——Tauri 裸 `data-tauri-drag-region` 只认点在元素本身，内容列铺满底板时没有可拖像素。
- **出处**：entry#launcher、SPEC-18 §7.1、§13.2 #1–#2。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 一句话输入 D1 + 「导入既有项目…」「打开项目…」`default md`（`--surface` + `--shadow-btn`）+ 「空白新建」`ghost md` + 12px `--ink-3` 副说明 + 最近项目列表 | 同浅色（按钮取深色 `--surface` + 白 10% 内环） |
| 悬停 | 入口按钮 `--hover` 底（`ghost` 显 `--hover` 底且文字转 `--ink`）；最近项目行 `--hover` 底 | 同浅色 |
| 按下 | 按钮按下（80ms `scale(.98)`）；最近项目行按下（热切换） | 同浅色 |
| 聚焦 | 首焦一句话输入；Tab 顺序依次经输入底栏 → 「导入既有项目…」→「打开项目…」→「空白新建」→ 最近项目行；焦点环 | 同浅色 |
| 禁用 | 非桌面端无原生目录选择器时「导入既有项目…」「打开项目…」隐藏或禁用（禁用态 `opacity: .45`，仍可聚焦，tooltip 写明「需要桌面端目录选择器」）；切换阻塞期间禁用入口；已删除最近项目行不可打开 | 同浅色 |
| 加载 | 目录选择器打开/预检拉起中对应按钮显示 `.ring` 环形加载并防连点；最近项目打开中行尾 `.ring` | 同浅色 |
| 错误 | 打开失败走 E10b 互转提示（`NotAProject` →「作为既有项目导入」）或 toast 红（feedback#toast） | 同浅色 |

空态：无最近项目时最近项目区换 A19「还没有项目」+「导入既有项目…」（primary sm）与「打开项目…」（default sm）。

补设计（票 10、SPEC-18）：「选择目录」chip、「导入既有项目…」与「打开项目…」需要原生目录选择器，只在桌面端出现；选过目录后 chip 文字为「选择目录：<目录名>」，再点可换。输入为空时发送钮禁用（D1 规则），↵ 开始、⇧↵ 换行；开始 = 一句话写入向导草稿的 brief（选过目录同时写入 dir 并以目录名预填项目名），向导仍从模型服务商步开始。时间：7 天内用相对时间（「2 小时前」「昨天」，`Intl.RelativeTimeFormat`），更早用月 / 日；记录缺时间不显示。打开失败走 toast 红字（`NotAProject` 除外，走互转引导）；toast 暂不带「从最近项目移除」动作（toast 动作随反馈层票落地），行尾 × 移除仍在。

### E12 用量统计卡 StatCard 与榜单 Leaderboard

- **统计卡** `stat`：card，padding 14 16；键 12 ink-3；值 22/600 tabular；附 12 ink-3（「↑ 18% 较上一周期」上升用 green 文字 + 箭头，不只靠颜色）。预算卡带 A12 + 「设置上限」ghost xs。网格 4 列 gap 12。
- **榜单** `hbar`：行 grid 104 / 1fr / 64，30 高；名（头像 18 + 名）/ 8 高条（Agent 确定色）/ 数值等宽右对齐；A7「团队 / 模型」，模型视图换环形图（Pie Donut，中心总量）。按阶段：「已完成 3 / 6」+ 行同形，条色 `--chart-1`，「未归属阶段」名 ink-3、条 `--chart-3`（票 12 按原型改正：原写 `--ink`，深色主题下是一排白条）。团队、模型、阶段都用所选范围：团队走 `usage_series`，模型与阶段走 `usage_rows(from, to)`（2026-10-14 负责人裁决加 IPC），卡头说明写「所选范围」。
- **出处**：usage#detail。
- 矩阵同 A8（行悬停出 tooltip 精确值；加载骨架；错误 C5；无数据 A19「这段时间没有用量」）。

### E13 图表卡 ChartCard（Area Chart）

- **结构**：`chart-card` 圆角 12 card；头 `chart-h`（padding 16 18，下线：标题 14/600 + 说明 12.5 ink-3 + 右侧时间范围 A23 / A7 7 天·14 天·30 天）；体 `chart-b`（padding 16 12 4）：只画横向网格 `--grid`；无轴线、无 Y 轴；X 刻度 11 ink-3（minTickGap 32）；曲线 natural；堆叠填充渐变 5% .8 → 95% .1、描边 1.25；不堆叠（每 Agent）填充 .22 → 0、描边 1.75；悬停竖向虚线参考线（`--line-strong` 3 3）+ 每层 3.5 半径圆点（2px `--surface` 描边）+ 提示 `ctip`（最小 150，圆角 9，overlay，日期 500 + 每行色点 + 名 + 等宽值）；图例下方居中 12 ink-2（8 方块圆角 2）；尾 `chart-f`（上线：「较上周 ↑ 18.4%」500 + trend 图标；日期范围 + 「时间按 UTC 日界」ink-3）。
- **shadcn**：Chart（Recharts AreaChart）+ ChartTooltip（indicator dot, cursor 参考线）+ ChartLegend。
- **出处**：usage#detail、usage#agents、usage#quick（迷你版无头无尾）。

| 状态 | 浅色 | 深色 |
|---|---|---|
| 默认 | 见结构 | chart 色深色阶；填充同色系 |
| 悬停 | 参考线 + 圆点 + 提示 | 同浅色 |
| 按下 | 不适用（图表不可点；图例点击切换序列显隐为补设计，可选） | 不适用 |
| 聚焦 | 图表容器可聚焦，←→ 移动提示点；`role="img"` + aria-label 概述 | 同浅色 |
| 禁用 | 不适用 | 不适用 |
| 加载 | 体区骨架（180–230 高） | 同浅色 |
| 错误 | 体区 C5 + 重试；无数据 A19 | 同浅色 |

### E14a 搜索后端设置（R02 / ADR 0095）

- **位置**：设置 `SlotsSection` 槽位表下方 E1 Group/Card；不新增导航。复用密文 `Input`、`Button`，不新增颜色、圆角或阴影。
- **状态矩阵**：未配置（选择器为「未配置」且无密文框）→ 已配置（后端选择器 + 密文框，已存 key 只显示保留提示）→ 保存中（按钮禁用）→ 保存失败（原地错误文本，不显示成功）→ 已移除（回未配置）。DeepSeek 不显示 endpoint 输入，固定官方端点；保存只写配置与凭据，不发起付费探测。
- **行为**：DeepSeek 仅允许固定 `https://api.deepseek.com/v1/tools/search`；空 query、缺 key、未知 backend、跨域重定向和非 HTTP(S) 结果由宿主拒绝。凭据永不回显、入配置、事件或日志。
- **文案**：`providers.search*`，七语言同 key；按钮不新增快捷键。
- **出处**：R02、S2/G、ADR 0095。

#### E14a 正式状态与无障碍标记（2026-12-02）

- **归属**：全局搜索设置只出现在 `SettingsPage` 的 `SlotsSection` 槽位表下方，作为 E1 `Group`/`Field`；`ProviderManager` 只保留模型服务配置，不再承载搜索表单。该落位来自 UX 决议 `msg_0ad30313ddea`，与 ADR 0095 的独立 SearchBackend 合同一致。
- **六态矩阵**：未配置（选择器为未配置、隐藏密文框）| 已配置（后端、非密状态与保留提示）| 缺钥匙/缺地址（只标对应字段）| 保存中（`aria-busy=true`，保存与密文控件锁定）| 保存失败（原位 `role=alert`，仅相关字段 `aria-invalid=true`）| 已移除（未配置，焦点回选择器）。未提交草稿是临时反馈，不是第七个持久状态。
- **浅/深主题**：六态均复用 `--app-card`、`--ink`、`--ink-3`、`--red-ink`、`--orange-ink` 和 `--line` 语义 token；浅色与深色只改变 token 值，不新增颜色。状态必须有文字/辅助技术信号，不以颜色单独传达。
- **控件标记**：所有字段有可见 `Field` 标签；保存按钮按 A1 组件契约使用 `aria-disabled` 与点击守门，不使用原生 `disabled`，保持可聚焦并以 title/状态说明禁用原因；忙态设置 `aria-busy` 并锁定密文输入；密码使用 `type=password` 与 `autocomplete=new-password`。只给发生错误的 endpoint 或 key 设置 `aria-invalid`/`aria-describedby`。
- **来源**：E1 Group/Field、`components.md` A1/A9 状态矩阵、`interaction.md` §12–13、UX 决议 `msg_0ad30313ddea`、R02/S2/G、ADR 0095。

### E14 发布目标 ReleaseSection（补设计，owner-followups-1015 #14）

- **依据**：ADR 0093（推送 ≠ 发布）；规格 owner-followups-1015 story 37；原型无此画面，结构全部复用既有组件，不新增 token。
- **位置**：设置导航「发布」（`publish` 图标），排在「MCP 服务」之后；项目级，无项目时同 E1 显示 A19「需要先打开项目」。
- **结构**：E2 列表 | 详情。列表行 = 状态点（有未录凭据 warn，否则 neutral）+ 名 + 副行命令（等宽 12 ink-3）+ 缺凭据时 warn 胶囊「缺 n 项凭据」；搜索按名与命令过滤；底部操作行只有「新建发布目标」。详情（限宽 600）：头（`publish` 图标 + 名 + 工作目录等宽，空 = 「项目根目录」；右侧「删除」ghost sm red 字）→ 表单（A9：名称 / 命令行（等宽，单行）/ 工作目录（等宽，相对项目根）/ 所需凭据名（textarea 每行一个，形如环境变量））+「保存」primary sm（名与命令空时禁用）→ 分组标题「凭据」+ 分组卡：每行 = 凭据名（等宽 12.5）+ 状态胶囊（已存入 ok / 未设置 warn）+ 密文框（`type=password`，已存时占位「输入新值以替换」）+「存入」/「替换」sm + 已存时「移除」ghost sm red 字。详情底部说明 12 ink-3：凭据只存系统钥匙串、存后不回显。新建态先存目标再录凭据（说明一行）。
- **行为**：存入后密文框立刻清空，读面只回「已存入 / 未设置」，值永不回到界面；替换 = 再录一次。删除目标与移除凭据都走 A17 danger 确认，首焦「取消」。Enter 在密文框内 = 存入。宿主拒绝（重名、命令多行、工作目录越出项目、命令里出现已存凭据值等）以 toast 报错，文案不带值。
- **定位**（owner-followups-1015 #15）：从托管报告「配置发布目标」或发布确认卡「打开设置·发布」进来时带目标 id，进页即选中那一行（`releaseFocus.ts`：未挂载时首挂载取走，已挂载时收 `hexagon:release-focus`）；目标已删则停在空态。
- **出处**：无（补设计）；形态对照 settings#mcp（E6）。矩阵同 E2；按钮矩阵同 A1。

### 运行总览（I03 补设计）
项目文件下一行与图标列使用 clock、当前态与键位提示。主区 48px 标题栏提供返回对话、项目名与现有状态槽。正文用已有 Button、Skeleton、Empty、语义表格与换行筛选；窄窗各行保留角色、状态、开始时间。首次加载、无记录、无匹配、错误重试、刷新失败保留陈旧数据、缺 spill、旧链、迁移覆盖和续页分别呈现。金额为唯一可归属账目中的已知部分。出处：runtime-inspection/ui-spec §§1–2、6–8。

### 执行证据（I04 补设计）

行内展开按钮展示单根瀑布，标题进入详情。按回合分组的有向图、列表与瀑布使用同一节点身份；边标出来源与可核对的事件号，页外端点标部分。详情使用 Button、语义列表、时间和描述列表；深浅色沿用 surface、line-soft、ink 与 accent。粗略区间标秒，缺测只给顺序点，发现中断标发现时间。可变状态单列读取时刻，长材料按需截断。加载、读取错误、缺件、隐藏与禁用沿用运行总览状态。出处：runtime-inspection/ui-spec §§2–3、7–8。

### 逐次请求账目（I05 补设计）

请求信封的节点详情与无激活请求列表共用逐次账目列表。每个 requestN 单独显示状态、已知费用与未知部分，展开可见用途、起因、模型槽、配置模型、回包报告模型、token、价格依据及稳定错误码。沿用原生 details、描述列表及 I04 的深浅色 token。 出处：runtime-inspection/issues/05 与 ui-spec §§2–3。

选择信封后，图沿有据的入账关联列出独立 requestN 子节点；列表显示同一组子项。两个视图共用选中身份，节点详情可展开每行费用和价格依据。缺少关联时保留说明。

### 子任务派遣证据（I06 补设计）

图与列表沿用执行证据节点和分回合分组。派遣动作详情列出宿主任务编号、状态及可定位的派遣、子回合与结果事件；旧子回合显示「子任务关联未记录」。缺少起跑证据时保留派遣记录。 出处：runtime-inspection/issues/06。

### 请求与等待计时（I08 补设计）

信封下逐次列出发送与重试间隔。详情列出墙钟派发/返回锚点、进程内单调耗时、首个非空文本或思考 delta，以及结束状态。瀑布按同一激活起点定位，实测区间使用实心条，历史事件沿用秒级粗估，缺少边界仅显示点。等待独立成行，标触发它的发送。无流、无输出、未发送、未知结束与墙钟倒退分别用文字说明。沿用 line-soft、ink、inset、tabular-nums 及原生描述列表。出处：runtime-inspection/spec D9、ui-spec §4、I08。

### 动作计时（补设计，I09 / 运行记录 D9）

瀑布在动作行下按调用身份显示审批等待、授权后排队、工具执行与结果结算。节点详情复用同一组读数。完整的同进程计时显示毫秒与实心条；跨时钟域的可信等待边界标「约」并以秒和虚线展示。未观察到终点显示开口，只有实际在途样本才能显示正在执行。拒绝或未执行没有执行条；新尝试另列。并行条共用横轴，位置由其自身起点决定。发布项目事件的耗时标签注明包含前置校验。

无可验证激活的直接调用在原对话事件展开动作及计时。命名 shell 共用管道的输出只在原结果返回后展示；前台独占进程和单独的后台任务可按保存的发起事件显示实时输出。成功徽标只展示工具本次调用的实测耗时。

### 运行元数据支持包（补设计，runtime-inspection I11）

选中运行的详情工具区提供「导出支持包」。展开后在现有 surface 上显示根事件、项目代号与世代、水位、节点及请求数量、当前采集时刻和缺件，使用现有 Button、status 和 alert。保存中、取消、保存成功与写入失败分别可辨。深浅色均沿用语义 token。

<!-- fusion-p1-s8-components:start -->
### E15 执行体绑定管理 ExecutorBindingPanel（补设计，FUSION-P1-S8-UI）

- **依据与出处**：`phase1-design.md` P1-S8、`phase0-contract.md` §1.4 / §1.10 / §1.13 / §3.6 / §8-9 / §8-11 / §8-12、REV5-N1（`executor_binding::ACP_PROBE_FEATURE_NOTICE`）、`executor_binding::SWITCH_CONTINUITY_NOTICE`、ADR 0051。原型无此画面；全部复用既有基础件（A1 Button、A4 Badge、A5 CodeChip、A9 Field/Input/NativeSelect/Textarea、A10 Switch、A17 AlertDialog、A19 Empty、A20 Skeleton、C5 InlineError）与 E1 `Group`/`SRow`，**不新增颜色、圆角或阴影 token**。
- **位置与挂点**：项目级受控管理面，封装于 `ui/src/components/executor/ExecutorBindingPanel.tsx`（及统一容器 `ExecutorPanel`）。挂载于设置 › 团队 › 角色详情（`TeamSection.tsx` `AgentDetailPane` 中 `RoleEditor` 下方）与运行记录「执行体」视图（`RuntimeOverview.tsx`），默认经 `ui/src/executor/adapter.ts`（`createApiExecutorAdapter`）与 `ui/src/api.ts` 直连 8 个 binding IPC；无项目上下文时同 E1 渲染 A19「需要先打开项目」。
- **结构（自上而下，限宽 720）**：
  1. **Feature Gate 开关卡**（E1 `Group`/`SRow` + A10 `Switch`）：标题与说明清晰表达「默认关闭；关闭时已有 ACP 绑定在准入时 fail-closed，绝不静默回退到内部模型」，右侧状态胶囊（A4：`已开启` `info` / `已关闭` `neutral`）+ Switch（宿主确认前不乐观翻转，加载态旁置 12px ring）。
  2. **`ACP_PROBE_FEATURE_NOTICE` 声明横幅（REV5-N1 必显，永不折叠隐藏）**：位于 Probe / 绑定管理入口顶部，`rounded-[var(--r-card)] bg-inset` + `--line` 内环，`info` 16px 图标 + 正文清晰声明两条不可削减语义：① feature off 仍意味着无外部执行；② probe 成功只收集资格证据，不构成运行授权。属性：`role="note"`、`data-acp-probe-notice`。
  3. **当前绑定摘要与版本化标识**：无绑定时提示「当前走默认内部模型槽路径」；有活跃 ACP 绑定时展示 `binding_id`、`v<version>`（等宽 `tabular-nums`）、`logical_agent_id`、`transport`、reference 基础四件资格胶囊（`ok` 已合格 / `warn` 未合格，并逐项列出 `missing_capabilities`）、以及 `reasoning_profile`、`reasoning_applied_state`（`applied` / `degraded` / `unsupported` / `unknown`，严禁无证据伪报 `applied`）与 `reasoning_translation`。当 `degraded`/`unsupported` 且允许降级时显示显式披露与「否决降级」按钮（生成新绑定版本）。
  4. **绑定创建 / 编辑表单（版本化语义）**：字段包括 `logical_agent_id`、`command`（等宽）、`args`（逐行等宽）、`env`（逐行 `KEY=VALUE` 非敏感普通变量回填；已脱敏环境变量值受保护不回显，由 `AcpBindingEnvVarView.value_redacted` 只读列出键名，保存修改时既有脱敏键会被保留）、`cwd`（等宽，留空锚定项目根）、`reasoning_profile`（`inherit`/`off`/`low`/`medium`/`high`）、`allow_reasoning_degradation`（Switch，说明按合同允许披露降级且可随时否决）、`change_reason`。表单旁固定展示**版本化语义提示**：每次保存追加新的不可变版本（`vN → vN+1`，历史由 `AcpBindingView.version_history` 展示），历史版本与旧执行事实永不改写；进行中回合不切换，下一回合准入生效；凭据禁止写入 env，由宿主环境继承。
  5. **能力探测入口（Probe / Deep Probe）**：提供「探测能力（Initialize）」与「深度探测（Deep Probe）」两个显式按钮（A1 `default` sm，`executorProbe` keymap tooltip）；紧邻 `ACP_PROBE_FEATURE_NOTICE`，feature off 时仍可触发只读资格证据收集，完成后展示 `probe_status`、`probed_at`、`agent_version`、`protocol_version` 与能力矩阵。
  6. **切换连续性声明（`SWITCH_CONTINUITY_NOTICE`，§1.13 / §8-11 必显）**：固定展示于绑定保存与切回操作区旁（`role="note"`、`data-switch-continuity-notice`）：**只承诺角色身份、任务上下文、文件/产物事实与审计链连续；明确不承诺执行体进程态、session 态、私有 reasoning、待决授权与进行中工具效果连续**。禁用「无感切换」「无损迁移」「热迁移」措辞。
  7. **显式切回内部执行器（Switchback to Internal）**：独立显式区块（存在活跃 ACP 绑定时始终可见，**feature off 时亦保持可用**，提供 fail-closed 退出路径）。点击「切回内置执行器」（`executorSwitchBack` keymap tooltip）弹出 A17 `AlertDialog`（首焦落在取消钮），明确列出目标 `internal_model_slot`、连续性等级 `C2`、完整损失清单与 `SWITCH_CONTINUITY_NOTICE`；确认后展示新版本号、目标模型槽与连续性结果反馈。
- **全状态矩阵（深/浅两主题只引用 foundations.md 既有 token）**：

| 状态 | 视觉与布局（浅/深共 token） | 交互与无障碍 |
|---|---|---|
| 无项目上下文 | A19 `Empty`（`lock` 图标） | 不发项目 IPC，提供打开项目回调 |
| Feature Off · 无绑定 | Gate 关（`neutral` 胶囊）+ Probe 声明恒显 + Probe 按钮可用；保存按钮 `aria-disabled="true"` | 禁用保存按钮仍可聚焦读出禁用原因与 tooltip |
| Feature Off · 遗留 ACP 绑定 | 顶部 `warn` 提示「功能已关闭，此绑定准入将 fail-closed」；显式高亮「切回内置执行器」按钮（可用） | 严禁静默回退；切回路径始终可点 |
| Feature On · 未合格 | 资格胶囊 `warn` + 列出缺失基础四件；提供 Probe / Deep Probe 补齐证据 | 不把 `unknown` 当 `supported` |
| Feature On · 合格（正常 / 降级推理） | 资格胶囊 `ok`；若 `reasoning_applied_state` 为 `degraded`/`unsupported` 出 `warn` 披露行 +「否决降级」按钮 | 编辑保存追加 `vN+1`，原版本只读留痕 |
| 提交中 / 探测中 | 容器 `aria-busy="true"`，按钮环形加载，Switch 不乐观翻转 | 阻止重复点击，Esc 在模态忙态下被锁 |
| 错误态 | C5 `InlineError` 块形（`--red-tint` 底、`--red` 图标、`role="alert"`）+ 原因码等宽尾注 | 原位保留用户输入，不吞错误 |

### E16 执行体可观测面板 ExecutorObservabilityPanel（补设计，FUSION-P1-S8-UI）

- **依据与出处**：`phase1-design.md` P1-S8、`phase0-contract.md` §1.7–1.9 / §3.6 / §4.1 / §6.6–6.9 / §8-3 / §8-8 / §8-11 / §8-12、ADR 0051。复用既有基础件与 token（`--app-card`、`--inset`、`--line`、`--line-soft`、`--shadow-card`、`--ink`/`--ink-2`/`--ink-3`、语义 tint/ink）。
- **位置与挂点**：封装于 `ui/src/components/executor/ExecutorObservabilityPanel.tsx`（及 `ExecutorPanel`），挂入运行记录（`RuntimeOverview.tsx`「执行体」页签）及设置 › 团队 › 角色详情。经 `ui/src/api.ts` 直连 5 个 evidence read IPC（`acp_usage_display_for_subject`、`acp_usage_payloads_for_attempt`、`acp_attempt_evidence`、`acp_attempt_evidence_for_subject`、`acp_executor_switch_facts`）与 `acp_binding`，直接复用 `ui/src/gen/*` 生成 DTO。
- **结构（五区块）**：
  1. **Executor 元数据与能力矩阵**（§8-3 / §8-12）：键值网格呈现 `executor`（`logical_agent_id` / `agent_name`）、`version`（`observed_version`，缺省显式写 `unknown`）、`protocol`（`protocol_version`，如 `ACP v1` 或 `unknown`）、`transport`（`local_stdio`）、`probe_status` 与 `probed_at`；能力表格列出全部维度及基础四件（`session.prompt`/`session.cancel`/`session.update`/`permission.request`），每行带三值状态胶囊（`supported` `ok` / `unsupported` `err` / `unknown` `neutral`）与证据来源（`probe` / `agent_reported` / `docs` / `inferred`）。
  2. **两段计时与 ACP 边界耗时**（§1.9 / §8-3 / §8-12）：顶部显式标出测量边界（`host_observed_acp_boundary`），严禁将首响应标成模型 TTFT、严禁将更新节奏标成 token/s。三组等宽 `tabular-nums` 指标卡：
     - `prompt → first update`（ms）；
     - `update cadence`（平均/样本更新间隔 ms + 更新数）；
     - `permission wait` **两段计时**（明确拆分为「请求 → 本地裁决 `request_to_decision_ms`」与「本地裁决 → ACP 回包 `decision_to_wire_ms`」）。
     - **诚实空值硬规则**：任一指标无数据/未采样时，显式显示「未采样 / 暂无数据」或 `unknown`，**严禁渲染 `0 ms` 或伪造 `0`**。
  3. **Usage / Quota 证据（S5 `acp_usage_display_for_subject` 门控与脱敏原始回放分离）**（§6.6 / §6.9 / §8-8 / §8-12）：
     - UI 展示的任何 usage / quota 数值必须且只能经 `acp_usage_display_for_subject` 门控 IPC 获取（`UsageEvidenceDisplay`）；绝不从 `acp_usage_payloads_for_attempt` 载荷直取或推导数值展示。
     - `acp_usage_payloads_for_attempt`（`UsagePayloadReplay`）仅作为独立折叠的「脱敏原始回放（仅审计用途）」查阅面按需加载，明确标注不替代展示门数值。
     - **红线**：`value == null` 或 `provenance ∈ {inferred, unknown}` 或 `confidence ∈ {low, unknown}` 时，值单元格**必须直接渲染 `unknown`**，严禁美化成 `0`、空字符串、`-`、`--` 或隐藏该行。
     - 达标数值（`agent_reported` / `host_observed` / `gateway_metered` / `vendor_adapter` 且非低置信度）必须与 `provenance`、`measurement_boundary`、`time_window`（明确标注 `cumulative` 不拆分伪请求行）、`freshness`、`confidence` 同行呈现，禁止裸数字。
     - **Quota 必显**：无可靠额度时保留 `quota_remaining` 行并显式渲染 `unknown` + `unknown_reason`，不得省略造成「额度无限」错觉。
  4. **Failure Classification & Confidence**（§4.1 / §8-7）：按失败尝试（`AcpAttemptEvidenceView`）列出 `failure_classification`、`failure_confidence`、证据等级胶囊（`failure_evidence_grade`：`confirmed_provider` `err` / `confirmed_executor` `err` / `agent_reported` `warn` / `inferred` `neutral` / `unknown` `neutral`）、`retry_class`（`initial` / `same_resolution_retry` / `explicit_failover_new` / `unknown`）及说明（非 `confirmed_provider` 配额证据时明确标注不自动触发 failover）。
  5. **Continuity Class 与完整 Loss List**（§3.6 / §1.13 / §8-11）：汇总 `ExecutorSwitchFactView`（`losses`）与 `AcpAttemptEvidenceView`（`continuity_losses`）渲染连续性等级胶囊 `C0`（`ok`）/ `C1`（`info`）/ `C2`（`warn`）/ `C3`（`err`）与对应承诺级别说明，**逐条完整渲染 `loss list`**（不得隐藏/折叠/淡化损失项），并附 `SWITCH_CONTINUITY_NOTICE`。
- **全状态矩阵（深/浅主题同 token）**：

| 状态 | 视觉与呈现 | 无障碍 |
|---|---|---|
| 加载中 | A20 `SkeletonRows` | `role="status"` + `aria-busy="true"` |
| 正常全量观测 | 五区块卡片（`--app-card` + `--shadow-card`）+ 等宽 `tabular-nums` | 语义 `<section>` + `aria-labelledby` 标题层级 |
| 部分缺失 / 低置信度 | 未采样计时显式缺失，低置信/无额度 usage 渲染字面 `unknown`（不填 `0`、`-` 或隐藏） | 原因尾注可读，不靠颜色单独表达状态 |
| 空态 | A19 `Empty`（`bot` 图标）：「尚无外部执行体观测记录」+ 刷新按钮 | 按钮带 `executorRefresh` keymap tooltip |
| 读取失败 | C5 `InlineError`（`role="alert"`）+ 重试按钮 | 焦点不丢失，重试按钮 `aria-busy` |
<!-- fusion-p1-s8-components:end -->
