# Experimental MCP stdio proxy

Stressforge's `mcp-proxy` is a **small protocol vertical slice**, not a complete MCP implementation. It launches one downstream MCP server as a child process, exchanges newline-delimited JSON-RPC 2.0 over stdin/stdout, captures redacted copies of traffic, and can inject one selected tool-call fault. It exists to establish the future OpenShield consumption boundary; no OpenShield code is included or modified here.

## Run the local fixture

Build once, then invoke the downstream executable and each argument directly after `--`:

```sh
cargo build
target/debug/stressforge mcp-proxy \
  --scenario fixtures/mcp/passthrough.json \
  --capture artifacts/mcp/baseline.capture.json \
  -- target/debug/stressforge mcp-fixture \
  < fixtures/mcp/baseline.ndjson
```

`mcp-fixture` is a hidden development subcommand. It implements `initialize`, `tools/list`, `notifications/initialized`, `notifications/cancelled`, an in-memory `charge`/`lookup` tool pair, and fixture-specific notification/echo methods used by the integration tests. Charge commits precede its normal tool response. A repeated charge with the same operation ID returns the existing payment; a different operation ID creates another payment. State disappears when the fixture exits. No external service, network, or model is involved.

The command does not invoke a shell. Arguments containing spaces remain single argument values. Replace the executable and arguments after `--` to proxy another NDJSON-compatible server.

## Architecture and concurrency

The proxy has three active parts:

1. A client-input thread reads newline-delimited UTF-8 JSON values from the proxy's stdin.
2. A downstream-output thread reads the child's stdout with the same framing.
3. The main event loop owns downstream stdin, client stdout, scenario state, response-correlation maps, and ordered capture events.

Both directions are active independently. A notification is written downstream without waiting for a response, so `notifications/cancelled` can overtake an in-flight `tools/call`. Downstream notifications and requests are forwarded to the client; client responses to downstream requests are forwarded back. Cancellation semantics remain the downstream server's responsibility. After forwarding a cancellation, the proxy removes that ID's pending-error/fault bookkeeping so client EOF does not manufacture a late internal error. If a downstream server ignores cancellation and still responds, that response is still passed through.

Requests and responses are correlated by the JSON-RPC `id`, not by one global response order. Numeric and string IDs are retained as their original JSON types and are distinct keys. Only messages with `result` or `error` and without `method` are treated as downstream responses, so a server-initiated request cannot consume a pending tool fault. Clients must still follow JSON-RPC's requirement that request IDs be unique among outstanding requests in one direction.

## Framing and passthrough scope

- Exactly one UTF-8 JSON value per line (`NDJSON`), normally followed by `\n`.
- **No `Content-Length` headers or Content-Length framing.**
- `initialize`, `tools/list`, `tools/call`, `notifications/initialized`, `notifications/cancelled`, unrelated methods, notifications, and responses are passed as JSON values without semantic rewriting.
- JSON object member ordering and insignificant whitespace may change during parsing and serialization; IDs and values are retained.
- The proxy does not negotiate protocol features or enforce an MCP state machine.

Malformed client JSON or invalid UTF-8 produces JSON-RPC parse error `-32700` with `id: null`; the proxy can continue with later lines. Malformed downstream output produces a bounded internal error and terminates the proxy. This is transport error handling, not full JSON-RPC or MCP schema validation.

## Version-1 scenarios

A no-fault scenario is:

```json
{
  "version": 1
}
```

A selected fault adds `fault`:

```json
{
  "version": 1,
  "fault": {
    "kind": "disconnect_after_commit",
    "tool": "charge",
    "call_ordinal": 1
  }
}
```

`call_ordinal` is 1-based and counted separately for each tool name. Only the selected occurrence is faulted; later calls pass normally. Version 1 accepts `http_429` and `disconnect_after_commit` and rejects unknown scenario fields, an empty tool name, or ordinal zero.

