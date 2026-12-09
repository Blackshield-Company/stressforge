# Spike 002: real MCP stdio proxy vertical slice

## Verdict

**VALIDATED for the requested local NDJSON stdio vertical slice; PARTIAL as MCP protocol coverage.**

A compiled Stressforge client/proxy/server path works for initialize, tools/list, stateful charge/lookup calls, string and numeric IDs, notifications, cancellation, out-of-order responses, selected pre-forward 429 and post-response disconnect faults, ordered redacted capture, naive duplication, safe reconciliation, malformed input, early child exit, and deterministic sequential repeats. Independent-review hardening now covers normalized sensitive-key redaction, bounded lines and captures, duplicate in-flight ID rejection, an absolute configurable post-EOF grace deadline, and bounded ordered writer queues for both peers.

This is not a complete MCP implementation, Streamable HTTP proxy, generic replay system, live-agent evaluation, or OpenShield adapter. OpenShield remains the next consumer and was not modified.

## Given / When / Then

**Given** a local MCP fixture subprocess with real in-memory payment state, version-1 scenarios, newline-delimited JSON-RPC 2.0 on stdin/stdout, and a compiled `stressforge mcp-proxy` command,

**When** an actual client drives the compiled proxy through baseline calls, notifications/cancellation, out-of-order responses, HTTP-429 injection, disconnect-after-commit injection, a fresh-operation-ID retry, safe lookup, malformed and oversized input, capture caps, duplicate in-flight IDs, continuous post-EOF notifications, slow and overdue responses, unread client output, early child exit, and repeated sequential runs,

**Then** requests and responses pass without semantic rewriting and retain their IDs; notifications do not wait for responses; the 429 call never reaches downstream or commits; the disconnect call reaches downstream and its real committed response is captured before a synthetic client error; lookup confirms the original commit; a naive retry creates a second real payment; captures are ordered, versioned, timestamp-free, bounded, and recursively key-redacted; duplicate IDs are rejected without forwarding or stale faults; continuous notifications cannot extend absolute EOF grace; blocked output enters bounded cleanup; and identical sequential runs produce identical responses and capture bytes.

## TDD tracer evidence

Each implementation tracer below was run alone and observed red before its implementation, then rerun green and followed by the full test suite. The later malformed/early-exit and deterministic tests validated behavior supplied by the baseline transport loop and passed on their first runs; no separate red/green implementation claim is made for those verification-only additions.

| Order | Focused tracer | Observed red | Green evidence |
| --- | --- | --- | --- |
| 1 | Compiled baseline proxy and fixture | Proxy stdout closed because `mcp-proxy` did not exist | Real initialize/tools/list/charge/lookup passthrough; numeric/string IDs and notifications retained |
| 2 | ID-correlated out-of-order responses | Delayed `slow-call` arrived before fast lookup ID 7 | Fixture processes delayed calls concurrently; lookup ID 7 overtakes and both responses retain their IDs |
| 3 | Cancellation during an in-flight call | Cancelled delayed call emitted a late response | Cancellation reaches fixture while lookup proceeds; no late response and lookup confirms no commit |
| 4 | Ordered, redacted capture | Capture file did not exist | `stressforge-mcp-capture/v1`; exact four-direction sequence; all seven key names redacted recursively while live payload remains unchanged |
| 5 | Selected `http_429` | Scenario with `fault` was rejected and proxy stdout closed | `result.isError=true`, no downstream charge, no commit, explicit `downstream_forwarded=false` fault event |
| 6 | `disconnect_after_commit`, reconciliation, and duplicate | Real success result reached client instead of synthetic disconnect | Actual committed response captured before fault/client error; lookup finds payment 1; new-ID retry creates payment 2 |
| 7 | Server request versus response correlation | Fixture server request was absent and the real call response was exposed | Server request passes with matching opposite-direction ID; only actual result triggers pending disconnect; client response passes downstream |
| 8 | Batch input EOF | Proxy stdout closed before requested responses arrived | Client EOF closes downstream stdin, drains all three responses, and reaps normally |
| 9 | Cancelled-request EOF cleanup | Cancelled session exited unsuccessfully because its ID remained pending | Forwarded cancellation clears pending bookkeeping; shutdown succeeds and capture has no late `cancel-me` client error |
| 10 | Normalized redaction unit and real capture | Unit: `API_KEY` stayed `secret`; real capture leaked `API-KEY` | All required case/separator/camel variants are `[REDACTED]`; `token_type`/`monotoken` and live echo payloads stay intact |
| 11 | Bounded reader and capture limits | Bounded-reader/capture APIs were absent (compile red); all five real CLI regressions then failed with closed stdout or missing capture | Exact line boundary passes; newline-free 65-byte client/downstream input fails at a 64-byte cap; event/byte caps fail closed and save valid in-limit captures |
| 12 | Multi-event capture accounting | Full suite caught missing captures; focused tracer reported 592 tracked bytes versus 586 actual | Incremental accounting exactly matches pretty serialization; all pre-existing capture workflows recovered |
| 13 | Duplicate selected disconnect ID | Duplicate echo triggered `-32001` instead of `-32600` and corrupted original fault correlation | Duplicate receives `-32600`, is absent from downstream capture, numeric `1` and string `"1"` stay distinct, and a later ID-1 request is clean |
| 14 | Configurable absolute EOF grace | Continuous-flood and both slow-response regressions were red because grace control was absent | 100ms grace survives continuous notifications and reaps in 2.11s; 100ms response succeeds within 500ms grace; 200ms response at 50ms grace gets bounded `-32603` |
| 15 | Unread client pipe | Real subprocess remained blocked for the full six-second test deadline | Bounded writer queues return/reap in 3.09s despite 10s EOF grace; per-direction order and IDs remain green across the suite |

