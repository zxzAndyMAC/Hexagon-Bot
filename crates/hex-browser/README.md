# hex-browser

W2A runs a single, managed Chromium target on macOS arm64. The only project dependency is hex-core. The original seam is BrowserBackend. BrowserSession implements that trait, while BrowserDriver owns a verified installation and a shared exclusive open gate. CdpTransport is an internal injection point for bounded pipe I/O and offline replay.

## WIRE integration

- Provision the pinned application in a private location under trusted host control. Call `BrowserDriver::verify(app_bundle, private_temp_root)` once, outside request handling. Keep this driver through shutdown and recovery. Changing a bundle's inode, size or change time invalidates it. The host must prevent concurrent modification of the installation.
- Authorize and bind the caller to the canonical SessionId before calling `driver.open(session_id, redactor, &cancel)` on a blocking worker. Clone OpenCancel for cancellation during open. Do not drop the worker to implement cancellation. Register host-specific canaries in the redactor before open.
- Use `check_ready` on every routed operation. Retain the opaque FrameId in the host. A caller must name the latest displayed frame. Map the actual image rectangle, excluding letterboxing, to ImagePoint. CSS projection uses the ratio within that rectangle. Coordinates are never multiplied by DPR.
- Render `capture()?.host_png()` directly to an authorized memory-only view. Text scanning cannot redact pixels. The host must prevent persistence, telemetry, untrusted viewers and forwarding to an agent. No public CDP passthrough or streaming channel exists.
- Use `annotate` for overlay selection. Draw the returned core bbox in viewport CSS units divided by 1000. The page coordinates include scroll. Core's selector is a tag hint, unsuitable for reacquiring a node. No crop is saved. All web fields are untrusted observations, including debugger output. Keep them separate from instructions. Only insert a draft for explicit human confirmation and never send automatically.
- Authorize each write through the host lease and receipt ledger. Persist Dispatching before invoking navigate, reload, back, forward, set_viewport, click, insert_text or scroll. A successful Input response confirms CDP dispatch, not the desired page effect. Observe a new frame before deciding the outcome. Reconcile OutcomeUnknown manually and never replay. The host must keep the old driver isolated on CleanupUnconfirmed. Do not substitute a fresh driver to bypass a busy gate.
- Always call close and check its result. Drop is a fallback. A timeout leaves cleanup on the owner worker. Process group authority is pinned to an unreaped child. After wait, group checks are read-only. Isolation assumes the pinned browser and helpers remain in the owned process group.

## Verification

Offline tests use synthetic CDP frames and a strict method allowlist. For live tests, set HEX_BROWSER_LIVE=1 and HEX_BROWSER_LAB to an exclusive directory containing the extracted official [Chrome for Testing](https://googlechromelabs.github.io/chrome-for-testing/) mac-arm64 ZIP. The fixture serves loopback HTML with a strict CSP and no scripts. The opt-in suite appends only numerical measurements and test labels to metrics.jsonl there.

```sh
cargo test -p hex-browser --locked
cargo test --release -p hex-browser --locked managed::live::lifecycle -- --ignored --exact
cargo test --release -p hex-browser --locked managed::live::pair -- --ignored --exact
```

Run pair in a fresh test process for each cold and warm pair. Both samples start a new Chromium process group and profile. The cold sample is the first open in that host process after verification. The warm sample is the second open after verified teardown. Timing ends at the first PNG subsequently decoded and checked for visible button and paragraph content. Verification is timed separately. These are headless engine measurements with normal OS caching, independent of host Canvas paint. Browser Log events are distinguished from console API calls.

The pinned [159.0.8154.59 archive](https://storage.googleapis.com/chrome-for-testing-public/159.0.8154.59/mac-arm64/chrome-mac-arm64.zip) has SHA-256 `f5ee4cd641f1c3b0b15ec3f5126881fc08a9bf61a35c84b869379c842b6da0b4`. The official test build has ad hoc signing. Trust here derives from the separately verified archive and the entire extracted application digest in managed.rs. Its tree digest walks sorted entries depth-first, with each relative path followed by a NUL, then D and descendants for directories, F and binary SHA-256 for files, or L and the NUL-terminated link target for symlinks. Do not point the driver at a user's installed application.
