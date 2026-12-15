# Hexagon `zero-base/v2` Progress Index (Tool-Agnostic Cold-Start Entry)
> Works in ANY agent: read ONLY this file + the single `.progress/tasks/<id>.md` you resume + its `./contracts/` pointer. Remove cleanly (`git rm -r .progress`) before merging `zero-base/v2` into `main`.

## HOT HEAD
- branch: `zero-base/v2` (`RING_COMMIT_SHA` `1036ac18` after `INT-W3-GAP-SEAM`: `MERGE_1_SHA` `5c4b4709` + `MERGE_2_SHA` `4c441552` + `ring 0.17` `1036ac18`; Stage 3.0 base `f43b1d17`; Wave 2 anchor `093d5a49`; `main @ 00455b24` untouched)
- status: `W1` (6/6) + `W1-WIRE` (5/5) + `W1W-SCOPE` (4/4) + `W1.5` (9/9) + `W2` (Demo v2.2 @ `093d5a49`) + **Wave 3 Stage 3.0 + Gap/Seam Closure COMPLETE (`INT-W3-GAP-SEAM`) — Stage 3.1 UNBLOCKED (`W3-DAEMON-V3` + `W3-DESKTOP-V3` + `W3-UI-V3`)**.
  - **Latest merged (`INT-W3-GAP-SEAM`)**:
    - **`W3-PROTO-AUTH-GAP` MERGED @ `5c4b4709`** (`w3/proto-auth-gap @ ef2e23df`, 10 files: 5 architect-approved protocol/auth/session/reply-ref gaps + TS guards; `hex-protocol` `25/25`, `211/211` Vitest, `0` `.wasm`).
    - **`W3-AGENT-LIVE-SEAM` MERGED @ `4c441552`** (`w3/agent-live-seam @ 4d14755b`, 4 files under `crates/hex-agent/src/**`: `local_no_key` loopback + `Installation::with_selection`; `hex-agent` `132/132` + 2 ignored).
    - **`hex-desktop` `ring = "0.17"` @ `1036ac18`** (2 files: +1 line in `crates/hex-desktop/Cargo.toml` + offline `Cargo.lock` refresh adding `"ring"` only to `hex-desktop` for `DepositCredential` AEAD).
    - Prior Stage 3.0: `W3-PROTO` `cf8942da` (`b5c76825`), `W3-CORE-TELEMETRY` `c28efe5e` (`1e747097`), `W3-AGENT-CATALOG` `c5ebb794` (`691da3de`), `W3-PROTO-D29` `f43b1d17` (`978c7130`).
  - **Baseline**: Wave 2 anchor `093d5a49` / Demo v2.2 (`994` = `775 Rust + 8 实进程 + 211 Vitest`, `7x660` i18n) + Stage 3.0 (`+67` -> `1,061`) + `INT-W3-GAP-SEAM` (`+5`: `hex-protocol` `24->25`, `hex-agent` `128->132`) = **`1,066` cumulative** (`847 Rust + 8 实进程 + 211 Vitest`; 3-crate gate `hex-protocol 25 + hex-agent 132 + hex-desktop 113 = 270` passed, `10` ignored; `211/211` Vitest).
  - **Demo v2.2 / Releases**: Demo `v2.2` / `v2.1` / `v2` untouched under `/Volumes/HexagonBuildCache/releases/`.
  - **Open verifications**: D25 真机 `deepseek-flash` HTTP 200 & `agy` ACP exit 0 通过，Codex 宽限期退出待复验；真实 macOS `appRef -25204` 及 7 项独占校验未过，`W2B-CUA` 维持 default-deny。
- build_env: `.cargo/config.toml` (`target-dir = "/Volumes/HexagonBuildCache/targets/zero-base-v2"`, `jobs = 5`, `SCCACHE_SERVER_UDS=/Volumes/HexagonBuildCache/tmp/hex-sccache.sock`), `TMPDIR=/Volumes/HexagonBuildCache/tmp`, `RUST_TEST_THREADS=6`, `nice -n 15`
- standard_gates: `cargo check --workspace --all-targets --locked` | `cargo clippy --workspace --all-targets --locked -- -D warnings` | `python3 scripts/check-workspace-dag.py` | `cargo test --workspace --locked -- --test-threads=6` | `node ui/scripts/check-tokens.mjs` | `node ui/scripts/check-i18n.mjs` | `npm --prefix ui run build` | `npm --prefix ui test -- --maxWorkers=4`
- decisions: `./decisions.md` (D01-D31)

