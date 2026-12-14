id: W1B-DESKTOP
branch: w1b/hex-desktop
base_sha: pending INT-PROTO merge
state: QUEUED_NEXT
owned_paths: [crates/hex-desktop/**]
contracts: [./contracts/arch.md, ./contracts/spec.md]
verify_cmd: nice -n 15 cargo clippy --workspace --all-targets -- -D warnings && nice -n 15 python3 scripts/check-workspace-dag.py && nice -n 15 cargo test -p hex-desktop -- --test-threads=6
done_means: Ultra-thin Tauri 2 shell (depends ONLY on hex-protocol) spawning/attaching hex-daemon UDS, IPC read/write/stream bridge, global shift+mod+. CUA pause hook, macOS window/tray
next_action: Start immediately once W1A-PROTO merges into zero-base/v2.
