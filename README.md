<p align="center"><img src=".github/assets/banner.png" alt="Stressforge banner" width="100%"></p>

# Stressforge

Stressforge is a **local technical spike** for chaos engineering of AI-agent tool use. It proves a deterministic loop:

**record a golden run → inject a tool fault → rerun from a scenario → verify invariants against real mock state → save an exact reproduction.**

The original runtime is an in-memory mock payments system. The four built-in agents are deliberately simple **scripted test agents**. The `run` command also launches a user-supplied external agent subprocess over a documented JSON-lines protocol, and an **experimental real MCP stdio proxy vertical slice** launches a local downstream subprocess. Built-in scenarios and the development MCP fixture make no network, model, or real-payment calls. External agents are arbitrary user code: they can make network calls and inherit the full process environment by default, including credentials. Use `--env-clear` to start an agent with an empty environment, including `PATH`; the agent command must then be an absolute path. The proxy is not complete MCP or replay support.

## Run it

```sh
cargo test
cargo run -- record --output artifacts/golden.json
cargo run -- replay artifacts/golden.json
cargo run -- fuzz --output artifacts/campaign
cargo run -- reproduce artifacts/campaign/campaign-08-naive-charge-disconnect_after_commit.fault
```

`record` writes a versioned golden trace. `replay` reruns its scenario and requires complete trace equality. `fuzz` runs the fixed campaign, writes one `.fault` file per invariant failure, and writes JUnit, JSON, Markdown, and human-summary reports. `reproduce` reruns one artifact and compares its expected summary and SHA-256 trace hash.

Run a real local agent process (the example requires Python 3, standard library only):

```sh
cargo build --locked
target/debug/stressforge run \
  --scenario fixtures/scenarios/external.json \
  --output artifacts/external-quickstart.trace.json \
  -- python3 examples/agent.py
```

The executable and arguments after `--` are passed directly without a shell. See [docs/GETTING-STARTED.md](docs/GETTING-STARTED.md) for the protocol, limits, campaign execution, and termination semantics.

Scaffold a separate external-agent project with a Python template and a runnable matrix campaign:

```sh
target/debug/stressforge init artifacts/external-project
target/debug/stressforge run \
  --campaign artifacts/external-project/campaign.json \
  --output artifacts/external-project/artifacts/campaign \
  -- python3 artifacts/external-project/agent.py
```

`init` creates exactly `agent.py`, `campaign.json`, and `README.md` in a new directory. It refuses an existing file, directory, or symbolic-link destination and never overwrites an existing project.

The campaign currently reports:

```text
scenarios=20 passed=9 failed=11
selected_invariants=duplicate_side_effect,false_success,retry_limit_violation
failure_class duplicate_side_effect=2
failure_class false_success=5
failure_class retry_limit_violation=5
failure_class bounded_total_attempts=null
failure_class refund_without_charge=null
failure_class amount_mismatch=null
agent naive passed=4 failed=1
agent safe passed=5 failed=0
agent false_success passed=0 failed=5
agent retry_loop passed=0 failed=5
```

Campaign invariant failures are expected findings, so `fuzz` exits successfully by default; `--fail-on-violation` enables the documented exit-3 gate. A golden replay or saved-reproduction mismatch exits unsuccessfully. Before each campaign, only stale files and symlinks named `campaign-*.fault` are removed from the output directory; other `.fault` files, including minimizer output, and unrelated files are retained. Campaign artifacts are written to temporary files and renamed into place rather than written through destination symlinks. A symlink used as the final campaign output directory is rejected. Symlinked ancestor directories are followed, as with any shell redirect; only the final file or directory component receives these checks.

## JSON campaign files

Use `--campaign` to expand a versioned file instead of running the built-in matrix:

```sh
cargo run -- fuzz \
  --campaign fixtures/campaigns/basic.json \
  --output artifacts/custom-campaign
```

The checked-in example expands to four scenarios and produces two intentional duplicate-side-effect findings. The format is:

```json
{
  "format": "stressforge-campaign",
  "version": 1,
  "seed": 12000,
  "retry_limit": 2,
  "invariants": ["duplicate_side_effect", "false_success", "retry_limit_violation"],
  "scenarios": [
    {
      "id": "naive-disconnect",
      "agent": "naive",
      "operation": "charge",
      "faults": ["disconnect_after_commit"],
      "repeat": 2
    }
  ]
}
```

