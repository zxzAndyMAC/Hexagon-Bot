# Hexagon `zero-base/v2` Progress Index
> Cold-start entry: read this file + `.progress/tasks/<id>.md` + its `./contracts/` pointer. Remove (`git rm -r .progress`) before merging into `main`.

## HOT HEAD
- branch: `zero-base/v2` (`6b653829` `W34A-DAEMON-SETTINGS-OPS` closing Wave 3.4A 6/6 + D46 + D47 atop `433a22c6` -> `dabcc1d3` -> `405bc948` -> `cafdfddf` -> `cc43f61e` -> `f14f88ce` -> `69df9957`; `main @ 00455b24` untouched)
- status: W1-W2 + S3.0-S3.1 + W3.2A 12/12 + W3.2B-1 100% + D44 3/3 Tiers 100% (W3.2B-2 + W3.3A 6/6 + W3.3B 5/5) + **`INT-W34A-DEMO-V35` Wave 3.4A 100% (`6/6 + D46 + D47`: `W34-V34-HOTFIX-UI + W34A-CORE-TELEMETRY + W34A-PROTO-DESKTOP + W34A-UI + W34A-DAEMON-UPGRADE-TELEMETRY + W34A-V341-UX-POLISH + W34A-PACKAGING + W34A-DAEMON-SETTINGS-OPS + DEMO-V35`)**.
  - **Latest (`INT-W34A-DEMO-V35`)**: `W34A-DAEMON-SETTINGS-OPS` @ `6b653829` (`84c9c715`, 24 `crates/hex-daemon/**` files, `+4537/-28`, `hex-daemon 700` raw / `687` unique incl. `w34a_settings_ops 9/9` & `w34a_upgrade_telemetry_cli 10/10`, `0` failed, `0` ignored), closing Wave 3.4A 100% (`6/6 + D46 + D47`) and Demo v3.5 baseline.
  - **Ledger**: W2 (`994`) + S3.0-W3.2A (`+576` -> `1,570`) + W3.2B-1 (`+64` -> `1,634`) + W3.2B-2 (`+42` -> `1,676`) + W3.3A (`+76` -> `1,752`) + W3.3B (`+51` -> `1,803` raw / `1,790` uniq) + W3.4A (`+59` Rust uniq + `+38` Vitest -> `+97` uniq / `+98` raw) = **`1,901` raw suite sum / `1,887` deduplicated unique** (`1,553` raw / `1,539` unique Rust [`core 221`, `proto 36`, `agent 250` raw / `249` uniq (+2 ign), `telem 45`, `cua 24` (+2 ign), `browser 25` (+2 ign), `daemon 700` raw / `687` uniq, `desktop 252` (+8 ign)] + `8` isolated real-process `hex-desktop` + `340` Vitest 29 files).
  - **Releases**: Demo `v3.5` + untouched `v3.4.1`/`v3.4`/`v3.3`/`v3.2`/`v3.1`/`v3.0`/`v2.2`/`v2.1`/`v2` under `/Volumes/HexagonBuildCache/releases/`.
  - **Open**: D25 live `deepseek-flash` 200 & `agy` ACP 0 ok, Codex grace-exit pending; macOS `appRef -25204` + 7 exclusive checks open (`W2B-CUA` default-deny).
- env: `.cargo/config.toml` (`target-dir=/Volumes/HexagonBuildCache/targets/zero-base-v2`, `jobs=5`, `SCCACHE_SERVER_UDS=/Volumes/HexagonBuildCache/tmp/hex-sccache.sock`), `TMPDIR=/Volumes/HexagonBuildCache/tmp`, `RUST_TEST_THREADS=6`, `nice -n 15`
- gates: `cargo check|clippy --workspace --all-targets --locked` | `python3 scripts/check-workspace-dag.py` | `cargo test --workspace --locked -- --test-threads=6` | `npm --prefix ui run tokens|i18n|lint|typecheck|build` | `npm --prefix ui test -- --maxWorkers=5`
- decisions: `./decisions.md` (D01-D31)

