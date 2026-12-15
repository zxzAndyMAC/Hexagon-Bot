# Hexagon `zero-base/v2` Progress Index (Tool-Agnostic Cold-Start Entry)
> Works in ANY agent: read ONLY this file + the single `.progress/tasks/<id>.md` you resume + its `./contracts/` pointer. Remove cleanly (`git rm -r .progress`) before merging `zero-base/v2` into `main`.

## HOT HEAD
- branch: `zero-base/v2` (HEAD anchor `d361b273440a8df2c587d7b0eae5b2a14892463c` after `W2-R2-FIX-DAEMON` merge + `.progress` refresh; base `main @ 00455b24` untouched; Step B `5b2ada02`)
- status: `W1` (6/6) + `W1-WIRE` (5/5) + `W1W-SCOPE` (4/4) + `W1.5` (9/9) + `W2A-BROWSER` + `W2B-CUA` (default-deny) + `W2-MACOS-RELEASE` + `W2-SEC-FIX` (2/2) + `W2-QA-FIX-PROTO`/`UI`/`DESKTOP`/`DAEMON` + `W2-BROWSER-VALIDATE-FRAME` + `W2-UI-SKILLS-REBIND-HINT` + `W2-UI-MARKDOWN-COMPOSER` + `W2-R2-FIX-UI` + `W2-R2-FIX-DAEMON` MERGED.
  - **Latest merged**: **`W2-R2-FIX-DAEMON` MERGED @ `d361b273`** (`w2/r2-fix-daemon @ 90056e93` -> `d361b273440a8df2c587d7b0eae5b2a14892463c`, `#13/#8/#16 & 339 hex-daemon`, 6 files in `crates/hex-daemon/`, `339/339` `hex-daemon`, `8/8` isolated `HEX_TEST_DAEMON`, `142/142` tokens, `7x660` i18n, `0` `.wasm`, `211/211` Vitest).
  - **Baseline**: 全栈安全审计 P0-1/P1-1/P1-2/P2-1/P2-2a/P2-3 清零；8/8 crates implemented；cumulative **`775 Rust + 8 实进程 + 211 Vitest = 994` 项（`7 语种 × 660 键`）**。
  - **Demo v2.2 / Releases**: **Demo v2.2** packaged at `/Volumes/HexagonBuildCache/releases/demo-v2.2/`; **Demo v2.1** untouched at `/Volumes/HexagonBuildCache/releases/demo-v2.1/`; **Demo v2** untouched at `/Volumes/HexagonBuildCache/releases/demo-v2/`.
  - **Open verifications**: D25 真机 `deepseek-flash` HTTP 200 & `agy` ACP exit 0 通过，Codex 宽限期退出待追加 1 次复验；真实 macOS `appRef -25204` 及 7 项独占校验未过，`W2B-CUA` 维持 default-deny。
- build_env: `.cargo/config.toml` (`target-dir = "/Volumes/HexagonBuildCache/targets/zero-base-v2"`, `jobs = 5`, `SCCACHE_SERVER_UDS=/Volumes/HexagonBuildCache/tmp/hex-sccache.sock`), `TMPDIR=/Volumes/HexagonBuildCache/tmp`, `RUST_TEST_THREADS=6`, `nice -n 15`
- standard_gates: `cargo check --workspace --all-targets --locked` | `cargo clippy --workspace --all-targets --locked -- -D warnings` | `python3 scripts/check-workspace-dag.py` | `cargo test --workspace --locked -- --test-threads=6` | `node ui/scripts/check-tokens.mjs` | `node ui/scripts/check-i18n.mjs` | `npm --prefix ui run build` | `npm --prefix ui test -- --maxWorkers=4`
- decisions: `./decisions.md` (D01-D22)

