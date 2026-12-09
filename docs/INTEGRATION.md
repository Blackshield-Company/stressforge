# Future integration boundaries

This document describes **future interfaces only**. The current spike has no MCP proxy, OpenShield adapter, AgentBench importer, wireclaw reader, network capture, or live-model integration. Those projects are not modified by this repository.

## OpenShield: MCP proxy and replay boundary

A future v0 adapter could place OpenShield on the MCP tool-call path and translate JSON-RPC tool requests, results, and transport errors into Stressforge's versioned call/result model. The adapter should preserve tool name, arguments, operation/idempotency identity, policy identity, ordering, and a sanitized evidence reference.

The replay direction should be explicit: an OpenShield capture becomes a versioned scenario plus initial simulator state; Stressforge returns ordered events and deterministic verdicts. Injection must distinguish pre-commit failure from post-commit response loss. Secrets, credentials, raw personal data, and unrestricted live side effects must not enter artifacts. A generic schema translator alone is not enough: the boundary needs conformance fixtures for malformed messages, cancellation, duplicate IDs, and unknown tools.

## AgentBench: campaign and benchmark runner

AgentBench is a future owner of large campaign scheduling, trajectory selection, repeated seeded runs, benchmark aggregation, and regression comparison. It could invoke Stressforge as a library or CLI, supply scenario matrices, and consume the `.fault` artifacts and JUnit report produced here.

The boundary should keep Stressforge responsible for deterministic simulation and invariant evaluation while AgentBench owns orchestration and statistical reporting. A benchmark result must distinguish scripted agents from live agents, record model/tool versions where applicable, and retain exact failing artifacts. The current fixed 20-case CLI campaign is not an AgentBench integration.

## wireclaw: realistic HTTP capture source

wireclaw is a future source of sanitized, realistic HTTP request/response sequences. A capture importer could normalize volatile headers and timestamps, infer resource and operation identity, and produce golden traces or fixtures for a stateful local Doppelstate simulator. This would exercise shapes that hand-written scenarios miss: chunked responses, retries, proxies, connection resets, and ambiguous commit points.

Raw captures must be redacted and reviewed before export. Stressforge should consume a documented versioned interchange rather than read wireclaw internals. Captured timing can inform deterministic schedules, but replay must not depend on wall-clock sleeps or live network availability. No wireclaw capture parser exists in this spike.

## Boundary rule

Keep external capture and orchestration outside the deterministic core. The core should receive explicit initial state, a seeded scenario, and an ordered fault schedule; it should return complete state transitions and evidence-backed verdicts. Each integration needs its own conformance tests before it can claim compatibility.
