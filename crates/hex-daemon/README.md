# hex-daemon · W1A macOS

This crate owns the local process, stores and host privileges. The baseline
`hex-protocol` exports Ping/Pong v1. No changes to that crate are needed.
`transport::Request` and `Reply` are private-to-daemon integration commands,
not an extension of the exported TypeScript contract. See
[process tests](tests/daemon.rs) and the [standalone client](benches/daemon.py).

## Attaching a trusted local shell

1. Start `hex-daemon <run-dir>` with a short absolute path, a trusted working
   directory, and a private stdin pipe. Write exactly 32 fresh CSPRNG bytes
   through that pipe and close it. Keep the key and child handle in the parent.
   No key file, environment variable, PID discovery or static default is used.
   To reconnect to this process the parent needs its original in-memory key.
2. The server creates a 0700 directory or validates the owner and existing
   permissions. An exclusive file lock protects stale socket recovery.
   Connect to `daemon.sock` (0600) in that directory. Each end checks the
   effective UID with `getpeereid`. Sharing a UID alone does not authenticate
   the application.
3. Before framing, read 32 random bytes N. Send the 32 raw bytes of
   `HMAC-SHA256(K, N)` followed by 32 fresh random bytes C. Verify the
   server's 32-byte `HMAC-SHA256(K, b"ready" || C || N)` in constant time.
   There are no length words, separators or text encodings in this handshake.
   The challenge is single-use. A bad handshake closes the connection.
4. Each subsequent frame has a four-byte unsigned **big-endian** length and
   1–65536 bytes of UTF-8 JSON, except for dedicated binary secret and PTY
   transfers. Send `{"type":"ping","seq":71}` and expect
   `{"type":"pong","seq":71,"protocol_version":1,"host":{"kind":"local_host"}}`.
   The sequence here is a u32 echo, independent of the conversation cursor.
   A Ping bypasses the 50 ms delta timer. Read the batch reply before
   issuing another synchronous command. Reuse the connection.
5. The local control command `"Shutdown"` returns `"Ok"`, tears down client
   workers and removes the socket. Wait for the child to exit. Unexpected
   process death can leave the socket for the next lock owner. Reconnecting
   creates a new subject and requires new grants and executable bindings.

Invalid sizes close the connection. Unknown requests such as Subscribe or
EmergencyStopCua return `"Rejected"`. There is no active cloud transport,
stream subscription, PID response or CUA controller. `PairedRelay` reserves
a transport boundary. The remote session has only Ping rights.
`Since(session, seq)` is an exclusive cursor over one session. Read pages
until empty and advance to the last received seq. Pages fit both the 256
event limit and the encoded frame budget.

## Durable boundaries

- One bounded actor owns each SQLite WAL connection. The main and telemetry
  files have different SQLite application IDs, independent queues and FULL
  synchronous commits. Domain IDs are UUIDv7 blobs. Integer rowids only
  support internal ordering and FTS. Each session has its own indexed,
  immutable, consecutive event history. A group has independent live turn
  slots per bot. Changing one slot leaves a peer's generation intact.
- A successful switch returns a committed fence. The same immediate
  transaction checks the full previous identity, increments the epoch, fences
  the old attempt, freezes the structural capsule and writes the next
  attempt and event. No OS work runs in the transaction. Exhaustion commits
  a terminal event and frees the slot. The runtime stops a live predecessor
  after commit and tries the explicitly bound successor. `Started` reports
  the durable generation. Use `Running` to check the connection's managed
  run registration. Failed initialization never rolls back a committed switch.
- `Resume` offers a native ID only at the exact current cursor. Otherwise
  the host gets a gap cursor and, on handoff, the frozen capsule. The
  adapter should acknowledge the rebuilt head with `Synced` only after
  applying it. The ACP host performs initialization only. No synthetic
  vendor-specific prompt, native session or model output is generated.
- Persist `intent` **before** external dispatch and commit a digest receipt
  before acknowledging completion. A write with no receipt is conservatively
  unknown across cancellation and restart. Only the matching attempt can
  reconcile it. Action IDs stay stable within a turn. Late accounting uses
  a different key including the attempt, request, accounting domain and
  sample ID. Usage is incremental. Quota observations have no authority
  unless their source is exact.
- SQLite is the memory authority. `memory.md` is a read-only projection for
  humans, regenerated atomically on changes and at startup. Edits to that
  generated file are not imported. A crash between rename and SQL commit
  is repaired at reopen. One visibility predicate excludes both superseded
  and tombstoned records. Undo is allowed for elapsed milliseconds in
  `[0,5000)`. A clock rollback fails closed. Deletion hides content and
  does not promise forensic erasure of historical database pages.
- The redactor rejects the whole proposed memory before enqueueing it.
  It deliberately accepts false positives. It detects credential markers,
  suspicious opaque strings and control characters. It cannot prove
  arbitrary prose is secret-free. PTY, raw agent frames, URLs, environment
  and credentials do not belong in canonical message payloads.

## Platform trust

Discovery examines executable metadata and checks code signatures without
running the candidate or sourcing shell startup files. Select a returned
pin explicitly. The reference is tied to path, device/inode, contents,
profile, adapter and agent. Inspection leaves auth and protocol unknown.
A signature check alone is not a statement of vendor provenance.

A normal agent runs with **local user privileges**. Working directory,
bounded pipes, environment filtering and a process group are not a sandbox.
Restricted mode is refused. `RunRef` retains the unreaped leader through
the TERM grace period so the group number cannot be recycled before the
second identity check. Confirmation covers the owned PGID. Detached
descendants and shared services are outside that proof. Guide cleanup
conservatively reports partial. ACP uses separate pipes, bounded frames
and matching request IDs. No automatic CLI fallback occurs.

Only a trusted launcher can additionally supply the three positional
arguments `<staged-codex-binary> <version> <sha256-hex>` from an official
offline release catalog. The installed destination is a previously
existing private user's `~/.local/bin` directory. Only the Codex recipe is
enabled. No automatic downloads, shell pipelines, overwrite or elevation.
The client must request a preview and confirm its single-use ID. The host
checks the pinned digest and Apple-anchored signature again on a private
copy before publishing it with a non-overwriting hard link. Login uses
a separate temporary PTY with fixed per-agent arguments. Use the client's
guide methods for human interaction. No terminal history is stored.
The secret adapter explicitly selects Data Protection Keychain and
disables synchronisation. Missing entitlement or Keychain failure is
terminal for that operation. Only synthetic adapters are exercised in tests.

See [verification evidence](VERIFICATION.md) for commands and measurement limits.
