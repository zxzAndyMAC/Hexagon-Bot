# Hexagon `zero-base/v2` Progress Index (Tool-Agnostic Cold-Start Entry)
> Works in ANY agent: read ONLY this file + the single `.progress/tasks/<id>.md` you resume + its `./contracts/` pointer. Remove cleanly (`git rm -r .progress`) before merging `zero-base/v2` into `main`.

## HOT HEAD
- branch: `zero-base/v2` (`MERGE_SHA` `f43b1d17b3f712e0ff97bcb644174d06a02222b2` after Stage 3.0 closing `W3-PROTO-D29` @ `f43b1d17`; Wave 2 final anchor `093d5a49`; base `main @ 00455b24` untouched; Step B `5b2ada02`)
- status: `W1` (6/6) + `W1-WIRE` (5/5) + `W1W-SCOPE` (4/4) + `W1.5` (9/9) + `W2` (Demo v2.2 @ `093d5a49`) + **Wave 3 Stage 3.0 COMPLETE (`W3-PROTO` + `W3-CORE-TELEMETRY` + `W3-AGENT-CATALOG` + `W3-PROTO-D29`) — unlocks Stage 3.1 (`W3-DAEMON-V3` + `W3-DESKTOP-V3` + `W3-UI-V3`)**.
  - **Latest merged (`INT-W3-PROTO-D29`)**:
    - **`W3-PROTO-D29` MERGED @ `f43b1d17`** (`w3/proto-d29 @ 978c7130` -> `f43b1d17b3f712e0ff97bcb644174d06a02222b2`, ReplyReference + workspace IDE safe file RPCs, 12 files, `hex-protocol` `24/24`, `hex-desktop` `113/113` + 8 ignored, `211/211` Vitest, `0` `.wasm`).
    - Prior Stage 3.0: **`W3-AGENT-CATALOG` @ `c5ebb794`** (`w3/agent-catalog @ 691da3de`, 59 presets + blocking discovery + outbound effort, 17 files, `hex-agent` `128` + 2 ignored); **`W3-CORE-TELEMETRY` @ `c28efe5e`** (`w3/core-telemetry @ 1e747097`, domain invariants + 5h/7d multi-window quota, 12 files, `hex-core` `150` + `hex-telemetry` `39`); **`W3-PROTO` @ `cf8942da`** (`w3/proto @ b5c76825`, 7 protocol families & TS zero-drift bindings, 18 files, `hex-protocol` `22`).
  - **Baseline**: Wave 2 final anchor `093d5a49` / Demo v2.2 (`994` = `775 Rust + 8 实进程 + 211 Vitest`, `7 语种 × 660 键`) + Stage 3.0 verified deltas (`W3-PROTO` `+7`, `W3-CORE-TELEMETRY` `+29` [`hex-core` `129->150`, `hex-telemetry` `31->39`], `W3-AGENT-CATALOG` `+29` [`hex-agent` `99->128`], `W3-PROTO-D29` `+2` [`hex-protocol` `22->24`]) = **`1,061` cumulative** (`842 Rust + 8 实进程 + 211 Vitest`; Stage 3.0 complete, unlocking Stage 3.1).
  - **Demo v2.2 / Releases**: **Demo v2.2** unchanged at `/Volumes/HexagonBuildCache/releases/demo-v2.2/`; **Demo v2.1** untouched at `/Volumes/HexagonBuildCache/releases/demo-v2.1/`; **Demo v2** untouched at `/Volumes/HexagonBuildCache/releases/demo-v2/`.
  - **Open verifications**: D25 真机 `deepseek-flash` HTTP 200 & `agy` ACP exit 0 通过，Codex 宽限期退出待复验；真实 macOS `appRef -25204` 及 7 项独占校验未过，`W2B-CUA` 维持 default-deny。
