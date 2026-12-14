# 基础：token、字号、圆角、阴影、间距、动效、图标

> 取值来源：`docs/design/beautiful-ui/proto.css`，逐值搬运，没有重新取色（2026-10-11）。
> 原型出处写成 `页面#节 id`，例如 `index#tokens`。
> 组件只引用这里的 token。需要新颜色、圆角或阴影时，先改本文件并在 [README.md](README.md) 的变更规则下走一遍，再写代码。

## 1. 颜色 token

### 1.1 表面与墨色（index#tokens）

| token | 浅色（`:root`） | 深色（`.dark`） | 用途 |
|---|---|---|---|
| `--page` | `oklch(98.5% .001 286.376)` | `oklch(20.9% .004 264.477)` | 最底层：侧栏、设置导航、启动页底 |
| `--canvas` | `oklch(96.1% .002 247.84)` | `oklch(23.1% .004 264.487)` | 次级底：分段控件轨道、安静按钮、chip 底、深色主区 |
| `--surface` | `oklch(100% 0 0)` | `oklch(26% .006 271.191)` | 卡片、弹层、输入条、待决坞 |
| `--inset` | `oklch(97.9% .002 247.839)` | `oklch(24.3% .004 264.492)` | 内嵌区：执行卡正文、回合摘要、参数 chip、向导步骤轨 |
| `--hover` | `oklch(97% .002 247.839)` | `oklch(28.9% .006 271.22)` | 悬停底色 |
| `--hover-2` | `oklch(93.3% .003 247.86)` | `oklch(31.8% .007 274.747)` | 选中底色（导航当前项、画布当前页签）、开关关态、发送禁用 |
| `--ink` | `oklch(24.7% .006 258.361)` | `oklch(96.4% .002 247.839)` | 主文字；墨色实心按钮与发送按钮底（深色下反相为白底） |
| `--ink-2` | `oklch(50.6% .01 264.477)` | `oklch(73.1% .008 260.731)` | 次文字、图标默认色 |
| `--ink-3` | `oklch(55.5% .009 264.505)` | `oklch(63.5% .01 264.484)` | 辅助文字、占位符、元信息、未激活刻度（2026-10-18 票 09 调到刚好 ≥4.5:1，见「对比度」；旧值浅 69.5% / 深 54.1%） |
| `--line` | `oklch(94.6% .003 264.542)` | `oklch(30.8% .006 258.354)` | 分隔线、卡片环线（浅色） |
| `--line-strong` | `oklch(91.2% .005 258.326)` | `oklch(35.6% .007 264.474)` | 按钮环线、复选框描边、悬停中的分割线 |
| `--line-soft` | `oklch(96.6% .002 264.542)` | `oklch(27.8% .006 258.354)` | 卡内分区线、头部底边 |
| `--field` | `oklch(96.1% .001 286.375)` | `oklch(29.3% .006 271.223)` | 输入框底 |
| `--tooltip-bg` | `oklch(27.2% .008 264.435)` | `oklch(18.2% .004 264.459)` | Tooltip、Toast、分割线提示底 |
| `--tooltip-fg` | `oklch(97.6% .002 247.839)` | 同浅色（`.dark` 未覆盖） | Tooltip、Toast 文字 |
| `--scrim` | `oklch(20% .005 264 / .32)` | `oklch(0% 0 0 / .5)` | 模态遮罩 |

图集外壳专用（不进应用）：`--stripe` 浅 `oklch(40.5% 0 0 / .075)` / 深 `oklch(100% 0 0 / .055)`；`--stripe-bg` 浅 `oklch(97% 0 0)` / 深 `oklch(22.6% .004 264.485)`。它们只画图集背景斜纹，应用里不得引用。

### 1.2 应用层映射（proto.css「应用层映射」）

| token | 浅色 | 深色 | 说明 |
|---|---|---|---|
| `--app-side` | `var(--page)` | `var(--page)` | 侧栏与设置导航底 |
| `--app-main` | `var(--surface)` | `var(--canvas)` | 主区（对话、画布浅色、向导背景浅色）底 |
| `--app-card` | `var(--surface)` | `var(--surface)` | 主区上的卡片底 |
| `--bubble` | `var(--canvas)` | `var(--surface)` | 负责人消息气泡底 |

深色下另有三处直接覆盖：画布底 `.dark .canvas { background: var(--page) }`、向导背景 `.dark .wz { background: var(--page) }`、侧栏用量卡 `.dark .usage-mini { background: var(--inset) }`。

### 1.3 强调色与语义色