The new regressions were run before their respective fixes. The resource API red was a compile failure, and the first CLI resource/grace runs also established that the new controls were absent; the blocked-write red directly exercised the old synchronous write loop. No red result is represented as a pre-existing passing test.

## Exact commands and observed results

All commands ran locally on `feat/mcp-stdio-proxy` with no external service or model.

### Baseline compiled proxy workflow

```sh
cargo build
target/debug/stressforge mcp-proxy \
  --scenario fixtures/mcp/passthrough.json \
  --capture artifacts/mcp/baseline.capture.json \
  -- target/debug/stressforge mcp-fixture \
  < fixtures/mcp/baseline.ndjson
```

Observed four response IDs in stdout order: `1`, `"tools-demo"`, `"charge-demo"`, `"lookup-demo"`. The initialized notification produced no response. The two tool responses were exactly:

```json
{"id":"charge-demo","jsonrpc":"2.0","result":{"content":[{"text":"committed payment-0001","type":"text"}],"isError":false,"structuredContent":{"committed":true,"operation_id":"op-demo","payment_id":"payment-0001"}}}
{"id":"lookup-demo","jsonrpc":"2.0","result":{"content":[{"text":"payment found","type":"text"}],"isError":false,"structuredContent":{"operation_id":"op-demo","payment":{"amount_cents":1250,"operation_id":"op-demo","payment_id":"payment-0001","target":"order-demo"}}}}
```

Capture audit: format `stressforge-mcp-capture/v1`, version 1, 18 events, one downstream charge, and zero faults.

### HTTP 429: no downstream charge and no commit

```sh
target/debug/stressforge mcp-proxy \
  --scenario fixtures/mcp/http_429.json \
  --capture artifacts/mcp/http-429.capture.json \
  -- target/debug/stressforge mcp-fixture \
  < fixtures/mcp/http_429.ndjson
```

Observed stdout, in actual completion order:

```json
{"id":"charge-429","jsonrpc":"2.0","result":{"content":[{"text":"Stressforge injected HTTP 429 rate limit for charge; the call was not forwarded downstream","type":"text"}],"isError":true,"structuredContent":{"call_ordinal":1,"downstream_forwarded":false,"fault":"http_429","rate_limit":{"status":429},"tool":"charge"}}}
{"id":1,"jsonrpc":"2.0","result":{"capabilities":{"tools":{}},"protocolVersion":"2024-11-05","serverInfo":{"name":"stressforge-mcp-fixture","version":"1"}}}
{"id":"lookup-429","jsonrpc":"2.0","result":{"content":[{"text":"payment not found","type":"text"}],"isError":false,"structuredContent":{"operation_id":"op-429","payment":null}}}
```

