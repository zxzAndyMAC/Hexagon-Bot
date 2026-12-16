# Hexagon `zero-base/v2` Progress Index
> Cold-start entry: read this file + `.progress/tasks/<id>.md` + its `./contracts/` pointer. Remove (`git rm -r .progress`) before merging into `main`.

## HOT HEAD
- branch: `zero-base/v2` (`08e86eef` `W33B-DAEMON-AI` atop `3ea57509` `W33B-DAEMON-RUNTIME` / `903781d5` `W33B-UI` / `be42f77a` `W33B-PROTO-DESKTOP` / `c2e74fd7` `W33B-CORE`; `main @ 00455b24` untouched)
- status: W1-W2 + S3.0-S3.1 + W3.2A 12/12 + W3.2B-1 100% + **D44 3/3 Tiers 100%** (W3.2B-2 100% + W3.3A 6/6 + **`INT-W33B-DEMO-V34` Wave 3.3B 5/5: `W33B-CORE + PROTO-DESKTOP + UI + DAEMON-RUNTIME + DAEMON-AI + DEMO-V34`**).
  - **Latest (`INT-W33B-DEMO-V34`)**: `W33B-DAEMON-AI` @ `08e86eef` (`71d3244f`, 17 `crates/hex-daemon/**` files, `+4812/-165`, `hex-daemon 681` raw / `668` unique, `0` failed, `0` ignored), closing Wave 3.3B 5/5 and D44 all 3 tiers atop `W33B-DAEMON-RUNTIME` (`3ea57509`), `W33B-UI` (`903781d5`, `7x1,291` i18n, `302/302` Vitest 24 files), `W33B-PROTO-DESKTOP` (`be42f77a`, `proto 35`, `desktop 235`+`8` real-proc), `W33B-CORE` (`c2e74fd7`, `core 212`).
  - **Ledger**: W2 (`994`) + S3.0-W3.2A (`+576` -> `1,570`) + W3.2B-1 (`+64` -> `1,634`) + W3.2B-2 (`+42` -> `1,676`) + W3.3A (`+76` -> `1,752`) + W3.3B (`+40` Rust + `+11` Vitest -> `+51`) = **`1,803` raw / `1,790` deduplicated unique** (`1,493` raw / `1,480` unique Rust [`core 212`, `proto 35`, `agent 242`, `telem 39`, `cua 24`, `browser 25`, `daemon 681` raw / `668` unique, `desktop 235`] + `8` real-process + `302` Vitest 24 files).
  - **Releases**: Demo `v3.4` + untouched `v3.3`/`v3.2`/`v3.1`/`v3.0`/`v2.2`/`v2.1`/`v2` under `/Volumes/HexagonBuildCache/releases/`.
  - **Open**: D25 live `deepseek-flash` 200 & `agy` ACP 0 ok, Codex grace-exit pending; macOS `appRef -25204` + 7 exclusive checks open (`W2B-CUA` default-deny).
- env: `.cargo/config.toml` (`target-dir=/Volumes/HexagonBuildCache/targets/zero-base-v2`, `jobs=5`, `SCCACHE_SERVER_UDS=/Volumes/HexagonBuildCache/tmp/hex-sccache.sock`), `TMPDIR=/Volumes/HexagonBuildCache/tmp`, `RUST_TEST_THREADS=6`, `nice -n 15`
- gates: `cargo check|clippy --workspace --all-targets --locked` | `python3 scripts/check-workspace-dag.py` | `cargo test --workspace --locked -- --test-threads=6` | `npm --prefix ui run tokens|i18n|lint|typecheck|build` | `npm --prefix ui test -- --maxWorkers=5`
- decisions: `./decisions.md` (D01-D31)