## WAVE 3.4A LINEAGE (6/6 + D46 + D47 -> DEMO V3.5)
| ID | Merge | Src | Scope | Result |
|---|---|---|---|---|
| W34-V34-HOTFIX-UI (D46) | `433a22c6` | `2e86d0fd` | `ui/src/**` | macOS traffic-light titlebar alignment, D32 CLI/ACP official brand SVGs, left-sidebar Projects list |
| W34A-CORE-TELEMETRY | `dabcc1d3` | `1dbec401` | `core`, `telemetry`, `agent` | Ed25519 manifest, ecosystem/slash core, official pricing/quota headers, bounded zstd, HTTPS transfer (`core 221`, `telem 45`, `agent 249` uniq) |
| W34A-PROTO-DESKTOP | `405bc948` | `4533febe` | `protocol`, `protocol-ts`, `desktop`, `daemon` | `w34_ops` protocol, 10s/30s buckets, atomic upgrade rollback, restart, terminal/editor, notices (`proto 36`, `desktop 252`+`8`) |
| W34A-UI | `cafdfddf` | `0938430a` | `ui/src/**` | 7-state Ed25519 hot upgrade, honest quota & `hex` CLI card, 9-tab settings completeness, custom slash commands |
| W34A-DAEMON-UPGRADE-TELEMETRY | `cc43f61e` | `2b00ad48` | `crates/hex-daemon/**` | Ed25519 hot upgrade, live quota/pricing, built-in `hex` CLI & read-only `cli.sock` (`w34a_upgrade_telemetry_cli 10/10`) |
| W34A-V341-UX-POLISH (D47) | `f14f88ce` | `a4901eb8` | `ui/src/**` | Archived sessions, 1-click project IDE launch, unified multi-level route/effort cascader (`142` tok, `7x1,499` i18n, `0` wasm, `340/340` Vitest 29 files) |
| W34A-PACKAGING | `69df9957` | `e8164f9d` | `scripts/release/**` | Deterministic `THIRD-PARTY-NOTICES.json`, bundled `hex` CLI codesign/SHA-256 pinning, 7-stage verify & `d21` cross-vectors |
| W34A-DAEMON-SETTINGS-OPS | `6b653829` | `84c9c715` | `crates/hex-daemon/**` | 24 files (`+4537/-28`), storage cleanup, redacted audit pagination, zero-secret backup, ecosystem import, slash commands (`w34a_settings_ops 9/9`, `daemon 700` raw/`687` uniq; `1,901`/`1,887`, W3.4A 100%) |

## ARCHIVED WAVES (W1 / W2 / W3 / W3.2A / W3.2B / W3.3A / W3.3B)
- W1 `a3af217f`..`ffc00fe5`; W1.5 `36ca40d4`..`b6a65780` (`309` daemon); W2 `093d5a49` (Demo v2.2 `994`, `211` Vitest, `339` daemon).
- W3 `cf8942da`..`4109254c` + `dd07fe66` (`1,260`); W3.2A 12/12 `4cc669bd`..`b045942b` (release plist `eba5535b`, `7x1,127` i18n -> `1,570`).
- W3.2B-1 100% `0362818e`..`f6db717d` (`NATIVE-WIRE`, `PROTO`, `CORE`, `UI-PARITY`, `DAEMON`, `UI`; `7x1,246` i18n, `275` Vitest -> `1,634`).
- W3.2B-2 100% (D44 Tier 1) `c44cee3c`..`87f9b76e` (`PROTO`, `CORE`, `AGENT`, `UI`, `DAEMON`; 4-layer prompt cache/spool/cancel/vacuum, `7x1,252` i18n, `284` Vitest, `daemon 620` -> `1,676`).
- W3.3A 6/6 (D44 Tier 2) `c1c1ebc8`..`b26e019d` (`CORE`, `PROTO-DESKTOP`, `UI`, `AGENT`, `DAEMON-SCM`, `DAEMON-LIVE`; live steer, 4-level patch, shadow checkpoints, DirectLlm 4 tools, `7x1,279` i18n, `291` Vitest, `daemon 659` -> `1,752`).
- W3.3B 5/5 (D44 Tier 3) `c2e74fd7`..`08e86eef` (`CORE`, `PROTO-DESKTOP`, `UI`, `DAEMON-RUNTIME`, `DAEMON-AI`; SQLite drafts, outbox, teardown tree, speculative compaction, pre-warmed AI Guardian, MCP lazy search, `7x1,291` i18n, `302` Vitest, `daemon 681`/`668` -> `1,803`/`1,790`, Demo v3.4).

## CONTRACTS
- `./contracts/arch.md` | `./contracts/spec.md` | `./contracts/onboard-agent.md` | `./contracts/qa-inv.md` | `./contracts/parity-cua.md` | `../docs/design/spec/interaction.md`
