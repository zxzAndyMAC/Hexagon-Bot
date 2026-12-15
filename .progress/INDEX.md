# Hexagon `zero-base/v2` Progress Index
> Cold-start entry: read this file + `.progress/tasks/<id>.md` + its `./contracts/` pointer. Remove (`git rm -r .progress`) before merging into `main`.

## HOT HEAD
- branch: `zero-base/v2` (`87f9b76e` `W32B2-DAEMON` atop `fa69dcbb` `W32B2-UI` / `b15890fd` `W32B2-AGENT` / `23e6261f` `W32B2-CORE` / `c44cee3c` `W32B2-PROTO`; `main @ 00455b24` untouched)
- status: W1-W2 + S3.0-S3.1 + W3.2A 12/12 + W3.2B-1 100% + **`INT-W32B2-DEMO-V32` (Wave 3.2B-2 / D44 Tier 1 100%: `INT-W32B2-PROTO + CORE + AGENT + UI + DEMO-V32`)**.
  - **Latest (`INT-W32B2-DEMO-V32`)**: `W32B2-DAEMON` @ `87f9b76e` (`4e1a2147`, 37 `crates/hex-daemon/**` files, `+3884/-174`, `hex-daemon 620`, `+12`), closing Wave 3.2B-2 atop `W32B2-UI` (`fa69dcbb`, `7x1,252` i18n, `284/284` Vitest), `W32B2-AGENT` (`b15890fd`), `W32B2-CORE` (`23e6261f`), `W32B2-PROTO` (`c44cee3c`).
  - **Ledger**: W2 (`994`) + S3.0-W3.2A (`+576` -> `1,570`) + W3.2B-1 (`+64` -> `1,634`) + W3.2B-2 (`+33` Rust + `+9` Vitest -> `+42`) = **`1,676` cumulative** (`1,384 Rust + 8 real-process + 284 Vitest`; `hex-daemon 620`, `284/284` Vitest 21 files).
  - **Releases**: Demo `v3.2` + untouched `v3.1`/`v3.0`/`v2.2`/`v2.1`/`v2` under `/Volumes/HexagonBuildCache/releases/`.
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
| W32B-NATIVE-WIRE | `0362818e` | `4a3046e0` | `crates/hex-daemon/**` | 11 files (`+1618/-183`), Claude/Gemini native wire (`hex-daemon +9`, `593`) |
| W32B1-PROTO | `c2cdfbe8` | `eed6a563` | `hex-protocol`, `protocol-ts`, `hex-desktop`, `hex-daemon` | 22 files (`+2359/-29`), P0 contract lock (`proto 32`, `desktop 226`, `daemon 594`; `1,585`) |
| W32B1-CORE | `0e53a89a` | `e6d9489d` | `crates/hex-core/**` | 6 files (`+2984/-0`), W3.2B-1 core invariants (`hex-core 181`, `+15`; `1,600`) |
| W32B-UI-PARITY | `eb243700` | `deb7d363` | `ui/src/**` | 84 files (`+10282/-6356`), `142` tok, `7x1,155` i18n, `0` wasm, `270/270` Vitest (`+15`; `1,615`) |
| W32B1-DAEMON | `88cbdd5b` | `fee92841` | `crates/hex-daemon/**` | 31 files (`+5479/-175`), group tasks/FTS5/session ops/privacy (`daemon 608`, `+14`; `1,629`) |
| W32B1-UI | `f6db717d` | `597e0214` | `ui/src/**` | 41 files (`+5633/-453`), `142` tok, `7x1,246` i18n, `0` wasm, `275/275` Vitest (`+5`; `1,634`, W3.2B-1 100%) |
| W32B2-PROTO | `c44cee3c` | `9bdb3c26` | `hex-protocol`, `protocol-ts` | 5 files (`+217/-1`), `ContextUsage` prompt cache telemetry |
| W32B2-CORE | `23e6261f` | `bd4452a8` | `crates/hex-core/**` | 3 files (`+1360/-0`), ObservationMasker, SpoolSummary, cache metrics |
| W32B2-AGENT | `b15890fd` | `a183fe01` | `crates/hex-agent/**` | 12 files (`+1696/-126`), 2-tier clean, 4-layer cache, tail media |
| W32B2-UI | `fa69dcbb` | `959eb9ab` | `ui/src/**` | 13 files (`+520/-17`), `142` tok, `7x1,252` i18n, `0` wasm, `284/284` Vitest |
| W32B2-DAEMON | `87f9b76e` | `4e1a2147` | `crates/hex-daemon/**` | 37 files (`+3884/-174`), 4-layer cache/spool/cancel/vacuum (`daemon 620`; `1,676`, W3.2B-2 100%) |

## ARCHIVED WAVES (W1 / W1.5 / W2)
- W1 `a3af217f`..`ffc00fe5`; W1.5 `36ca40d4`..`b6a65780` (`309` daemon); W2 `093d5a49` (Demo v2.2 `994`, `211` Vitest, `339` daemon).

## CONTRACTS
- `./contracts/arch.md` | `./contracts/spec.md` | `./contracts/onboard-agent.md` | `./contracts/qa-inv.md` | `./contracts/parity-cua.md` | `../docs/design/spec/interaction.md`
