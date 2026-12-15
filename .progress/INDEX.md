# Hexagon `zero-base/v2` Progress Index (Tool-Agnostic Cold-Start Entry)
> Works in ANY agent: read ONLY this file + the single `.progress/tasks/<id>.md` you resume + its `./contracts/` pointer. Remove cleanly (`git rm -r .progress`) before merging `zero-base/v2` into `main`.

## HOT HEAD
- branch: `zero-base/v2` (`MERGE_SHA` `dd764690` after `INT-W32A-DAEMON-MEDIA` atop `INT-W32A-CORE` `9eadc2dc`; prior `W32A-PROTO-D41` `30e42ef4`; `W32A-PROTO` `4cc669bd`; `W3-DAEMON` `4109254c`; `W3-DESKTOP` `27a515b9`; `W3-GAP-SEAM` `1036ac18`; Stage 3.0 `f43b1d17`; W2 `093d5a49`; `main @ 00455b24` untouched)
- status: `W1` (6/6) + `W1-WIRE` (5/5) + `W1W-SCOPE` (4/4) + `W1.5` (9/9) + `W2` (`093d5a49`) + Stage 3.0 + `W3-GAP-SEAM` + Stage 3.1 + `W3-FIX-F64-ULP` + `W32A-PROTO` + `W32A-PROTO-D41` + `W32A-CORE` + **Wave 3.2A-P1 `INT-W32A-DAEMON-MEDIA` MERGED** (`W3-UI-V3` & remaining W3.2A-P1 tracks in-flight).
  - **Latest merged (`INT-W32A-DAEMON-MEDIA` & `INT-W32A-CORE`)**:
    - **`W32A-DAEMON-MEDIA` MERGED @ `dd764690`** (`w32a/daemon-media @ 3c954689`, 14 files under `crates/hex-daemon/`: 12 `src/assets/**` + `src/lib.rs` `+1/-0` + `tests/assets.rs`; `assets 13/13`, `lib 28/28` (`+4` vs `24` baseline), `+17` delta -> `hex-daemon` `447`, `1,241` cumulative).
    - **`W32A-CORE` MERGED @ `9eadc2dc`** (`w32a/core @ 9e664c04`, 6 files `crates/hex-core/**`, `+2895/-3`: D35-4/D35-5/D32/D41; `hex-core` `166/166` incl. `25` `compile_fail`, `+16`).
    - Prior: `W32A-PROTO-D41` `30e42ef4` (`2c2032b3`, `29/29` proto); `W32A-PROTO` `4cc669bd` (`4d08dbf7`, `28/28` + `160/160`); `W3-FIX-F64-ULP` `9959dbce`; `W3-DAEMON-V3` `4109254c` (`430` + `8`); `W3-DESKTOP-V3` `27a515b9` (`159` + `8`); `W3-GAP-SEAM` `1036ac18`; Stage 3.0 `f43b1d17`.
  - **Baseline**: W2 `093d5a49` (`994`) + S3.0 (`+67`) + `W3-GAP-SEAM` (`+5`) + `W3-DESKTOP` (`+46`) + `W3-DAEMON` (`+91`) + `W32A-PROTO` (`+4`) + `W32A-PROTO-D41` (`+1`) + `W32A-CORE` (`+16`) + `W32A-DAEMON-MEDIA` (`+17`: `hex-daemon` `430->447`, `lib 24->28`, `assets 0->13`) = **`1,241` cumulative** (`1,022 Rust + 8 实进程 + 211 Vitest`).
  - **Demo v2.2 / Releases**: Demo `v2.2` / `v2.1` / `v2` untouched under `/Volumes/HexagonBuildCache/releases/`.
  - **Open verifications**: D25 真机 `deepseek-flash` HTTP 200 & `agy` ACP exit 0 通过，Codex 宽限期退出待复验；真实 macOS `appRef -25204` 及 7 项独占校验未过，`W2B-CUA` 维持 default-deny。
- build_env: `.cargo/config.toml` (`target-dir = "/Volumes/HexagonBuildCache/targets/zero-base-v2"`, `jobs = 5`, `SCCACHE_SERVER_UDS=/Volumes/HexagonBuildCache/tmp/hex-sccache.sock`), `TMPDIR=/Volumes/HexagonBuildCache/tmp`, `RUST_TEST_THREADS=6`, `nice -n 15`
- standard_gates: `cargo check --workspace --all-targets --locked` | `cargo clippy --workspace --all-targets --locked -- -D warnings` | `python3 scripts/check-workspace-dag.py` | `cargo test --workspace --locked -- --test-threads=6` | `node ui/scripts/check-tokens.mjs` | `node ui/scripts/check-i18n.mjs` | `npm --prefix ui run build` | `npm --prefix ui test -- --maxWorkers=4`
- decisions: `./decisions.md` (D01-D31)