## WAVE 3.3A / 3.3B LINEAGE (D44 TIER 2 + TIER 3)
| ID | Merge | Src | Scope | Result |
|---|---|---|---|---|
| W33A-CORE | `c1c1ebc8` | `175524da` | `crates/hex-core/**` | 4 files (`+1617/-0`), `steer_policy` + 4-level `patch_engine` (`core 199`) |
| W33A-PROTO-DESKTOP | `05a50db1` | `7d332b5d` | `protocol`, `protocol-ts`, `desktop`, `daemon` | 21 files (`+1163/-9`), SteerTurn/RevertTurnHunk, DiffFileEntry SHA-256 (`proto 34`, `desktop 231`+`8`) |
| W33A-UI | `fc7b1a75` | `c137fe74` | `ui/src/**` | 23 files (`+2160/-133`), 4-state live steer, hunk revert, `@diff-comment`, `7x1,279` i18n, `291/291` Vitest |
| W33A-AGENT | `0c6c6a7e` | `044aa4d9` | `crates/hex-agent/**` | 15 files (`+3999/-82`), multi-tool loop, signed thinking, h2A steer, ACP grace (`agent 242`+2 ign) |
| W33A-DAEMON-SCM | `8b6180e5` | `b08f835b` | `crates/hex-daemon/**` | 12 files (`+3550/-16`), shadow git checkpoints, CAS hunk revert, setAside rollback |
| W33A-DAEMON-LIVE | `b26e019d` | `86643944` | `crates/hex-daemon/**` | 31 files (`+6910/-56`), DirectLlm 4 tools, debounced diagnostics, SteerMailbox (`daemon 659`; `1,752`, W3.3A 6/6) |
| W33B-CORE | `c2e74fd7` | `ea088db7` | `crates/hex-core/**` | 7 files (`+1805/-0`), compile-time lock hierarchy, 3-layer guardian triage, bounded MCP compaction (`core 212`) |
| W33B-PROTO-DESKTOP | `be42f77a` | `bbb1faf6` | `protocol`, `protocol-ts`, `desktop`, `daemon` | 17 files (`+1255/-11`), Guardian notes, MCP lazy search, 48 KiB SQLite draft 10s bucket (`proto 35`, `desktop 235`+`8`) |
| W33B-UI | `903781d5` | `01018e72` | `ui/src/**` | 28 files (`+1825/-85`), SQLite drafts off localStorage, missing attachment alert, Guardian meta, MCP lazy badge, `142` tok, `7x1,291` i18n, `0` wasm, `302/302` Vitest |
| W33B-DAEMON-RUNTIME | `3ea57509` | `da5c6bf1` | `crates/hex-daemon/**` | 23 files (`+4415/-64`), outbox, teardown tree, speculative compaction, FYI coalesce, SQLite drafts (`w33b_runtime 11/11`) |
| W33B-DAEMON-AI | `08e86eef` | `71d3244f` | `crates/hex-daemon/**` | 17 files (`+4812/-165`), pre-warmed AI Guardian classifier, MCP lazy-search meta-tools (`w33b_ai_guardian_mcp 7/7`, `daemon 681` raw/`668` uniq; `1,803`/`1,790`, W3.3B 5/5) |

## ARCHIVED WAVES (W1 / W2 / W3 / W3.2A / W3.2B)
- W1 `a3af217f`..`ffc00fe5`; W1.5 `36ca40d4`..`b6a65780` (`309` daemon); W2 `093d5a49` (Demo v2.2 `994`, `211` Vitest, `339` daemon).
- W3 `cf8942da`..`4109254c` + `dd07fe66` (`1,260`); W3.2A 12/12 `4cc669bd`..`b045942b` (release plist `eba5535b`, `7x1,127` i18n -> `1,570`).
- W3.2B-1 100% `0362818e`..`f6db717d` (`NATIVE-WIRE`, `PROTO`, `CORE`, `UI-PARITY`, `DAEMON`, `UI`; `7x1,246` i18n, `275` Vitest -> `1,634`).
- W3.2B-2 100% (D44 Tier 1) `c44cee3c`..`87f9b76e` (`PROTO`, `CORE`, `AGENT`, `UI`, `DAEMON`; 4-layer prompt cache/spool/cancel/vacuum, `7x1,252` i18n, `284` Vitest, `daemon 620` -> `1,676`).

## CONTRACTS
- `./contracts/arch.md` | `./contracts/spec.md` | `./contracts/onboard-agent.md` | `./contracts/qa-inv.md` | `./contracts/parity-cua.md` | `../docs/design/spec/interaction.md`
