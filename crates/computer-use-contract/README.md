# Computer Use contract v1

Build the local server and run its protocol client from the workspace root.

```sh
cargo build -p computer-use-contract --bin computer-use-contract
cargo run -p computer-use-contract --example contract-client -- "${CARGO_TARGET_DIR:-target}/debug/computer-use-contract"
cargo test -p computer-use-contract
```

The server reads stdin until EOF and writes JSON-RPC responses to stdout. An MCP client starts the binary directly, sends `initialize`, accepts MCP revision `2025-11-25`, sends `notifications/initialized`, then calls `tools/list`. The single tool descriptor, including its input and output schemas, is frozen in [computer.v1.json](schema/computer.v1.json). Applications send `protocol_version: 1` on each call. Change the application version and compatibility fixtures together when changing the public contract.

## Requests and authority

Coordinates are pixels of the returned observation, with the origin at its upper left. Drag points follow path order, scroll deltas are signed pixels, keys are a bounded chord of uppercase names, and wait uses milliseconds. A click without a button requests the left button. The schema defines the per-action limits. The runtime must validate actual image bounds, key support, target identity, capabilities and human approvals at dispatch.

| Public field | Meaning |
| --- | --- |
| session_id | Public session reference. The trusted host binds the connection to its current owner and controller. |
| observation_id, target_generation | The observation and target generation on which a mutation is based. Both are required together for mutations. A runtime must consume the receipt and reject reuse or stale geometry. |
| controller_id | Result-only public reference to the controller bound by the host. |
| approval_id | Result-only reference to a particular pending approval. Only an authenticated host can submit an effective decision. |
| protocol_version | Application schema revision, independent of the MCP revision and native ABI. |

The standalone binary has no runtime. Every schema-valid action, including screenshot and wait, returns `failed / unsupported / not_executed`. Unsupported tools, malformed arguments, unknown actions and extra authority fields are RPC errors. Lifecycle and approval tools enter through later tickets. C05 can construct one `Computer` per connection and pass it to `serve`; the production binary constructs only `NoRuntime`.

## Results

`structuredContent` holds bounded metadata matching the output schema. The first text block mirrors this metadata for text clients. An optional second block carries a base64 PNG as MCP `image` content. The PNG must match the target dimensions and carry one decodable frame, at most 1 MiB compressed and 16 MiB decoded. Every completed screenshot carries its image, observation ID and target generation. The standalone refusal carries no image. Reusable [request](tests/fixtures/requests.v1.json) and [result](tests/fixtures/results.v1.json) fixtures include the complete action and state sets. The [1×1 PNG](tests/fixtures/pixel.png) is a generated RGBA pixel.

| Status | Dispatch evidence | Client action |
| --- | --- | --- |
| completed | Confirmed result | Use the returned observation when present. |
| in_progress | Dispatched, still pending | Poll. |
| needs_user, paused | Current request has not executed | Wait for the user. |
| cancelled | Cancelled before dispatch | Observe again. |
| failed | Refused before dispatch | Inspect the code. Permission denial and stale observations require a fresh observation. |
| unknown | Possibly dispatched, effect unconfirmed | Observe again. Never replay automatically. |

Lost confirmation after dispatch, including crash, cancellation, disconnect and takeover, preserves uncertainty. A client that loses the pipe after sending a mutation also lacks confirmation. Public IDs and a new connection cannot make retry safe. A malformed handler receipt is conservatively projected to unknown, with its payload discarded.

## Transport limits and recovery

Frames are LF-delimited UTF-8 JSON objects. Request frames are at most 65,536 bytes and response frames at most 2 MiB, **including LF**. A complete malformed line returns JSON-RPC parse error -32700 with null ID; the next frame can proceed. A nonempty partial line at EOF or a line reaching the limit without LF returns a framing error and terminates the pipe. Empty EOF closes normally. A JSON-RPC batch is rejected.

A request ID is a UTF-8 string of 1–128 bytes or a JSON integer in the exactly representable range ±(2⁵³−1). Numbers and strings have distinct identities. IDs of admitted request envelopes are reserved before routing, including calls that subsequently fail method, phase or argument checks. Reuse receives -32600 without invoking the handler. The first fresh ID after 4096 distinct IDs returns -32000 and closes the connection. IDs stay reserved until close. Notifications receive no reply and cannot call a tool. The serial test client correlates responses by ID and invalidates its connection on loss or malformed responses.
