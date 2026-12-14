# Stratified Verification & Invariants (Z0-INV + Z0-QA · Portable Summary)

## 1. L1–L4 Guardrails
- **L1 (Compile-Time)**: Nominal IDs, private single-use `Authorized<Scope,Op>` (`!Deserialize/!Clone`), `SecretHandle`/`CredentialRef`/`RunRef` (`!Debug/!Display/!Serialize` verified via `compile_fail` E0277 doctest), `SessionTarget` sum type.
- **L2 (Cargo/Clippy/DAG)**: Root `[workspace.lints]` + all 8 members `[lints] workspace = true` + `hex-core` `#![forbid(unsafe_code)]` & zero normal deps + `python3 scripts/check-workspace-dag.py` closure check.
- **L3 (Proptest — Mined from 768 Commits on `main@00455b24`)**: 10 shrinkable behavioral properties (`P01–P10`) covering INV-01..09 (group version/single terminal state, post-cancel zero new effect, ordered switchover single-writer, late billing dedup, dual-memory isolation, crash recovery, credential/subprocess hygiene, background focus, browser auth). First-run triad: `P01 / P04 / P05`. Target runtime: `<= 5s` precompiled.
- **L4 (Bounded Model / Targeted Formal)**: Only 2 kernels — failover handoff (12 states) & CUA focus-guard (237 states); 3 minimal counterexamples locked into regression tests: (1) quota exhausted -> handoff -> stale stream write, (2) dispatch -> restart -> blind resend, (3) queued -> switch away -> switch back -> commit.

## 2. Benchmark Suite Methodology (Honest A/B vs Orca & T3 Code)
- Measure on same macOS host: Cold Start, Idle RSS / physical footprint, 10-way streaming CPU/RAM, UDS IPC P95/P99. Never claim superiority before real measurement.
