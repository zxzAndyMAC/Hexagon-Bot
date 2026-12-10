# Computer Use native debug worker

The C02 macOS candidate is a pair of Mach-O images. The local worker links the pinned Swift library by its fixed install name. It services private pipes while the main thread runs the AppKit/Core Foundation run loop. The only methods are hello, ping and close. Hello reads the ABI permission and preparation markers, checks the zero operation sentinel and reports the loaded library path. It never passes an action to the native executor.

Build the library using the repository's pinned dependency and verified capture patch (`npm run build:computer-use` in an ordinary development checkout). Build the probe pair into a new directory. For an external-cache or offline build, supply the prepared dylib from that build.

```sh
sh native/computer-use-worker/build-debug.sh /absolute/path/libHexagonComputerUse.dylib /absolute/new-pair
cargo run -p computer-use-worker --example no-input-probe -- /absolute/new-pair HOST_SHA256 LIBRARY_SHA256 </dev/null
cargo test -p computer-use-contract -p computer-use-worker
```

Supply the two SHA-256 values recorded by the trusted builder. The production MCP contract does not accept paths or hashes. The launcher takes a canonical source directory, stages bounded regular files in a new private directory, verifies their hashes and code signatures before spawn, and clears the child's environment. Each launch has its own two anonymous pipes, random 256-bit challenge, PID, sequence and version checks. The fixed peer cannot listen for connections. Liveness and close use bounded frames and deadlines. A failed private exchange invalidates the connection. Close acknowledges, waits for process exit and removes the staged images. The surviving launcher also reaps a crashed or abandoned child. Abrupt loss of the launcher can leave its private image directory for later artifact recovery.

The debug pair uses the linker's local signature. TCC may attribute the request to the launching application. Record the actual requesting and responsible identities for each deployment; permission bits only describe nonprompting checks at that instant. This worker provides no controller, grant issuance, desktop input, screenshots, app discovery or public lifecycle route.

The Rust crate's `Lane<B>` owns one `ActionAbi` backend. Start reserves an operation-local handle. Cancel retains the handle and lane until poll consumes and frees the terminal buffer. A zero start is a pre-dispatch refusal. Missing, incompatible or ambiguous evidence after submission retires the lane with an unknown outcome. Recovery requires the runtime to establish a fresh worker, authority and observation. The synthetic ABI tests reuse C01 request fixtures; platform execution and authorization remain later stages.

To exercise a stalled main thread and a failed cleanup receipt on macOS, run `python3 native/computer-use-worker/tests/host.py /path/to/no-input-probe /absolute/new-pair HOST_SHA256 LIBRARY_SHA256` as the normal developer account. This builds a test-only peer with a synthetic ABI, then runs the verified candidate for the cleanup check. Both use disposable private test directories.
