# macOS Onboarding, Runtime & Agent Failover Contract (Z0-ONBOARD + Z0-AGENT · Portable)

## 1. Empirical macOS 26.6.2 Runtime Findings (Must Enforce in Code)
- GUI minimal PATH misses 6/6 tools -> deterministic directory scan (`~/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin`, `~/.opencode/bin`, `~/.cargo/bin`, `nvm`/`fnm`/`volta`) without sourcing shell rc files by default.
- Handle real messy hosts: duplicate versions (`claude` -> `ambiguous` + user pin), invalid `codesign --verify` (`opencode` -> `blocked`, never auto-run), broken symlinks filtered.
- `devin auth status` exits 0 even when signed out -> NEVER infer logged-in solely from exit 0; restricted/ambiguous probes MUST report `auth = unknown`.
- **ACP `initialize` stdin keep-open rule**: `devin acp` returns `-32603` if stdin hits EOF immediately -> MUST keep stdin open until matching JSON-RPC id response or timeout.
- Honest macOS sandbox: distinguish "本机用户权限" vs "受限运行"; `sandbox-exec` is deprecated; strict isolation requires signed helper or VM (fail-closed if unavailable).
- Keychain: macOS Data Protection Keychain (`kSecAttrSynchronizable = false`), no plaintext fallback; temp login PTY disables scrollback/recording; never log raw streams/URLs/env/credentials.

## 2. Unified Driver & Failover Rules (54 Test Vectors)
- `hex-core` owns pure `SwitchoverFsm`; `hex-agent::AgentBackend` unifies ACP / CLI (`claude stream-json`, `codex exec --json`, `gemini stream-json`) / Direct LLM SSE; `hex-telemetry` runs parallel; `hex-daemon` single-writer owns `BEGIN IMMEDIATE` freeze -> reconcile -> activate.
- Per Turn per Slot max 1 attempt; action idempotency key stable across attempts; usage key distinct per attempt `(attempt_id, request_id, accounting_domain, event_seq_or_sample_id)`.
- Fenced old-attempt frames: ZERO body append & ZERO new side effects; allow late usage reconciliation & existing `EffectReceipt` verification only.
- 429 with explicit quota/limit reason -> auto-failover; bare 429 or 401/403 without expiry proof -> controlled/negative; estimated quota (`authoritative=false`) NEVER triggers hard auto-switch.
