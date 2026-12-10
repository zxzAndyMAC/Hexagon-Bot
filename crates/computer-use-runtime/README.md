# Computer Use stdio façade

Start the standalone server with `cargo run --locked -p computer-use-runtime --bin computer-use-mcp`. It speaks the C01 newline-delimited JSON-RPC protocol. A client initializes, sends `notifications/initialized`, and discovers the ten tools with `tools/list`. The executable has no configured authority or backend. Starting a session returns `needs_user` and computer actions return `unsupported`.

On Unix a trusted local embedder can serve two one-way pipes using `facade::serve_session`, its supervised `Session`, private `Host`, and `HostEvents`. The host selects the owner and target before opening the connection. It receives the bound controller and pending decision privately. The host can submit an existing owner decision and mark the binding ready through the runtime. Only the host can take over or attach a restored carrier.

1. Call `computer_session_start` with `{"protocol_version":1}`. Use the returned public session ID on this connection.
2. Request a screenshot through `computer`. If approval is needed, query the returned ID through `computer_app_approval` and wait for the host. A successful observation returns a PNG image block, an observation ID and target generation.
3. Submit one v1 mutation using that observation. Poll `computer_session_status` while the operation is in progress. A confirmed effect requires a verified postcondition. An unknown result requires a fresh observation.
4. Pause, cancel, revoke, or end using the corresponding advertised tool. During drain the runtime fences new actions. A replaced connection cannot resume the new binding.

Every frame includes its terminating LF in the size limit (64 KiB request, 2 MiB response). Use a fresh JSON-RPC ID for each request. The server remembers at most 4,096 IDs per connection and closes on exhaustion. The supervised carrier accepts eight queued frames while a call is active. Exceeding this limit closes the carrier and fences dispatch so queued work cannot starve a stop request. The supplied `computer_use_contract::client::Client::computer` preserves mutation uncertainty on a missing, malformed, or uncorrelated response. A broken connection requires the host to resolve the previous session.

The executable integration fixture is confined to the `stdio_facade` test target. It uses generated pixels and a local synthetic adapter.