## ACTIVE WAVE 3 TASKS
| ID | Branch | State | Owned Paths | Summary / Next Gate |
|---|---|---|---|---|
| W3-PROTO | `w3/proto` | MERGED @ `cf8942da` | `crates/hex-protocol/**`, `packages/protocol-ts/**`, desktop/daemon/demo wiring | src `b5c76825`; 7 Wave 3 families & TS bindings (`hex-protocol` `22`) |
| W3-CORE-TELEMETRY | `w3/core-telemetry` | MERGED @ `c28efe5e` | `crates/hex-core/**`, `crates/hex-telemetry/**` | src `1e747097`; domain invariants + 5h/7d quota (`150` + `39`) |
| W3-AGENT-CATALOG | `w3/agent-catalog` | MERGED @ `c5ebb794` | `crates/hex-agent/**` | src `691da3de`; 59 presets + discovery + effort (`hex-agent` `128` + 2 ign) |
| W3-PROTO-D29 | `w3/proto-d29` | MERGED @ `f43b1d17` | `crates/hex-protocol/**`, `packages/protocol-ts/**`, desktop/daemon/demo wiring | src `978c7130`; ReplyReference + workspace IDE file RPCs (`hex-protocol` `24`) |
| W3-PROTO-AUTH-GAP | `w3/proto-auth-gap` | MERGED @ `5c4b4709` | `crates/hex-protocol/**`, `packages/protocol-ts/**`, desktop/daemon/demo wiring | src `ef2e23df`; 10 files, 5 auth/session/reply-ref gaps + TS guards (`hex-protocol` `25`) |
| W3-AGENT-LIVE-SEAM | `w3/agent-live-seam` | MERGED @ `4c441552` | `crates/hex-agent/src/live*` | src `4d14755b`; 4 files, `local_no_key` loopback + `Installation::with_selection` (`hex-agent` `132` + 2 ign) |
| W3-DESKTOP-RING | `zero-base/v2` | COMMITTED @ `1036ac18` | `crates/hex-desktop/Cargo.toml`, `Cargo.lock` | +1 line `ring = "0.17"` + offline lock refresh for `DepositCredential` AEAD |
| W3-DAEMON-V3 | — | UNBLOCKED | `crates/hex-daemon/**` | Unblocked by `INT-W3-GAP-SEAM` (`1036ac18`) |
| W3-DESKTOP-V3 | — | UNBLOCKED | `crates/hex-desktop/**` | Unblocked by `INT-W3-GAP-SEAM` (`1036ac18`, `ring 0.17` ready) |
| W3-UI-V3 | — | UNBLOCKED | `ui/src/**` | Unblocked by `INT-W3-GAP-SEAM` (`1036ac18`) |

## ARCHIVED WAVES (W0 / W1 / W1.5 / W2 Compacted)
- **W1 (6/6)**: `PROTO` `a3af217f`, `CORE` `dfe7b547`, `AGENT` `9a6442ea`, `UI` `7715ee52`, `DESKTOP` `b50791df`, `DAEMON` `b28a4e29` (task notes in `./tasks/w1*.md`).
- **W1-WIRE (5/5)**: `0d396084`/`b7d4d422`/`2cde4229`/`5ac2cbc8`/`f7d8ce83`. **W1W-SCOPE (4/4)**: `cad5a65c`. **W1 Polish**: `e2939b17`, `ffc00fe5`.
- **W1.5 (9/9)**: `36ca40d4`, `8d4bd4da`, `ec14228d`, `42afcfad`, `19077daa`+`89c37e08`, `9481d753`, `f033496d`, `3043dec6`, `b6a65780` (`hex-daemon` `309/309`).
- **W2 Final Anchor (`093d5a49` / Demo v2.2 `994/994`)**: `W2A-BROWSER` `9c67ebe3`, `W2B-CUA` `b649d4ee` (default-deny), `W2-MACOS-RELEASE` `2f8487e8`, `W2-SEC-FIX-CORE` `d6216cd6`, `W2-QA-FIX-*` (`feccad5e`/`110cdfec`/`647cde9d`/`83bfaeac`/`1bc2fdc4`/`5ba0c3d7`), `W2-UI-MARKDOWN-COMPOSER` `5b4d9244`, `W2-R2-FIX-UI` `d44bc2ea` (`211` Vitest), `W2-R2-FIX-DAEMON` `d361b273` (`339` `hex-daemon`, cumulative `775 Rust + 8 实进程 + 211 Vitest = 994`).

## PORTABLE CONTRACTS (Read Only What Your Task Needs)
- `./contracts/arch.md` — 8-Crate 4-layer DAG, perf gates, 10 guardrails, v1.2 6 seams
- `./contracts/spec.md` — 6 domain primitives, blacklist, Phase 1/2 seams, W1/W2 acceptance
- `./contracts/onboard-agent.md` — macOS 3-axis inspect/guide/start/stop + ACP stdin + 54 failover vectors
- `./contracts/qa-inv.md` — L1-L4 invariants, Top 10 proptest (P01-P10), benchmark methodology
- `./contracts/parity-cua.md` — Orca/T3 9-domain surpass locks + W2A CDP / W2B CUA empirical gates
- `../docs/design/spec/interaction.md` — Authoritative 3+1 zero-friction UX/IA spec