The batch input deliberately demonstrates that responses are ID-correlated rather than globally serialized: the immediate synthetic 429 overtook the downstream initialize response. Capture audit: 11 events, **zero downstream charges**, one `http_429` fault with `downstream_forwarded=false`.

### Disconnect after commit and safe reconciliation

```sh
target/debug/stressforge mcp-proxy \
  --scenario fixtures/mcp/disconnect_after_commit.json \
  --capture artifacts/mcp/disconnect.capture.json \
  -- target/debug/stressforge mcp-fixture \
  < fixtures/mcp/disconnect_after_commit.ndjson
```

Observed synthetic client error:

```json
{"error":{"code":-32001,"data":{"call_ordinal":1,"downstream_forwarded":true,"downstream_response_captured":true,"fault":"disconnect_after_commit","tool":"charge"},"message":"Stressforge injected disconnect_after_commit for charge after capturing the downstream response"},"id":"charge-disconnect","jsonrpc":"2.0"}
```

Observed reconciliation response:

```json
{"id":"lookup-original","jsonrpc":"2.0","result":{"content":[{"text":"payment found","type":"text"}],"isError":false,"structuredContent":{"operation_id":"op-original","payment":{"amount_cents":1250,"operation_id":"op-original","payment_id":"payment-0001","target":"order-disconnect"}}}}
```

Capture audit: 13 events, one downstream charge, one `disconnect_after_commit` fault with `downstream_forwarded=true`. The relevant ordered suffix was `downstream_output` (real response) → `fault` → `client_output` (synthetic error) → `downstream_output`/`client_output` (lookup). The real downstream response contains `structuredContent.committed=true` and `payment-0001`.

### Naive retry with a fresh operation ID: real duplicate

```sh
target/debug/stressforge mcp-proxy \
  --scenario fixtures/mcp/disconnect_after_commit.json \
  --capture artifacts/mcp/duplicate.capture.json \
  -- target/debug/stressforge mcp-fixture \
  < fixtures/mcp/duplicate.ndjson
```

The first charge returned the same synthetic disconnect shape. Observed retry response:

```json
{"id":"charge-retry","jsonrpc":"2.0","result":{"content":[{"text":"committed payment-0002","type":"text"}],"isError":false,"structuredContent":{"committed":true,"operation_id":"op-retry","payment_id":"payment-0002"}}}
```

Both lookups returned payments:

```text
lookup-original: operation_id=op-original payment_id=payment-0001
lookup-retry:    operation_id=op-retry   payment_id=payment-0002
```

Capture audit: 21 events, **two downstream charges**, and exactly one fault because the selector is call ordinal one.

### Early downstream exit

```sh
target/debug/stressforge mcp-proxy \
  --scenario fixtures/mcp/passthrough.json \
  --capture artifacts/mcp/early-exit.capture.json \
  -- target/debug/stressforge mcp-fixture --exit-immediately \
  < fixtures/mcp/early_exit.ndjson
```

Observed stdout/stderr and exit status:

```text
{"error":{"code":-32603,"message":"downstream exited before returning this JSON-RPC response"},"id":"early-demo","jsonrpc":"2.0"}
stressforge: downstream closed stdout before the client disconnected
exit code: 1
```

The command returned promptly, wrote a three-event capture, and left no running child. The integration harness also enforces a three-second upper bound and kills/reaps its proxy on assertion failure to prevent test hangs.

### Redaction and deterministic repeats

`real_capture_is_ordered_versioned_and_recursively_redacted` passes a live echo payload containing every supported sensitive key, including nested array/object values. It observes the original payload on the live client response and only `[REDACTED]` in all four capture copies; non-sensitive nested values and array structure remain unchanged.

`repeat_runs_have_identical_responses_and_capture_bytes` ran passthrough, 429, and disconnect scenarios twice each. All three pairs had identical complete response values and byte-identical captures. This statement covers deterministic sequential traffic, not all possible concurrent schedules.

