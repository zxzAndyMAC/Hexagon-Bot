id: W1A-DAEMON
branch: w1a/hex-daemon
base_sha: 5b2ada02907931683a6c543953a0c22d8d03bb48
source_sha: 3a5c661a443616648573e6c35e95ff27564e3212
merge_sha: b28a4e294ad60783b4efc21203bde3e8e5ebc80d
state: MERGED @ b28a4e29
owned_paths: [crates/hex-daemon/**]
contracts: [./contracts/arch.md, ./contracts/onboard-agent.md, ./contracts/spec.md]
verify_cmd: nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings && nice -n 15 python3 scripts/check-workspace-dag.py && nice -n 15 cargo test --workspace --locked -- --test-threads=6
done_means: SQLite WAL single-writer + decoupled telemetry.sqlite, UDS (<1ms P99), AuthGate, macOS platform (PATH/codesign/PGID/Keychain/PTY), WorkspaceScope + FTS5 + SecretRedactor, cold start <100ms
perf_tracking:
  idle_rss: 6.64 MB
  ping_10k_p99: 0.0254 ms
  cold_startup: 463.74 ms
next_action: 已合入（源 w1a/hex-daemon @ 3a5c661a443616648573e6c35e95ff27564e3212，merge b28a4e29）；Wave 1 6/6 轨道全部合入 zero-base/v2，进入 W1-WIRE 首个可运行 macOS Demo。