## ARCHIVED WAVES (W0 / W1 / W1.5 Compacted)
- **W1 Base (6/6)**: `W1A-PROTO` `a3af217f`; `W1A-CORE` `dfe7b547` (src `59680271`+`13ed9bd5`, `./tasks/w1a-core.md`); `W1A-AGENT` `9a6442ea` (src `0296d5ed`, `./tasks/w1a-agent.md`); `W1B-UI` `7715ee52` (src `9057a29a`, `./tasks/w1b-ui.md`); `W1B-DESKTOP` `b50791df` (src `b9ecabda`, `./tasks/w1b-desktop.md`); `W1A-DAEMON` `b28a4e29` (src `3a5c661a`, `./tasks/w1a-daemon.md`).
- **W1-WIRE (5/5)**: `W1W-PROTO` `0d396084`; `W1W-AGENT` `b7d4d422` (`271317d5`); `W1W-UI` `2cde4229` (`2ab0aab0`); `W1W-DESKTOP` `5ac2cbc8` (`78d8dfe0`); `W1W-DAEMON` `f7d8ce83` (`2dab34f3`, idle RSS 7.78-10.37MB, UDS Ping P99 0.025-0.061ms, warm start P99 10.97ms, cold 272-506ms).
- **W1W-SCOPE (4/4 @ `cad5a65c`)**: `PROTO` `253cfbe8` (`a8c5ef48`), `UI` `3a75fcb9` (`64e9049f`), `DAEMON` `fd7b79eb` (`e1f84f4f`), `DESKTOP` `cad5a65c` (`3805980b`).
- **W1 Polish**: `W1-UX-POLISH` `e2939b17` (`99ba417f8078`, 6 P0 + 5 P1 D24); `W1-DEMO-P1-UI` `ffc00fe5` (`305fc1c6`, 5 P1 UI fixes).
- **W1.5 (9/9 MERGED)**: `W15-CORE` `36ca40d4` (`fadd4e03`, SCM/Hooks/Trigger/Harness/D21); `W15-LIVE-AGENT` `8d4bd4da` (`7c7f3d75`, Direct SSE & CLI/ACP); `W15-AGENT-SYNC-BRIDGE` `ec14228d` (`5c0ef24c`, `LiveTurn` 99+2); `W15-DAEMON-SCM-MCP` `42afcfad` (`18b0aa16`, Worktree/GitHub/MCP/Skills/D21); `W15-W2A-PROTO` `19077daa`+`89c37e08` (`58c80449`+`920cd167`, fail-closed query + unified RPC); `W15-W2A-UI` `9481d753` (`010f9bea`, 5-subsystem UI); `W15-DAEMON-LIVE` `f033496d` (`333176c9`, live turns + PTY express lane); `W15-W2A-DESKTOP` `3043dec6` (`45ada421`, desktop pass-through + PTY e-stop); `W15-W2A-DAEMON-WIRE` `b6a65780` (`bf374a8a`, 5-subsystem daemon wiring + P0-1/P1-1/P2-1/P2-3 cleared, `hex-daemon` 309/309).

