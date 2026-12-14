id: W1A-AGENT
branch: w1a/hex-agent
base_sha: 5b2ada02907931683a6c543953a0c22d8d03bb48
state: RUNNING
owned_paths: [crates/hex-agent/**, crates/hex-telemetry/**]
contracts: [./contracts/onboard-agent.md, ./contracts/arch.md, ./contracts/qa-inv.md]
verify_cmd: nice -n 15 cargo clippy --workspace --all-targets -- -D warnings && nice -n 15 python3 scripts/check-workspace-dag.py && nice -n 15 cargo test -p hex-agent -p hex-telemetry -- --test-threads=6
done_means: ACP (stdin keep-open) / CLI / DirectLLM SSE drivers + 54 failover vectors green + dual-plane local telemetry scanner (no -wal/-shm watch)
next_action: Merge into zero-base/v2 after W1A-CORE and wire to real hex-core types.
