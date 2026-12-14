# Parity-Surpass & Wave 2A/2B Empirical Gates (W1R-PARITY + Z0-CUA-BR · Portable)

## 1. W1.5 Surpass Locks (vs Orca & T3 Code)
- **GitHub (`hex-daemon::scm`)**: Zero-fork HTTP/2+GraphQL + ETag 304 + 10% interactive quota reserve + inline Review Triage + Push Hook SHA-256 + `device/inode` approval gate.
- **Worktree**: APFS `clonefile(2)`/`FICLONE` CoW + async auditable setup hook + CommonDir/Worktree dual `RwLock` + two-phase atomic-rename deletion (zero server I/O stall) + shared `WorkspaceScope` memory.
- **MCP (`hex-daemon::mcp/`)**: Multiplexer `(server_fingerprint, workspace_scope)` + lazy start on first `tools/call` + 5min Scale-to-Zero + RSS circuit-breaker + `SecretRef` echo redaction.
- **PTY & Git**: Pure-Rust PTY/VT dirty-rect frames + Input Express Lane + `OSC 7501`; pure-Rust `gix` zero-fork scan + file/Hunk undo emitting receipt back to Agent.
- **Prompts & Hooks**: 4-stage Cache-Aligned `PromptEnvelope` + SQLite-persisted speculative compaction + single `Trigger(replay/coalesce/depth<=3)`.

## 2. Wave 2A/2B Real-macOS Empirical Calibration (D17)
- **Wave 2A (`hex-browser`, Priority #1)**: Tauri 2 + on-demand `--headless=new` Chromium + `--remote-debugging-pipe` + temp profile + host transparent Canvas Overlay (100% CSP-immune) + on-demand PNG. Verified 12/12 on macOS 26.6.2 (0 Chromium/bridge procs idle, shell RSS delta -1.55..+3.16 MiB; SLO cold p50 <=1.2s / warm <=500ms; active RAM via `physical footprint`).
- **Wave 2B (`hex-cua`, Strict Allowlist)**: Open ONLY verified `(App x ControlRole x SemanticAction)` with `Observe->Act->Post-Observe`, fail-closed on unknown AX attrs, `OutcomeUnknown` never auto-replays. Broadening blocked on 7 dedicated macOS checks (visible single-window SCK, fine focus, real deny/revoke, inflight takeover drain, SwiftUI text commit, cancel mid-open, visible shell click).
