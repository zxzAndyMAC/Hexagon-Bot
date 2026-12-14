# Hexagon `zero-base/v2` Progress Index (Tool-Agnostic Cold-Start Entry)
> Works in ANY agent (Antigravity Desktop / Claude Code / Codex / Orca):
> Read ONLY this file + the single `.progress/tasks/<id>.md` you are resuming + its relative `./contracts/` pointer. NEVER load unrelated tasks or full history.
> Remove cleanly (`git rm -r .progress`) before merging `zero-base/v2` into `main`.

## HOT HEAD
- branch: `zero-base/v2` (HEAD anchor `83bfaeac7ed6481b5a4b5ae6f1fff2b57e2a17e1` after `647cde9d` W2-BROWSER-VALIDATE-FRAME + `83bfaeac` W2-UI-SKILLS-REBIND-HINT merge + post-merge `.progress` refresh; base `main @ 00455b24` untouched; Step B `5b2ada02` -> W1 6/6 -> W1-WIRE 5/5 -> W2A-BROWSER `9c67ebe3` -> W15-CORE `36ca40d4` -> W2B-CUA `b649d4ee` -> W1W-SCOPE 4/4 -> W15-LIVE-AGENT `8d4bd4da` -> W15-DAEMON-SCM-MCP `42afcfad` -> W1-UX-POLISH `e2939b17` -> W15-AGENT-SYNC-BRIDGE `ec14228d` -> W1-DEMO-P1-UI `ffc00fe5` -> W15-W2A-PROTO [`19077daa`, `89c37e08`] -> W15-W2A-UI `9481d753` -> W15-DAEMON-LIVE `f033496d` -> W15-W2A-DESKTOP `3043dec6` -> W2-MACOS-RELEASE `0fdc8bbb` -> W2-SEC-FIX-CORE `9027868a` -> W2-SEC-FIX-CORE-UUID `d6216cd6` -> W15-W2A-DAEMON-WIRE `b6a65780` -> `2f8487e8` Bash 3.2 fix -> W2-QA-FIX-PROTO `feccad5e` -> W2-QA-FIX-UI `110cdfec` -> W2-BROWSER-VALIDATE-FRAME `647cde9d` -> W2-UI-SKILLS-REBIND-HINT `83bfaeac`)
- wave: `W1` (6/6) + `W1-WIRE` (5/5) + `W1W-SCOPE` (4/4) + `W1-UX-POLISH` + `W1-DEMO-P1-UI` + `W1.5` (`W15-CORE`, `W15-LIVE-AGENT`, `W15-AGENT-SYNC-BRIDGE`, `W15-DAEMON-SCM-MCP`, `W15-W2A-PROTO`, `W15-W2A-UI`, `W15-DAEMON-LIVE`, `W15-W2A-DESKTOP`, `W15-W2A-DAEMON-WIRE` `b6a65780`) + `W2A-BROWSER` + `W2B-CUA` (default-deny) + `W2-MACOS-RELEASE` + `W2-SEC-FIX-CORE` + `W2-SEC-FIX-CORE-UUID` + `W2-QA-FIX-PROTO` (`feccad5e`) + `W2-QA-FIX-UI` (`110cdfec`) + **`W2-BROWSER-VALIDATE-FRAME` MERGED @ `647cde9d`** (`w2/browser-validate-frame @ 835548b6`, `hex-browser` 25/25, exposes `BrowserSession::validate_frame` unblocking `W2-QA-FIX-DAEMON` B1c) + **`W2-UI-SKILLS-REBIND-HINT` MERGED @ `83bfaeac`** (`w2/ui-skills-rebind-hint @ 86310744`, neutral skills workspace rebind guidance across 7 locales): **全栈安全审计 P0-1 / P1-1 / P1-2 / P2-1 / P2-2a / P2-3 全部清零**，**8/8 crates implemented & Demo v2 untouched (not rebuilt in this round; Demo v2.1 pending parallel `W2-QA-FIX-DAEMON` / `W2-QA-FIX-DESKTOP`)** — **7 语种 × 646 键**, cumulative **720 Rust + 8 实进程 + 195 Vitest = 923 项自动化全绿**; D25 真机验证：`deepseek-flash` Direct HTTP 200 通过，`agy` ACP exit 0 通过，Codex 宽限期内正常收尾退出待另行追加 1 次真机复验; strict real macOS `appRef -25204` and 7 exclusive checks not passed yet, so general background desktop CUA remains locked under default-deny pending dedicated exclusive QA verification.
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

