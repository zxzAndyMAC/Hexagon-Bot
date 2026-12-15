# Hexagon `zero-base/v2` Progress Index
> Cold-start entry: read this file + `.progress/tasks/<id>.md` + its `./contracts/` pointer. Remove (`git rm -r .progress`) before merging into `main`.

## HOT HEAD
- branch: `zero-base/v2` (`MERGE_2` `b9746afc` `W32A-DESKTOP` atop `db1eeff0` `W32A-AGENT-NATIVE-SPAWN` / `ffe27ece` `W32A-AGENT` / `dd07fe66` `W3-UI-V3` / `dd764690` `W32A-DAEMON-MEDIA` / `9eadc2dc` `W32A-CORE` / `30e42ef4` `W32A-PROTO-D41` / `4cc669bd` `W32A-PROTO` / `4109254c` `W3-DAEMON-V3` / `27a515b9` `W3-DESKTOP-V3` / `093d5a49` W2; `main @ 00455b24` untouched)
- status: W1-W2 + S3.0-S3.1 + **Wave 3.2A-P1 100% integrated** (`W32A-PROTO` + `W32A-PROTO-D41` + `W32A-CORE` + `W32A-DAEMON-MEDIA` + `W3-UI-V3` + `W32A-AGENT` + **`INT-W32A-AGENT-DESKTOP` MERGED**; unlocks `W32A-RELEASE-PLIST` & `W32A-DESKTOP-PROBE`).
  - **Latest (`INT-W32A-AGENT-DESKTOP`)**: dual zero-overlap serial merge: (1) **`W32A-AGENT-NATIVE-SPAWN` @ `db1eeff0`** (`w32a/agent-native-spawn @ 4d9bf435`, `11` `crates/hex-agent/src/**` files, `+1028/-80`; `hex-agent` `216/216` = `102` lib + `101` vectors + `13` doc-tests, `2` ign, `+13` over `203`); (2) **`W32A-DESKTOP` @ `b9746afc`** (`w32a/desktop @ e68128bf`, `55` `crates/hex-desktop/**` files, `+9343/-823`; `hex-desktop` `214/214` unit, `+54` over `160`, + `8/8` real-process `HEX_TEST_DAEMON`). Wave 3.2A-P1 100% integrated; unlocks `W32A-RELEASE-PLIST` & `W32A-DESKTOP-PROBE`.
  - **Ledger**: W2 (`994`) + S3.0-W3-UI (`+266`) + `W32A-AGENT` (`+71`, `132->203`) + `W32A-AGENT-NATIVE-SPAWN` (`+13`, `203->216`) + `W32A-DESKTOP` (`+54`, `160->214`) = **`1,398` cumulative** (`1,160 Rust + 8 real-process + 230 Vitest`).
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

## ARCHIVED WAVES (W1 / W1.5 / W2)
- W1 `a3af217f`..`b28a4e29` (`./tasks/w1*.md`), W1-WIRE/SCOPE/Polish `0d396084`..`ffc00fe5`; W1.5 `36ca40d4`..`b6a65780` (`309` daemon); W2 `093d5a49` (Demo v2.2 `994/994`, `211` Vitest, `339` daemon).

## CONTRACTS
- `./contracts/arch.md` (8-crate DAG, perf, guardrails) | `./contracts/spec.md` (primitives, acceptance)
- `./contracts/onboard-agent.md` (macOS probe, ACP, failover) | `./contracts/qa-inv.md` (L1-L4, proptest)
- `./contracts/parity-cua.md` (9-domain surpass, CDP/CUA) | `../docs/design/spec/interaction.md` (3+1 UX/IA)
