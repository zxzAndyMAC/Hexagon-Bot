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
| SwiftUI | AXButton | AXPress | host counter increases by exactly one |

AppKit publishes application-defined HexActionButton and HexPlainText subroles.
SwiftUI supplies its own attributes and may lack the required button subrole.
Unknown or missing subroles always deny. No focused flag or action is synthesized.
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
4. The same mutex linearizes Dispatch::issue and revocation. After issue, an AX
   error, lost reply, drift, takeover or failed confirmation yields OutcomeUnknown.
   Never retry or compensate automatically. Persist the corresponding hex-core
   ActionState against a stable ActionKey and require reconciliation. This process
   remembers issued ActionIds across generations. The daemon owns durable deduplication
   across IDs, restarts and processes. It must enforce one local owner and verify
   prior controller/child exit before any cross-process handoff or quarantine recovery.
5. AX messaging uses 250 ms. Initial observation, revalidation plus action, and
   post-observation each have a one-second budget. A watchdog revokes timed-out
   work and starts a two-second drain. No platform call or callback holds the
   admission mutex. Keep the process alive through cleanup even after guard Drop.

## Verification

Run `cargo test -p hex-cua --locked` offline. The explicit macOS probe requires
an existing private fixture directory on the designated external volume, with
the project build environment configured. Set HEX_CUA_FIXTURE_DIR to that
directory, then run the following only during an authorized window.

```sh
HEX_CUA_NATIVE=owned-offscreen-only nice -n 15 cargo test -p hex-cua --locked \
  macos::tests::real_macos -- --ignored --exact --nocapture --test-threads=1
```

A passing probe can mean safe refusal. Inspect the per-action results, dispatched
count, completed samples and terminal state. The probe stops on the first failed
positive-path attempt. Do not retry automatically or change permissions.
