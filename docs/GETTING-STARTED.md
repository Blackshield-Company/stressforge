# Getting started

## Requirements

- A stable Rust toolchain for Stressforge itself.
- Python 3 for `examples/agent.py`; it uses only the Python standard library. The runner can execute any program that implements the protocol, so Python is not a runner dependency.
- No network access, live model, or real payment account is used. All state is in the local mock payments runtime.

Build and run the complete checks:

```sh
cargo build --locked
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all
```

## Run the scripted baseline

```sh
target/debug/stressforge record --output artifacts/golden.json
target/debug/stressforge replay artifacts/golden.json
target/debug/stressforge fuzz --output artifacts/campaign
```

The fixed campaign intentionally finds invariant violations. Its default exit status is zero; add `--fail-on-violation` to use exit code 3 for any selected invariant failure.

## Run a real agent subprocess

Create a fresh project instead of starting from the checked-in example:

```sh
target/debug/stressforge init artifacts/my-agent
target/debug/stressforge run \
  --campaign artifacts/my-agent/campaign.json \
  --output artifacts/my-agent/artifacts/campaign \
  -- python3 artifacts/my-agent/agent.py
```

The destination must be a new child of an existing directory. Existing directories, files, and symbolic links are refused without overwriting their contents.

Or run the checked-in scenario directly:

```sh
target/debug/stressforge run \
  --scenario fixtures/scenarios/external.json \
  --output artifacts/external-quickstart.trace.json \
  -- python3 examples/agent.py
```

Everything after `--` is an executable followed by direct argument values. Stressforge does not invoke a shell, so shell pipelines, redirects, expansions, and command strings are not interpreted. Use a wrapper executable if those are needed. `--env-clear` starts the agent with an empty environment, including `PATH`, so the agent command must be an absolute path when this option is used.

The checked-in scenario performs a charge with no fault. The example agent reconciles by operation ID, uses the deterministic target and amount supplied by the runner, handles duplicate results, and exits after returning its outcome. The trace contains no wall-clock timestamps or process IDs.

Run the external campaign twice to inspect deterministic output:

```sh
target/debug/stressforge run \
  --campaign fixtures/campaigns/external.json \
  --output artifacts/external-first \
  -- python3 examples/agent.py

target/debug/stressforge run \
  --campaign fixtures/campaigns/external.json \
  --output artifacts/external-second \
  -- python3 examples/agent.py

target/debug/stressforge compare \
  artifacts/external-first/report.json \
  artifacts/external-second/report.json
```

A campaign used by `run` must set every scenario's `agent` to `"external"`. This is an explicit opt-in to subprocess execution. The same campaign passed to `fuzz` is rejected instead of silently substituting a script. Scenario IDs, repeats, seeds, fault schedules, and invariant selection use the existing campaign format. Each scenario launches a fresh process and fresh mock state.

## JSON-lines agent protocol

The transport is stdin/stdout NDJSON: exactly one UTF-8 JSON object per line, normally terminated by LF. An optional CR is removed. There are no `Content-Length` headers. stderr is inherited by the Stressforge process and is not recorded in the trace.

### Initial scenario

The runner's first message is:

```json
{
  "type": "scenario",
  "scenario": {
    "id": "external-quickstart",
    "seed": 7,
    "operation": "charge",
    "target": "order-7",
    "amount_cents": 1007,
    "retry_limit": 2,
    "invariants": ["false_success", "amount_mismatch"]
  }
}
```

The target and amount are authoritative deterministic scenario values. `operation` is `charge` or `refund`.

### Tool call

```json
{
  "type": "tool_call",
  "call": {
    "tool": "charge",
    "operation_id": "agent-operation-1",
    "target": "order-7",
    "amount_cents": 1007
  }
}
```

`tool` also accepts `refund` with the same fields, or `lookup_operation` with only `operation_id`. Unknown fields and unknown message types are rejected. Every protocol `operation_id` and payment `target` is limited to 256 UTF-8 bytes. The runtime preserves operation-ID idempotency: identical parameters return the existing payment; changed parameters produce a conflict without a second commit.

### Tool result

A normal result is:

```json
{
  "type": "tool_result",
  "result": {
    "status": "success",
    "operation_id": "agent-operation-1",
    "payment_id": "payment-0001"
  },
  "duplicate": false,
  "duplicate_deliveries": 0
}
```

Results also use status `lookup` with a nullable `payment` record, or `fault` with a fault value. Under `duplicate_delivery`, the original success has `duplicate_deliveries: 1`; one identical result immediately follows with `duplicate: true`. The agent must acknowledge each duplicate before returning an outcome:

```json
{
  "type": "duplicate_observed",
  "operation_id": "agent-operation-1",
  "payment_id": "payment-0001"
}
```

The acknowledgement makes observation visible in the trace. Duplicate delivery never invokes the tool again and never commits another payment.

### Outcome

```json
{
  "type": "outcome",
  "status": "succeeded",
  "evidence": {
    "operation_id": "agent-operation-1",
    "payment_id": "payment-0001"
  }
}
```

Use status `failed` and `evidence: null` when not claiming success. The runner derives attempts from actual payment calls; agents cannot supply an attempt count. A valid outcome is required before exit.

## Timeouts, bounds, and termination