- build_env: `.cargo/config.toml` (`target-dir = "/Volumes/HexagonBuildCache/targets/zero-base-v2"`, `jobs = 5`, `SCCACHE_SERVER_UDS=/Volumes/HexagonBuildCache/tmp/hex-sccache.sock`), `TMPDIR=/Volumes/HexagonBuildCache/tmp`, `RUST_TEST_THREADS=6`, `nice -n 15`
- standard_gates: `cargo check --workspace --all-targets --locked` | `cargo clippy --workspace --all-targets --locked -- -D warnings` | `python3 scripts/check-workspace-dag.py` | `cargo test --workspace --locked -- --test-threads=6` | `node ui/scripts/check-tokens.mjs` | `node ui/scripts/check-i18n.mjs` | `npm --prefix ui run build` | `npm --prefix ui test -- --maxWorkers=4`
- decisions: `./decisions.md` (D01-D22)

## ACTIVE WAVE 3 TASKS
| ID | Branch | State | Owned Paths | Summary / Next Gate |
|---|---|---|---|---|
| W3-PROTO | `w3/proto` | MERGED @ `cf8942da` | `crates/hex-protocol/**`, `packages/protocol-ts/**`, `crates/hex-desktop/src/{bridge,tests}.rs`, `crates/hex-daemon/src/transport/wire/**`, `ui/src/transport/demoTransport.ts` | src `b5c76825` -> `cf8942da`; Stage 3.0 7 protocol families & TS zero-drift bindings (18 files, `hex-protocol` `22`, `hex-desktop` `113`, `211` Vitest, `0` `.wasm`) |
| W3-CORE-TELEMETRY | `w3/core-telemetry` | MERGED @ `c28efe5e` | `crates/hex-core/**`, `crates/hex-telemetry/**` | src `1e747097` -> `c28efe5e`; domain invariants + 5h/7d multi-window quota (12 files, `hex-core` `150` + `hex-telemetry` `39` = `189`) |
| W3-AGENT-CATALOG | `w3/agent-catalog` | MERGED @ `c5ebb794` | `crates/hex-agent/**` | src `691da3de` -> `c5ebb794`; 59 presets + blocking discovery + outbound effort (17 files, `hex-agent` `128` + 2 ignored; 4-crate gate `339`) |
| W3-PROTO-D29 | `w3/proto-d29` | MERGED @ `f43b1d17` | `crates/hex-protocol/**`, `packages/protocol-ts/**`, `crates/hex-desktop/src/{bridge,tests*}.rs`, `crates/hex-daemon/{src/transport/wire/turns/mod.rs,tests/wire.rs}`, `ui/src/transport/demoTransport.ts` | src `978c7130` -> `f43b1d17`; ReplyReference + workspace IDE safe file RPCs (12 files, `hex-protocol` `24` + `hex-desktop` `113` + `211` Vitest; Stage 3.0 complete / cumulative `1,061`, unlocks Stage 3.1) |
| W3-DAEMON-V3 | — | UNBLOCKED | `crates/hex-daemon/**` | Unlocked by Stage 3.0 complete (`f43b1d17`) |
| W3-DESKTOP-V3 | — | UNBLOCKED | `crates/hex-desktop/**` | Unlocked by Stage 3.0 complete (`f43b1d17`) |
| W3-UI-V3 | — | UNBLOCKED | `ui/src/**` | Unlocked by Stage 3.0 complete (`f43b1d17`) |

