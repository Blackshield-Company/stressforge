# Roadmap

## Current: local deterministic spike

- Versioned golden traces and minimal `.fault` reproductions.
- In-memory charge/refund state with timeout, metadata-bearing timeout, HTTP 429, disconnect-after-commit, stale-read, partial-failure, and duplicate-delivery faults; terminal-fault schedules and scenario-wide read/delivery modifiers have explicit state-effect semantics. `duplicate_delivery` delivers a second successful result to scripted and external agents without another commit.
- Naive, safe-reconciling, false-success, and bounded retry-loop **scripted test agents**.
- Duplicate-side-effect, false-success, and retry-limit invariants by default, plus opt-in total-call-bound, refund-without-charge, and amount-mismatch invariants.
- Record/replay, the fixed 20-scenario campaign, exact reproduction, and JUnit output.
- Deterministic JSON, Markdown, and human-summary campaign reports with per-agent tables, enriched JUnit evidence, stable-ID report comparison, PR-comment Markdown, optional removed/definition-change gates, and documented exit code 3 for campaign or comparison CI gates.
- Deterministic reproduction minimization by increasing fault-subset cardinality, including empty-set minima and exact replay of minimized artifacts.
- Versioned JSON campaign files with validated scenario specifications, bounded repeats, seeded deterministic expansion, ordered multi-fault schedules, per-payment-ordinal logical latency/timeout schedules, selectable invariants, and bounded agents × fault-sets × explicit-seeds matrix expansion.
- Real external-agent subprocess campaigns over bounded NDJSON, with direct argv execution, overall/idle/write deadlines, duplicate acknowledgements, deterministic traces, a standard-library Python example, no-clobber project scaffolding, and Unix process-group termination.
- Experimental real NDJSON MCP stdio proxy with a local charge/lookup fixture, ID-correlated bidirectional passthrough, cancellation forwarding, selected 429/post-commit-disconnect faults, backward-compatible redacted v1 captures, and opt-in v2 malformed-byte metadata that never retains raw payload bytes.
- Actual compiled client/proxy/server integration coverage for baseline, duplicate/reconciliation, malformed input, early exit, and deterministic repeat runs.
- No network, live model, real payment, dashboard, or modification of an existing external project. `init` only creates a new local scaffold; external agents are local user-supplied subprocesses. The MCP slice is not generic replay or complete MCP conformance.

The scripted spike's evidence and limitations are recorded in [001-fault-injection](spikes/001-fault-injection.md). The MCP vertical-slice evidence and protocol boundaries are recorded in [002-mcp-stdio-proxy](spikes/002-mcp-stdio-proxy.md) and [MCP.md](MCP.md).

## Next: OpenShield adapter and broader protocol coverage

- Make OpenShield the next consumer of the versioned MCP capture/fault boundary; do not modify OpenShield in this repository.
- Add deterministic initial-state loading and replay for one narrow tool provider only after separately scoped conformance tests.
- Preserve operation identity, cancellation, ordering, and pre-/post-commit distinctions across the adapter boundary.
- Test richer concurrent schedules before claiming broader MCP compatibility; multiple in-flight ID correlation and observed ordering are covered, and the exact support boundary is listed in [MCP-CONFORMANCE.md](MCP-CONFORMANCE.md).
- Add real wall-clock timeout and latency transport behavior separately; current scheduled latency/timeout faults are deterministic mock-runtime effects and never sleep.
- Evaluate selected live agents only as separately labeled, non-deterministic campaign inputs.

## Later: expansion

- AgentBench orchestration for larger seeded benchmarks.
- wireclaw ingestion for sanitized realistic HTTP capture, followed by reviewed stateful Doppelstate simulators.
- More invariants, schedules, resource relationships, and independently reviewed simulator contracts.
- Choicegraph decision-fork mining and verified judgment-data exports.
- Opt-in live-model evaluations with recorded model/prompt versions and cost controls.
- Consider hosted visualization only after local evidence and artifact governance are proven; no dashboard is promised by this spike.
