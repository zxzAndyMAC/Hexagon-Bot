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
   A Ping bypasses the 50 ms delta timer. Up to 16 fences have independent
   queues per connection, each with a 16 KiB text limit. Other commands
   flush pending batches first. On EOF only complete frames are committed.
   The private `Batch` reply includes the fence, the accepted or rejected
   Delta ordinals and an optional committed sequence number. Count Deltas
   starting at 1 on each authenticated connection. Up to 256 ordinals
   belong to one batch. Use `submit_delta` and `batch_ack` to match
   interleaved acknowledgements, including immediate overflow rejections.
   The Rust client queues up to 256 unrelated replies while waiting for
   Pong or synchronous requests. Drain regularly. The single-stream
   helpers `delta` and `batch` remain available. Reuse the connection.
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
  synchronous commits. Session, bot, group, turn, attempt, backend, action
  and request identities have distinct UUIDv7 types. They validate the
  version and RFC variant at JSON and SQL boundaries. Integer rowids only
  support internal ordering and FTS. Each session has its own indexed,
  immutable, consecutive event history. A group has independent live turn
  slots per bot. Changing one slot leaves a peer's generation intact.
- A successful switch returns a committed fence. The same immediate
  transaction checks the full previous identity, increments the epoch, fences
  the old attempt, freezes the structural capsule and writes the next
  attempt and event. No OS work runs in the transaction. Exhaustion commits
  a terminal event and frees the slot. The runtime stops a live predecessor
  after commit and requires group cleanup before spawning the successor.
  For a managed switch, the new attempt starts in `sync_pending`.
  The same transaction records a cleanup barrier for this session and bot.
  `CleanupPending` keeps the successor blocked while the former group
  cannot be confirmed absent, including after disconnect or database
  reopen. A saved PGID is used only to test existence. It can never
  authorize sending a signal. Reuse may delay the next start.
  `Suspended` returns the committed fence if launch or import fails.
  A pending attempt refuses new writes and actions. Retry with `Start`
  or cancel it. `Running` checks registration on this connection.
- `Resume` offers a native ID only at the selected bot's exact current
  cursor. A fresh process must establish its own context even when
  reconnecting at the same generation and cursor. Before launch the
  daemon removes the previous binding, blocks writes and builds an
  import copy of the frozen capsule with all committed receipts for
  this turn. Effects can have completed without new canonical messages.
  With history, receipts or a handoff, the ACP driver must advertise
  `result.capabilities.experimental.hexagonRestore` during initialization.
  The host sends a side-effect-free `_hexagon/restore` request with a
  new native ID, frozen capsule when rebuilding, and only the bot's visible
  messages. The host rejects more than 256 messages, over 60,000 bytes of
  text or an encoded request over 65,535 bytes. There is no silent truncation.
  The agent must affirm application and echo the attempt, watermark and
  SHA-256 of the serialized payload. The writer checks the fence and cursor
  again before recording sync. Client-supplied `Synced` is rejected.
  This extension was exercised with an offline adapter. No commercial
  agent compatibility or prompt execution is assumed.
- Persist `intent` **before** external dispatch and commit a digest receipt
  before acknowledging completion. A write with no receipt is conservatively
  unknown across cancellation and restart. Only the matching attempt can
  reconcile it. Action IDs stay stable within a turn. Late accounting uses
  a different key including the attempt, request, accounting domain and
  sample ID. Usage is incremental. Quota observations have no authority
  unless their source is exact.
- SQLite is the memory authority. `memory.md` is a read-only projection for
  humans. The daemon revalidates visible historical content on startup,
  updates and undo before publishing Markdown or rebuilding FTS. It skips
  writing an absent, empty projection or replacing an identical private copy.
  Edits to the generated file are not imported. A crash between rename and SQL commit
  is repaired at reopen. One visibility predicate excludes both superseded
  and tombstoned records. Undo is allowed for elapsed milliseconds in
  `[0,5000)`. A clock rollback fails closed. Deletion hides content and
  does not promise forensic erasure of historical database pages.
  Workspace entries stay with their directory or repository across restarts.
  There is no automated promotion. A local global preference requires a
  separate explicit `UserPreference` save. No cross-domain supersession
  is permitted. The combined Markdown export is for the local user only.
  Retrieval uses the scoped database view, never the whole export.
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
Inspection includes `observedAt` in Unix milliseconds, a reason and ordered
candidate source categories aligned with the pins. Signature verification
checks integrity. The publisher remains unverified. ACP initialization
establishes a protocol version only. Both `publisherVerified` and
`targetReady` remain false. No provider target session or prompt is
implemented. CLI-only vendors without an ACP adapter are refused.

A normal agent runs with **local user privileges**. Working directory,
bounded pipes, environment filtering and a process group are not a sandbox.
Restricted mode is refused. `RunRef` retains the unreaped leader through
the TERM grace period so the group number cannot be recycled before the
second identity check. `RunRef::cancel` addresses only a protocol request.
It reports unsupported while no vendor cancellation path exists. It sends
no signal. `RunRef::stop` drains briefly, closes stdin and terminates the
owned group. The daemon's turn-level `Cancel` cancels the durable turn and
stops its live process. `Stopped` exposes `protocolCancel`, observed `eof`,
`leaderExit`, `groupCleanup`, overall `cleanup` and `reason` separately.
Only the owned PGID can be confirmed. Overall cleanup stays unknown for an ordinary CLI, or partial
for a guide or known incomplete group. Detached descendants and shared
services are outside the PGID proof. ACP uses separate pipes, bounded frames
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
`guide_read_min` collects split bytes for one bounded read. Only a poll
timeout is pending. EOF, descriptor errors and denied access remain
distinct. After `CloseGuide` returns `Ok`, the owning client can fetch
its termination result once with `GuideReport`.
The secret adapter explicitly selects Data Protection Keychain and
disables synchronisation. Missing entitlement or Keychain failure is
terminal for that operation. `SaveSecret` takes a separate binary frame.
A session can opt in to `StartWithCredential` only for its own bound
agent. A one-use grant is consumed after a fresh authorization check.
Only use this mode with an adapter that accepts credentials on inherited
FD 3. The anonymous pipe is separate from argv, environment and ACP.
`RunCapabilities` reports the observed protocol, privilege mode and pipe
selection. Authentication remains unknown without independent evidence.
`Revoke` immediately invalidates the handle, then reports cancellation
and stop per consumer, protected deletion and outstanding work separately.
`DeleteSecret` retains its simple success reply, with the detailed report
on incomplete cleanup. A pending account rejects use and replacement.
Retry through the same connection or explicitly rebind the same pin after
disconnect. The pending record is held by the daemon in memory. Recovery
of this queue across daemon process loss is unsupported. A disconnected
live handle confers no read rights and its Keychain item is not automatically
erased. Only synthetic adapters are exercised in tests.

See [verification evidence](VERIFICATION.md) for commands and measurement limits.