| token | 浅色 | 深色 |
|---|---|---|
| `--accent` | `oklch(62.6% .205 254.947)` | `oklch(68% .173 253.301)` |
| `--accent-ink` | `oklch(54.2% .187 255.617)` | `oklch(78.8% .113 248.33)` |
| `--accent-strong` | `var(--accent-ink)` | `oklch(56.5% .173 253.301)` |
| `--accent-tint` | `oklch(96% .019 252.878)` | `oklch(68% .173 253.301 / .16)` |
| `--green` | `oklch(60.3% .155 150.883)` | `oklch(70.5% .154 153.814)` |
| `--green-ink` | `oklch(51.5% .155 150.883)` | `oklch(70.5% .154 153.814)` |
| `--green-tint` | `oklch(95.8% .017 159.118)` | `oklch(70.5% .154 153.814 / .14)` |
| `--orange` | `oklch(68.9% .179 49.902)` | `oklch(74.6% .156 55.642)` |
| `--orange-ink` | `oklch(55% .179 49.902)` | `oklch(74.6% .156 55.642)` |
| `--orange-tint` | `oklch(96.4% .021 67.581)` | `oklch(74.6% .156 55.642 / .14)` |
| `--red` | `oklch(62.1% .192 23.042)` | `oklch(66.6% .18 21.433)` |
| `--red-ink` | `oklch(55.5% .192 23.042)` | `oklch(70.5% .18 21.433)` |
| `--red-tint` | `oklch(95.6% .017 17.462)` | `oklch(66.6% .18 21.433 / .14)` |
| `--red-strong` | `var(--red-ink)` | `oklch(56.5% .18 21.433)` |
| `--violet` | `oklch(58% .19 292)` | `oklch(72% .14 292)` |
| `--violet-ink` | `oklch(55.5% .19 292)` | `oklch(72% .14 292)` |
| `--violet-tint` | `oklch(96% .02 292)` | `oklch(72% .14 292 / .15)` |

**语义用法**（index#tokens、decisions#cards notes）：

| 颜色 | 只用于 | 不用于 |
|---|---|---|
| accent（蓝） | 主操作按钮、选中态（勾选、单选、开关开）、焦点环、链接、点名原子块、托管身份色（managed#enable）、用量图表 | 「等你处理」——那是橙 |
| green | 完成、通过、新增行（diff）、状态点在线 | 装饰 |
| orange | 待决、需授权、进行中的阶段、≥80% 用量、限位（分割线触限） | 托管（托管 = 不用你管） |
| red | 不可逆（发布）、失败、删除行、触顶、电脑操作暂停按钮 | 一般警示 |
| violet | 升级裁决、失速（Hexagon 唯一扩展色，Beautiful UI 没有） | 托管、强调 |
| ink 实心 | 发送按钮、墨色按钮、品牌标底、已完成步骤序号 | — |

**浅深差异规则**：浅色语义胶囊带同色细描边（`inset 0 0 0 1px color-mix(in oklch, <色> N%, transparent)`，N：green 28、orange 30、red 26、accent 24、violet 24）；深色不带描边，只靠 14–16% 叠加底。深色下发送按钮因 `--ink` 反相自动变白底黑箭头。

### 1.4 图表色（usage#detail、usage#agents）

| token | 浅色 | 深色 |
|---|---|---|
| `--chart-1` | `oklch(62.6% .205 254.947)` | `oklch(68% .173 253.301)` |
| `--chart-2` | `oklch(72% .14 254)` | `oklch(56% .15 258)` |
| `--chart-3` | `oklch(83% .08 254)` | `oklch(44% .11 262)` |
| `--grid` | `var(--line)` | `var(--line)` |

堆叠序列：输入 = chart-1，输出 = chart-2，工具输出 = chart-3。每 Agent 视图不用 chart 色，用该 Agent 的确定色（见 1.5）；原型在 usage#agents 里用局部变量 `--a1: oklch(60% .14 250)`、`--a2: oklch(62% .13 160)`、`--a3: oklch(55% .02 260)`、`--a4: oklch(58% .12 200)` 示意，实现时由确定色函数给出，不写死。

### 1.5 确定色、语法色与组件局部变量

**Agent 确定色**（头像底，`.c1`–`.c8`，两主题同值）：c1 `oklch(62% .15 30)` · c2 `oklch(60% .14 250)` · c3 `oklch(62% .13 160)` · c4 `oklch(60% .16 300)` · c5 `oklch(66% .14 70)` · c6 `oklch(58% .12 200)` · c7 `oklch(55% .02 260)` · c8 `oklch(62% .17 350)`。按 agent id 哈希取色（沿用现有确定色规则），头像文字白色。

**代码语法色**（canvas#artifact、canvas#file）：

