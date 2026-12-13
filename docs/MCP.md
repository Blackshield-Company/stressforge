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

## Limits and CLI controls

Production defaults are intended for local development and can be lowered for tests or raised deliberately for a known workload:

| Option | Default | Meaning |
| --- | ---: | --- |
| `--max-line-bytes` | `1048576` (1 MiB) | Maximum input JSON bytes per line in each direction, excluding LF; an optional CR is counted and then stripped |
| `--max-capture-events` | `10000` | Maximum number of retained capture events, including all directions and fault events |
| `--max-capture-bytes` | `16777216` (16 MiB) | Maximum bytes of the complete pretty-serialized capture, including its final LF |
| `--shutdown-grace-ms` | `2000` | Absolute downstream-drain grace after client EOF, in milliseconds |
| `--writer-queue-capacity` | `64` | Maximum queued messages in each of the two writer queues |
| `--writer-timeout-ms` | `250` | Deadline for a full-queue enqueue and for each writer's shutdown drain, in milliseconds |
| `--raw-capture` | off | Opt into capture v2 and fixed-size, redacted malformed-downstream byte metadata |

Line, event, writer-capacity, and duration limits must be positive. The capture byte limit must fit at least a valid empty capture. Invalid configuration fails before launching downstream. Exceeding an input-line limit emits a bounded parse/transport error; an oversized line is drained through its delimiter or EOF without accumulating an unbounded string. Exceeding either capture limit fails closed: the proxy enters cleanup and saves the valid in-limit prefix instead of silently dropping events or growing indefinitely.

The shared reader-to-event-loop channel is also bounded at 64 events. The child-reap wait is two seconds and is deliberately separate from the configurable response-drain grace. After a full writer queue is detected, the default cleanup allowance is one 250ms enqueue deadline, up to two seconds of child reaping, and one 250ms shutdown drain per writer (2.75 seconds combined, excluding normal scheduling and filesystem I/O). The real unread-client regression applies a six-second outer bound.

## Architecture and concurrency

The proxy has five active parts:

1. A client-input thread reads newline-delimited UTF-8 JSON values from the proxy's stdin with bounded `BufRead::fill_buf`/`consume` framing.
2. A downstream-output thread reads the child's stdout with the same bounded framing.
3. The main event loop owns scenario state, response-correlation maps, capture events, and both bounded writer queues.
4. A dedicated client-writer thread preserves client-output order while performing blocking stdout writes outside the event loop.
5. A dedicated downstream-writer thread preserves downstream-input order while performing blocking child-stdin writes outside the event loop.

Both directions are active independently. A notification is queued downstream without waiting for a response, so `notifications/cancelled` can overtake an in-flight `tools/call`. Downstream notifications and requests are forwarded to the client; client responses to downstream requests are forwarded back. Cancellation semantics remain the downstream server's responsibility. After queueing a cancellation, the proxy removes that ID's pending-error/fault bookkeeping so client EOF does not manufacture a late internal error. If a downstream server ignores cancellation and still responds, that response is still passed through.

Requests and responses are correlated by the JSON-RPC `id`, not by one global response order. Numeric and string IDs are retained as their original JSON types and are distinct keys. Every outstanding client request ID is tracked, not only fault-selected requests. A second request reusing an in-flight ID receives JSON-RPC invalid-request error `-32600` with a `duplicate in-flight request ID` message and is **not forwarded**; the original request and any selected fault remain intact. Bookkeeping is cleared by the matching response, forwarded cancellation, early downstream exit, or shutdown.

Only messages with `result` or `error` and without `method` are treated as downstream responses, so a server-initiated request cannot consume a pending tool fault. A `downstream_input` or `client_output` capture event means the ordered writer queue accepted that message; an asynchronous OS write failure is then reported and triggers bounded cleanup.

## Framing and passthrough scope

- Exactly one UTF-8 JSON value per line (`NDJSON`), normally followed by `\n`.
- **No `Content-Length` headers or Content-Length framing.**
- `initialize`, `tools/list`, `tools/call`, `notifications/initialized`, `notifications/cancelled`, unrelated methods, notifications, and responses are passed as JSON values without semantic rewriting.
- JSON object member ordering and insignificant whitespace may change during parsing and serialization; IDs and values are retained.
- The proxy does not negotiate protocol features or enforce an MCP state machine.

Malformed client JSON, invalid UTF-8, or an oversized client line produces JSON-RPC parse error `-32700` with `id: null`; after an oversized line is drained, the proxy can continue with later delimited lines. Malformed or oversized downstream output produces a bounded internal error and terminates the proxy. This is transport error handling, not full JSON-RPC or MCP schema validation.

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

The selected call is not queued downstream. The client receives a normal MCP tool-execution error result with `result.isError: true`, text that identifies HTTP 429, and structured fault metadata. The capture's fault event has `downstream_forwarded: false`. The integration test also performs a lookup to prove that no payment committed and checks that no downstream charge event exists.

This is a synthetic MCP tool result representing an HTTP-style rate limit. It does not claim that an actual HTTP request occurred.

### `disconnect_after_commit`

The selected call is queued downstream. The proxy waits for the response with the same request ID, captures that actual response first, and then queues a synthetic JSON-RPC error with code `-32001` and clear `disconnect_after_commit` metadata for the client. The actual response remains available under `downstream_output` in capture.

**The fault applies to any recognized downstream JSON-RPC response with the selected ID—either `result` or `error`—not only a successful tool response.** A downstream request is excluded by the `method` check. Current behavior intentionally does not inspect `result.isError` or otherwise narrow the response kind.