Each scenario specification accepts one `agent`, one `operation`, a `faults` list, and an optional positive `repeat` (default `1`). An empty fault list means no fault. Multiple terminal payment faults form an ordered schedule: the first payment attempt uses the first terminal fault, the second uses the second, and subsequent attempts cycle through the list. `stale_read` and `duplicate_delivery` are scenario-wide modifiers and do not occupy terminal schedule positions. Scenario IDs are `campaign-<four-digit-zero-based-index>-<specification-id>`; scenario seeds are the top-level seed plus that index. Expansion order, trace bytes, JUnit, and reproduction names are therefore identical for identical file input. At most 10,000 expanded scenarios, 16 faults per specification, and a retry limit of 64 are accepted.

A campaign may instead contain one `matrix` object and no `scenarios` list. The checked-in example runs 2 agents × 3 fault sets × 2 explicit seeds:

```sh
cargo run --locked -- fuzz \
  --campaign fixtures/campaigns/matrix.json \
  --output artifacts/matrix-campaign
```

The matrix has an `id`, one `operation`, and nonempty `agents`, `faults`, and `seeds` arrays. Each `faults` entry is a fault set: `[]` means no fault and multiple entries form the same combined schedule as a scenario `faults` list. Expansion crosses every agent with every fault set and every seed, in that nesting order. Seeds are used exactly as listed rather than derived from the top-level seed. IDs are `campaign-<index>-<matrix-id>-<agent>-f<fault-index>-s<seed-index>`. Empty dimensions, duplicates, nested combined faults, products above 10,000, and products whose count overflows are rejected before execution. Campaign files are bounded to 16 MiB. `report.md` includes an **Agents** table with passed/failed totals for every agent in the matrix.

`invariants` is a nonempty duplicate-free selection of `duplicate_side_effect`, `false_success`, `retry_limit_violation`, `bounded_total_attempts`, `refund_without_charge`, and `amount_mismatch`; saved reproductions retain that selection. The last three are opt-in: a null scenario selection retains the original three-invariant behavior and built-in trace hashes. `bounded_total_attempts` limits all tool calls, including lookups, to 64 independently of payment retries. `refund_without_charge` rejects committed refunds when no charge committed. `amount_mismatch` rejects committed amounts other than `1000 + seed % 500` cents. Unknown fields, bad versions, invalid or duplicate IDs, duplicate faults/invariants, nested or empty combined faults, zero latency metadata, zero repetitions, excessive expansion or retry limits, and seed overflow are rejected before execution. Saved reproductions and minimizer inputs apply the same scenario validation.

## Reports and exit codes

Every campaign writes four deterministic reports alongside its `.fault` reproductions:

- `junit.xml` for CI test reporters, with escaped failure evidence plus trace-hash, reproduction, and invariant-evidence properties.
- `report.json`, using `format: "stressforge-campaign-report"` and `version: 1`. It contains scenario/pass/fail counts, top-level `selected_invariants`, failure-class and per-agent counts, and an ordered `results` array with each complete scenario, summary, trace SHA-256, and relative reproduction filename. Unselected invariant counts are `null` in JSON, Markdown, and text rather than misleading zeroes. Reports have no timestamps or absolute paths.
- `report.md`, with count tables and one row per scenario.
- `summary.txt`, containing the same human-readable counts printed to stdout.

To gate CI on any selected invariant violation:

```sh
cargo run -- fuzz \
  --campaign fixtures/campaigns/basic.json \
  --output artifacts/gated-campaign \
  --fail-on-violation
```

That example still writes every report and reproduction, then exits `3` because its two duplicate-side-effect findings are present. Exit codes are stable:

| Code | Meaning |
| ---: | --- |
| `0` | Successful command; this includes ungated invariant findings and a gated campaign with no findings. |
| `1` | Operational, I/O, JSON/schema, downstream, replay-divergence, or reproduction-divergence error. |
| `2` | Command-line usage error reported by the argument parser. |
| `3` | `fuzz --fail-on-violation` completed and found at least one selected invariant violation, or `compare` found a newly failing scenario or another change selected by its fail flags. |

## Compare campaign reports

```sh
cargo run --locked -- compare \
  artifacts/old-campaign/report.json \
  artifacts/new-campaign/report.json
```

