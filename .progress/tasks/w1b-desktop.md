id: W1B-DESKTOP
branch: w1b/hex-desktop
base_sha: e35aeb872baedcda2e80633d4e4dcd0e03710acd
source_sha: b9ecabda920289544a07ff109c314574c48e8902
merge_sha: b50791df6e7026cbb8e046818f3285c71c0da524
state: MERGED @ b50791df
owned_paths: [crates/hex-desktop/**]
contracts: [./contracts/arch.md, ./contracts/spec.md]
verify_cmd: nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings && nice -n 15 python3 scripts/check-workspace-dag.py && nice -n 15 cargo test --workspace --locked -- --test-threads=6
done_means: Ultra-thin Tauri 2 shell (depends ONLY on hex-protocol) spawning/attaching hex-daemon UDS, IPC read/write/stream bridge, global shift+mod+. CUA pause hook, macOS window/tray
next_action: 已合入（源 w1b/hex-desktop @ b9ecabda920289544a07ff109c314574c48e8902，merge b50791df）；5/6 Wave 1 轨道已合入，W1-WIRE 前仅余 W1A-DAEMON。
