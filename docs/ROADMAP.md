# Roadmap

## Current: local deterministic spike

- Versioned golden traces and minimal `.fault` reproductions.
- In-memory charge/refund state with timeout, metadata-bearing timeout, HTTP 429, disconnect-after-commit, stale-read, partial-failure, and duplicate-delivery faults; terminal-fault schedules and scenario-wide read/delivery modifiers have explicit state-effect semantics. `duplicate_delivery` only duplicates the successful result in the recorded trace; it does not deliver a second result to the agent.
- Naive, safe-reconciling, false-success, and bounded retry-loop **scripted test agents**.
- Duplicate-side-effect, false-success, and retry-limit invariants.
- Record/replay, the fixed 20-scenario campaign, exact reproduction, and JUnit output.
- Deterministic JSON, Markdown, and human-summary campaign reports, with documented exit code 3 for `--fail-on-violation` CI gating.
- Deterministic reproduction minimization by increasing fault-subset cardinality, including empty-set minima and exact replay of minimized artifacts.
- Versioned JSON campaign files with validated scenario specifications, bounded repeats, seeded deterministic expansion, ordered multi-fault schedules, and selectable invariants.
- Experimental real NDJSON MCP stdio proxy with a local charge/lookup fixture, ID-correlated bidirectional passthrough, cancellation forwarding, selected 429/post-commit-disconnect faults, and redacted `stressforge-mcp-capture/v1` artifacts.
- Actual compiled client/proxy/server integration coverage for baseline, duplicate/reconciliation, malformed input, early exit, and deterministic repeat runs.
- No network, live model, real payment, dashboard, or external-project integration. The MCP slice is not generic replay or complete MCP conformance.

The scripted spike's evidence and limitations are recorded in [001-fault-injection](spikes/001-fault-injection.md). The MCP vertical-slice evidence and protocol boundaries are recorded in [002-mcp-stdio-proxy](spikes/002-mcp-stdio-proxy.md) and [MCP.md](MCP.md).

## Next: OpenShield adapter and MCP protocol hardening

- Make OpenShield the next consumer of the versioned MCP capture/fault boundary; do not modify OpenShield in this repository.
- Add deterministic initial-state loading and replay for one narrow tool provider only after separately scoped conformance tests.
- Preserve operation identity, cancellation, ordering, and pre-/post-commit distinctions across the adapter boundary.
- Test more adversarial protocol cases before claiming broader MCP compatibility: framing abuse, resource limits, malformed downstream traffic, and richer concurrent schedules.
- Add explicitly scheduled timeout/latency faults separately; they are not in version 1.
- Evaluate selected live agents only as separately labeled, non-deterministic campaign inputs.

## Later: expansion

- AgentBench orchestration for larger seeded benchmarks and regression comparison.
- wireclaw ingestion for sanitized realistic HTTP capture, followed by reviewed stateful Doppelstate simulators.
- More invariants, schedules, resource relationships, and independently reviewed simulator contracts.
- Choicegraph decision-fork mining and verified judgment-data exports.
- Opt-in live-model evaluations with recorded model/prompt versions and cost controls.
- Consider hosted visualization only after local evidence and artifact governance are proven; no dashboard is promised by this spike.