## CLOSED WAVES (W0 / W1 Compacted History)
- **W0 / W1 Base (6/6 MERGED)**: `W1A-PROTO` (`a3af217f`); `W1A-CORE` (`dfe7b547`, src `59680271`+`13ed9bd5`, `crates/hex-core/**`, `./tasks/w1a-core.md`); `W1A-AGENT` (`9a6442ea`, src `0296d5ed`, `crates/hex-agent/**`+`hex-telemetry`, `./tasks/w1a-agent.md`); `W1B-UI` (`7715ee52`, src `9057a29a`, `ui/**`, `./tasks/w1b-ui.md`); `W1B-DESKTOP` (`b50791df`, src `b9ecabda`, `crates/hex-desktop/**`, `./tasks/w1b-desktop.md`); `W1A-DAEMON` (`b28a4e29`, src `3a5c661a`, `crates/hex-daemon/**`, `./tasks/w1a-daemon.md`).
- **W1-WIRE (5/5 MERGED)**: `W1W-PROTO` (`0d396084`, CUA epoch/4-state stop, `ResyncRequired`, D20 debug log RPCs); `W1W-AGENT` (`b7d4d422`, src `271317d5`, `SwitchoverFsm`); `W1W-UI` (`2cde4229`, src `2ab0aab0`, D20 logs & 4-state stop); `W1W-DESKTOP` (`5ac2cbc8`, src `78d8dfe0`, dynamic CUA hotkey & epoch reset); `W1W-DAEMON` (`f7d8ce83`, src `2dab34f3`, idle RSS `7.78-10.37 MB`, UDS Ping P99 `0.025-0.061 ms`, warm start P99 `10.97 ms`, offline first-event P95 `1.95 ms`; true cold first-start `272-506 ms` tracked separately).
- **W1W-SCOPE (4/4 COMPLETE @ `cad5a65c`)**: `W1W-SCOPE-PROTO` (`253cfbe8`, src `a8c5ef48`, workspace bind/cancel draft RPC); `W1W-SCOPE-UI` (`3a75fcb9`, src `64e9049f`, native picker/unbind & W1W-RECHECK fixes); `W1W-SCOPE-DAEMON` (`fd7b79eb`, src `e1f84f4f`, git-common-dir trusted binding & D20 partitioning); `W1W-SCOPE-DESKTOP` (`cad5a65c`, src `3805980b`, macOS folder picker/DnD/persistent UDS/duplex composer).
- **W1 Polish & Demo QA**: `W1-UX-POLISH` (`e2939b17`, src `99ba417f8078` incl. Radix FocusScope hotfix, 6 P0 + 5 P1 D24 UX upgrades); `W1-DEMO-P1-UI` (`ffc00fe5`, src `305fc1c6`, 5 W1-DEMO-QA UI P1 fixes, traffic-light safe-area, Pointer DnD).