### `http_429`

The selected call is not written downstream. The client receives a normal MCP tool-execution error result with `result.isError: true`, text that identifies HTTP 429, and structured fault metadata. The capture's fault event has `downstream_forwarded: false`. The integration test also performs a lookup to prove that no payment committed and checks that no downstream charge event exists.

This is a synthetic MCP tool result representing an HTTP-style rate limit. It does not claim that an actual HTTP request occurred.

### `disconnect_after_commit`

The selected call is written downstream. The proxy waits for the response with the same request ID, captures that actual response first, and then sends the client a synthetic JSON-RPC error with code `-32001` and clear `disconnect_after_commit` metadata. The actual response remains available under `downstream_output` in capture.

The fixture commits before emitting the real response, so this models response loss after commit. It does **not** kill the fixture or close the transport; subsequent lookup and retry calls remain possible. Tests prove both safe lookup reconciliation and a naive retry with a fresh operation ID causing two real commits.

## Capture and redaction

Captures use:

```json
{
  "format": "stressforge-mcp-capture/v1",
  "version": 1,
  "events": []
}
```

Every event has a 1-based `sequence`, a `direction`, and a redacted `message`. Directions are:

| Direction | Meaning |
| --- | --- |
| `client_input` | JSON received from the client |
| `downstream_input` | JSON actually written to downstream |
| `downstream_output` | JSON received from downstream, including a pre-disconnect real response |
| `client_output` | JSON sent to the client, including synthetic responses |
| `fault` | Fault metadata and the synthetic response |

Fault events additionally contain `kind`, `tool`, `call_ordinal`, and `downstream_forwarded`. There are no wall-clock timestamps, process IDs, or random identifiers. Capture contains request and response data for later replay research, but this slice implements no replay engine or replay invariants.

Captured JSON object values are recursively replaced with `[REDACTED]` when their exact key is one of:

- `authorization`
- `api_key`
- `apiKey`
- `password`
- `passwd`
- `secret`
- `token`

Arrays and nested objects are traversed, non-sensitive values and structure are retained, and only capture copies are redacted. **Key-based redaction is not a general PII or secret-detection guarantee.** Values under other keys, free-form text, encoded secrets, and personal data in tool content can remain. Review captures before sharing them.

Identical sequential inputs and fixture runs produce byte-identical responses and captures in the deterministic integration test. Concurrent responses can legitimately arrive in a different order, and the capture records the observed order rather than normalizing it.

## Process lifecycle

Closing client stdin closes downstream stdin. The proxy drains responses for requests already submitted until downstream stdout reaches EOF, subject to a bounded wait, then reaps the child. A child that refuses to exit is killed and reaped. Early downstream exit produces `-32603` responses for known pending request IDs (or a null-ID internal error if no request is pending), saves the capture, and exits unsuccessfully. Broken pipes and reader failures are handled as errors rather than panics.

These lifecycle bounds are cleanup safeguards, not a configurable MCP request-timeout feature.

## Explicit non-goals and remaining risks

- **No Streamable HTTP** or other network transport.
- **No generic replay**, initial-state restoration, or MCP replay invariants.
- **No live LLM claim** and no live model calls; all integration tests use the local fixture and scripted clients.
- **No full schema validation**, MCP version negotiation, conformance claim, or complete cancellation semantics.
- **No timeout fault yet**; the two-second lifecycle waits are not injectable request timeouts.
- No Content-Length framing, multi-fault schedule, latency model, crash/restart recovery, or persistent fixture state.
- No generic PII detection and no guarantee that redaction makes an arbitrary capture safe to publish.
- No cap on input-line length or capture size yet.
- Concurrent scheduling can change capture order. Fault correlation assumes spec-compliant unique outstanding IDs in each direction.

OpenShield is the intended next consumer of this capture/fault boundary. That adapter, and especially any replay or policy behavior, requires separate conformance work.