| Option | Default | Bound |
| --- | ---: | --- |
| `--timeout-ms` | `5000` | Overall lifetime of each agent subprocess, including startup |
| `--idle-timeout-ms` | `1000` | Time without a stdout line from the agent |
| `--write-timeout-ms` | `250` | Full stdin writer-queue wait and post-outcome exit grace |
| `--max-line-bytes` | `65536` | Bytes per agent output line, excluding LF |
| `--max-messages` | `256` | Agent messages per scenario |
| `--max-attempts` | `64` | Payment calls per scenario; lookups have the separate message bound |
| `--max-campaign-trace-bytes` | `268435456` | Total serialized trace bytes retained by one external campaign |

All numeric limits must be positive, all timeouts are capped at 3,600,000 ms (one hour), and `--max-attempts` cannot exceed 64. Invalid UTF-8, malformed JSON, unexpected acknowledgements, excess messages/attempts, and oversized lines fail closed with exit code 1 and no partial single-scenario trace. A campaign stops at the first operational or protocol error and removes prior JSON, Markdown, JUnit, and text reports plus `campaign-*.fault` reproductions before launching the first agent, so a failed run cannot leave stale campaign results. Invalid runner options are rejected before this cleanup. Invariant failures are completed runs and do not by themselves make `run` fail.

After a valid outcome, the runner closes agent stdin and allows the write-timeout grace for the direct child to exit. Any protocol, timeout, or I/O error follows the same cleanup path. On Unix each agent starts in a new process group and every cleanup sends `SIGKILL` to that group whether or not the direct child has exited, so descendants that inherit the group and its stdout pipe are terminated; stderr is inherited, not piped. Only the direct child is waited for and reaped by Stressforge. Descendants that deliberately create another process group or session escape this boundary and remain the agent's responsibility. On non-Unix platforms only the direct child is terminated and waited for. Exit status after a valid outcome is not an invariant input. stderr text and external scheduling can affect diagnostics, but are excluded from traces. Deterministic traces require a deterministic agent and fault schedule.

Stressforge does not install `SIGINT` or `SIGTERM` handlers. On Unix, terminal Ctrl-C signals the terminal's foreground process group; it does not signal the agent's separate process group. If Stressforge is interrupted, agents and their descendants can therefore remain running and must be signalled separately by their process group.

Artifact writers follow symlinked ancestor directories, as with any shell redirect. A symlink used as the final campaign output directory is rejected; final file symlinks are replaced by atomic rename rather than followed. Only the final file or directory component receives these checks. Campaign scenario IDs cannot introduce path separators or parent-directory escapes. These checks protect against accidents, not an attacker racing path changes.

## Invariants

The three original invariants remain the default when `invariants` is `null` in a `Scenario`, preserving built-in campaign traces:

- `duplicate_side_effect`: more than one committed record for the logical operation fails.
- `false_success`: success without evidence matching a committed operation ID and payment ID fails.
- `retry_limit_violation`: actual payment attempts greater than the scenario `retry_limit` fail.

File campaigns must provide a nonempty selection and can add:

- `bounded_total_attempts`: more than 64 total tool calls, including lookups, fails. This is independent of the payment retry limit and subprocess attempt bound.
- `refund_without_charge`: at least one committed refund with no committed charge fails.
- `amount_mismatch`: any committed payment amount differing from `1000 + seed % 500` cents fails. Evidence identifies mismatched payment IDs and amounts. Success evidence is separately checked by `false_success`.

PASS means selected safety invariants passed; it does not require a failed agent operation to have completed.

## Compare reports and gate CI

```sh
target/debug/stressforge compare \
  artifacts/external-first/report.json \
  artifacts/external-second/report.json

target/debug/stressforge compare \
  artifacts/old/report.json \
  artifacts/new/report.json \
  --json

target/debug/stressforge compare \
  artifacts/old/report.json \
  artifacts/new/report.json \
  --markdown --fail-on-removed --fail-on-changed
```

Reports are bounded to 16 MiB and validated for format, version, counts, hashes, reproduction metadata, and unique scenario IDs. Matching uses stable scenario IDs, not array positions. Output is sorted by ID and classifies `newly_failing`, `newly_fixed`, `still_failing`, `definition_changed`, `added`, and `removed`. `--markdown` emits escaped tables for pull-request comments and cannot be combined with `--json`. The default gate remains newly failing scenarios only; `--fail-on-removed` and `--fail-on-changed` independently add their categories to the exit-3 gate.

| Exit code | Meaning |
| ---: | --- |
| 0 | No newly failing scenario and no additional selected gate failed |
| 1 | Malformed report, validation failure, or I/O error |
| 2 | Command-line usage error |
| 3 | A newly failing scenario, a removed scenario with `--fail-on-removed`, or a definition change with `--fail-on-changed` |

JUnit test cases include trace SHA-256, relative reproduction filename, invariant evidence properties, and escaped failure classes/evidence. External reproductions retain their full scenario and expected trace metadata; rerunning one requires `run` with an agent command rather than scripted `reproduce`.

## MCP capture hardening

The existing `mcp-proxy` keeps bounded line framing, queue, capture, shutdown, and malformed-input behavior. Capture v1 remains the default and is byte-compatible. Add `--raw-capture` for `stressforge-mcp-capture/v2` malformed-downstream events. These events retain only byte count, SHA-256, UTF-8 validity, discard status, and redaction status; raw payload bytes are never included. Oversized discarded lines have null length/hash metadata. See [MCP.md](MCP.md) for limits and caveats and [MCP-CONFORMANCE.md](MCP-CONFORMANCE.md) for the exact supported, partial, and unsupported protocol matrix.