## ACTIVE TASKS (W1.5 / W2)
| ID | Branch | State | Owned Paths | Summary / Next Gate | Shard |
|---|---|---|---|---|---|
| W15-CORE | `w15/hex-core` | MERGED @ `36ca40d4` | `crates/hex-core/**` | src `fadd4e03`; SCM/Worktree, D2/Hooks, Trigger/Prompt, Harness, D21 Upgrade/Recovery (121 tests / 2,432 proptest / 24 compile_fail) | `-` |
| W15-LIVE-AGENT | `w15/live-agent` | MERGED @ `8d4bd4da` | `crates/hex-agent/**`, `crates/hex-telemetry/**`, `Cargo.lock` | src `7c7f3d75`; Direct LLM SSE & `codex`/`agy` CLI/ACP; D25 `deepseek-flash` HTTP 200 & `agy` ACP exit 0 通过，Codex 宽限期内收尾退出待追加 1 次真机复验 | `-` |
| W15-AGENT-SYNC-BRIDGE | `w15/agent-sync-bridge` | MERGED @ `ec14228d` | `crates/hex-agent/**` | src `5c0ef24c`; 可取消阻塞 `LiveTurn` 与 composer 入口 (`hex-agent` 99 passed + 2 ignored) | `-` |
| W15-DAEMON-SCM-MCP | `w15/daemon-scm-mcp` | MERGED @ `42afcfad` | `crates/hex-daemon/**` | src `18b0aa16`; Worktree/GitHub SCM、集中式 MCP 多路复用、Skills 目录与 D21 快照恢复 | `-` |
| W15-W2A-PROTO | `w15/ui-query-default` + `w15/w2a-proto` | MERGED @ `19077daa` + `89c37e08` | `ui/src/transport/**`, `crates/hex-protocol/**`, `packages/protocol-ts/**` | src `58c80449` + `920cd167`; fail-closed `DemoTransport.query` + Browser/Worktree/GitHub/MCP/Skills/PTY/D21 统一 RPC 与零漂移 TS 绑定 (`hex-protocol` 13/13) | `-` |
| W15-W2A-UI | `w15/w2a-ui` | MERGED @ `9481d753` | `ui/src/**` | src `010f9bea`; 5 子系统渐进披露 UI、142/142 tokens、**7 语种 × 597 键**、185/185 Vitest | `-` |
| W15-DAEMON-LIVE | `w15/daemon-live-pty` | MERGED @ `f033496d` | `crates/hex-daemon/**` | src `333176c9`; live Direct/CLI agent turns、PTY express lane 与 daemon runtime bridge（`hex-daemon` 271/271、累计 **641 Rust + 8 实进程 + 185 Vitest = 834 项全绿**） | `-` |
| W15-W2A-DESKTOP | `w15/w2a-desktop` | MERGED @ `3043dec6` | `crates/hex-desktop/**` | src `45ada421`; 5 子系统桌面壳透传 + PTY 洪峰急停 SLA（`hex-desktop` 88/88 + 8/8 实进程、累计 **666 Rust + 8 实进程 + 185 Vitest = 859 项自动化全绿**、**7 语种 × 597 键**） | `-` |
| W2A-BROWSER | `w2a/hex-browser` | MERGED @ `9c67ebe3` | `crates/hex-browser/**` | src `e952b669`; 按需私有管道 Chromium CDP（cold 458.6ms / warm 433.4ms, 24/24 strict CSP, 0 open ports, 0 residual procs） | `-` |
| W2B-CUA | `w2b/hex-cua` | CODE_MERGED_DEFAULT_DENY @ `b649d4ee` | `crates/hex-cua/**` | src `3438cb55`; `hex-cua` 24 passed + 2 ignored；严格真实 macOS `appRef -25204` 与 7 项独占校验未通过，维持 default-deny 锁定待独立独占 QA 验证 | `-` |
| W2-MACOS-RELEASE | `w2/macos-release-scripts` | MERGED @ `0fdc8bbb` (+ `2f8487e8`) | `scripts/release/**` | src `34565054` + Bash 3.2 `set -u` empty-array fix `2f8487e8` (`build-macos-app.sh` L456/L476); strictly 4 executable (`100755`) release scripts; 0 secrets/artifacts in repo | `-` |
| W2-SEC-FIX-CORE | `w2/sec-fix-core` | MERGED @ `9027868a` | `crates/hex-core/**` | src `0c789b23`; P1-2 & P2-2a SecretRedactor hardening & safe canary zeroization (2 files); `hex-core` 127/127 | `-` |
| W2-SEC-FIX-CORE-UUID | `w2/sec-fix-core-uuid` | MERGED @ `d6216cd6` | `crates/hex-core/**` | src `0c4708fe`; exempt canonical UUID `session_id` from `SecretRedactor` false positives (1 file: `memory.rs`); `hex-core` 129/129 | `-` |
| W15-W2A-DAEMON-WIRE | `w15/w2a-daemon-wire` | MERGED @ `b6a65780` | `crates/hex-daemon/**` | src `bf374a8a`; 5 子系统守护进程全接线 + 安全审计 P0-1/P1-1/P2-1/P2-3 清零（全栈 P0-1/P1-1/P1-2/P2-1/P2-2a/P2-3 全部清零，43 files，`hex-daemon` 309/309；累计 **712 Rust + 8 实进程 + 185 Vitest = 905 项全绿**） | `-` |
| W2-QA-FIX-PROTO | `w2/qa-fix-proto` | MERGED @ `feccad5e` | `crates/hex-protocol/**`, `packages/protocol-ts/**`, `crates/hex-desktop/src/bridge.rs` | src `575c5b50`; `ReadBrowserFrameChunk` + 零漂移 TS 绑定 + 1-line `bridge.rs`（`hex-protocol` 15/15、`hex-desktop` 88/88），解锁并行 `W2-QA-FIX-DAEMON` / `W2-QA-FIX-UI` / `W2-QA-FIX-DESKTOP` | `-` |
| W2-QA-FIX-UI | `w2/qa-fix-ui` | MERGED @ `110cdfec` | `ui/src/**` | src `56cd8ba4`; 6 项前端 QA 反例清零、零 WASM Shiki、实帧画面预览、142/142 tokens、7 语种 × 645 键、194/194 Vitest | `-` |
| W2-BROWSER-VALIDATE-FRAME | `w2/browser-validate-frame` | MERGED @ `647cde9d` | `crates/hex-browser/src/{engine,tests}.rs` | src `835548b6`; 暴露 `BrowserSession::validate_frame` + 6 项单测（`hex-browser` 25/25），解锁 `W2-QA-FIX-DAEMON` B1c | `-` |
| W2-UI-SKILLS-REBIND-HINT | `w2/ui-skills-rebind-hint` | MERGED @ `83bfaeac` | `ui/src/**` | src `86310744`; 7 语种 × 646 键 Skills 工作区重绑中性引导（`EnginesUsageView`/`BotsGroupsView`）、142/142 tokens、195/195 Vitest（累计 **720 Rust + 8 实进程 + 195 Vitest = 923 项自动化全绿**；Demo v2 未重打） | `-` |

## PORTABLE CONTRACTS (Read Only What Your Task Needs)
- `./contracts/arch.md` — 8-Crate 4-layer DAG, perf gates, 10 guardrails, v1.2 6 seams (W1.5/W2)
- `./contracts/spec.md` — 6 domain primitives, blacklist, Phase 1/2 seams, W1-01..10 & W2-01..07 acceptance
- `./contracts/onboard-agent.md` — macOS 3-axis inspect/guide/start/stop + ACP stdin rule + 54 failover vectors
- `./contracts/qa-inv.md` — L1-L4 invariants, Top 10 proptest properties (P01-P10), benchmark methodology
- `./contracts/parity-cua.md` — Orca/T3 9-domain surpass locks + Wave 2A CDP browser / Wave 2B CUA empirical gates
- `../docs/design/spec/interaction.md` — Authoritative 3+1 zero-friction UX/IA spec (already in repo!)
