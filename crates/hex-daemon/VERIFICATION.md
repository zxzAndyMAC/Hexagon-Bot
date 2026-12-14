# W1A daemon verification

Base commit `5b2ada02907931683a6c543953a0c22d8d03bb48` on macOS 26.6.2
(25G83), Apple M3 Pro arm64, 11 logical CPUs, 18 GiB RAM. Rust 1.98.1.
Only the daemon crate and the required lockfile delta are versioned.
The local Cargo configuration uses the mounted HexagonBuildCache target
and five build jobs. The environment's CURL_CA_BUNDLE was unset, so the
system CA bundle was used. No TLS checks were disabled. The DAG command selects installed Python 3.12.9 because system Python 3.9.6 lacks tomllib.

## Reproduction from workspace root

```sh
export CURL_CA_BUNDLE="${CURL_CA_BUNDLE:-/etc/ssl/cert.pem}"
export TMPDIR=/Volumes/HexagonBuildCache/tmp RUST_TEST_THREADS=6 CARGO_HTTP_CAINFO="$CURL_CA_BUNDLE"
nice -n 15 cargo fmt -p hex-daemon -- --check
nice -n 15 rustfmt --edition 2024 --check crates/hex-daemon/tests/fixture/agent.rs
nice -n 15 cargo check --workspace --all-targets
nice -n 15 cargo clippy --workspace --all-targets -- -D warnings
nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings
PATH="/Users/andyzheng/miniconda3/bin:$PATH" nice -n 15 python3 scripts/check-workspace-dag.py
nice -n 15 cargo test -p hex-daemon -- --test-threads=6
nice -n 15 cargo build -p hex-daemon --release --locked
nice -n 15 python3 crates/hex-daemon/benches/daemon.py /Volumes/HexagonBuildCache/cargo-target/release/hex-daemon
```

## Representative test-first evidence

| Seam | First observed failure | Retained check after correction |
| --- | --- | --- |
| Store | E0433 for Store and Target | Reopen and read seq 2 and 3 only |
| UDS | Startup error through macOS /tmp symlink, then a retained descriptor held failed clients open | Canonical parent with SQLite NOFOLLOW on the file, explicit socket shutdown, failed proof and successful retry |
| Mutual authentication | A fabricated success byte authenticated a fake server | Fresh client nonce and verified server MAC |
| Large catch-up | UnexpectedEof after five 14,000-byte events | Byte-bounded pages, consecutive cursor, Ping still works |
| Chain exhaustion | Old attempt still appended after the last slot | Fence and release in one commit |
| Cancellation | A new turn could open with an unresolved old intent | Block until matching reconciliation |
| Crash | Child returned 101 without the injected stop | Test-only SQLite commit hook exits 77 before commit, reopening exposes only the old generation. Real daemon SIGKILL after acknowledged commit exposes only the new one |
| Physical separation | Telemetry accepted a renamed conversation file | Separate application IDs validated on reopen |
| Redaction | Shrunk input PAſSPhRASE, then a punctuation-split synthetic high entropy word | Unicode case folding and whole graphical word checks, stored regression seed |
| Process group | Normal test child exited by TERM (15) | Explicit TERM-resistant fixture exits by KILL (9) while its peer still answers |

The property suite uses fixed RNG seed `0x8295_2026_1214`, shrinking and
[the retained failure seed](tests/properties.proptest-regressions).
512 authority cases, 512 marker/time cases and 32 sequences against
real SQLite exercise stable action identity, late usage and stale writes.
The signed Rust fixture has no real credentials or vendor calls.
Tests never install software, log in or query a real Keychain item.
The platform tests use an isolated temporary home. The binary tests use
short-lived directories under /tmp for the macOS Unix socket path bound.
Build intermediates use the external cache. No cache purge is needed.

## Process benchmark

The release executable was linked immediately before measurement on the
external build volume. The SHA-256 at launch was
`c8c0a9ace9f80d0ca9940da27291215df5e714d0358bcedb779e518aabe7d117`.
Each cold sample starts before Popen with a fresh run directory and both
empty stores. It ends after the Python client checks the daemon's proof.
It includes process creation, key delivery, migrations, connect and handshake.
The connect retry sleep is 100 microseconds. No OS cache reset and no
post-hoc filtering. Ping uses the final authenticated connection with a
single outstanding request, no warmup and full encode, I/O, decode and
response validation. Nearest rank uses ceil(q × n), including the first
sample. RSS samples come from ps for the daemon PID only after 60 seconds
of inactivity, every 250 ms for 120 seconds. Units are decimal MB from
KiB × 1024 / 1,000,000. No client, desktop, browser or physical footprint
is counted. This run measures the requested daemon workload only.

| Metric | N | Min | P50 | P95 | P99 | Max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Process to authenticated readiness, ms | 30 | 9.8416 | 11.5829 | 12.4817 | 482.2483 | 482.2483 |
| Ping, ms | 10000 | 0.0122 | 0.0163 | 0.0209 | 0.0261 | 0.1064 |
| Idle RSS, MB | 480 | 6.5372 | 6.6028 | 6.6191 | 6.6191 | 6.6191 |

The executable hash was identical after all samples. All 30 reached
readiness, all 10,000 replies validated. The strict per-launch bound was
missed once, on the first launch of the freshly linked executable.
The evidence does not separate OS launch overhead from daemon work.
The Ping P99 passes. Idle memory is below the specified 10–25 MB band.
No memory was added to hit a lower bound. No observations were removed.

Cold measurements in acquisition order, milliseconds

```text
482.248334 10.218291 12.223209 10.219834 10.824916 11.231500
10.968750 9.841625 11.393417 12.010416 11.805417 11.974750
11.582875 11.141333 10.077917 10.595667 10.600375 12.032458
10.876334 11.731000 10.960125 11.956250 11.731541 11.776292
12.472083 12.481750 11.097083 11.637875 12.117041 11.765333
```

Earlier development smoke runs used different builds and shorter idle
windows. An initial optimized smoke run also had a slow first process
(591.6343 ms, five total launches, minimum 10.0992 ms). It is not
pooled with the final series. This is not a comparison against another
product or a measurement of a cold OS boot.

## Final local gates

Measured with /usr/bin/time -p, wall seconds including lock waits. Commands
above were run in sequence. All exited 0.

| Gate | Coverage or output | Seconds |
| --- | --- | ---: |
| Targeted Cargo formatting | hex-daemon only | 0.44 |
| Standalone rustfmt | tests/fixture/agent.rs | 0.02 |
| Workspace check | 8 packages, all targets | 19.72 |
| Workspace Clippy | 8 packages, all targets, warnings denied | 13.33 |
| Workspace Clippy locked | Same gate with locked resolution | 0.54 |
| Workspace DAG | workspace policy OK, resolved graph OK | 2.72 |
| Package tests | 34 passed, zero failed, ignored or filtered | 15.18 |

The test count includes 1 precommit crash test, 1 authority test, 9
daemon process tests, 4 memory tests, 5 platform tests, 3 properties,
9 store tests and 2 compile-fail doctests. The binary unit target has zero
additional tests. The fixed property case counts are not counted as
individual Cargo tests.
