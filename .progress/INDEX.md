# Hexagon `zero-base/v2` Progress Index
> Cold-start entry: read this file + `.progress/tasks/<id>.md` + its `./contracts/` pointer. Remove (`git rm -r .progress`) before merging into `main`.

## HOT HEAD
- branch: `zero-base/v2` (`b045942b` `W32A-DAEMON-P2` atop `1f207c21` `W32A-DESKTOP-PROBE` / `eba5535b` `W32A-RELEASE-PLIST` / `1492dbb5` `W32A-UI-WIRE` / `b9746afc` `W32A-DESKTOP` / `db1eeff0` `W32A-AGENT-NATIVE-SPAWN` / `ffe27ece` `W32A-AGENT` / `dd07fe66` `W3-UI-V3` / `dd764690` `W32A-DAEMON-MEDIA` / `9eadc2dc` `W32A-CORE` / `30e42ef4` `W32A-PROTO-D41` / `4cc669bd` `W32A-PROTO` / `4109254c` `W3-DAEMON-V3` / `27a515b9` `W3-DESKTOP-V3` / `093d5a49` W2; `main @ 00455b24` untouched)
- status: W1-W2 + S3.0-S3.1 + **Wave 3.2A 12/12 全面合龙** (all P1/P2 backend, desktop, UI, and release tracks integrated).
  - **Latest (`INT-W32A-DAEMON-P2`)**: serial merge **`W32A-DAEMON-P2` @ `b045942b`** (`w32a/daemon-p2 @ 5eb5ec67`, strictly `104` `crates/hex-daemon/**` files, `+18693/-1376`; `hex-daemon 584` passed `+137` over `447`, `hex-desktop 224` + `8/8` real-process, `255/255` Vitest). Prior: `INT-W32A-DESKTOP-PROBE` (`1f207c21`), `INT-W32A-RELEASE-PLIST` (`eba5535b`), `INT-W32A-UI-WIRE` (`1492dbb5`), `INT-W32A-AGENT-DESKTOP` (`db1eeff0` + `b9746afc`).
  - **Ledger**: W2 (`994`) + S3.0-W3-UI (`+266`) + `W32A-AGENT` (`+71`) + `W32A-AGENT-NATIVE-SPAWN` (`+13`) + `W32A-DESKTOP` (`+54`) + `W32A-UI-WIRE` (`+25`) + `W32A-DESKTOP-PROBE` (`+10`) + `W32A-DAEMON-P2` (`+137`, `447->584`) = **`1,570` cumulative** (`1,307 Rust + 8 real-process + 255 Vitest`).
  - **Releases**: Demo `v2.2`/`v2.1`/`v2` untouched under `/Volumes/HexagonBuildCache/releases/`.
  - **Open**: D25 live `deepseek-flash` 200 & `agy` ACP 0 ok, Codex grace-exit pending; macOS `appRef -25204` + 7 exclusive checks open (`W2B-CUA` default-deny).
- env: `.cargo/config.toml` (`target-dir=/Volumes/HexagonBuildCache/targets/zero-base-v2`, `jobs=5`, `SCCACHE_SERVER_UDS=/Volumes/HexagonBuildCache/tmp/hex-sccache.sock`), `TMPDIR=/Volumes/HexagonBuildCache/tmp`, `RUST_TEST_THREADS=6`, `nice -n 15`
- gates: `cargo check|clippy --workspace --all-targets --locked` | `python3 scripts/check-workspace-dag.py` | `cargo test --workspace --locked -- --test-threads=6` | `npm --prefix ui run tokens|i18n|lint|typecheck|build` | `npm --prefix ui test -- --maxWorkers=5`
- decisions: `./decisions.md` (D01-D31)

