# Hexagon-Bot 界面规范

**改界面前先读本目录。** 改 UI 控件、加组件、调样式、改交互，都以这里为准；规范没写到的，先补规范再写代码。

## 索引

| 文件 | 内容 |
|---|---|
| [foundations.md](foundations.md) | 深浅两套 token 原值、语义色、字号、圆角、阴影、间距、动效、图标、品牌、shadcn 映射、旧 token 迁移 |
| [components.md](components.md) | 组件：结构、变体、状态矩阵（深浅）、shadcn 对应、原型出处 |
| [interaction.md](interaction.md) | 布局与分割线、待决坞、输入条、时间线与回到底部、节点轨、画布、托管、模型恢复、用量、向导、键盘与焦点、反馈层 |
| [content.md](content.md) | 文案语气、术语、i18n |
| [accessibility.md](accessibility.md) | 对比度、焦点、拖动替代、aria-live、键盘可达 |
| [reconciliation.md](reconciliation.md) | 原型与近期提交的对账表、已拍板的行为变更、待拍板条目、交付记录 |

## 裁决顺序

1. **本规范**（`docs/design/spec/`）
2. **原型图集**（`docs/design/beautiful-ui/`：11 页 HTML + `proto.css` + `proto.js`；每节 `.notes` 与画面同等权威）
3. **glossary 旧的设计章节**（§23–26 已改为指向本规范；其余界面章节描述的是重构前的现状，与本规范冲突时以本规范为准，落地后同步改写）

领域规则（谁能批准什么、待决卡种、托管范围等）不由本规范裁决，以 `CONTEXT.md`、`docs/glossary.html` 的领域章节和 `docs/adr/` 为准。界面与领域冲突时记入对账表，由负责人拍板。

## 变更规则

1. **先改规范，再改代码。** 实施中发现缺口：在对应文件补结构、变体、状态矩阵和出处说明，标「补设计」，再写代码。
2. **只用已有 token 和组件。** 新颜色、新圆角、新阴影必须先改 `foundations.md` 并在对账表留一行理由。
3. **出处可追。** 每条规范写原型出处 `页面#节 id`；补设计写依据（ADR、提交、glossary 条目）。
4. **同次同步。** 改规范的同一次改动里同步 glossary（定名、代码锚点、i18n key）；推翻既有裁决的写 ADR 并同步 `CONTEXT.md`。
5. **验收方式。** 每节原型 `?theme=light` 和 `?theme=dark` 各截一张，与应用并排比对；差异修掉，或在 `reconciliation.md` 记理由。原型预览：`.claude/launch.json` 的 `ui-prototype`（:4790），URL 支持 `?theme=dark&focus=<节 id>`。
