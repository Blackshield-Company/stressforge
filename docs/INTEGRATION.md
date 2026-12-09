# Integration boundaries

This document describes integration boundaries. Stressforge now has an experimental NDJSON MCP stdio proxy and versioned capture, but **no OpenShield adapter**, AgentBench importer, wireclaw reader, network capture, or live-model integration. OpenShield is the next intended consumer; it and all other sibling projects remain unmodified by this repository.

## OpenShield: next MCP capture and replay consumer

The experimental proxy in this repository establishes a real subprocess boundary and emits `stressforge-mcp-capture/v1` with ordered, redacted client/downstream/fault events. A future OpenShield adapter should consume that documented interchange rather than Stressforge internals and translate JSON-RPC tool requests, results, and transport errors into OpenShield's policy path. It should preserve tool name, arguments, operation/idempotency identity, policy identity, request-ID correlation, observed ordering, and a sanitized evidence reference.

The replay direction remains future work and must be explicit: an OpenShield-consumed capture could become a versioned scenario plus initial simulator state, with Stressforge returning ordered events and deterministic verdicts. This slice implements no generic replay or replay invariants. Injection already distinguishes pre-forward 429 failure from post-response synthetic disconnect; any adapter must preserve that pre-/post-commit distinction. Secrets, credentials, raw personal data, and unrestricted live side effects must not enter artifacts. Key-based capture redaction alone is not sufficient publication review. Broader compatibility needs additional conformance fixtures for malformed messages, cancellation, duplicate IDs, and unknown tools.

## AgentBench: campaign and benchmark runner

AgentBench is a future owner of large campaign scheduling, trajectory selection, repeated seeded runs, benchmark aggregation, and regression comparison. It could invoke Stressforge as a library or CLI, supply scenario matrices, and consume the `.fault` artifacts and JUnit report produced here.

The boundary should keep Stressforge responsible for deterministic simulation and invariant evaluation while AgentBench owns orchestration and statistical reporting. A benchmark result must distinguish scripted agents from live agents, record model/tool versions where applicable, and retain exact failing artifacts. The current fixed 20-case CLI campaign is not an AgentBench integration.

## wireclaw: realistic HTTP capture source

wireclaw is a future source of sanitized, realistic HTTP request/response sequences. A capture importer could normalize volatile headers and timestamps, infer resource and operation identity, and produce golden traces or fixtures for a stateful local Doppelstate simulator. This would exercise shapes that hand-written scenarios miss: chunked responses, retries, proxies, connection resets, and ambiguous commit points.

Raw captures must be redacted and reviewed before export. Stressforge should consume a documented versioned interchange rather than read wireclaw internals. Captured timing can inform deterministic schedules, but replay must not depend on wall-clock sleeps or live network availability. No wireclaw capture parser exists in this spike.

## Boundary rule

Keep external capture and orchestration outside the deterministic core. The core should receive explicit initial state, a seeded scenario, and an ordered fault schedule; it should return complete state transitions and evidence-backed verdicts. Each integration needs its own conformance tests before it can claim compatibility.