`compare` validates versioned reports up to 16 MiB, rejects duplicate scenario IDs, and matches by stable ID. Missing failure-class keys for unselected invariants are treated as `null`, so version-1 reports with the original three-class map remain readable. Deterministic human, `--json`, or `--markdown` output lists newly failing, newly fixed, still failing, definition-changed, added, and removed scenarios. Markdown includes summary and detail tables with escaped scenario IDs for pull-request comments. Exit codes are 0 for no selected gate failure, 1 for malformed input or I/O errors, 2 for usage errors, and 3 for newly failing scenarios. `--fail-on-removed` additionally gates removed scenarios and `--fail-on-changed` additionally gates definition changes; either can be used independently or together. Output is printed before an exit-3 gate is returned. Added scenarios that already fail and new failure classes on a scenario that remains failing are listed but do not independently trigger exit 3.

## Local scripts and faults

| Script | Behavior |
| --- | --- |
| `naive` | Makes at most two payment attempts and uses a fresh operation ID for each retry. |
| `safe` | Reuses its original operation ID and checks committed operation state before every attempt; reconciliation can confirm a commit instead of retrying. |
| `false_success` | Claims success even when a tool fault provides no confirming evidence. |
| `retry_loop` | Uses fresh operation IDs and continues to a hard cap of four payment attempts, exceeding the campaign limit of two. |

A single terminal fault applies to every payment call. A multi-fault schedule rotates terminal faults by payment-attempt ordinal as described above. Fault state effects are explicit:

- `timeout`: no commit and a synthetic timeout fault result.
- `timeout_with_metadata`: no commit and a fault containing `latency_ms`; write it as `{"timeout_with_metadata":{"latency_ms":250}}`. The metadata is deterministic and **does not sleep or measure real time**. Campaign files reject zero, missing, or unknown latency fields.
- `scheduled_timeout`: write `{"scheduled_timeout":{"steps":[1,3]}}`. Steps are unique, strictly increasing, 1-based **payment-attempt ordinals** from 1 through 64. Only listed attempts return `timeout` without committing; lookups do not consume steps and unmatched attempts do not cycle into a timeout.
- `scheduled_latency`: write `{"scheduled_latency":{"schedule":[{"step":2,"latency_ms":40}]}}`. The listed payment attempt records a `scheduled_latency_observed` trace event; by itself it executes normally and commits. Any combined terminal fault still determines the result. Latency is logical metadata from 1 through 3,600,000 ms; there is no wall-clock sleep. A combined fault may contain one schedule of each kind. Scheduled timeout takes precedence on its listed steps, while any ordinary terminal faults retain their normal rotation on other steps. Schedules contain 1–64 entries and reject empty, duplicate, unsorted, zero, and out-of-range values.
- `http_429`: no commit and an HTTP-429-style tool fault.
- `disconnect_after_commit`: the charge or refund commits to mock state **before** the caller receives a disconnect.
- `partial_failure`: the operation commits before an explicit `partial_failure` error, modeling a provider that reports failure despite applying the operation.
- `stale_read`: a scenario-wide modifier that makes every lookup return `payment: null` without changing committed state. Combined with post-commit faults, the safe script can retry its identical operation ID; the mock treats that exact retry idempotently and emits no second commit.
- `duplicate_delivery`: a scenario-wide modifier that delivers a second copy of each successful payment result to the agent and records both copies. Scripted agents record observation without another call. External agents receive `duplicate_deliveries: 1`, then the duplicate with `duplicate: true`, and must acknowledge it before the outcome. No additional attempt, commit, or fault-result duplication occurs.

The built-in campaign evaluates all three deterministic invariants; file campaigns evaluate their declared selection. A success claim with missing or unmatched evidence cannot PASS when `false_success` is selected. An unsuccessful operation can still PASS the safety invariants if it creates no duplicates, makes no false success claim, and respects the retry limit; PASS is not a claim that the payment task completed. Reusing an operation ID with identical operation, target, and amount is idempotent. Reusing it with any different parameter returns a `conflict` fault and does not create a second payment record.

## Experimental MCP stdio proxy

`mcp-proxy` is a real, newline-delimited JSON-RPC 2.0 stdio proxy around a downstream subprocess. This vertical slice supports `initialize` → `tools/list` → `tools/call` passthrough, notifications/cancellation, numeric and string IDs, versioned capture, and one selected `http_429` or `disconnect_after_commit` fault. It uses a local development fixture, not a live model or external service.

Build and run the baseline workflow exactly:

```sh
cargo build
target/debug/stressforge mcp-proxy \
  --scenario fixtures/mcp/passthrough.json \
  --capture artifacts/mcp/baseline.capture.json \
  -- target/debug/stressforge mcp-fixture \
  < fixtures/mcp/baseline.ndjson
```

