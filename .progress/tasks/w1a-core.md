id: W1A-CORE
branch: w1a/hex-core (via w1a/agent-core-adapt)
base_sha: 5b2ada02907931683a6c543953a0c22d8d03bb48
source_sha: 59680271363b1f6fa6d400a510d959856c9ef498 + 13ed9bd59f8d303d23699b8a1cf7345804449417
state: MERGED @ dfe7b547905236998cb549126335fc38855cb33c
owned_paths: [crates/hex-core/**]
contracts: [./contracts/arch.md, ./contracts/spec.md, ./contracts/qa-inv.md]
verify_cmd: nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings && nice -n 15 python3 scripts/check-workspace-dag.py && nice -n 15 cargo test --workspace --locked -- --test-threads=6
done_means: 6 primitives (D09 3-axis), SwitchoverFsm, WorkspaceScope, dual memory + SecretRedactor, L1 compile_fail doctests, P01-P10 proptest <=5s
next_action: 已合入（w1a/hex-core @ 59680271363b + w1a/agent-core-adapt @ 13ed9bd59f8d 适配 4 个下游测试文件；165/165 Rust tests 绿）；W1-WIRE 前仅余 W1A-DAEMON 与 W1B-DESKTOP。
