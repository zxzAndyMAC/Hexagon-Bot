id: W1B-UI
branch: w1b/ui
base_sha: e35aeb872baedcda2e80633d4e4dcd0e03710acd
source_sha: 9057a29abde5fc9c2c31eb1ea8be198e06cf2400
state: MERGED @ 7715ee52d2d621afa956f66caba03025a00c2d15
owned_paths: [ui/**]
contracts: [../docs/design/spec/interaction.md, ../docs/design/spec/foundations.md, ../docs/design/spec/content.md, ./contracts/spec.md]
verify_cmd: nice -n 15 node ui/scripts/check-tokens.mjs && nice -n 15 node ui/scripts/check-i18n.mjs && nice -n 15 npm --prefix ui run build && nice -n 15 npm --prefix ui test -- --maxWorkers=4
done_means: Zero-ceremony 3+1 (4-view) UI shell consuming packages/protocol-ts/src/bindings.ts on preserved OKLCH tokens + 7 locales x 309 keys (main@00455b24, D19) + 145/145 vitest green + dangling v1 imports cleaned
next_action: 已合入（源 `9057a29abde5fc9c2c31eb1ea8be198e06cf2400`，7 locales x 309 keys、145/145 vitest、4-view zero-threshold UI shell）；待 `W1B-DESKTOP` 合入后与 Tauri 2 UDS 桥接联调。
