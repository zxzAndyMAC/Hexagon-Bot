# Architecture Contract (Z0-ARCH v1.2 · Portable Summary)

## 1. 8-Crate Strictly Acyclic 4-Layer DAG (Verified by `scripts/check-workspace-dag.py`)
- **L0 (`∅`)**:
  - `crates/hex-core` (`lib`): Pure Sans-I/O reducer, `#![forbid(unsafe_code)]`, ZERO normal external deps (only dev `proptest`), no `build.rs`, local `crates/hex-core/clippy.toml` banning wall-clock/FS/Command.
  - `crates/hex-protocol` (`lib`): Zero workspace deps, `Query / Command / Stream` frames, `SafeU64` (`<= 2^53 - 1` -> TS `number`), `since_seq`, `ExecutionHostId`, `specta` v2 -> `packages/protocol-ts/src/bindings.ts`.
- **L1 (depend ONLY on `hex-core`, NEVER each other)**:
  - `crates/hex-agent`: Unified `AgentBackend` (ACP/CLI/DirectLLM), `AgentHostPort`, `ResourcePort`, `FakeAgentBackend`. Holds only unforgeable `RunRef`/`CredentialRef`.
  - `crates/hex-telemetry`: Dual-plane telemetry (in-process incremental local ledger scan + account quota probe; never watch `-wal/-shm`; `authoritative=false` for estimates).
  - `crates/hex-cua` & `crates/hex-browser`: Trait stubs in W1; full macOS implementations in Wave 2A/2B.
- **L2 (sole composition root, depends on L0 + all L1)**:
  - `crates/hex-daemon` (`lib` + `bin`): `store/` (SQLite WAL single-writer + separate `telemetry.sqlite`), `auth/` (`AuthGate` -> `Authorized<Scope, Op>`), `platform/` (macOS PATH/codesign/PGID/Keychain/PTY), `memory/`, `transport/` (P1 UDS `0700/0600` + `getpeereid`, P2 Auth WS seam), `codec/`, plus W1.5 modules `scm/`, `pty/`, `mcp/` (NO 9th crate!).
- **L3 (ultra-thin shell, depends ONLY on `hex-protocol`)**:
  - `crates/hex-desktop` (Tauri 2 `bin`): Hosts `ui/dist`, spawns/attaches `hex-daemon` over UDS, forwards frames. Zero compile dependency on `hex-core`/L1/L2.

## 2. Hard Performance & Wire Gates
- Idle RAM (browser closed): `< 90 MB` total (`hex-daemon` 10-25 MB + WKWebView 35-65 MB + 0 Chromium/bridge procs).
- Cold start: `hex-daemon` ready `< 100 ms`, desktop first interactive `< 500 ms`.
- Latency & wire: UDS Ping `P99 < 1 ms`, `TurnSend -> first Delta` (fake backend) `P95 < 10 ms`, idle IPC `<= 2 msg/s`, standard Turn wire `<= 4,000 B` (measured `2,549 B` in `hex-protocol`).

## 3. W1.5/W2 Six Reserved Seams (v1.2)
1. **SCM/Worktree**: Async `SourceControlProvider` in `hex-daemon::scm`; `hex-core` holds `WorktreeLifecycle(Active|Quiescing|TombstonedInTrash|Reaped)`, dual-level `LeaseLevel`, `ActiveTurnGuard`, `QuotaReserveGate(0.10)`.
2. **D2 Autonomy & Push Hook**: `L0..L3` monotonic narrowing; Push/Setup Hook SHA-256 + `device/inode` rehash gate; approvals require `Authorized<HumanPrincipal, ApproveOp>` (unforgeable by Agent/MCP).
3. **Single `Trigger` & `OSC 7501`**: `Trigger(replay_key/coalesce_key/trigger_depth<=3)`; `OSC 7501` in `hex-daemon::pty`.
4. **4-Stage Cache-Aligned Prompt & 11 `ComposerCitation` & Persisted Compaction**: `[L0 Frozen -> L1 VersionedMemory -> L2 AppendOnly -> L3 Volatile]`; `SessionRef` (never `Thread`); `speculative_compactions` in SQLite.
5. **Event+Outbox & MCP Multiplexer**: Single `BEGIN IMMEDIATE` txn (`canonical_events + projection + command_receipts + outbox_effects`), `max_recovery_attempts=3`; `hex-daemon::mcp/` global reuse (`N*M -> <=1*M`), lazy start on first `tools/call`, 5min Scale-to-Zero, RSS breaker, `SecretRef` echo redaction.
6. **`~/.hexagon/v2/` Layout**: `db/{main,telemetry}.sqlite`, `snapshots/` (`>=2.5x` disk check), `assets/` (`(device,inode)` verified), `trash/worktrees/`, `run/{daemon.sock,upgrade-state.json}`.