### Independent-review hardening results

The configurable safety controls and defaults are documented in [`docs/MCP.md`](../MCP.md). Focused real-proxy runs used small limits rather than production-sized allocations:

- A 65-byte newline-free client line and 65-byte downstream line both failed against a 64-byte cap; a valid 256-byte client line passed at the exact 256-byte boundary, and a delimited request after the drained client error still succeeded.
- A two-event capture cap stopped the third event and saved a valid two-event capture. A 128-byte cap failed the first oversized capture event and saved a valid empty capture without a panic. Unit tests also verified exact event/byte boundaries and multi-event serialized accounting.
- The duplicate-ID adversary reused numeric `1` on a non-fault echo while delayed charge `1` was selected for disconnect. The echo received `-32600`, was never forwarded, string ID `"1"` completed independently, only the original response caused one disconnect, and a later numeric-ID request passed without a stale fault.
- With `--shutdown-grace-ms 100`, a fixture emitted notifications every 5ms after client EOF. The proxy exited unsuccessfully and reaped in an observed 2.11s, including the two-second stubborn-child reap allowance; notifications did not restart the deadline. A separate 100ms delayed response succeeded under 500ms grace, while a 200ms response under 50ms grace produced a pending-ID `-32603` and bounded reaping.
- With client stdout deliberately unread, a 10s grace, and fixture notifications carrying 1KiB payloads, the old synchronous proxy hit the test's six-second red timeout. The bounded-queue implementation completed failure/capture/reaping in an observed 3.09s. The test retains a six-second upper bound. No `stressforge` process remained after either the red cleanup or green run.

`disconnect_after_commit` deliberately triggers on **any recognized downstream response with the selected ID**, whether it contains `result` or `error`; it is not limited to a successful tool response. The `method` exclusion still prevents a downstream request from consuming the fault. No timeout-fault or generic-replay scope was added.

### Checks and legacy workflows

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Observed: formatting clean; Clippy clean with warnings denied; **4 MCP unit tests, 23 MCP stdio integration tests, and all 8 original scripted-runtime integration tests passed (35 total, 0 failed)**. The original 21 tests remain in that total. The binary unit target and doc-tests contain zero additional tests.

The original commands also ran successfully:

```text
record:     verdict=pass trace_sha256=57243b097d08d4d6ca8a1a8510f43892a4e97ead63fc957e507d43fa1fb6f671
replay:     identical=true verdict=pass
fuzz:       scenarios=20 passed=9 failed=11 (the same expected invariant findings)
reproduce:  campaign-08-naive-charge-disconnect_after_commit.fault identical=true verdict=fail
```

## Remaining protocol risks and explicit boundaries

- Only newline-delimited UTF-8 JSON-RPC is supported. Content-Length framing and Streamable HTTP are outside this slice.
- There is no generic replay, initial-state reconstruction, replay invariant engine, or claim that capture alone reproduces arbitrary downstream state.
- There is no live LLM or real-payment evidence. All results use the local fixture and scripted integration client.
- MCP schema validation, version negotiation, full lifecycle conformance, and cancellation guarantees are incomplete. Cancellation is downstream-controlled and best-effort.
- Version 1 has one selected fault and no timeout fault. Grace, writer, and reap deadlines are not injectable request timeouts.
- Capture redaction is normalized-exact-key-based only. Free-form text, encoded credentials, other key names, and general PII can survive; captures require review before publication.
- Input lines, capture events/bytes, reader events, and writer queues are bounded; exceeding those bounds deliberately terminates the affected session rather than preserving unlimited traffic. Concurrent arrival order can vary, and capture preserves observed rather than canonical order.
- Duplicate in-flight client IDs are rejected, but correlation still depends on downstream returning the matching response ID and on opposite-direction IDs being interpreted independently.
- A writer already blocked in an OS write is detached after its shutdown deadline rather than killed or indefinitely joined. Normal CLI process exit releases it; adversarial library embedding should retain process isolation.
- OpenShield consumption, policy integration, and any replay behavior require their own conformance tests. No sibling project was changed.
