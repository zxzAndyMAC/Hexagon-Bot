# Hexagon `zero-base/v2` Progress Index (Tool-Agnostic Cold-Start Entry)
> Works in ANY agent (Antigravity Desktop / Claude Code / Codex / Orca):
> Read ONLY this file + the single `.progress/tasks/<id>.md` you are resuming + its relative `./contracts/` pointer. NEVER load unrelated tasks or full history.
> Remove cleanly (`git rm -r .progress`) before merging `zero-base/v2` into `main`.

## HOT HEAD
- branch: `zero-base/v2` (HEAD anchor `cad5a65ca9b2a5c05c46fcbf7f2063dafa1a4914`; base `main @ 00455b24` untouched; Step B `5b2ada02` -> W1A-PROTO `a3af217f` -> W1A-AGENT `9a6442ea` -> W1B-UI `7715ee52` -> W1A-CORE `dfe7b547` -> W1B-DESKTOP `b50791df` -> W1A-DAEMON `b28a4e29` -> W1W-PROTO `0d396084` -> W1W-AGENT `b7d4d422` -> W1W-UI `2cde4229` -> W1W-DESKTOP `5ac2cbc8` -> W2A-BROWSER `9c67ebe3` -> W15-CORE `36ca40d4` -> W1W-DAEMON `f7d8ce83` -> W2B-CUA `b649d4ee` -> W1W-SCOPE-PROTO `253cfbe8` -> W1W-SCOPE-UI `3a75fcb9` -> W1W-SCOPE-DAEMON `fd7b79eb` -> W1W-SCOPE-DESKTOP `cad5a65c`)
- wave: `W1-WIRE` (5/5 complete) + `W1.5` + `W2A` + `W2B-CUA` (code merged, default-deny) + `W1W-SCOPE` (**full-stack 4/4 complete**: PROTO / UI / DAEMON / DESKTOP): **8/8 crates fully implemented** (**`W1W-PROTO` MERGED @ `0d396084`**, **`W1W-AGENT` MERGED @ `b7d4d422`**, **`W1W-UI` MERGED @ `2cde4229`**, **`W1W-DESKTOP` MERGED @ `5ac2cbc8`**, **`W2A-BROWSER` MERGED @ `9c67ebe3`**, **`W15-CORE` MERGED @ `36ca40d4`**, **`W1W-DAEMON` MERGED @ `f7d8ce83`**, **`W2B-CUA` CODE_MERGED_DEFAULT_DENY @ `b649d4ee`**, **`W1W-SCOPE-PROTO` MERGED @ `253cfbe8`**, **`W1W-SCOPE-UI` MERGED @ `3a75fcb9`**, **`W1W-SCOPE-DAEMON` MERGED @ `fd7b79eb`**, **`W1W-SCOPE-DESKTOP` MERGED @ `cad5a65c`** — 7x375 i18n, cumulative **469 Rust + 8/8 real-process + 162 Vitest = 639** automated tests green; `W1-UX-POLISH` remains in progress before building the runnable macOS Demo; strict real macOS `appRef -25204` and 7 exclusive checks not passed yet, so general background desktop CUA remains locked under default-deny pending dedicated exclusive QA verification; prior `W1` 6/6 tracks all merged)
- build_env: `.cargo/config.toml` (`target-dir = "/Volumes/HexagonBuildCache/cargo-target"`, `jobs = 5`), `TMPDIR=/Volumes/HexagonBuildCache/tmp`, `RUST_TEST_THREADS=6`, `nice -n 15`, `CARGO_HTTP_CAINFO="$CURL_CA_BUNDLE"`
- standard_gates:
  - `nice -n 15 cargo check --workspace --all-targets --locked`
  - `nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `nice -n 15 python3 scripts/check-workspace-dag.py`
  - `nice -n 15 cargo test --workspace --locked -- --test-threads=6`
  - `nice -n 15 node ui/scripts/check-tokens.mjs`
  - `nice -n 15 node ui/scripts/check-i18n.mjs`
  - `nice -n 15 npm --prefix ui run build`
  - `nice -n 15 npm --prefix ui test -- --maxWorkers=4`
- decisions: `./decisions.md` (D01-D22)

## ACTIVE TASKS
| ID | Branch | State | Owned Paths | Next Gate / Resume | Shard |
|---|---|---|---|---|---|
| W1A-CORE | `w1a/hex-core` | MERGED @ dfe7b547905236998cb549126335fc38855cb33c | `crates/hex-core/**` | 已合入（`w1a/hex-core @ 59680271363b` + `w1a/agent-core-adapt @ 13ed9bd59f8d` 适配 4 下游测试文件；165/165 Rust tests 绿）；`W1-WIRE` 前仅余 `W1A-DAEMON` | `./tasks/w1a-core.md` |
| W1A-AGENT | `w1a/hex-agent` | MERGED @ 9a6442eacd982c503001f429dab331602c5b19fd | `crates/hex-agent/**`, `crates/hex-telemetry/**` | 已合入（源 `0296d5ed`；4 下游测试已随 `W1A-CORE` 适配）；待 `W1A-DAEMON` 合入后进入 `W1-WIRE` | `./tasks/w1a-agent.md` |
| W1A-DAEMON | `w1a/hex-daemon` | MERGED @ b28a4e29 | `crates/hex-daemon/**` | 已合入（源 `w1a/hex-daemon @ 3a5c661a443616648573e6c35e95ff27564e3212`；merge `b28a4e294ad60783b4efc21203bde3e8e5ebc80d`）；Wave 1 6/6 全量合入，进入 `W1-WIRE` 首个可运行 macOS Demo | `./tasks/w1a-daemon.md` |
| W1B-UI | `w1b/ui` | MERGED @ 7715ee52d2d621afa956f66caba03025a00c2d15 | `ui/**` | 已合入（源 `9057a29a`；7语种×309键、145/145 vitest、4视图极简壳）；待 `W1A-DAEMON` 合入后与 `W1B-DESKTOP` 进入 `W1-WIRE` 联调 | `./tasks/w1b-ui.md` |
| W1B-DESKTOP | `w1b/hex-desktop` | MERGED @ b50791df | `crates/hex-desktop/**` | 已合入（源 `w1b/hex-desktop @ b9ecabda920289544a07ff109c314574c48e8902`；merge `b50791df6e7026cbb8e046818f3285c71c0da524`）；`W1-WIRE` 前仅余 `W1A-DAEMON` | `./tasks/w1b-desktop.md` |
| W1W-PROTO | `w1w/hex-protocol` | MERGED @ 0d396084 | `crates/hex-protocol/**`, `packages/protocol-ts/**` | 已 FF 合入（`0d39608484e83172827c2906e57933d8fef11537`；CUA global epoch/4-state stop、`ResyncRequired`、D20 debug log RPCs）；ready to run `W1W-DAEMON / W1W-DESKTOP / W1W-UI` in parallel | `-` |
| W1W-AGENT | `w1w/hex-agent-wire` | MERGED @ b7d4d422 | `crates/hex-agent/**`, `crates/hex-telemetry/**` | 已 --no-ff 合入（源 `w1w/hex-agent-wire @ 271317d5`；merge `b7d4d4223578c17528855badabfde06703c50372`；接入真实 `hex-core::SwitchoverFsm` / action / measurement 契约）；剩余并行轨道 `W1W-DESKTOP / W1W-DAEMON` 进行中 | `-` |
| W1W-UI | `w1w/ui-wire` | MERGED @ 2cde4229 | `ui/src/**` | 已 --no-ff 合入（源 `w1w/ui-wire @ 2ab0aab0`；merge `2cde4229a38ef8b88a235aee9be8ee1a32cc2a95`；D20 debug logs、7×358 i18n、ResyncRequired 隔离与 4-state emergency stop；累计 **271 Rust + 155 Vitest = 426** 自动化测试全绿）；剩余并行轨道 `W1W-DESKTOP / W1W-DAEMON` 进行中，后续 `W1W-SCOPE` 待启 | `-` |
| W1W-DESKTOP | `w1w/hex-desktop-wire` | MERGED @ 5ac2cbc8 | `crates/hex-desktop/**` | 已 --no-ff 合入（源 `w1w/hex-desktop-wire @ 78d8dfe0`；merge `5ac2cbc851fd115a10f2376008d6f60aa386dece`；动态 CUA 热键、daemon 代际/epoch 重置、ResyncRequired 转发与 D20 透传；累计 **291 Rust + 155 Vitest = 446** 自动化测试全绿）；`W1-WIRE` 仅余 `W1W-DAEMON` 待合入后收口 `W1W-SCOPE` 并交付首个可运行 macOS Demo | `-` |
| W1W-DAEMON | `w1w/hex-daemon-wire` | MERGED @ f7d8ce83 | `crates/hex-daemon/**` | 已 --no-ff 合入（源 `w1w/hex-daemon-wire @ 2dab34f3`；merge `f7d8ce8381426bb1c3a96e91f0a0cf126089bc60`；**Wave 1 Wiring 5/5 complete**；累计 **400 Rust + 155 Vitest = 555** 自动化测试全绿；实测 idle RSS `7.78-10.37 MB`、UDS Ping P99 `0.025-0.061 ms`、warm start P99 `10.97 ms`、offline chat first-event P95 `1.95 ms`；true cold first-start `272-506 ms` 未达标并单独追踪）；下一步进入 `W1W-SCOPE` 端到端验收收口 | `-` |
| W1W-SCOPE-PROTO | `w1w/scope-proto` | MERGED @ 253cfbe8 | `crates/hex-protocol/**`, `packages/protocol-ts/**` | 已 --no-ff 合入（源 `w1w/scope-proto @ a8c5ef48`；merge `253cfbe88533b31b9c54669a5495757e84d921fc`；host-mediated workspace binding & cancel draft RPC with zero-drift TS bindings，`hex-protocol` 8/8 绿）；unlocks 3-way parallel `W1W-SCOPE` end-to-end closeout across daemon, desktop, and UI | `-` |
| W1W-SCOPE-UI | `w1w/scope-ui` | MERGED @ 3a75fcb9 | `ui/src/**` | 已 --no-ff 合入（源 `w1w/scope-ui @ 64e9049f`；merge `3a75fcb9f6cd6dea311a3cd76e32a92c2e703e24`；native workspace picker/unbind、idempotent cancel draft、修复 3 项 W1W-RECHECK UI 缺陷、7x375 i18n；累计 **425 Rust + 4 real-process + 162 Vitest = 591** 自动化测试全绿） | `-` |
| W1W-SCOPE-DAEMON | `w1w/scope-daemon` | MERGED @ fd7b79eb | `crates/hex-daemon/**` | 已 --no-ff 合入（源 `w1w/scope-daemon @ e1f84f4f`；merge `fd7b79ebfdb220385af8cf5e2f18110acfbd4f7b`；git-common-dir trusted workspace binding、cancel draft、D20 private log partitioning 与 receipt reconciliation，`hex-daemon` 139/139 绿；累计 **454 Rust + 4 real-process + 162 Vitest = 620** 自动化测试全绿）；仅余 `W1W-SCOPE-DESKTOP` 与 `W1-UX-POLISH` 待完成后构建可运行 macOS Demo | `-` |
| W1W-SCOPE-DESKTOP | `w1w/scope-desktop` | MERGED @ cad5a65c | `crates/hex-desktop/**`, `Cargo.lock` | 已 --no-ff 合入（源 `w1w/scope-desktop @ 3805980b`；merge `cad5a65ca9b2a5c05c46fcbf7f2063dafa1a4914`；native macOS folder picker、drag-drop、persistent UDS、extended PATH 与 duplex composer，`hex-desktop` 63 passed + 8/8 real-process 绿；累计 **469 Rust + 8/8 real-process + 162 Vitest = 639** 自动化测试全绿）；`W1W-SCOPE` 全栈 4/4 完成，仅余 `W1-UX-POLISH` 进行中 | `-` |
| W1W-SCOPE | - | COMPLETE (4/4) @ cad5a65c | `crates/**`, `ui/**` | **`W1W-SCOPE` 全栈 4/4（PROTO `253cfbe8` / UI `3a75fcb9` / DAEMON `fd7b79eb` / DESKTOP `cad5a65c`）已全部合入**（累计 **469 Rust + 8/8 real-process + 162 Vitest = 639** 自动化测试全绿）；当前仅余 `W1-UX-POLISH` 进行中，待完成后构建首个可运行 macOS Demo | `-` |
| W15-CORE | `w15/hex-core` | MERGED @ 36ca40d4 | `crates/hex-core/**` | 已 --no-ff 合入（源 `w15/hex-core @ fadd4e03`；merge `36ca40d485f250f6f94dd11b84f97fdf15ec1359`；5 个纯核心模块 SCM/Worktree、D2/Hooks、Trigger/Prompt、Harness、D21 Upgrade/Recovery，`hex-core` 121 tests / 2,432 proptest / 24 compile_fail guardrails；累计 **351 Rust + 155 Vitest = 506** 自动化测试全绿） | `-` |
| W2A-BROWSER | `w2a/hex-browser` | MERGED @ 9c67ebe3 | `crates/hex-browser/**` | 已 --no-ff 合入（源 `w2a/hex-browser @ e952b669`；merge `9c67ebe3521aee92c9d3fad4cf80cc27fd8f1652`；按需私有管道 Chromium CDP 引擎，cold open 458.6ms / warm open 433.4ms，24/24 strict CSP zero-injection annotation，0 open ports，0 residual processes；累计 **310 Rust + 155 Vitest = 465** 自动化测试全绿） | `-` |
| W2B-CUA | `w2b/hex-cua` | CODE_MERGED_DEFAULT_DENY @ b649d4ee | `crates/hex-cua/**` | 已 --no-ff 合入（源 `w2b/hex-cua @ 3438cb55`；merge `b649d4ee4195d4ae3df826237661e402a45df4e4`；8/8 crates 全部实现，累计 **424 Rust + 4 real-process + 155 Vitest = 583** 自动化测试全绿，`hex-cua` 24 passed + 2 ignored）；严格真实 macOS `appRef -25204` 与 7 项独占校验尚未通过，通用后台桌面 CUA 维持 default-deny 锁定状态，待独立独占 QA 验证 | `-` |

## PORTABLE CONTRACTS (Read Only What Your Task Needs)
- `./contracts/arch.md` — 8-Crate 4-layer DAG, perf gates, 10 guardrails, v1.2 6 seams (W1.5/W2)
- `./contracts/spec.md` — 6 domain primitives, blacklist, Phase 1/2 seams, W1-01..10 & W2-01..07 acceptance
- `./contracts/onboard-agent.md` — macOS 3-axis inspect/guide/start/stop + ACP stdin rule + 54 failover vectors
- `./contracts/qa-inv.md` — L1-L4 invariants, Top 10 proptest properties (P01-P10), benchmark methodology
- `./contracts/parity-cua.md` — Orca/T3 9-domain surpass locks + Wave 2A CDP browser / Wave 2B CUA empirical gates
- `../docs/design/spec/interaction.md` — Authoritative 3+1 zero-friction UX/IA spec (already in repo!)
