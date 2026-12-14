id: W1A-CORE
branch: w1a/hex-core
base_sha: 5b2ada02907931683a6c543953a0c22d8d03bb48
state: RUNNING
owned_paths: [crates/hex-core/**]
contracts: [./contracts/arch.md, ./contracts/spec.md, ./contracts/qa-inv.md]
verify_cmd: nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings && nice -n 15 python3 scripts/check-workspace-dag.py && nice -n 15 cargo test -p hex-core --locked -- --test-threads=6
done_means: 6 primitives (D09 3-axis), SwitchoverFsm, WorkspaceScope, dual memory + SecretRedactor, L1 compile_fail doctests, P01-P10 proptest <=5s
next_action: Merge w1a/hex-core serially into zero-base/v2 once all 4 gates pass.
