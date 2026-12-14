id: W1B-UI
branch: w1b/ui
base_sha: pending INT-PROTO merge
state: QUEUED_NEXT
owned_paths: [ui/**]
contracts: [../docs/design/spec/interaction.md, ../docs/design/spec/foundations.md, ../docs/design/spec/content.md, ./contracts/spec.md]
verify_cmd: nice -n 15 node ui/scripts/check-tokens.mjs && nice -n 15 node ui/scripts/check-i18n.mjs && nice -n 15 npm --prefix ui run build
done_means: Zero-ceremony 3+1 UI consuming packages/protocol-ts/src/bindings.ts on preserved OKLCH tokens + all original 7 locales from main@00455b24 (D19) + dangling v1 imports cleaned
next_action: Start immediately once W1A-PROTO merges into zero-base/v2.
