# Hexagon `zero-base/v2` Progress Index
> Cold-start entry: read this file + `.progress/tasks/<id>.md` + its `./contracts/` pointer. Remove (`git rm -r .progress`) before merging into `main`.

## HOT HEAD
- branch: `zero-base/v2` (`b26e019d` `W33A-DAEMON-LIVE` atop `8b6180e5` `W33A-DAEMON-SCM` / `0c6c6a7e` `W33A-AGENT` / `fc7b1a75` `W33A-UI` / `05a50db1` `W33A-PROTO-DESKTOP` / `c1c1ebc8` `W33A-CORE`; `main @ 00455b24` untouched)
- status: W1-W2 + S3.0-S3.1 + W3.2A 12/12 + W3.2B-1 100% + W3.2B-2 100% + **`INT-W33A-DEMO-V33` (Wave 3.3A / D44 Tier 2 100% 6/6: `W33A-CORE + PROTO-DESKTOP + UI + AGENT + DAEMON-SCM + DAEMON-LIVE + DEMO-V33`)**.
  - **Latest (`INT-W33A-DEMO-V33`)**: `W33A-DAEMON-LIVE` @ `b26e019d` (`86643944`, 31 `crates/hex-daemon/**` files, `+6910/-56`, `hex-daemon 659` raw / `646` unique), closing Wave 3.3A 6/6 atop `W33A-DAEMON-SCM` (`8b6180e5`), `W33A-AGENT` (`0c6c6a7e`, `242`+2 ign), `W33A-UI` (`fc7b1a75`, `7x1,279` i18n, `291/291` Vitest), `W33A-PROTO-DESKTOP` (`05a50db1`, `proto 34`, `desktop 231`+`8` real-proc), `W33A-CORE` (`c1c1ebc8`, `core 199`).
  - **Ledger**: W2 (`994`) + S3.0-W3.2A (`+576` -> `1,570`) + W3.2B-1 (`+64` -> `1,634`) + W3.2B-2 (`+42` -> `1,676`) + W3.3A (`+69` Rust + `+7` Vitest -> `+76`) = **`1,752` cumulative** (`1,453` Rust [`core 199`, `proto 34`, `agent 242`, `telem 39`, `cua 24`, `browser 25`, `daemon 659`, `desktop 231`] + `8` real-process + `291` Vitest 22 files).
  - **Releases**: Demo `v3.3` + untouched `v3.2`/`v3.1`/`v3.0`/`v2.2`/`v2.1`/`v2` under `/Volumes/HexagonBuildCache/releases/`.
  - **Open**: D25 live `deepseek-flash` 200 & `agy` ACP 0 ok, Codex grace-exit pending; macOS `appRef -25204` + 7 exclusive checks open (`W2B-CUA` default-deny).
- env: `.cargo/config.toml` (`target-dir=/Volumes/HexagonBuildCache/targets/zero-base-v2`, `jobs=5`, `SCCACHE_SERVER_UDS=/Volumes/HexagonBuildCache/tmp/hex-sccache.sock`), `TMPDIR=/Volumes/HexagonBuildCache/tmp`, `RUST_TEST_THREADS=6`, `nice -n 15`
- gates: `cargo check|clippy --workspace --all-targets --locked` | `python3 scripts/check-workspace-dag.py` | `cargo test --workspace --locked -- --test-threads=6` | `npm --prefix ui run tokens|i18n|lint|typecheck|build` | `npm --prefix ui test -- --maxWorkers=5`
- decisions: `./decisions.md` (D01-D31)

