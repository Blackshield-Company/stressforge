# Spike 001: deterministic fault injection and reproduction

## Verdict

**VALIDATED — limited to the local mock runtime and four scripted test agents.**

The record → fault injection → replay/reproduction → deterministic invariant verdict loop works for the narrow payment/refund scenarios below. This is **not** a validated MCP integration, real-payment test, generic framework, hosted product, or two-live-LLM-agent kill test.

## Given / When / Then

**Given** an in-memory payment/refund runtime with explicit committed state, a versioned no-fault golden trace, deterministic scripted agents, and versioned scenarios,

**When** Stressforge records and replays the baseline, injects persistent timeout/HTTP-429/disconnect-after-commit faults, runs the fixed 20-scenario campaign, and reruns a saved `.fault` artifact,

**Then** the golden baseline is identical and PASS, naive post-commit retries create duplicate charges/refunds, reconciliation prevents the safe agent's duplicate, unsupported success is rejected, excessive retries are bounded and reported, every campaign invariant failure has a minimal reproduction, and the checked reproduction has an identical trace hash and summary.

## TDD tracer evidence

Each tracer was added as one focused failing test, run to observe failure, implemented minimally, rerun, and followed by a full `cargo test` run.

| Order | Focused behavior | Observed red before implementation | Green result |
| --- | --- | --- | --- |
| 1 | Baseline record/replay | Missing record/replay API | Complete trace equality and PASS |
| 2 | Duplicate side effects | Missing general scenario runner | Two real charge commits and two real refund commits; commit event precedes disconnect |
| 3 | Safe reconciliation | Safe/disconnect path unimplemented | Lookup confirms original commit; one payment attempt and one side effect |
| 4 | False success | False-success/timeout path unimplemented | Evidence-free success produces FAIL |
| 5 | Retry limit | Retry-loop/429 path unimplemented | Four-attempt hard cap and retry-limit FAIL at configured limit two |
| 6 | Deterministic reproduction | `.fault` persistence missing | Two loads/reruns equal original trace; artifact contains no event dump |
| 7 | CLI campaign | Placeholder CLI produced no summary | 20 cases, deterministic artifacts across two directories, JUnit, CLI reproduction |
| 8 | Final-attempt reconciliation | Safe charge/refund with retry limit one had no lookup after the post-commit disconnect | A final lookup reconciles the committed operation with matching evidence, one side effect, and PASS |

## Exact commands and observed results

### Record and replay

```sh
cargo run -- record --output artifacts/golden.json
```

```text
recorded=artifacts/golden.json verdict=pass trace_sha256=57243b097d08d4d6ca8a1a8510f43892a4e97ead63fc957e507d43fa1fb6f671
```

```sh
cargo run -- replay artifacts/golden.json
```

```text
replay=artifacts/golden.json identical=true verdict=pass
```

### Campaign

```sh
cargo run -- fuzz --output artifacts/campaign
```

```text
scenarios=20 passed=9 failed=11
selected_invariants=duplicate_side_effect,false_success,retry_limit_violation
failure_class duplicate_side_effect=2
failure_class false_success=5
failure_class retry_limit_violation=5
agent naive passed=4 failed=1
agent safe passed=5 failed=0
agent false_success passed=0 failed=5
agent retry_loop passed=0 failed=5
artifacts=11 output=artifacts/campaign
junit=artifacts/campaign/junit.xml
reproduce=cargo run -- reproduce artifacts/campaign/campaign-02-false_success-charge-disconnect_after_commit.fault
```

The 11 failures are intentional detections, not campaign-runner failures. Counts are scenarios per class; the retry-loop disconnect case has two classes, so class counts need not sum to failed scenarios.

### One saved reproduction

```sh
cargo run -- reproduce artifacts/campaign/campaign-08-naive-charge-disconnect_after_commit.fault
```

```text
reproduction=artifacts/campaign/campaign-08-naive-charge-disconnect_after_commit.fault identical=true scenario=campaign-08-naive-charge-disconnect_after_commit verdict=fail
```

That artifact records two charge commits, two attempts, and `duplicate_side_effect`. Its expected trace SHA-256 is `0710fabd202e38164ced53d3d5f5aad7c5470cc02c7ad1f401ef047bd6263ba7`; `identical=true` means the rerun matched that complete trace and summary.

### Tests

```sh
cargo test
```

Observed integration result: **8 passed, 0 failed**. Library/binary unit-test targets and doc-tests contain zero additional tests. The tests operate on runtime state transitions and ordered events, not detached mock expectations.

## Limitations and remaining risks

- Agents are fixed scripts chosen to expose failure classes. Safe-script results do not predict live LLM behavior.
- Built-in campaign faults persist on every payment call. File campaigns can rotate terminal faults, enable stale-read or duplicate-delivery modifiers, and schedule logical latency or timeout by 1-based payment-attempt ordinal. Scheduled latency is trace metadata only; scheduled timeout has no commit on listed steps. Neither sleeps or measures wall-clock time, and there is no real latency model, concurrency, crash recovery, or distributed state.
- Each scenario contains one logical charge or refund. Duplicate detection is intentionally narrow and does not yet cover multiple resources or related operations.
- Seeds select deterministic target/amount data in a fixed matrix or a declared file expansion; this is not random/property-based fuzzing or coverage measurement.
- Lookup staleness is an all-or-nothing declared fault, not an unavailable or eventually consistent reconciliation model.
- The trace hash detects reproduction drift; it does not prove that the scenario model matches an external provider.
- JUnit is emitted directly for this simple suite and has no external CI-consumer conformance testing.
- No MCP/OpenShield adapter, AgentBench runner, wireclaw importer, network capture, model call, real payment, or hosted dashboard was run.