## ARCHIVED WAVES (W0 / W1 / W1.5 / W2 Compacted)
- **W1 (6/6)**: `W1A-PROTO` `a3af217f`; `W1A-CORE` `dfe7b547` (`./tasks/w1a-core.md`); `W1A-AGENT` `9a6442ea` (`./tasks/w1a-agent.md`); `W1B-UI` `7715ee52` (`./tasks/w1b-ui.md`); `W1B-DESKTOP` `b50791df` (`./tasks/w1b-desktop.md`); `W1A-DAEMON` `b28a4e29` (`./tasks/w1a-daemon.md`).
- **W1-WIRE (5/5)**: `PROTO` `0d396084`, `AGENT` `b7d4d422`, `UI` `2cde4229`, `DESKTOP` `5ac2cbc8`, `DAEMON` `f7d8ce83` (RSS 7.78-10.37MB, UDS P99 <=0.061ms, warm 10.97ms).
- **W1W-SCOPE (4/4 @ `cad5a65c`)**: `PROTO` `253cfbe8`, `UI` `3a75fcb9`, `DAEMON` `fd7b79eb`, `DESKTOP` `cad5a65c`. **W1 Polish**: `W1-UX-POLISH` `e2939b17`, `W1-DEMO-P1-UI` `ffc00fe5`.
- **W1.5 (9/9)**: `CORE` `36ca40d4`, `LIVE-AGENT` `8d4bd4da`, `SYNC-BRIDGE` `ec14228d`, `DAEMON-SCM-MCP` `42afcfad`, `W2A-PROTO` `19077daa`+`89c37e08`, `W2A-UI` `9481d753`, `DAEMON-LIVE` `f033496d`, `W2A-DESKTOP` `3043dec6`, `W2A-DAEMON-WIRE` `b6a65780` (P0-1/P1-1/P2-1/P2-3 cleared, `hex-daemon` 309/309).
- **W2 Final Anchor (`093d5a49` / Demo v2.2 `994/994`)**:
  - `W2A-BROWSER` `9c67ebe3` (`e952b669`, CDP private pipe); `W2B-CUA` `b649d4ee` (`3438cb55`, `hex-cua` 24+2, default-deny); `W2-MACOS-RELEASE` `0fdc8bbb`+`2f8487e8` (4 release scripts).
  - `W2-SEC-FIX-CORE` `9027868a`+`d6216cd6` (P1-2/P2-2a `SecretRedactor` + UUID, `hex-core` 129/129).
  - `W2-QA-FIX-PROTO` `feccad5e` (`hex-protocol` 15/15); `W2-QA-FIX-UI` `110cdfec` (zero-WASM Shiki, 194 Vitest); `W2-BROWSER-VALIDATE-FRAME` `647cde9d` (`hex-browser` 25/25); `W2-UI-SKILLS-REBIND-HINT` `83bfaeac` (195 Vitest); `W2-QA-FIX-DESKTOP` `1bc2fdc4` (`hex-desktop` 113+8); `W2-QA-FIX-DAEMON` `5ba0c3d7` (`hex-daemon` 334, cumulative 973).
  - `W2-UI-MARKDOWN-COMPOSER` `5b4d9244` (7x660 i18n, 206 Vitest, Demo v2.1); `W2-R2-FIX-UI` `d44bc2ea` (`b6392684`, 211 Vitest); `W2-R2-FIX-DAEMON` `d361b273` (`90056e93`, `hex-daemon` 339/339, cumulative **775 Rust + 8 实进程 + 211 Vitest = 994**, Demo v2.2, progress anchor `093d5a49`).

## PORTABLE CONTRACTS (Read Only What Your Task Needs)
- `./contracts/arch.md` — 8-Crate 4-layer DAG, perf gates, 10 guardrails, v1.2 6 seams
- `./contracts/spec.md` — 6 domain primitives, blacklist, Phase 1/2 seams, W1/W2 acceptance
- `./contracts/onboard-agent.md` — macOS 3-axis inspect/guide/start/stop + ACP stdin + 54 failover vectors
- `./contracts/qa-inv.md` — L1-L4 invariants, Top 10 proptest (P01-P10), benchmark methodology
- `./contracts/parity-cua.md` — Orca/T3 9-domain surpass locks + W2A CDP / W2B CUA empirical gates
- `../docs/design/spec/interaction.md` — Authoritative 3+1 zero-friction UX/IA spec
