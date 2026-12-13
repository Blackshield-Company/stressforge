# MCP proxy support matrix

This matrix describes only the experimental local NDJSON stdio proxy. It is a scope statement, not a claim of formal MCP conformance. Integration tests use the checked-in local fixture.

| Area | Status | Exact behavior and boundary |
| --- | --- | --- |
| Stdio transport | Supported | A downstream subprocess with newline-delimited JSON messages on stdin/stdout. |
| JSON-RPC framing | Supported | One UTF-8 JSON value per line, with configurable line-size bounds. CRLF input is accepted. |
| Request IDs | Supported | Numeric and string IDs are correlated independently. Duplicate in-flight IDs are rejected. |
| Concurrent requests | Supported | Multiple requests can be in flight. Responses are forwarded by ID in observed completion order, not request order. |
| Response ordering | Supported with limits | Concurrent ordering is scheduling-dependent. Capture preserves observed order; byte-identical captures are asserted only for sequential runs. |
| Notifications | Supported | Notifications are passed through without manufacturing a response. |
| Cancellation | Partial | `notifications/cancelled` is forwarded and its request ID is removed from pending-request shutdown tracking. The proxy does not suppress a late downstream response or guarantee that downstream execution stops; the checked-in fixture chooses to suppress cancelled delayed calls. Broader cancellation semantics are not implemented. |
| Initialization | Partial | `initialize` and the initialized notification pass through. Version negotiation and capability validation are not implemented. |
| Tool listing and calls | Supported for the fixture | `tools/list`, `tools/call`, and downstream server requests pass through. Arbitrary tool schemas are not validated. |
| MCP schema validation | Not supported | The proxy does not validate complete MCP message, tool, content, or capability schemas. |
| Fault injection | Partial | One selected `http_429` or `disconnect_after_commit` fault is supported by the documented scenario shape. Scripted-runtime latency/timeout schedules are not MCP faults. |
| Capture v1 | Supported | Ordered redacted events use `stressforge-mcp-capture/v1`; no timestamps are added. |
| Capture v2 | Supported, opt in | `--raw-capture` adds bounded metadata for malformed downstream bytes, never raw malformed payload bytes. |
| Redaction | Partial | Recursive exact normalized-key redaction covers the documented credential names. It is not general secret or personal-data detection; review captures before sharing. |
| Bounds and shutdown | Supported | Line, capture-event, capture-byte, writer-queue, enqueue/write, shutdown-grace, and downstream-reap limits are enforced. |
| Content-Length framing | Not supported | LSP-style headers are rejected rather than auto-detected. |
| Streamable HTTP and other network transports | Not supported | The proxy does not listen on a socket or provide HTTP transport. |
| Generic replay | Not supported | Captures are evidence, not a general replay engine or initial-state restoration mechanism. |
| Persistent fixture state | Not supported | Fixture state lives for one downstream process. |
| Live-model evaluation | Not supported | Tests and examples make no model or network calls. |
