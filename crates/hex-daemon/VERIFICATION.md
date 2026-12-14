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
nice -n 15 python3 -B crates/hex-daemon/benches/test_daemon.py
nice -n 15 cargo check --workspace --all-targets
nice -n 15 cargo clippy --workspace --all-targets -- -D warnings
nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings
PATH="/Users/andyzheng/miniconda3/bin:$PATH" nice -n 15 python3 scripts/check-workspace-dag.py
nice -n 15 cargo test -p hex-daemon -- --test-threads=6
nice -n 15 cargo build -p hex-daemon --release --locked
bin=/Volumes/HexagonBuildCache/cargo-target/release/hex-daemon
shasum -a 256 "$bin"
result=0
nice -n 15 python3 -B crates/hex-daemon/benches/daemon.py "$bin" || result=$?
shasum -a 256 "$bin"
echo "benchmark exit $result"
```

## First candidate be6f1fac · historical test-first evidence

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

## First candidate be6f1fac · historical process benchmark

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

## First candidate be6f1fac · historical local gates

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

## First-launch investigation before changes

The original 482.248334 ms is an external total. That run did not record
internal timestamps. The following measurements isolate plausible contributors
without assigning invented durations to the original launch.

The source was `be6f1fac31fe71da74327d183d9a7182bbb9827a`. The previously
run release retained its recorded SHA-256 throughout. The diagnostic builds
and run directories were private to the mounted build volume. In contrast,
the external release benchmark creates fresh run directories under /tmp.
Directory storage costs in these two series need not match.

To repeat the diagnostic, use a private 0700 directory under TMPDIR. Extract
the daemon sources with git archive at the above commit. Use the matching
release dependencies and link the temporary probes serially with
`nice -n 15 rustc --edition=2024 -C opt-level=3 -C embed-bitcode=no`,
`-L dependency=/Volumes/HexagonBuildCache/cargo-target/release/deps` and
the matching --extern paths. Embed a different inert build marker with
`std::hint::black_box(env!("HX_BUILD_MARK"))` per new link. Use five matched
pairs of the daemon and a minimal executable whose only other work is to
capture and print its entry timestamp. No cache resets, protection changes,
machine restarts or discarded first runs.

Record parent time.time_ns and Rust SystemTime nanoseconds since UNIX_EPOCH.
Buffer timestamps at main entry, after stdin, immediately before Store::open,
after each store, after listener setup, before peer preparation and before
challenge write. Print only numeric timings after the handshake. Record parent
Popen entry and return and completion of server proof verification. Parent
monotonic totals differed from wall-clock totals by at most 0.009 ms. Use
the same 32-byte stdin pipe and 100 µs connect retry as the benchmark.
Follow each first link with three alternating runs on fresh directories and
three restarts with populated stores. Run each minimal control three times.
All 77 daemon processes across these experiments verified Pong, Open and
Since, a synthetic memory write and FTS lookup, deduplicated telemetry,
Shutdown, exit and socket removal. The 15 minimal controls had no stores.

First process of each new instrumented daemon, milliseconds. Pre-main
includes Popen. Post-main includes everything from main entry to verified
handshake. Overall is independently measured by the parent.

| Run | Popen | Return to main | Pre-main | stdin | Dir, lock, gate | Store | Telemetry | Listen | Accept | Peer prep | Challenge to proof | Post-main | Overall |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 3.868 | 574.219 | 578.087 | .057 | .224 | 110.529 | 8.233 | .097 | .087 | .013 | .065 | 119.305 | 697.384 |
| 2 | 1.975 | 595.282 | 597.257 | .051 | .219 | 27.823 | 7.855 | .149 | .028 | .012 | .105 | 36.242 | 633.492 |
| 3 | 1.971 | 572.557 | 574.528 | .048 | .206 | 24.394 | 6.239 | .091 | .055 | .011 | .072 | 31.116 | 605.637 |
| 4 | 2.725 | 594.653 | 597.378 | .066 | .237 | 35.679 | 3.868 | .109 | .049 | .012 | .068 | 40.088 | 637.459 |
| 5 | 2.942 | 695.640 | 698.582 | .052 | .255 | 111.432 | 38.526 | .133 | .062 | .009 | .181 | 150.650 | 849.224 |

| Population in ms | N | Min | Median | Max |
| --- | ---: | ---: | ---: | ---: |
| First process per probe link | 5 | 605.637 | 637.459 | 849.224 |
| Of which pre-main | 5 | 574.528 | 597.257 | 698.582 |
| Of which post-main | 5 | 31.116 | 40.088 | 150.650 |
| Same probes, new directories | 15 | 28.741 | 34.945 | 56.747 |
| Same probes, populated directories | 15 | 25.122 | 28.458 | 34.839 |
| Minimal program, repeat pre-main | 10 | 2.464 | 3.099 | 3.994 |
| Previously executed unmodified release, new directories | 11 | 28.243 | 38.370 | 64.368 |
| Same unmodified release, populated directories | 10 | 25.616 | 30.193 | 32.402 |

Minimal programs on first launch took 464.372, 457.602, 455.443, 463.229
and 1706.130 ms before main. The daemon's repeated pre-main medians were
4.737 ms on fresh directories and 4.890 ms on populated ones. On first
launch, 82–95% elapsed before daemon main. Main cannot remove that delay.
These measurements do not identify a specific OS component. Measure a
signed, notarized distribution separately on first use, including any
copy step appropriate to the desktop. Do not substitute a reused executable
for a new first launch.

A sixth linked probe included timestamps around actor creation and
Markdown sync_all. Of 658.710 ms total, 616.338 preceded main. Main Store
took 39.201 ms including 6.067 for the actor and 32.828 for sync_all.
Telemetry took 2.640 ms and the handshake took 0.085 ms. On ten fresh
directories the medians were 34.578 total, 25.435 Store, 3.659 actor and
21.491 sync_all. Ten populated restarts gave 26.875, 20.892, 0.594 and
19.005 ms respectively. This motivated skipping empty absent or identical
private Markdown projections after validation. Changed projections retain
sync_all. Both SQLite actors still use FULL durability.

The local ps manual specifies 1024-byte RSS units. The original 6384–6464
KiB corresponds to 6.537216–6.619136 decimal MB or 6.234375–6.3125 MiB.
On the eleventh new directory for the unmodified executable, RSS after
10,000 Pings was 8608 KiB. After 60 seconds idle, 480 samples 250 ms apart
spanned 119.773 seconds and ranged from 4352 to 4368 KiB, median 4368.
That is 4.456448–4.472832 MB or 4.25–4.265625 MiB. After synthetic writes
it was 7696 KiB. RSS varies with residency even at full readiness. The
server opens and migrates both stores and validates memory before binding.
No memory padding was used. The probes and private directories were removed.

## Review fixes · source 43bc8ca69c8b6bdf31a756058052cc1880400a54

| Review area | Reproduction before fix | Retained evidence |
| --- | --- | --- |
| Context restoration | Switchback lacked the fixture's import marker and refusal yielded no suspended fence | Real ACP fixture checks visible messages and receipt history. Wrong watermarks, refusal and missing capability leave writes blocked. Peer text and repeated action IDs are excluded |
| Inspection and credentials | Discovery axes were null and the synthetic server composition was missing. Rebinding with a live handle succeeded | The synthetic UDS client verifies identity, private pipe delivery, capabilities, denied cross-session access, denied rebind and revocation |
| Termination | Detached child survived despite a blanket Confirmed result | Separate group and overall status, leader exit, repeated stop and a short-lived detached fixture that finishes independently |
| Memory | A poisoned historical body reached Markdown and a query returned it | Startup, search, replacement, failed projection and undo revalidate before exposure |
| Batched streams | Interleaving two bots produced UnexpectedEof. Synchronous Delta later timed out with WouldBlock | One real connection exercises interleaving, Ping, switch barriers, EOF and synchronous acknowledgements |
| Performance | No executable pass/fail predicate | Two Python tests run in the Rust suite, covering equality, overshoot, empty and invalid input and nearest rank |
| Identity and schedules | Missing nominal identities. A shrinking schedule reduced peer cursor drift to [(0,0),(0,0)] with actual 6 versus expected 5 | SQL and JSON ingress checks, two E0308 examples and three E0277 RunRef examples. Per-bot watermarks survive virtual ticks, stale writes and delayed accounting |
| Shared fixtures | Duplicate build functions in platform and daemon tests | Both use tests/common/mod.rs. The synthetic child has no real credentials, installations or vendor logins |

The four property tests use fixed seed `0x8295_2026_1214` with 512, 512,
32 and 32 cases respectively, plus retained regressions. The last schedule
is sorted by virtual ticks and uses no wall-clock sleeps. Physical Keychain
entitlements, real provider restore support and end-user installation remain
untested. An ordinary process group cannot establish that every detached
descendant or shared service has exited.

## Historical review candidate 43bc8ca6 · release benchmark and desktop reproduction

The release was freshly linked from clean source
`43bc8ca69c8b6bdf31a756058052cc1880400a54` in
`/Users/andyzheng/orca/workspaces/hexagon/w1a-daemon-impl` on branch
`w1a/hex-daemon`. Build wall time was 5.37 seconds. The measured executable
was `/Volumes/HexagonBuildCache/cargo-target/release/hex-daemon`.
This shared path can be overwritten. Check its digest immediately before
and after use and distinguish copied or rebuilt binaries in any comparison.
The commands at the top reproduce the build and benchmark. Running the
benchmark again on an existing file does not reproduce its first execution.
The readiness endpoint here is verified server proof. A desktop measurement
through the first Pong includes additional work.

The same external procedure and units as the historical release were used.
No warmup, cache reset or dropped first observation. The client validated
each Ping response on the thirtieth connection. The first process took
1.697584 ms in Popen, 483.209833 ms until connect after Popen returned,
and 0.110500 ms from connect to verified proof. That middle interval
includes stdin delivery, loader and runtime work, database opening, socket
startup and retry delay. Its components are not independently timed on
this unmodified release. See the instrumented first-candidate runs above.

| Metric | N | Min | P50 | P95 | P99 | Max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Process to authenticated readiness, ms | 30 | 5.9987 | 6.4568 | 9.3850 | 485.0179 | 485.0179 |
| Popen, ms | 30 | 0.8607 | 1.0499 | 1.3865 | 1.6976 | 1.6976 |
| Popen return to connect, ms | 30 | 5.0151 | 5.3355 | 7.8125 | 483.2098 | 483.2098 |
| Connect to verified handshake, ms | 30 | 0.0649 | 0.0767 | 0.1318 | 0.2700 | 0.2700 |
| Authenticated Ping, ms | 10000 | 0.0112 | 0.0143 | 0.0200 | 0.0238 | 0.0917 |
| Idle RSS, decimal MB | 480 | 4.4564 | 4.5548 | 6.6028 | 6.6028 | 6.6028 |

SHA-256 immediately before and after the run was identical,
`5b5a77f425c261b4728fb3f0b265015471231187530652b918de7e0f3259691e`.
All 30 launches reached verified readiness and shut down. One exceeded
the strict per-launch limit of 100 ms. The other 29 were below 10 ms.
Ping P99 passed the strict 1 ms threshold. Idle RSS was below the
specified 10–25 MB interval throughout. No artificial allocation was
made. The benchmark exited **1** after 180.79 seconds because the
readiness gate failed. RSS is independently marked OUTSIDE.

Cold observations in acquisition order, milliseconds

```text
485.017917 6.852584 6.838750 6.451291 6.128292 6.748833
6.169709 6.305500 7.135334 6.340708 6.117291 6.456750
6.860584 6.079459 7.793541 7.003625 6.723042 6.660625
6.871917 6.076291 5.998667 6.239917 6.903875 6.517667
9.385042 6.283167 6.883417 6.189083 6.272875 6.304250
```

## Historical review candidate 43bc8ca6 · local gates

The complete rerun used the commands above, on the unchanged release
source commit with documentation edits only. All of these gates exited
zero. The separate release performance failure remains as reported above.
Times are /usr/bin/time -p wall seconds including shared target lock waits.

| Gate | Coverage or output | Seconds |
| --- | --- | ---: |
| Targeted Cargo formatting | hex-daemon only | 0.12 |
| Standalone rustfmt | tests/fixture/agent.rs | 0.02 |
| Workspace check | 8 packages, all targets | 0.48 |
| Workspace Clippy | 8 packages, all targets, warnings denied | 2.38 |
| Workspace Clippy locked | Same gate with locked resolution | 0.21 |
| Workspace DAG | workspace policy OK, resolved graph OK | 0.35 |
| Package tests | 52 passed, zero failed, ignored or filtered | 11.31 |

The breakdown is 1 library crash test, 1 auth test, 16 daemon tests,
6 memory tests, 7 platform tests, 4 properties, 10 store tests and
7 compile-fail doctests. Two Python threshold tests run inside one
daemon test. The standalone binary test target has zero additional tests.

On the first gate run the formatting, check, Clippy, locked Clippy and DAG
steps passed in 0.31, 0.02, 5.09, 1.90, 0.27 and 0.39 seconds respectively.
The package run exited 101 after 11.77 seconds. The test
`temporary_guide_is_connection_private_and_has_no_transcript` reported
`Stopped`. The isolated rerun passed in 1.62 seconds and the complete
16-test daemon target passed in 2.41 seconds before the full rerun above.
No timeout, assertion or source code was changed between those runs.
The intermittent failure was not independently attributed.
After the suite no matching daemon or fixture processes remained.
The measured shared executable still had the same digest.

## Follow-up after f7a4714b · review index

Tested source `a008d422137e077cde1ac6791cd8807721104436` directly follows
`f7a4714b8eef2ebca3c3cf59948d04cf2e106413` on `w1a/hex-daemon`. Source
paths below are relative to crates/hex-daemon. All fixtures use synthetic
inputs. The public desktop mutual proof, Ping/Pong and Shutdown are unchanged.
Private daemon messages are confined to this crate.

| Behavior | Public regression and observed failure | Implementation and verified result |
| --- | --- | --- |
| Reconnect at an already acknowledged cursor | tests/daemon.rs 520, 640, 682 and tests/fixture/agent.rs. The strengthened agent rejected the same-generation restore after a successful switchback | src/store/switch.rs 260 and src/transport/runtime.rs 115. Fresh processes invalidate an earlier native binding and fence writes before launch. The fixture checks the exact action UUID, all 32 digest bytes, previous identity, digest cursor 4, visible messages at 2 and 4, import cursor 5 and disabled effects. A deliberate mismatch clears native eligibility and blocks new intent. Retry carries a second completed receipt even without a cursor advance. Duplicate intent and peer context are rejected |
| Unconfirmed group | tests/daemon.rs 973. With confirmation withheld the old retry returned no pending fence and bypassed cleanup | src/store/switch.rs 44 and 233, src/transport/runtime.rs 115 and 210. The managed transition records a durable session/bot barrier in the same transaction. A trusted host check can only add restrictions to the real group existence check. The fixture recorded one initial start and zero successor launches through retry, rebind and daemon reopen. Releasing the check allowed exactly one successor. Persisted group numbers never authorize signalling |
| Revocation | tests/daemon.rs 722. A racing second save succeeded while deletion was blocked. A repeated successful revoke initially lost the report. A denied credential start also left the turn unable to record an intent | src/platform/secrets.rs 149, src/transport/onboarding.rs 187 and src/transport/mod.rs 717. Bind succeeds for the second client before grant denial. Keychain deletion failure is injected via a synthetic store, and cancellation failure via a temporary trigger only in the isolated test database. The tests observe results over UDS. Each consumer stops even after cancellation failure. Retry resumes incomplete work and a completed duplicate returns its own prior report. A delayed owner cannot delete a replacement |
| Batch identity | tests/daemon.rs 1065. An immediate oversize rejection was returned to a different bot's synchronous request | src/transport/mod.rs 169, 202, 227 and 290. Per-connection Delta ordinals and the full fence identify committed and rejected submissions. The valid batch survives overflow. Ping, switch barriers and EOF tests still pass |
| Backend role | tests/daemon.rs 1052. UUIDv4 was accepted by binding messages | src/ids.rs, src/platform/discovery.rs and src/transport. Profile, pins, selection, accounts, login and credential commands use BackendId. E0308 rejects binding a BotId. JSON still carries a UUID string |
| Multi-bot scheduling | tests/properties.rs 118. Additional coverage passed without a production change | Two turns reuse the same action ID with distinct digests. The virtual schedule checks receipt replay, mismatch rejection, capsule separation, stale writes, per-bot cursors and late billing. The four shrinking properties retain the fixed seed documented above |
| Inspection and target state | tests/daemon.rs 195 and 722. Observation time and target readiness were absent | src/platform/discovery.rs 88 and 170, src/transport/runtime.rs 43. The result now includes Unix milliseconds, reason and candidate source categories. Codesign does not establish publisher identity. Initialization establishes ACP only. Auth stays unknown and targetReady and publisherVerified stay false |
| Stop and guide | tests/platform.rs 119, 195, 237 and tests/daemon.rs 195, 295. The former stop result lacked a reason. A controlled split broke the single-read marker check | src/platform/process.rs 115, 140 and 237, src/transport/onboarding.rs 50 and 133. Unsupported protocol cancellation has no process side effect. Stop records EOF, leader status, group and overall cleanup separately. GuideReport exposes the retained stop result. Pending only represents poll timeout. The negative access checks require Denied |
| Workspace recall | tests/memory.rs 200. The added isolation case passed on existing code | Two real directories use the same bot, separate sessions and distinct workspace scopes. After reopen, neither unfiltered nor FTS recall includes peer content. Cross-domain supersession fails. Only an explicitly saved global preference appears in both views on a second reopen |
| Measurement policy | benches/test_daemon.py initially failed with TypeError and ImportError. A zero-sample CLI invocation exits 1 | benches/daemon.py checks each unrounded RSS sample against the inclusive decimal MB interval. Invalid or missing input fails. Readiness, Ping P99 and RSS all contribute to the exit status |

The PTY fixture withholds output through the full two-second client deadline,
then releases a marker in two writes. The same connection reads it without
a transcript. The platform test covers a zero deadline, EOF after stop and
a failed write to the closed terminal. The two tests ran five consecutive
times with wall times 5.10, 3.78, 3.77, 3.76 and 3.72 seconds. All ten
test executions passed. The earlier intermittent Stopped had conflated poll
errors and timeout. Its particular cause cannot be recovered from that result.
No earlier timeout or test threshold was increased.

```sh
# Use the same exported environment as in the reproduction section.
for i in 1 2 3 4 5
do
  nice -n 15 cargo test --locked -p hex-daemon --test daemon --test platform -- temporary_guide explicit_guide --test-threads=6 || break