| 类 | 浅色 | 深色 |
|---|---|---|
| 关键字 `.tk-k` | `oklch(55% .17 300)` | `oklch(76% .13 300)` |
| 字符串 `.tk-s` | `oklch(55% .13 150)` | `oklch(78% .12 150)` |
| 函数 `.tk-f` | `oklch(55% .16 250)` | `oklch(78% .11 250)` |
| 注释 `.tk-c` | `var(--ink-3)` | `var(--ink-3)` |

**组件局部变量**：`--p`（上下文圆环、用量圆环的百分比 0–100，由组件内联写入）；`--uc`（用量圆环颜色，默认 `var(--ink-2)`，warn 取 `--orange`，cap 取 `--red`）。用量圆环已被柱状图标取代（见 [interaction.md §10](interaction.md#10-用量入口)），`--uc` 只为对照保留，应用里不再引用。

**白色字面量**：主按钮、危险按钮、勾选态、头像、`rz-badge`、`ft` 文件类型角标、电脑动作目标圈序号底衬（`--red-strong` 底，components D8，owner-followups-1015 #30）的文字用 `white`；主按钮内高光 `inset 0 1px 0 oklch(100% 0 0 / .14)`、按钮内 kbd 底 `oklch(100% 0 0 / .18)`、tooltip 内 kbd 底 `oklch(100% 0 0 / .12)`、主按钮分隔 `oklch(100% 0 0 / .3)`。这五个是组件常量，不另立 token。

## 2. 字体与字号

| token | 值 |
|---|---|
| `--font` | `Inter, "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", ui-sans-serif, system-ui, sans-serif` |
| `--mono` | `"JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace` |

正文 `14px/1.5`，`-webkit-font-smoothing: antialiased`，`font-feature-settings: "cv11", "ss01"`。数字列（用量、计时、计数）加 `font-variant-numeric: tabular-nums`。字重只用 400 / 500 / 600。

**字号层级**（index#type；括号内为原型实测位置）：

| 层级 | 字号/字重/行高 | 字距 | 用在 |
|---|---|---|---|
| 启动问候 | 28 / 500 | -.02em | 启动页标题（entry#launcher） |
| 页面标题 | 22 / 500 | -.02em | 首屏问候、空态大标题（workbench#fresh） |
| 统计数字 | 22 / 600，tabular | -.02em | 用量统计卡（usage#detail） |
| 设置标题 | 20 / 600 | -.01em | 设置分区标题（settings#general） |
| 分区标题 | 18 / 600 | -.01em | 向导步骤标题（entry#wz-provider） |
| 卡片标题 | 14 / 600 | 0 | 待决卡、图表卡、预览卡（decisions#cards） |
| 正文 | 14 / 400 · 1.6 | 0 | 消息正文（workbench#running） |
| 输入 | 14 / 400 · 1.55 | 0 | 输入条（composer#mention） |
| 界面 | 13 / 400–500 | 0 | 导航、按钮、行、菜单项 |
| 次界面 | 12.5 / 400–500 | 0 | 小按钮、标签、说明、notes |
| 辅助 | 12 / 400，ink-3 | 0 | 元信息、chip、help |
| 微 | 11.5 / 400 | 0 | 时间戳、侧栏副标题、命令底部提示 |
| 等宽 | 12 / 400（正文内 12.5，代码行 12/1.75，执行卡 12/1.65） | 0 | 路径、命令、数值 |
| 键位 | 10.5 / 500 等宽 | 0 | `kbd` |

## 3. 圆角

| token | 值 | 用在 |
|---|---|---|
| `--r-xs` | 6px | code chip、方形 chip、小图标按钮、文件树行、kbd 外框（kbd 实测 5px） |
| `--r-sm` | 8px | 图标按钮、导航项、输入框、菜单行（实测 7px） |
| `--r-card` | 10px | 卡片、执行卡、选项行、向导角色卡 |
| `--r-panel` | 14px | 图集舞台、决策卡全家福、节点轨预览卡、Agent Screen 浮窗 |
| `--r-pill` | 999px | 按钮、chip、分段控件、托管胶囊、回到底部 |

组件常量圆角（原型字面值，只许用在所列组件上）：12px（弹层 `pop`、overlay、设置分组 `group`、图表卡、窗口、qcard、待决坞收起胶囊行、托管细条、托管行）· 16px（待决坞 `dock`、模态 `modal`、向导卡）· 18px（输入条 `composer`、负责人气泡）· 7px（头像 24、菜单行）· 9px（头像 30、图表提示）· 11px（头像 40）· 5px（头像 18、复选框、kbd、服务商中性图标底块 16 / 20，A13b）· 3px（文件类型角标）· 19px（toast：最小高 38 的一半，单行仍呈胶囊、多行不成半圆侧边；2026-10-26 负责人反馈，原取 `--r-pill`）。

**刻度外字面值的归档**（review S2，2026-10-17）：组件代码里的圆角只写 `rounded-[var(--r-*)]` 或上面登记的组件常量，不写裸 6 / 8 / 10 / 14px。原型的 4px 不进刻度：分割线握柄（`.rz .grip`，4px 宽）取 `--r-pill`，4px 宽条上两者都裁成全圆、渲染一致；纯文字链接按钮（行内错误「重试」、toast 动作、执行时间线详情链接）只在焦点环上看得见圆角，取 `--r-xs`。

## 4. 阴影与层级

| token | 浅色 | 深色 |
|---|---|---|
| `--shadow-xs` | `0 1px 1px oklch(0% 0 0 / .04)` | 同浅色 |
| `--shadow-sm` | `0 1px 2px oklch(0% 0 0 / .05), 0 1px 3px oklch(0% 0 0 / .04)` | 同浅色 |
| `--shadow-md` | `0 2px 4px oklch(0% 0 0 / .04), 0 4px 12px oklch(0% 0 0 / .06)` | 同浅色 |
| `--shadow-lg` | `0 4px 8px oklch(0% 0 0 / .04), 0 12px 32px oklch(0% 0 0 / .10)` | 同浅色 |
| `--shadow-btn` | `0 0 0 1px var(--line-strong), var(--shadow-xs)` | `0 0 0 1px oklch(100% 0 0 / .1), 0 1px 2px oklch(0% 0 0 / .3)` |
| `--shadow-card` | `0 0 0 1px var(--line), var(--shadow-sm)` | `0 0 0 1px oklch(100% 0 0 / .11), 0 1px 2px oklch(0% 0 0 / .2), 0 2px 6px oklch(0% 0 0 / .2)` |
| `--shadow-raised` | `0 0 0 1px var(--line), var(--shadow-md)` | `0 0 0 1px oklch(100% 0 0 / .13), 0 2px 10px oklch(0% 0 0 / .22)` |
| `--shadow-overlay` | `0 0 0 1px var(--line), var(--shadow-lg)` | `0 0 0 1px oklch(100% 0 0 / .15), 0 8px 28px oklch(0% 0 0 / .34)` |
| `--shadow-inset-field` | `inset 0 1px 2px oklch(0% 0 0 / .12)` | `inset 0 1px 2px oklch(0% 0 0 / .4)` |

**层级规则**（index#type「层级」）：分层靠环线阴影，不用 border。

| 层 | 阴影 | 组件 |
|---|---|---|
| 0 平面 | 无 | 侧栏、主区、消息 |
| 1 card | `--shadow-card` | 卡片、执行卡、交付卡、设置分组、图表卡、托管行 |
| 2 raised | `--shadow-raised` | 输入条、决策卡全家福、托管细条 |
| 3 overlay | `--shadow-overlay` | 弹层、菜单、模态、待决坞、回到底部、预览卡、向导卡 |
| 浮层文字 | `--shadow-md` / `--shadow-lg` | tooltip / toast、分割线提示 |

**z 序**（原型字面值）：编辑器选区浮条 5 · 节点轨 11 · 回到底部 12 · 节点轨预览卡 13 · 分割线 14 · 遮罩 15 · 弹层 20 · tooltip 25 · 分割线提示/宽度标签 25 · 模态 30。实现时以同样的相对次序映射到 Radix Portal 层。

**z 序补设计**（gap C5，2026-10-15；原型只画单页，没有覆盖关系）：
- 全屏视图 16（向导外壳）· 全屏视图上的常驻钮 17（启动页 / 向导右上设置）· 启动页设置覆盖 18 · 浮窗 19（Agent Screen）——都低于弹层 20，所以里面打开的菜单、Select、tooltip 照常挂 body 可见。时间线内的「补载更早 / 读取失败」条 14（同分割线，压过节点轨 11–13，低于遮罩）。画布 sheet 18 只在工作台内出现，与启动页层不共存。
- 模态 30 统一：Dialog / AlertDialog / 流程与质量检查 / 实体选择器（原 80 已撤）。
- **模态内浮层**：从模态里打开的弹层抬到 35、tooltip 36（`ui/src/components/ui/layer.tsx` 的 `InModalLayer` + `useFloatingZ`；模态内容自动包上）。被否决：把浮层 Portal 挂进模态容器——模态常带 overflow-hidden（命令面板），会被裁掉。
- 局部弹层（输入条 @ / # 菜单 20、上下文悬停卡 25、批准模式菜单 20、待决坞 ⋯ 菜单 20）同上表，不再用 30 / 40。
- toast（Sonner）在所有层之上（库默认），不进本表。

## 5. 间距与尺寸

- 4px 栅格（index#type）。常用间距：4 / 6 / 8 / 10 / 12 / 14 / 16 / 20 / 24 / 28 / 32。
- 对话阅读列 `max-width: 720px`，左右 padding 24（画布并排时对话列 560，见 canvas#artifact）。实现为布局变量 `--col-w`（`:root` 默认 720，对话主区按画布状态覆写；时间线、恢复条、触顶横幅、输入条同读，票 07）。
- 控件高度：按钮 xs 24 / sm 28 / md 32 / lg 38；图标按钮 24 / 28；输入框 34；导航项 32；侧栏成员行 34；菜单行 32；头部 48；窗口拖拽栏 44；画布页签栏 48；chip 22；kbd 18；分段控件项 24。
- 区域宽度见 [interaction.md §1](interaction.md#1-布局区域与分割线)。

## 6. 动效

| token / 名称 | 值 | 用在 |
|---|---|---|
| `--ease` | `cubic-bezier(.2, .8, .2, 1)` | 所有过渡默认缓动 |
| 底色过渡 | 150ms `--ease` | 按钮、导航、分割线 |
| 开关滑块 | 200ms `--ease` | Switch |
| 按下 | 80ms，`transform: scale(.98)` | 所有可点按钮（本规范补定，见 components.md「按下」） |
| 上浮淡入 `jumpin` | 180ms `--ease`，translateY 8→0 + opacity 0→1 | 回到底部、坞展开、toast |
| 握柄延迟 | 显现延迟 150ms，过渡 150ms | 分割线握柄 |
| 像素格 `px` | 1.2s ease-in-out 循环，按波前延迟 0/.1/.2/.3/.4s | 等首 token、Agent 忙碌、AI 起草 |
| shimmer `sh` | 2s linear 循环 | 等待文字、上传中附件标题 |
| 环形 `spin` | .8s linear 循环 | 按钮内异步、工具行运行中、创建进度 |
| 脉冲 `pulse` | 1.6s ease-in-out 循环（opacity 1→.45） | 进行中阶段点、托管胶囊点、在线点 |
| 单次脉冲 `pulse-once` | 1s ease-in-out 一次（同 `pulse` 关键帧，`animate-hx-pulse-once`） | 会话胶囊转入 failed / reconnecting（C12a，owner-followups-1015 #11）；不循环，减少动效时无 |
| 骨架 `skl` | 1.4s linear 循环 | 骨架屏 |
| toast 停留 | 约 3.5s | Toast |
| 闪烁定位 | 沿用现有 flash（跳转后目标行高亮一次） | 节点轨、回到底部、托管报告跳转 |
| 鱼眼放大 | 150ms `--ease`，只过渡 `transform: scale`（最大 1.75，影响半径 32px，升余弦衰减）；倍数写行内 `--rail-mag`（`:root` 默认 1） | 节点轨（interaction §5「鱼眼」，票 27） |

只动 `transform` 和 `opacity`（index#type「动效」）。`prefers-reduced-motion: reduce` 下所有 `animation` 关闭（`animation: none !important`），出现类动效改为直接出现，像素格停在全亮帧。

## 7. 图标

- 库：**Lucide**，24 视窗，描边 `1.75`，`stroke-linecap/linejoin: round`，`fill: none`，`stroke: currentColor`。
- 尺寸：16（默认 `.i`）· 14（`sm`）· 12（`xs`）· 20（`lg`）。
- 颜色不内嵌，吃所在位置的语义色。`aria-hidden="true"`，语义由相邻文字或按钮可读名承载。
- 不写 Unicode 几何字符代替图标（沿用旧约定）。键位符号 ⌘↵⌥⇧ 是印刷字，不算图标。
- 文件与目录类型图标例外：沿用 Material Icon Theme（`FileTypeIcon.tsx` + `assets/fileicons/`）。canvas#file 里的彩色方块只是示意。
- 服务商品牌图标例外（owner-followups-1015 #23）：Cherry Studio 快照 SVG 原样多色、深浅两版（`ProviderIcon.tsx` + `assets/providers/`，components A13b）；无图标用中性 `cpu` 图标块，不按名称或协议套品牌。
- 系统应用图标例外（owner-followups-1015 #31）：「打开方式」子菜单的 IDE / 编辑器图标取自系统（macOS `NSWorkspace`），32px PNG 原样显示在 16px 方框、不染色不裁；取不到用中性 `external` 图标 `--ink-3`，不按名称套品牌（`OpenWithMenu.tsx` `AppIcon`，components A16b）。

**原型图标名 → Lucide 名**（proto.js `P` 表）：

| 原型名 | Lucide | 原型名 | Lucide | 原型名 | Lucide |
|---|---|---|---|---|---|
| search | search | plus | plus | settings | settings |
| down/right/left/up | chevron-down/right/left/up | check | check | x | x |
| sidebar（侧栏关）/ sidebarOpen（侧栏开，左窗格实心，自绘，补设计 2026-10-14） | panel-left / 自绘 | panel（画布关）/ panelOpen（画布开，右窗格实心，自绘，补设计 2026-10-14） | panel-right / 自绘 | arrowUp/Right/Left | arrow-up/right/left |
| at | at-sign | hash | hash | clip | paperclip |
| file | file | fileText | file-text | folder | folder |
| terminal | terminal | pencil | pencil | eye | eye |
| diff | git-compare | sparkle | sparkle | users | users |
| flow | workflow | chart | chart-column | area | chart-area |
| clock | clock | alert | triangle-alert | shield | shield |
| stamp | stamp | rocket | rocket | flag | flag |
| refresh | refresh-cw | undo | rotate-ccw | download | download |
| moon | moon | sun | sun | globe | globe |
| monitor | monitor | pointer | mouse-pointer-click | crosshair | crosshair |
| image | image | copy | copy | more | ellipsis |
| pause | pause | play | play | lock | lock |
| key | key | plug | plug | book | book |
| keyboard | keyboard | list | list | cpu | cpu |
| zap | zap | external | external-link | expand | maximize-2 |
| columns | columns-2 | hexagon | hexagon | package | package |
| trash | trash-2 | message | message-circle | inbox | inbox |
| palette | palette | circleCheck | circle-check | circleX | circle-x |
| info | info | branch | git-branch | wand | wand |
| layers | layers | home | house | gauge | gauge |
| bot | bot | logs | logs | message2 | messages-square |
| test | test-tube | trend | trending-up | calendar | calendar |
| trend-down（补设计，票 12） | trending-down | | | | |
| filter | funnel | upload | upload | link | link |

**现有 IconName → Lucide**（迁移用，基础票落地时替换 `Icon.tsx` 注册表；语义名保留，字形换成 Lucide）：computer→monitor · pause→pause · close→x · arrow-left/right/up/down→arrow-* · export→download · install→package · edit→pencil · chevron-down/right→chevron-* · refresh→refresh-cw · send→arrow-up · tool→wrench · settings→settings · web→globe · vision→eye · vision-off→eye-off · reasoning→lightbulb · free→tag · sleep→moon · list→list · artifact→file-text · diff→git-compare · split→columns-2 · panel-right→panel-right · agent→bot · usage→chart-column · bolt→zap · warn→triangle-alert · shield→shield · stamp→stamp · hex→hexagon · publish→rocket · flag→flag · escalate→flag · check→check · help→circle-help · yen→japanese-yen · folder→folder · plus→plus · file→file · file-code→file-code · file-text→file-text · file-json→file-json · file-image→file-image · file-config→file-cog · link→link · copy→copy · name→tag。新增语义名：trash（trash-2，`host_fs_trash` 工具行）、inbox（侧栏待决）、layers（侧栏产物、节点轨）、bot（托管身份）、chart-column（用量入口）；票 14：external（external-link，打开真实应用 / 安装扩展）、image（image，预检卡）、cpu（cpu，检查角色模型）、collapse（minimize-2，Agent Screen 展开态的收起；补设计，原型只画了 expand）；票 07：crosshair（选择网页元素、元素引用缩略）、flow（workflow，查看流程）、test（test-tube，跑检验）、focus（focus，专注模式；补设计，原型无）；ADR 0103：clip（paperclip，输入条「+」菜单「添加文件或照片」）。

## 8. 品牌

- **界面内品牌标**（workbench#running、entry#launcher）：`hexmark`，28×28、圆角 8、`--ink` 底、`--page` 色 Lucide hexagon 图标（sm）。启动页用 40×40（`g-logo` 同形，圆角 12）。
- **应用图标**（从 glossary 旧 §26 迁入，原型未涉及，保持不变）：squircle 底板（Lamé n≈4.6，满幅出血、四角透明）+ 品牌标「A 虹膜」（外六边 + 内旋 28° 六边围成六片明暗交替旋叶，中心六边孔）。底板深炭渐变 `#1e2023→#0e0f11` + `rgba(255,255,255,.06)` 发丝内边；品牌标琥珀 `#e8a33d`；安全区约画布内切六边的 62%。生产资产 `src-tauri/icons/*`，概念评审页 `docs/design/hexagon-icon-preview.html`。禁止透明底浮形、普通圆角矩形、标内文字。文件叫 `icon.png`，文档里叫「应用图标 / 品牌标」。
- 应用图标的琥珀不进界面 token：界面强调色是蓝（accent）。

## 9. shadcn 变量映射（research.md「shadcn/ui 补充」）

| shadcn | 映射 |
|---|---|
| `--background` | `--page` |
| `--foreground` | `--ink` |
| `--card` / `--popover` | `--surface` |
| `--card-foreground` / `--popover-foreground` | `--ink` |
| `--muted` | `--canvas` |
| `--muted-foreground` | `--ink-2` |
| `--accent`（shadcn 的悬停底） | `--hover` |
| `--accent-foreground` | `--ink` |
| `--primary` | `--accent`（Beautiful UI 主按钮是蓝） |
| `--primary-foreground` | `white` |
| `--secondary` | `--canvas` |
| `--secondary-foreground` | `--ink-2` |
| `--border` | `--line` |
| `--input` | `--line-strong` |
| `--ring` | `--accent` |
| `--destructive` | `--red-strong`（票 24；`--red` 白字不达标，见「对比度」） |
| `--chart-1..3` | 同名 |
| `--radius` | `--r-card`（10px） |
| `--sidebar` | `--app-side` |

注意命名冲突：shadcn 的 `--accent` 指悬停底，Hexagon 的 `--accent` 指强调蓝。基础票实施时 shadcn 侧变量统一加前缀或在 `@theme inline` 里映射，**不得**把 Hexagon `--accent` 改名。墨色实心按钮另设 variant `ink`。

## 10. 旧 token 迁移（`ui/src/index.css` → 本规范）

旧 token 来自 Linear 派生主题（强调色琥珀）。基础票整体替换，下表只给对应关系，不是兼容层：

| 旧 | 新 | 旧 | 新 |
|---|---|---|---|
| `--bg` | `--page` | `--bg-1` | `--surface` |
| `--bg-2` | `--inset` | `--bg-3` | `--canvas` |
| `--border` | `--line` | `--border-strong` | `--line-strong` |
| `--text` | `--ink` | `--text-2` | `--ink-2` |
| `--text-3` | `--ink-3` | `--accent`（琥珀） | `--orange`（待决语义）或 `--accent`（主操作），按用途拆 |
| `--accent-soft` | `--orange-tint` / `--accent-tint`（同上拆） | `--ok` / `--ok-soft` | `--green` / `--green-tint` |
| `--err` / `--err-soft` | `--red` / `--red-tint` | `--flag` / `--flag-soft` | `--violet` / `--violet-tint` |
| `--warn`（旧值为蓝） | `--accent` | `--popover` | `--surface` |
| `--on-accent` | `white` | `--r-xs..xl` | 按 §3 重新归档 |
| `--mono`（Berkeley Mono） | `--mono`（JetBrains Mono） | `*-border` | 浅色描边改用 §1.3 的 color-mix 环线 |

`check-tokens.mjs` 对账：所有 `var(--x)` 必须在 `index.css` 定义；票 15 起另拒绝旧名——上表左列任一旧名出现在源码（注释除外）的任何位置都失败，包括 `monacoFile.ts` 那种以字符串字面量读 :root 的写法。

**收缩已完成（票 15，2026-10-15）**：旧 token 全部从 `index.css` 删除，仍有调用的旧原语类（`.chip` `.btn` `.input` `.panel` `.msg-body` 等）按上表改吃新 token；琥珀按用途拆——待决语义（`.chip.amber`）→ `--orange`，主操作 / 选中 / 焦点 / 链接 / 点名原子块 → `--accent`。全局原生 checkbox / radio 按 components A11 绘制。旧 `--r-md/lg/xl`（6 / 8 / 10）按 §3 归到 `--r-xs` / `--r-sm` / `--r-card`，`--legacy-r-xs`（4）归 `--r-xs`。night 主题只剩旧存档值，按深色取值。

**expand 阶段的落地方式（基础票 01，2026-10-12，补设计；票 15 已收缩，留作出处）**：上表是终局对应关系；基础票先 expand，新旧 token 在 `index.css` 并存，旧界面照常工作，票 15 收缩时删旧。与新名撞车的三个旧 token 在旧代码里机械改名，新 token 直接占终名：旧 `--accent`/`--accent-soft`/`--accent-border`（琥珀）→ `--legacy-accent*`，旧 `--r-xs`/`--r-sm` → `--legacy-r-xs`/`--legacy-r-sm`。`--mono` 直接换成 JetBrains Mono（旧值 Berkeley Mono 从未打包）。深色值同时挂 `[data-theme='dark']` 与 `[data-theme='night']`（night 在设置票下线前按深色取值）；浅色值同时挂 `:root` 与 `[data-theme='light']`，以便标本页嵌套比对。

## 11. 组件常量与命名合成（基础票 01 补设计）

原型里以字面值或类名出现、实现需要变量名的几处，命名如下（取值不变，只是给名字）：

| 变量 | 值 | 出处 |
|---|---|---|
| `--focus-ring` | `0 0 0 1px var(--accent), 0 0 0 4px var(--accent-tint)` | components §0「焦点环」（`.field.focus`） |
| `--tint-ring` | 浅 `1` / 深 `0` | §1.3 浅深差异规则：语义胶囊描边百分比乘它，深色自动去掉描边 |
| `--agent-c1`…`--agent-c8` | §1.5 c1–c8 原值 | 头像确定色；`colors.ts agentSwatch(id)` 按旧哈希取号 1–8 |
| `--tk-k` / `--tk-s` / `--tk-f` / `--tk-c` | §1.5 语法色（深浅两套） | `.tk-*` |
| `--hx-shadow` | 组件自身底阴影（`@property` 不继承） | 实现细节：`hx-focus` 在聚焦时把焦点环叠在它之后 |

Tailwind 主题（`@theme inline`）同时登记 Hexagon 色名（`bg-surface`、`text-ink-2`、`bg-orange-tint`…）与 §9 shadcn 映射；shadcn 的 `accent` 是悬停底，Hexagon 强调蓝在 Tailwind 里叫 `primary` / `accent-ink` / `accent-tint`。动效关键帧加 `hx-` 前缀（`animate-hx-spin` 等），避免与旧 `@keyframes spin/pulse` 撞名。

## 对比度（2026-10-17 负责人裁决，followups 第 7 项；2026-10-18 owner-followups-1015 票 09 落地）

- 达标线：正文与 11–12px 小字 4.5:1；有含义的图标 / 状态点 / 焦点环 3:1（1.4.11）；分割线、装饰线、禁用控件豁免。
- `--ink-3` 调到刚好达标（浅 L≈.56、深 L≈.64，按实测取值），`--ink-2` 不动；层级靠字号字重。
- 主按钮底：浅色改吃 `--accent-ink`；深色新增 `--accent-strong`（L≈.56）白字。`--accent` 本体（链接、焦点环、info）不动。
- 新增 `--green-ink` `--orange-ink` `--red-ink` `--violet-ink`（深浅各一，同 `--accent-ink` 套路）：chip 与行内语义文字吃 -ink，基色只给点 / 图标 / 填充。
- 侧栏休眠行撤整行 `opacity .5`：只头像半透明去饱和，名字 `--ink`，「休眠」用新 ink-3（仍可点开，不算禁用控件）。
- `check-tokens` 加对比度断言（文字 token × 底 token，深浅两套）。截图基线单独一次提交重拍。
- 落地取值见 §1.1 / §1.3 表。断言表与算法在 `ui/scripts/contrast.mjs`（oklch → sRGB 夹取 → WCAG 相对亮度；半透明淡底按 gamma 空间叠到 `--surface` 上，深色这是最亮、最差的一种）。`--ink-3` 的「主要底」：浅色 `--surface` / `--page`，深色 `--surface` / `--page` / `--canvas`——浅色 `--canvas` 不进表，否则要压到 L≈.54 与 `--ink-2` 挤成一档。
- 主按钮：Tailwind `bg-primary` 映射到 `--accent-strong`（浅色即 `--accent-ink`）；状态点 info、进度条 accent 等填充仍吃 `--accent` 基色（`bg-(--accent)`）。
- 危险按钮底（2026-10-18 负责人裁决，owner-followups-1015 票 24，票 09 遗留项）：仿 `--accent-strong` 新增 `--red-strong`——浅色即 `--red-ink`（白字 5.2:1），深色 `oklch(56.5% .18 21.433)`（与 `--accent-strong` 同档 L，白字 5.0:1）。A1 danger 实心按钮与 shadcn `--destructive`（Tailwind `bg-red-strong`）吃它；`--red` 本体（状态点、图标、进度条触顶、目标圈、危险态环线）不动——白字压在 `--red` 上浅 3.98:1 / 深 3.31:1。断言表行「白字 × `--red-strong`」，单测把它改回 `var(--red)` 确认深浅两套都报红。