## WAVE 3 / 3.2A LINEAGE
| ID | Merge | Src | Scope | Result |
|---|---|---|---|---|
| W3-PROTO | `cf8942da` | `b5c76825` | `hex-protocol/**`, `protocol-ts/**` | 7 W3 families (`proto 22`) |
| W3-CORE-TELEM | `c28efe5e` | `1e747097` | `hex-core/**`, `hex-telemetry/**` | invariants + 5h/7d (`150`+`39`) |
| W3-AGENT-CAT | `c5ebb794` | `691da3de` | `hex-agent/**` | 59 presets (`agent 128`+2 ign) |
| W3-PROTO-D29 | `f43b1d17` | `978c7130` | `hex-protocol/**`, `protocol-ts/**` | ReplyRef + IDE RPCs (`proto 24`) |
| W3-PROTO-AUTH | `5c4b4709` | `ef2e23df` | `hex-protocol/**`, `protocol-ts/**` | 5 auth gaps (`proto 25`) |
| W3-AGENT-SEAM | `4c441552` | `4d14755b` | `hex-agent/src/live*` | `local_no_key` (`agent 132`+2 ign) |
| W3-DSK-RING | `1036ac18` | `1036ac18` | `hex-desktop/Cargo.toml`, `Cargo.lock` | `ring 0.17` AEAD |
| W3-DESKTOP-V3 | `27a515b9` | `28982813` | `crates/hex-desktop/**` | 30 files (`159` + `8` real-proc) |
| W3-DAEMON-V3 | `4109254c` | `114c84a3` | `crates/hex-daemon/**` | 61 files (`430` + `8` W3) |
| W32A-PROTO | `4cc669bd` | `4d08dbf7` | `hex-protocol/**`, `protocol-ts/**`, stubs | `28` proto + `160` desktop + TS |
| W32A-PROTO-D41 | `30e42ef4` | `2c2032b3` | `hex-protocol/**`, `protocol-ts/**` | D41 `AppSettings`/`SpendGuardrails` (`29`) |
| W32A-CORE | `9eadc2dc` | `9e664c04` | `crates/hex-core/**` | 6 files (`166`, `25` `compile_fail`) |
| W32A-DAEMON-MEDIA | `dd764690` | `3c954689` | `hex-daemon/src/assets/**`, `lib.rs`, `tests/assets.rs` | 14 files (`assets 13`, `lib 28`, daemon `447`) |
| W3-UI-V3 | `dd07fe66` | `40e80043` | `ui/src/**` | 91 files, `142` tok, `7x992` i18n, `0` wasm, `230/230` Vitest (`1,260`) |
| W32A-AGENT | `ffe27ece` | `860cb355` | `crates/hex-agent/**` | 30 files (`+5265/-169`), `hex-agent 203`+2 ign (`+71`; `1,331`) |
| W32A-AGENT-NATIVE-SPAWN | `db1eeff0` | `4d9bf435` | `crates/hex-agent/src/**` | 11 files (`+1028/-80`), `hex-agent 216`+2 ign (`+13`; `1,344`) |
| W32A-DESKTOP | `b9746afc` | `e68128bf` | `crates/hex-desktop/**` | 55 files (`+9343/-823`), `hex-desktop 214`+`8/8` real-proc (`+54`; `1,398`) |
| W32A-UI-WIRE | `1492dbb5` | `d7420bc7` | `ui/src/**` | 58 files (`+11039/-2151`), `142` tok, `7x1,127` i18n, `0` wasm, `255/255` Vitest (`+25`; `1,423`) |
| W32A-RELEASE-PLIST | `eba5535b` | `410769b7` | `scripts/release/**` | 3 files (`+842/-90`), 4 internal gates + deferred `--dry-run` closed out |
| W32A-DESKTOP-PROBE | `1f207c21` | `a0aa577a` | `crates/hex-desktop/src/**` | 12 files (`+1014/-33`), `hex-desktop 224`+`8/8` real-proc (`+10`; `1,433`) |
| W32A-DAEMON-P2 | `b045942b` | `5eb5ec67` | `crates/hex-daemon/**` | 104 files (`+18693/-1376`), `hex-daemon 584` (`+137`; `1,570`, W3.2A 12/12) |

## ARCHIVED WAVES (W1 / W1.5 / W2)
- W1 `a3af217f`..`b28a4e29` (`./tasks/w1*.md`), W1-WIRE/SCOPE/Polish `0d396084`..`ffc00fe5`; W1.5 `36ca40d4`..`b6a65780` (`309` daemon); W2 `093d5a49` (Demo v2.2 `994/994`, `211` Vitest, `339` daemon).

## CONTRACTS
- `./contracts/arch.md` (8-crate DAG, perf, guardrails) | `./contracts/spec.md` (primitives, acceptance)
- `./contracts/onboard-agent.md` (macOS probe, ACP, failover) | `./contracts/qa-inv.md` (L1-L4, proptest)
- `./contracts/parity-cua.md` (9-domain surpass, CDP/CUA) | `../docs/design/spec/interaction.md` (3+1 UX/IA)
