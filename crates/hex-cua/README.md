# hex-cua

This L1 adapter controls only fixtures that it launches. It has no attach-by-PID,
bundle-name, arbitrary executable, screenshot, event injection or foreground path.
The only internal dependency is hex-core. On macOS, build.rs compiles a small
Swift program with the SDK and embeds it in the Rust artifact. No desktop or TCC
query runs at build time or in the default tests.

## Authority and evidence

Use Controller::default() and acquire_macos with ControlledApp::AppKit or
ControlledApp::SwiftUi. RunKey identifies the daemon run and grants no OS
authority. The native adapter extracts its embedded image into a private directory,
launches a controller with private pipes and a cleared environment, and starts a
second copy as a nonactivating host. Only that direct child can supply the
per-launch random panel and control IDs, PID, window number and business state.
The controller checks the live Process, sole panel, owner PID, window relationship,
identifier and retained AX handles. The host checks the parent, frame, screen
exclusion, key state, event exclusion and activation policy. The local installation,
build inputs, temporary directory's owning account and daemon are trusted.

Controller::acquire is a trusted injection seam. Its snapshots are marked
Source::Injected even if the adapter reports an owned identity. It cannot access
the native pipes. Never use an injected result as native acceptance evidence.
The original CuaBackend::check_ready tests session admission only.

| Owned host | Control | Action | Required observable effect |
| --- | --- | --- | --- |
| AppKit | AXButton | AXPress | host counter increases by exactly one |
| AppKit | AXTextField | AXValue setter | host UTF-8 equality changes from false to true |
| SwiftUI with FixtureStyle | AXButton / HexSwiftActionButton | AXPress | host counter increases by exactly one |

AppKit publishes application-defined HexActionButton and HexPlainText subroles.
The SwiftUI case covers only the owned Button with FixtureStyle. Its
PrimitiveButtonStyle mounts an NSViewRepresentable whose PressSurface is a
custom NSView accessibility element with subrole HexSwiftActionButton.
AXPress calls accessibilityPerformPress, which invokes SwiftUI's
[configuration.trigger()](https://developer.apple.com/documentation/swiftui/primitivebuttonstyleconfiguration/trigger()).
Only the Button action updates the separately inspected model. PressSurface has
no NSButton, target/action or counter access. The host reads the mounted
view's role, subrole and ID back on every state response. The external client
must independently see matching AX attributes. Missing, generic, cross-host
or unknown subroles deny, including unqualified stock SwiftUI buttons.
Neither representation overrides focus.
The system focus check uses opaque AX references and PID equality only. No
attributes of a user's focused control are inspected. Foreground, focus and cursor
are sampled at boundaries. Transient changes between samples can escape detection.
No fine-focus or general background qualification follows from these samples.
CapabilityGate::EXCLUSIVE lists seven independent pending macOS checks.

Actions take a single-line value of 1–512 UTF-8 bytes for a plain field only.
SecretRedactor checks input and rendered diagnostics. The producer must classify
content and register local canaries before submission. Only approved synthetic
values may enter this fixture. The private pipe carries that approved write and
equality query. The current value never leaves the host. Do not export Action,
Observation, platform errors, pipes, cursor positions or raw focus handles.
Only closed outcomes and redactor-approved diagnostics belong in a transcript.

## Daemon integration

1. Authenticate the local user, authorize the application and requested action,
   check the desktop shortcut readiness barrier, and persist the action slot before
   submitting. Hold the unique guard in the run owner. Revoke via stop_generation
   on a session-specific change or loss of authorization. Check instance epoch
   and generation on delayed callbacks. Reserve emergency_stop for a fresh global
   request. No concurrent action backlog exists.
2. Subscribe before startup. The first event is an atomic snapshot, followed by
   FIFO changes on a dedicated thread. Return false to unsubscribe. The daemon
   supplies its own instance_epoch and joins RunKey to host, target and timestamps
   in CuaGlobalSnapshot. Never expose a fixture as a user's real application.
   Count Running, Draining and Quarantined as occupied. Only Idle and Stopped are
   vacant. Quarantined remains latched even after a late completion.
3. Map StopTicket.accepted immediately to CuaEmergencyStopAck. Map affected,
   session/run IDs, outcome and frozen_within to checked wire integers. Wait on
   a separate lane for terminal confirmation or consume the subscription.
   Draining means revoked with cleanup outstanding. Stopped requires returned
   platform work and confirmed cleanup within two seconds. Quarantined means
   exit or cleanup is unconfirmed. Rejected affects zero. A wait timeout supplies
   no confirmation. Project draining/quarantine as paused with cleanup unknown,
   stopped as aborted with cleanup confirmed. Retain the actual current state on
   rejection. Global scope also requires the daemon to revoke browser writes and
   aggregate their acknowledgements independently.
4. The same mutex linearizes dispatch reservations and revocation.
   dispatch_pending means a native write may have been delivered. A matching
   private-pipe sent receipt sets issued. Only a sequenced unsent proof before
   an AX call, received while still live, can release the reservation as Rejected.
   A lost or malformed reply, AX error after issue, drift, takeover or failed
   confirmation yields OutcomeUnknown. Late proofs never retract that result.
   Never retry or compensate automatically. Persist the corresponding hex-core
   ActionState against a stable ActionKey and require reconciliation. This process
   remembers issued ActionIds across generations. The daemon owns durable deduplication
   across IDs, restarts and processes. It must enforce one local owner and verify
   prior controller/child exit before any cross-process handoff or quarantine recovery.
5. AX messaging uses 250 ms. Initial observation, revalidation plus action, and
   post-observation each have a one-second budget. A watchdog revokes timed-out
   work and starts a two-second drain. No platform call or callback holds the
   admission mutex. Keep the process alive through cleanup even after guard Drop.
   The reader and pipe are created before launch. After launch, cleanup requires
   explicit host closure, controller success, clean pipe EOF and private directory
   removal. Missing proof latches quarantine. AX cannotComplete denotes messaging
   failure. Timeout requires a measured deadline or an expired wait.

## Verification

Run `cargo test -p hex-cua --locked` offline. The compiled Swift contract
test exits before creating an AX client or NSApplication. Synthetic pipe tests
have no desktop access. They do not qualify real AX behavior.

For an independently authorized real pass, set HEX_CUA_FIXTURE_DIR to a
private directory on the designated external volume. Choose one mode per
authorized window. Strict acceptance requires three Verified results,
two dispatches on AppKit and one on SwiftUI, a unit increase for each button,
the text equality transition, zero forbidden dispatches, complete stable
samples and confirmed cleanup.

```sh
HEX_CUA_NATIVE=owned-offscreen-strict nice -n 15 cargo test -p hex-cua --locked \
  macos::tests::real_macos_strict -- --ignored --exact --nocapture --test-threads=1
```

For diagnostic observation only, the separate mode `owned-offscreen-probe`
and test `macos::tests::real_macos_probe` can pass on safe refusal.
Both stop at the first failed positive-path attempt. Do not switch modes,
retry automatically or change permissions. The first preflight emits ordered
stage codes, AX error categories and microseconds, without PID, coordinate,
element or application data. Incomplete samples cannot establish stability.