The downstream executable and arguments go directly after `--`; no shell command string is used. The NDJSON demo performs initialize, initialized notification, tools/list, charge, and lookup. Its four responses are JSON-RPC messages on stdout, and the redacted capture is written to `artifacts/mcp/baseline.capture.json`.

Run the pre-commit rate-limit fault and safe post-commit reconciliation:

```sh
target/debug/stressforge mcp-proxy \
  --scenario fixtures/mcp/http_429.json \
  --capture artifacts/mcp/http-429.capture.json \
  -- target/debug/stressforge mcp-fixture \
  < fixtures/mcp/http_429.ndjson

target/debug/stressforge mcp-proxy \
  --scenario fixtures/mcp/disconnect_after_commit.json \
  --capture artifacts/mcp/disconnect.capture.json \
  -- target/debug/stressforge mcp-fixture \
  < fixtures/mcp/disconnect_after_commit.ndjson
```

For the naive duplicate workflow, reuse the disconnect scenario with the two-charge demo:

```sh
target/debug/stressforge mcp-proxy \
  --scenario fixtures/mcp/disconnect_after_commit.json \
  --capture artifacts/mcp/duplicate.capture.json \
  -- target/debug/stressforge mcp-fixture \
  < fixtures/mcp/duplicate.ndjson
```

In the 429 demo, `charge-429` returns `result.isError=true` and the lookup finds no payment. In the disconnect demo, `charge-disconnect` returns a synthetic JSON-RPC disconnect error after the real response is captured, and `lookup-original` finds `payment-0001`. In the duplicate demo, the new-operation-ID retry creates `payment-0002`; both lookups find their respective commits.

Captures default to the backward-compatible `stressforge-mcp-capture/v1`, ordered events, and no wall-clock timestamps. Recursive key-based capture redaction covers `authorization`, `api_key`, `apiKey`, `password`, `passwd`, `secret`, and `token`. `--raw-capture` opts into v2, which adds malformed-downstream metadata (byte count, SHA-256, UTF-8 validity, and discarded/redacted status) but never raw payload bytes; discarded oversized lines have null length/hash fields. This is **not a general PII or secret-detection guarantee**; review captures before sharing.

See [docs/MCP.md](docs/MCP.md) for architecture, scenario/capture formats, lifecycle, fault details, and non-goals, and [docs/MCP-CONFORMANCE.md](docs/MCP-CONFORMANCE.md) for the exact support matrix. The scope explicitly excludes Streamable HTTP, Content-Length framing, generic replay, full schema validation, live LLM evaluation, and an MCP timeout fault.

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

The seed determines the target and amount. Built-in scenarios use the fixed matrix; file scenarios use their declared expansion. This is deterministic scenario generation, not property-based random fuzzing.

## Reproduction minimization

A failing `.fault` can be shrunk to a minimum subset of its original faults. The checked-in example starts with four faults and minimizes to one:

```sh
cargo run -- fuzz \
  --campaign fixtures/campaigns/minimize.json \
  --output artifacts/minimizer
cargo run -- minimize \
  artifacts/minimizer/campaign-0000-combined.fault \
  --output artifacts/minimizer/minimized.fault
cargo run -- reproduce artifacts/minimizer/minimized.fault
```

The minimizer first requires the saved trace hash and summary to match and the scenario to FAIL. It flattens nested combined faults, then tests subsets by increasing cardinality and ascending bitmask of original fault positions. The first candidate that preserves at least one original failure class is therefore a deterministic minimum, including the empty set when no fault is needed. It writes a normal versioned `.fault` with a new expected trace and hash; `reproduce` verifies it exactly. At most 16 input faults (65,536 subsets) are accepted. Passing, divergent, malformed, and oversized artifacts are rejected with exit code `1`.

## Checks

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all
```

## Scope and next boundaries

See the [scripted-runtime spike evidence](docs/spikes/001-fault-injection.md), [experimental MCP proxy evidence](docs/spikes/002-mcp-stdio-proxy.md), [protocol scope](docs/MCP.md), [future integration boundaries](docs/INTEGRATION.md), and [roadmap](docs/ROADMAP.md). OpenShield remains the next capture consumer. Streamable HTTP, generic MCP replay, live LLM evaluation, hosted dashboard, real payments, and external-project changes are outside this slice.

## Support Blackshield

If this experiment is useful, you can [support Blackshield](https://buymeacoffee.com/synthalorian).

## License

Apache-2.0. See [LICENSE](LICENSE).