## ACTIVE WAVE 2 TASKS
| ID | Branch | State | Owned Paths | Summary / Next Gate |
|---|---|---|---|---|
| W2A-BROWSER | `w2a/hex-browser` | MERGED @ `9c67ebe3` | `crates/hex-browser/**` | src `e952b669`; private-pipe Chromium CDP (cold 458.6ms / warm 433.4ms, 0 ports) |
| W2B-CUA | `w2b/hex-cua` | DEFAULT_DENY @ `b649d4ee` | `crates/hex-cua/**` | src `3438cb55`; `hex-cua` 24+2; locked default-deny pending real macOS `-25204` QA |
| W2-MACOS-RELEASE | `w2/macos-release-scripts` | MERGED @ `0fdc8bbb` (+`2f8487e8`) | `scripts/release/**` | src `34565054` + Bash 3.2 fix `2f8487e8`; 4 executable release scripts |
| W2-SEC-FIX-CORE | `w2/sec-fix-core` + `-uuid` | MERGED @ `9027868a` + `d6216cd6` | `crates/hex-core/**` | src `0c789b23` + `0c4708fe`; P1-2/P2-2a `SecretRedactor` + UUID exemption (`hex-core` 129/129) |
| W2-QA-FIX-PROTO | `w2/qa-fix-proto` | MERGED @ `feccad5e` | `crates/hex-protocol/**`, `packages/protocol-ts/**`, `bridge.rs` | src `575c5b50`; `ReadBrowserFrameChunk` + TS bindings (`hex-protocol` 15/15) |
| W2-QA-FIX-UI | `w2/qa-fix-ui` | MERGED @ `110cdfec` | `ui/src/**` | src `56cd8ba4`; 6 UI QA fixes, zero-WASM Shiki, live frame preview, 194/194 Vitest |
| W2-BROWSER-VALIDATE-FRAME | `w2/browser-validate-frame` | MERGED @ `647cde9d` | `crates/hex-browser/src/{engine,tests}.rs` | src `835548b6`; `BrowserSession::validate_frame` (`hex-browser` 25/25), unblocks daemon B1c |
| W2-UI-SKILLS-REBIND-HINT | `w2/ui-skills-rebind-hint` | MERGED @ `83bfaeac` | `ui/src/**` | src `86310744`; 7 语种 × 646 键 Skills rebind guidance, 142/142 tokens, 195/195 Vitest |
| W2-QA-FIX-DESKTOP | `w2/qa-fix-desktop` | MERGED @ `1bc2fdc4` | `crates/hex-desktop/**` | src `cbabdf1a`; PNG slice validation, browser reply budget, workspace/SCM label hardening (`hex-desktop` 113/113 + 8/8 实进程) |
| W2-QA-FIX-DAEMON | `w2/qa-fix-daemon` | MERGED @ `5ba0c3d7` | `crates/hex-daemon/**` | src `dbec051f`; scoped browser frames, SCM grant validation, workspace/skills/PTY fixes (`hex-daemon` 334/334 + `daemon` 24/24 + 8/8 实进程; cumulative **770 Rust + 8 实进程 + 195 Vitest = 973**) |
| W2-UI-MARKDOWN-COMPOSER | `w2/ui-markdown-composer` | MERGED @ `5b4d9244` | `ui/src/**` | 方案 A, src `5cfced5e`; 14 `ui/src/` files, 142/142 tokens, 7x660 i18n, 206/206 Vitest; Demo v2.1 (`/Volumes/HexagonBuildCache/releases/demo-v2.1/`) ready for `W2-FULL-QA-R2` |
| W2-R2-FIX-UI | `w2/r2-fix-ui` | MERGED @ `d44bc2ea` | `ui/src/**` | src `b6392684` -> `d44bc2ea`; `#16/#8/#13/#5/#4 & 211 Vitest`, 15 `ui/src/` files, 142/142 tokens, 7x660 i18n, 0 `.wasm`, 211/211 Vitest |
| W2-R2-FIX-DAEMON | `w2/r2-fix-daemon` | MERGED @ `d361b273` | `crates/hex-daemon/**` | src `90056e93` -> `d361b273`; `#13/#8/#16 & 339 hex-daemon`, 6 `crates/hex-daemon/` files; cumulative **775 Rust + 8 实进程 + 211 Vitest = 994**; **Demo v2.2** (`/Volumes/HexagonBuildCache/releases/demo-v2.2/`) |

## PORTABLE CONTRACTS (Read Only What Your Task Needs)
- `./contracts/arch.md` — 8-Crate 4-layer DAG, perf gates, 10 guardrails, v1.2 6 seams
- `./contracts/spec.md` — 6 domain primitives, blacklist, Phase 1/2 seams, W1/W2 acceptance
- `./contracts/onboard-agent.md` — macOS 3-axis inspect/guide/start/stop + ACP stdin + 54 failover vectors
- `./contracts/qa-inv.md` — L1-L4 invariants, Top 10 proptest (P01-P10), benchmark methodology
- `./contracts/parity-cua.md` — Orca/T3 9-domain surpass locks + W2A CDP / W2B CUA empirical gates
- `../docs/design/spec/interaction.md` — Authoritative 3+1 zero-friction UX/IA spec