done
```

No real account, Keychain item, login, installation, remote provider,
vendor target session or protocol cancellation was exercised. The synthetic
import adapter makes no claim of vendor support. The revocation retry record
survives client disconnect in the daemon, with a fresh authorized matching
pin required for delete-only recovery. It is not persisted across daemon
loss. Unobservable detached descendants and shared services remain outside
the owned PGID proof. The additional confirmation test withholds evidence
using a host restriction, without signalling an unrelated group.

### Final local gates on a008d422

All commands used the environment at the top and ran serially. Wall
times include lock waits. Each command in this table exited 0.

| Gate | Coverage | Seconds |
| --- | --- | ---: |
| Cargo format check | hex-daemon only | 0.12 |
| Standalone rustfmt check | tests/fixture/agent.rs | 0.02 |
| Python benchmark decision suite | 4 passed | 0.08 |
| Workspace check | 8 packages, all targets | 2.45 |
| Workspace Clippy | All targets with warnings denied | 1.88 |
| Workspace Clippy locked | Same with locked resolution | 0.23 |
| DAG | workspace policy OK, resolved graph OK | 0.33 |
| Package tests | 57 passed, zero failed, ignored or filtered | 17.07 |

The test count includes 1 crash, 1 authentication, 19 daemon, 7 memory,
7 platform, 4 property, 10 store and 8 compile-fail tests. The Python
decision suite also runs inside a single daemon test.

### Measured executable and external process benchmark

The clean source was `a008d422137e077cde1ac6791cd8807721104436` in
`/Users/andyzheng/orca/workspaces/hexagon/w1a-daemon-impl`.
The fresh locked optimized release build took 4.17 seconds. The exact
file was `/Volumes/HexagonBuildCache/cargo-target/release/hex-daemon`.
Check its SHA-256 before using a shared path. A rebuild, copy or subsequent
execution can change launch conditions. The commands at the top include
the exact invocation and before/after checks. The macOS host, 30 fresh
directories, authenticated readiness, 10,000 sequential Pings, nearest
rank and 60-second idle period followed by 480 RSS observations at 250 ms
intervals follow the historical procedure. There was no warmup, cache
reset, post-hoc filtering or memory padding.

| Metric | N | Min | P50 | P95 | P99 | Max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Process to verified readiness, ms | 30 | 6.2977 | 7.1434 | 12.1085 | 480.4278 | 480.4278 |
| Popen, ms | 30 | 0.8867 | 1.1369 | 2.0771 | 2.2314 | 2.2314 |
| Popen return to connect, ms | 30 | 5.2883 | 5.9031 | 9.8175 | 478.3283 | 478.3283 |
| Connect to verified proof, ms | 30 | 0.0784 | 0.0978 | 0.1496 | 0.2140 | 0.2140 |
| Ping, ms | 10000 | 0.0125 | 0.0153 | 0.0203 | 0.0234 | 0.0927 |
| Idle RSS, decimal MB | 480 | 6.6683 | 6.7338 | 6.7338 | 6.7338 | 6.7338 |

SHA-256 before and after the benchmark was identical,
`c30163b1520096d68bb3727932b9dcd0aabf50f040423c66f40a7ccfa3286af3`.
All 30 launches reached authenticated readiness and shut down. The process
benchmark exited **1** after 180.76 seconds. The first launch exceeded
100 ms, the other 29 met the bound, Ping P99 passed and all RSS samples
were below 10 MB. Both the readiness and RSS gates failed independently.
The client and fixture temporary directories were scoped to their runs.
A final process check found no matching test daemon or fixture.

The first sample took 1.958125 ms in Popen, 478.328334 ms from return
to connect and 0.141291 ms for the verified handshake. The middle interval
includes OS startup and daemon initialization. Only the earlier temporary
probes measured main entry. Their results cannot attribute individual
components of this launch. All 30 observations in order, in milliseconds

```text
480.427750 6.810792 6.297709 7.494791 7.082666 6.871875
7.204625 7.114916 7.298250 7.351209 7.143375 7.197833
6.547625 6.784333 7.839542 12.108500 9.646625 7.881333
8.174584 6.971542 6.685292 6.885458 7.366209 7.451291
7.004916 7.209500 7.106000 6.854542 6.825500 8.661416
```

## Follow-up after 604bc19f · cancellation, batch ownership and quotas

The locked release was built from clean commit
`72deb7ea54fe103659aadb9b97e5c7e0e8fb3f34` on `w1a/hex-daemon`, directly
after `604bc19f387a5bfd031b2fd81f26bdfa378d6ecf`. Paths in the review index
are relative to crates/hex-daemon. The procedure at the top still applies.

### Regression index

| Public behavior | Initial failure | Fix and retained evidence |
| --- | --- | --- |
| Revoke after independent cancellation | tests/daemon.rs 1096. After an injected cancellation write failure, another authenticated client cancelled the original attempt and began a new turn. Revoke still returned pending=true | src/store/mod.rs 284 and src/transport/onboarding.rs 243. The writer checks the session, turn, bot, epoch, attempt and backend, both cancelled statuses and the attempt fence in one immediate transaction. Proven cancellation produces no second event. An independent switch, even followed by cancelling the successor, does not prove the old cancellation. The successor accepts a write, and the unproven account stays unavailable. Ordinary Cancel retains its stale check |
| Mixed synchronous and async Delta | tests/daemon.rs 1171 and 1199. With a shared successful commit, the first async acknowledgement contained ordinal 3 instead of 1. A stale rejection also lost the pending ordinals and returned the peer fence | src/transport/mod.rs 240. Only the requested ordinal is removed. Other members retain the fence, result and order in the bounded client queue. The successful case requires exactly one event with both text fragments at seq 2. The interleaved case checks both peer and stale memberships, including two noncontiguous ordinals per fence |
| Same-batch rejection | tests/daemon.rs 1241 adds a deterministic negative control | An isolated SQLite trigger rejects only the joined text. A split would commit the synchronous fragment and fail the test. The synchronous call receives rejection, ordinal 1 remains available through batch_ack, and the next acknowledgement is ordinal 3. Only the marker appears in the event stream |
| Local quota data | tests/store.rs 256 initially failed with E0609 and E0308 against the placeholder provider snapshot | src/telemetry_store.rs 34 and 97. Telemetry::latest returns StoredQuota with account UUID, remaining units, source and the local exact-source flag. The test reopens the ledger, checks two accounts, zero and u32::MAX, all three sources, a later estimate and a missing account. No provider scope or window is fabricated |

The cancellation and batch cases use actual authenticated Unix sockets.
Only synthetic credentials and private test stores are involved. The
fault triggers inject failures. All assertions about cancellation, writes
and acknowledgements observe public responses. The four targeted tests
passed three successive runs in 3.41, 1.79 and 1.70 wall seconds.

```sh
# Use the exported environment from the top of this file.
nice -n 15 cargo test --locked -p hex-daemon --test daemon -- legacy_delta_consumes rejected_mixed_batch rejection_of_a_joined synthetic_keychain --test-threads=6
nice -n 15 cargo test --locked -p hex-daemon --test store -- latest_quota late_usage
```

### Integration with 22863387cb48

Read-only comparison used git show at
`22863387cb48676dfb72b969770d192e5cb274a5`. No combined build, rebase or
merge was performed. During integration keep that revision's entire
`crates/hex-daemon/src/lib.rs` codec module at lines 14–34, including
the imports at 15–17 and the Unsupported response at 27–31. Keep this
branch's external module declarations. The incoming ClientFrame in
`crates/hex-protocol/src/frames.rs` lines 362–382 adds Query, Command,
Subscribe and Unsubscribe. Taking the old Ping-only match wholesale
would be non-exhaustive. The codec block on this branch remains identical
to the original 5b2ada02 block. No additional protocol is implemented.
The new `crates/hex-telemetry/src/quota.rs` lines 64–82 lack provider_id
and remaining_units. The stored projection no longer constructs that type.
The original store::is_authoritative function still reads the authoritative
field common to both versions. StoredQuota only describes a local observation.
It does not grant permission to enforce a provider quota.

### Local gates on 72deb7ea

All checks below exited 0. Wall seconds include lock waits.

| Command | Result | Seconds |
| --- | --- | ---: |
| Targeted cargo fmt check | hex-daemon | 0.10 |
| Standalone rustfmt check | tests/fixture/agent.rs | 0.03 |
| Python benchmark decision tests | 4 passed | 0.11 |
| Workspace check | 8 packages, all targets | 1.55 |
| Workspace Clippy | All targets, warnings denied | 1.41 |
| Workspace Clippy locked | Same with locked resolution | 0.21 |
| Workspace DAG | workspace policy OK, resolved graph OK | 0.38 |
| Package tests | 61 passed, zero failed, ignored or filtered | 16.31 |

Cargo counts 1 crash, 1 auth, 22 daemon, 7 memory, 7 platform, 4 property,
11 store and 8 compile-fail tests. The Python suite also runs inside one
daemon test.

### Release benchmark on 72deb7ea

The workspace was `/Users/andyzheng/orca/workspaces/hexagon/w1a-daemon-impl`.
The fresh release build took 4.50 seconds. The measured binary was
`/Volumes/HexagonBuildCache/cargo-target/release/hex-daemon`. This path
is shared and mutable. Use the commands at the top to check the digest.
The same Mac, environment, empty run directories, authenticated proof
endpoint, nearest-rank calculation and idle sampling procedure were used.
No launch was discarded. The first process took 1.265833 ms in Popen,
462.335792 ms between Popen return and connection, and 0.133875 ms to
verify the server proof. The middle interval includes OS and application
work. This release did not instrument main entry.

| Metric | N | Min | P50 | P95 | P99 | Max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Process to verified readiness, ms | 30 | 6.5988 | 6.9048 | 18.9105 | 463.7355 | 463.7355 |
| Popen, ms | 30 | 0.9608 | 1.1302 | 2.6931 | 5.0474 | 5.0474 |
| Popen return to connect, ms | 30 | 5.4272 | 5.7256 | 15.7545 | 462.3358 | 462.3358 |
| Connect to verified proof, ms | 30 | 0.0772 | 0.0906 | 0.2205 | 2.1192 | 2.1192 |
| Authenticated Ping, ms | 10000 | 0.0116 | 0.0153 | 0.0206 | 0.0254 | 0.1020 |
| Idle RSS, decimal MB | 480 | 6.6355 | 6.6355 | 6.6519 | 6.6519 | 6.6519 |

The SHA-256 before and after measurement was
`e579633bc7fa8a9c6d5591a85803604a9b0a5644ac1fcc63c10270b07a414e3e`.
The benchmark exited **1** in 180.82 seconds. All 30 processes reached
readiness and exited after Shutdown. The first exceeded 100 ms and the
other 29 passed. Ping P99 was below 1 ms. Every RSS sample fell below
10 MB, outside the 10–25 MB range. No padding was added. Temporary
directories were scoped to their runs. The final process check found no
matching daemon or fixture.

External readiness observations in acquisition order, milliseconds

```text
463.735500 6.682667 6.763833 6.893125 6.930292 6.942041
7.013375 6.808541 6.770125 6.889417 6.717041 6.598833
6.754417 6.637000 18.910541 18.141208 15.894750 13.819166
7.995625 7.961458 8.009625 8.167709 7.351250 6.904792
6.752875 6.861416 6.927083 6.832708 7.503750 6.830417
```
