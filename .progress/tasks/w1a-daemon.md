id: W1A-DAEMON
branch: w1a/hex-daemon
base_sha: 5b2ada02907931683a6c543953a0c22d8d03bb48
state: RUNNING
owned_paths: [crates/hex-daemon/**]
contracts: [./contracts/arch.md, ./contracts/onboard-agent.md, ./contracts/spec.md]
verify_cmd: nice -n 15 cargo clippy --workspace --all-targets -- -D warnings && nice -n 15 python3 scripts/check-workspace-dag.py && nice -n 15 cargo test -p hex-daemon -- --test-threads=6
done_means: SQLite WAL single-writer + decoupled telemetry.sqlite, UDS (<1ms P99), AuthGate, macOS platform (PATH/codesign/PGID/Keychain/PTY), WorkspaceScope + FTS5 + SecretRedactor, cold start <100ms
next_action: Merge into zero-base/v2 after W1A-CORE/W1A-PROTO and wire end-to-end frames.