## ACTIVE WAVE 3 / 3.2A TASKS
| ID | Branch | State | Owned Paths | Summary / Next Gate |
|---|---|---|---|---|
| W3-PROTO | `w3/proto` | MERGED @ `cf8942da` | `hex-protocol/**`, `protocol-ts/**` | src `b5c76825`; 7 Wave 3 families (`hex-protocol` `22`) |
| W3-CORE-TELEMETRY | `w3/core-telemetry` | MERGED @ `c28efe5e` | `hex-core/**`, `hex-telemetry/**` | src `1e747097`; invariants + 5h/7d quota (`150` + `39`) |
| W3-AGENT-CATALOG | `w3/agent-catalog` | MERGED @ `c5ebb794` | `hex-agent/**` | src `691da3de`; 59 presets + effort (`hex-agent` `128` + 2 ign) |
| W3-PROTO-D29 | `w3/proto-d29` | MERGED @ `f43b1d17` | `hex-protocol/**`, `protocol-ts/**` | src `978c7130`; ReplyRef + IDE file RPCs (`hex-protocol` `24`) |
| W3-PROTO-AUTH-GAP | `w3/proto-auth-gap` | MERGED @ `5c4b4709` | `hex-protocol/**`, `protocol-ts/**` | src `ef2e23df`; 5 auth/session gaps (`hex-protocol` `25`) |
| W3-AGENT-LIVE-SEAM | `w3/agent-live-seam` | MERGED @ `4c441552` | `hex-agent/src/live*` | src `4d14755b`; `local_no_key` + selection (`hex-agent` `132` + 2 ign) |
| W3-DESKTOP-RING | `zero-base/v2` | COMMITTED @ `1036ac18` | `hex-desktop/Cargo.toml`, `Cargo.lock` | `ring = "0.17"` for `DepositCredential` AEAD |
| W3-DESKTOP-V3 | `w3/desktop-v3` | MERGED @ `27a515b9` | `crates/hex-desktop/**` | src `28982813`; 30 files, W3 shell (`159/159` + `8/8` real-proc) |
| W3-DAEMON-V3 | `w3/daemon-v3` | MERGED @ `4109254c` | `crates/hex-daemon/**` | src `114c84a3`; 61 files, W3 engine (`430/430` + W3 `8/8`) |
| W3-UI-V3 | `w3/ui-v3` | IN-FLIGHT | `ui/src/**` | Unblocked; completes `staged_asset` (`ChatView.tsx:315`) |
| W32A-PROTO | `w32a/proto` | MERGED @ `4cc669bd` | `hex-protocol/**`, `protocol-ts/**`, stubs | src `4d08dbf7`; `28/28` proto + `160/160` desktop + strict TS; unlocks W3.2A P1 (4 tracks) |
| W32A-PROTO-D41 | `w32a/proto-d41` | MERGED @ `30e42ef4` | `hex-protocol/**`, `protocol-ts/**` | src `2c2032b3`; D41 P0 `AppSettings` + `SpendGuardrails`, `0` proxy (`29/29` proto, `1,208` cum.) |
| W32A-CORE | `w32a/core` | MERGED @ `9eadc2dc` | `crates/hex-core/**` | src `9e664c04`; 6 files, D35-4/D35-5/D32/D41 (`166/166` incl. `25` `compile_fail`, `1,224` cum.) |
| W32A-DAEMON-MEDIA | `w32a/daemon-media` | MERGED @ `dd764690` | `hex-daemon/src/assets/**`, `lib.rs`, `tests/assets.rs` | src `3c954689`; 14 files, `assets 13/13` + `lib 28/28` (`+17`, daemon `447`, `1,241` cum.) |

## ARCHIVED WAVES (W0 / W1 / W1.5 / W2 Compacted)
- **W1 (6/6)** `a3af217f`..`b28a4e29` (`./tasks/w1*.md`); **W1-WIRE** `0d396084`..`f7d8ce83`; **W1W-SCOPE** `cad5a65c`; **W1 Polish** `e2939b17`/`ffc00fe5`.
- **W1.5 (9/9)** `36ca40d4`..`b6a65780` (`hex-daemon` `309/309`).
- **W2 (`093d5a49` / Demo v2.2 `994/994`)**: `9c67ebe3` (browser), `b649d4ee` (CUA default-deny), `2f8487e8` (release), `d6216cd6` (sec-core), QA-fix (`feccad5e`..`5ba0c3d7`), `5b4d9244` (composer), `d44bc2ea` (`211` Vitest), `d361b273` (`339` daemon).

## PORTABLE CONTRACTS (Read Only What Your Task Needs)
- `./contracts/arch.md` — 8-Crate 4-layer DAG, perf gates, 10 guardrails, v1.2 6 seams
- `./contracts/spec.md` — 6 domain primitives, blacklist, Phase 1/2 seams, W1/W2 acceptance
- `./contracts/onboard-agent.md` — macOS 3-axis inspect/guide/start/stop + ACP stdin + 54 failover vectors
- `./contracts/qa-inv.md` — L1-L4 invariants, Top 10 proptest (P01-P10), benchmark methodology
- `./contracts/parity-cua.md` — Orca/T3 9-domain surpass locks + W2A CDP / W2B CUA empirical gates
- `../docs/design/spec/interaction.md` — Authoritative 3+1 zero-friction UX/IA spec