## WAVE 3.2B / 3.3A LINEAGE
| ID | Merge | Src | Scope | Result |
|---|---|---|---|---|
| W32B-NATIVE-WIRE | `0362818e` | `4a3046e0` | `crates/hex-daemon/**` | 11 files (`+1618/-183`), Claude/Gemini native wire (`daemon 593`) |
| W32B1-PROTO | `c2cdfbe8` | `eed6a563` | `protocol`, `desktop`, `daemon` | 22 files (`+2359/-29`), P0 lock (`proto 32`, `desktop 226`, `daemon 594`; `1,585`) |
| W32B1-CORE | `0e53a89a` | `e6d9489d` | `crates/hex-core/**` | 6 files (`+2984/-0`), W3.2B-1 invariants (`core 181`; `1,600`) |
| W32B-UI-PARITY | `eb243700` | `deb7d363` | `ui/src/**` | 84 files (`+10282/-6356`), `7x1,155` i18n, `270/270` Vitest (`1,615`) |
| W32B1-DAEMON | `88cbdd5b` | `fee92841` | `crates/hex-daemon/**` | 31 files (`+5479/-175`), group tasks/FTS5/session ops/privacy (`daemon 608`; `1,629`) |
| W32B1-UI | `f6db717d` | `597e0214` | `ui/src/**` | 41 files (`+5633/-453`), `7x1,246` i18n, `275/275` Vitest (`1,634`, W3.2B-1 100%) |
| W32B2-PROTO | `c44cee3c` | `9bdb3c26` | `hex-protocol`, `protocol-ts` | 5 files (`+217/-1`), `ContextUsage` prompt cache telemetry |
| W32B2-CORE | `23e6261f` | `bd4452a8` | `crates/hex-core/**` | 3 files (`+1360/-0`), ObservationMasker, SpoolSummary, cache metrics |
| W32B2-AGENT | `b15890fd` | `a183fe01` | `crates/hex-agent/**` | 12 files (`+1696/-126`), 2-tier clean, 4-layer cache, tail media |
| W32B2-UI | `fa69dcbb` | `959eb9ab` | `ui/src/**` | 13 files (`+520/-17`), `142` tok, `7x1,252` i18n, `0` wasm, `284/284` Vitest |
| W32B2-DAEMON | `87f9b76e` | `4e1a2147` | `crates/hex-daemon/**` | 37 files (`+3884/-174`), 4-layer cache/spool/cancel/vacuum (`daemon 620`; `1,676`, W3.2B-2 100%) |
| W33A-CORE | `c1c1ebc8` | `175524da` | `crates/hex-core/**` | 4 files (`+1617/-0`), `steer_policy` + 4-level ambiguity-safe `patch_engine` (`core 199`) |
| W33A-PROTO-DESKTOP | `05a50db1` | `7d332b5d` | `protocol`, `protocol-ts`, `desktop`, `daemon` | 21 files (`+1163/-9`), SteerTurn/RevertTurnHunk 10s bucket, DiffFileEntry SHA-256, annotations (`proto 34`, `desktop 231`+`8`) |
| W33A-UI | `fc7b1a75` | `c137fe74` | `ui/src/**` | 23 files (`+2160/-133`), 4-state live steer, single-hunk revert, `@diff-comment`, `142` tok, `7x1,279` i18n, `0` wasm, `291/291` Vitest |
| W33A-AGENT | `0c6c6a7e` | `044aa4d9` | `crates/hex-agent/**` | 15 files (`+3999/-82`), multi-tool loop, signed thinking preservation, h2A live steer, ACP steering grace (`agent 242`+2 ign) |
| W33A-DAEMON-SCM | `8b6180e5` | `b08f835b` | `crates/hex-daemon/**` | 12 files (`+3550/-16`), hidden shadow git checkpoints, single-hunk CAS revert, setAside rollback |
| W33A-DAEMON-LIVE | `b26e019d` | `86643944` | `crates/hex-daemon/**` | 31 files (`+6910/-56`), DirectLlm 4 tools, debounced diagnostics, SteerMailbox, diff_annotations (`daemon 659`; `1,752`, W3.3A 6/6) |

## ARCHIVED WAVES (W1 / W2 / W3 / W3.2A)
- W1 `a3af217f`..`ffc00fe5`; W1.5 `36ca40d4`..`b6a65780` (`309` daemon); W2 `093d5a49` (Demo v2.2 `994`, `211` Vitest, `339` daemon).
- W3 `cf8942da`..`4109254c` + `dd07fe66` (`proto 25`, `core 150`, `telem 39`, `agent 132`, `desktop 159`+`8`, `daemon 430`+`8`, `230` Vitest -> `1,260`).
- W3.2A 12/12 `4cc669bd`..`b045942b` (`proto 29`, `core 166`, `agent 216`+2 ign, `desktop 224`+`8`, `daemon 584`, `255` Vitest, `7x1,127` i18n, release plist `eba5535b` -> `1,570`).

## CONTRACTS
- `./contracts/arch.md` | `./contracts/spec.md` | `./contracts/onboard-agent.md` | `./contracts/qa-inv.md` | `./contracts/parity-cua.md` | `../docs/design/spec/interaction.md`
