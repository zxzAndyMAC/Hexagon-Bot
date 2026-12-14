# Hexagon (`zero-base/v2`)

## UI 设计规范

- **先规范，后代码**：任何界面新增或改动前先读 `docs/design/spec/README.md`（Token 取 `foundations.md`，基础组件按 `components.md`，交互按 `interaction.md`，文案与无障碍按 `content.md` / `accessibility.md`）。规范未覆盖时先补规范，禁止就地造色、造圆角、造阴影。
- **Token 与对比度门禁**：样式仅使用 `ui/src/index.css` 已声明的 OKLCH 变量与 `ui/src/components/ui/` 原语；执行 `npm run tokens`（`check-tokens.mjs` + `contrast.mjs`）确保零未声明变量、零旧 Token、深浅双主题通过 WCAG AA。
- **快捷键与多语言**：所有交互 Action 经 `ui/src/keymap.ts` 注册（`mod+X` 规范形，自动渲染 ⌘/Ctrl，Tooltip 显示当前绑定）；界面文案全走 i18next key 并通过 `npm run i18n` 对账，Agent 产物不翻译。

## 工作区门禁

- **架构与静态检查**：变更 Rust 工作区后运行 `python3 scripts/check-workspace-dag.py` 与 `cargo clippy --workspace --all-targets --locked -- -D warnings`。
