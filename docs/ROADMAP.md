# Roadmap

## Current: local deterministic spike

- Versioned golden traces and minimal `.fault` reproductions.
- In-memory charge/refund state with timeout, HTTP 429, and disconnect-after-commit faults.
- Naive, safe-reconciling, false-success, and bounded retry-loop **scripted test agents**.
- Duplicate-side-effect, false-success, and retry-limit invariants.
- Record/replay, fixed 20-scenario campaign, exact reproduction, and JUnit output.
- No network, live model, real payment, MCP, dashboard, or external-project integration.

The spike's evidence and limitations are recorded in [001-fault-injection](spikes/001-fault-injection.md).

## Next: v0 MCP proxy and OpenShield adapter

- Define a versioned, sanitized MCP capture boundary with conformance fixtures.
- Explore an OpenShield proxy that records tool calls/results and injects explicitly scheduled faults.
- Preserve operation identity, cancellation, ordering, and pre-/post-commit distinctions.
- Add deterministic initial-state loading and replay for one narrow tool provider.
- Test adversarial protocol cases before claiming a generic MCP adapter.
- Evaluate selected live agents only as separately labeled, non-deterministic campaign inputs.

## Later: expansion

- AgentBench orchestration for larger seeded benchmarks and regression comparison.
- wireclaw ingestion for sanitized realistic HTTP capture, followed by reviewed stateful Doppelstate simulators.
- More invariants, schedules, resource relationships, and independently reviewed simulator contracts.
- Choicegraph decision-fork mining and verified judgment-data exports.
- Opt-in live-model evaluations with recorded model/prompt versions and cost controls.
- Consider hosted visualization only after local evidence and artifact governance are proven; no dashboard is promised by this spike.