The fixture commits before emitting its real response, so this models response loss after commit. It does **not** kill the fixture or close the transport; subsequent lookup and retry calls remain possible. Tests prove both safe lookup reconciliation and a naive retry with a fresh operation ID causing two real commits.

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
| `downstream_input` | JSON accepted in order by the downstream writer queue |
| `downstream_output` | JSON received from downstream, including a pre-disconnect real response |
| `client_output` | JSON accepted in order by the client writer queue, including synthetic responses |
| `fault` | Fault metadata and the synthetic response |

Fault events additionally contain `kind`, `tool`, `call_ordinal`, and `downstream_forwarded`. There are no wall-clock timestamps, process IDs, or random identifiers. Capture contains request and response data for later replay research, but this slice implements no replay engine or replay invariants. The event and total-serialized-byte caps above apply to the complete capture, not individual messages.

Captured JSON object values are recursively replaced with `[REDACTED]` when the key's normalized form exactly matches a sensitive key. Normalization is ASCII lowercase with hyphens and underscores removed, so common snake-case, kebab-case, camel-case, and uppercase spellings converge. The sensitive normalized set is:

- `authorization`
- `apikey` (including `api_key`, `apiKey`, and `api-key`)
- `password`
- `passwd`
- `secret`
- `token`
- `accesstoken`
- `refreshtoken`
- `clientsecret`
- `idtoken`
- `privatekey`
- `cookie`
- `setcookie`
- `xapikey`

Matching remains exact after normalization: for example, `token_type` and `monotoken` are not redacted. Arrays and nested objects are traversed, non-sensitive values and structure are retained, and only capture copies are redacted; live proxy traffic remains unredacted. **Key-based redaction is not a general PII or secret-detection guarantee.** Values under other keys, free-form text, encoded secrets, and personal data in tool content can remain. Review captures before sharing them.

Identical sequential inputs and fixture runs produce byte-identical responses and captures in the deterministic integration test. Concurrent responses can legitimately arrive in a different order, and the capture records the observed order rather than normalizing it. Multiple in-flight delayed calls are tested for ID correlation and observed response/capture order. See [MCP-CONFORMANCE.md](MCP-CONFORMANCE.md) for the complete support matrix; passing these tests is not a formal MCP conformance claim.

### Opt-in capture v2 for malformed downstream bytes

Capture v1 remains the default and does not change. `--raw-capture` selects:

```json
{
  "format": "stressforge-mcp-capture/v2",
  "version": 2,
  "events": []
}
```

Malformed JSON or invalid UTF-8 received from downstream adds a `downstream_output` event with a bounded `raw_bytes` object. Its fields are `source_bytes`, `sha256`, `valid_utf8`, `discarded`, and `redacted`. The raw payload itself, lossy previews, and hex/base64 excerpts are never included. The unkeyed SHA-256 hash can still reveal a known or guessed short input, including a short secret, by offline comparison. SHA-256 is computed over the complete bounded input line; `source_bytes` excludes LF and an optional CR. Oversized lines are drained without accumulation, so their v2 event has null `source_bytes`, `sha256`, and `valid_utf8`, with `discarded: true`. The normal bounded internal error and cleanup behavior is unchanged. Event-count and total-serialized-byte limits include v2 metadata and still fail closed. Capture destinations are replaced by atomic rename rather than written through a destination symlink.

The metadata is deterministic but is not a general publication-safety guarantee: hashes can identify known inputs, and other parsed capture fields retain the key-based redaction limitations above.

## Process lifecycle

Closing client stdin closes the downstream writer to new messages while allowing already queued messages to drain in order. One absolute shutdown deadline starts at that EOF; downstream events and continuous notifications **do not restart it**. Legitimate responses received within grace drain normally. At expiry, each still-pending request receives a bounded `-32603` error identifying the shutdown grace, and the proxy reports an unsuccessful result, kills a child that refuses to exit, and reaps it.

Writer threads keep blocked pipes from blocking the main event loop. If a peer stops reading and its bounded queue stays full through the enqueue deadline, the proxy fails into cleanup. Shutdown waits at most one writer timeout per direction, and a writer is joined only after it has finished. A writer stuck in an OS write is never joined indefinitely; the CLI process can then exit without waiting for it.

Early downstream exit produces `-32603` responses for known pending request IDs (or a null-ID internal error if no request is pending), saves the capture, and exits unsuccessfully. Broken pipes, queue timeouts, capture-limit failures, and reader failures are handled as errors rather than capture-time panics.

These lifecycle bounds are cleanup safeguards, not a configurable MCP request-timeout feature or an injectable timeout fault.

## Explicit non-goals and remaining risks

- **No Streamable HTTP** or other network transport.
- **No generic replay**, initial-state restoration, or MCP replay invariants.
- **No live LLM claim** and no live model calls; all integration tests use the local fixture and scripted clients.
- **No full schema validation**, MCP version negotiation, conformance claim, or complete cancellation semantics.
- **No timeout fault yet**; grace, writer, and reap deadlines are not injectable request timeouts.
- No Content-Length framing, multi-fault schedule, latency model, crash/restart recovery, or persistent fixture state.
- No generic PII detection and no guarantee that redaction makes an arbitrary capture safe to publish.
- An OS thread already blocked in a write cannot be killed safely in process. Shutdown detaches rather than indefinitely joining it; normal CLI process exit releases it. Library embedders should use the same bounded process model for adversarial peers.
- Concurrent scheduling can change capture order. Limits deliberately terminate pathological or oversized sessions rather than attempting lossless capture.

OpenShield is the intended next consumer of this capture/fault boundary. That adapter, and especially any replay or policy behavior, requires separate conformance work.
