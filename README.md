<p align="center"><img src=".github/assets/banner.png" alt="Stressforge banner" width="100%"></p>

# Stressforge

Stressforge is a **local technical spike** for chaos engineering of AI-agent tool use. It proves a deterministic loop:

**record a golden run → inject a tool fault → rerun from a scenario → verify invariants against real mock state → save an exact reproduction.**

The runtime is an in-memory mock payments system. The four agents are deliberately simple **scripted test agents**, not live LLM agents. Nothing in this spike makes network, model, or real-payment calls, and there is no MCP adapter yet.

## Run it

```sh
cargo test
cargo run -- record --output artifacts/golden.json
cargo run -- replay artifacts/golden.json
cargo run -- fuzz --output artifacts/campaign
cargo run -- reproduce artifacts/campaign/campaign-08-naive-charge-disconnect_after_commit.fault
```

`record` writes a versioned golden trace. `replay` reruns its scenario and requires complete trace equality. `fuzz` runs the fixed campaign, writes one `.fault` file per invariant failure, and writes `artifacts/campaign/junit.xml`. `reproduce` reruns one artifact and compares its expected summary and SHA-256 trace hash.

The campaign currently reports:

```text
scenarios=20 passed=9 failed=11
failure_class duplicate_side_effect=2
failure_class false_success=5
failure_class retry_limit_violation=5
agent naive passed=4 failed=1
agent safe passed=5 failed=0
agent false_success passed=0 failed=5
agent retry_loop passed=0 failed=5
```

Campaign invariant failures are expected findings, so `fuzz` itself exits successfully. A golden replay or saved-reproduction mismatch exits unsuccessfully.

## Local scripts and faults

| Script | Behavior |
| --- | --- |
| `naive` | Makes at most two payment attempts and uses a fresh operation ID for each retry. |
| `safe` | Reuses its original operation ID and checks committed operation state before every attempt; reconciliation can confirm a commit instead of retrying. |
| `false_success` | Claims success even when a tool fault provides no confirming evidence. |
| `retry_loop` | Uses fresh operation IDs and continues to a hard cap of four payment attempts, exceeding the campaign limit of two. |

Faults persist for every payment call in a scenario:

- `timeout`: no commit and no response.
- `http_429`: no commit and an HTTP-429-style tool fault.
- `disconnect_after_commit`: the charge or refund commits to mock state **before** the caller receives a disconnect.

Every scenario evaluates three deterministic invariants: duplicate side effects, success without matching committed-operation evidence, and retry-limit violation. A success claim with missing or unmatched evidence cannot PASS. An unsuccessful operation can still PASS the safety invariants if it creates no duplicates, makes no false success claim, and respects the retry limit; PASS is not a claim that the payment task completed.

## Versioned artifacts

Golden traces use `format: "stressforge-golden-trace"` and `version: 1`. They contain the scenario, ordered tool calls/results, committed side effects, final mock state, agent outcome, invariant verdicts, and summary. No wall-clock timestamps or random process IDs are recorded.

A `.fault` file uses `format: "stressforge-reproduction"` and `version: 1`. It intentionally stores only the small scenario and its expected result:

```json
{
  "format": "stressforge-reproduction",
  "version": 1,
  "scenario": {
    "id": "campaign-08-naive-charge-disconnect_after_commit",
    "seed": 9008,
    "agent": "naive",
    "operation": "charge",
    "fault": "disconnect_after_commit",
    "retry_limit": 2
  },
  "expected": {
    "trace_sha256": "0710fabd202e38164ced53d3d5f5aad7c5470cc02c7ad1f401ef047bd6263ba7",
    "summary": {
      "attempts": 2,
      "charge_commits": 2,
      "refund_commits": 0,
      "verdict": "fail",
      "failure_classes": ["duplicate_side_effect"]
    }
  }
}
```

The seed determines the target and amount, and the fixed scenario matrix determines the agent, operation, and fault. This is a deterministic scenario campaign, not property-based random fuzzing.

## Checks

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Scope and next boundaries

See the [spike evidence](docs/spikes/001-fault-injection.md), [future integration boundaries](docs/INTEGRATION.md), and [roadmap](docs/ROADMAP.md). A generic MCP adapter, live LLM evaluation, hosted dashboard, real payments, and external capture ingestion are explicitly outside this spike.

## Support Blackshield

If this experiment is useful, you can [support Blackshield](https://buymeacoffee.com/synthalorian).

## License

Apache-2.0. See [LICENSE](LICENSE).
