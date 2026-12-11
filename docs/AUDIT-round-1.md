# Round 1 audit

## Baseline

- `cargo test --all` passes 35 tests: 4 MCP unit tests, 23 MCP stdio integration tests, and 8 scripted-runtime integration tests.
- The repository has Apache-2.0 licensing, a Rust stable CI workflow, and gitignore entries for `/target/`, `/artifacts/`, and profiler output.
- No case-insensitive occurrences of `faultline`, `crossroads`, or `twin` remain in repository contents or tracked file names.
- The scripted runtime has deterministic record/replay, a fixed 20-scenario campaign, three fault types, three invariants, `.fault` reproductions, and JUnit output.
- The MCP proxy already has bounded line readers, capture limits, bounded writer queues, shutdown deadlines, malformed-input handling, and substantial subprocess integration coverage.

## Confirmed findings

1. Reusing a campaign output directory can leave stale `.fault` files from an earlier run. The current writer does not remove old reproductions before writing the new campaign.
2. CI runs the required formatting, Clippy, and test gates, but none uses `--locked`; dependency resolution can therefore differ from the checked-in lockfile.
3. Campaign definitions are hard-coded. There is no versioned JSON campaign input, seeded expansion, configurable invariant selection, or campaign-specific retry limit.
4. The scripted runtime has no stale-read, partial-failure, duplicate-delivery, or metadata-bearing latency fault. Fault timing and state effects need explicit contracts before expansion.
5. Campaign output is limited to human-readable stdout and JUnit. There is no stable machine-readable JSON or Markdown report and no opt-in nonzero exit for invariant violations.
6. `.fault` reproduction is exact but there is no deterministic fault-set minimizer.
7. The MCP slice supports only one selected `http_429` or `disconnect_after_commit` fault. Existing adversarial coverage is strong, but malformed downstream traffic currently has no raw-byte capture representation.

## Documentation and scope risks

- README examples and artifact hashes describe the fixed campaign and must be rechecked after runtime or artifact changes.
- The mock payment runtime does not model an external provider; passing invariants applies only to the explicit local model.
- Determinism claims must distinguish sequential scripted campaigns from concurrently scheduled MCP traffic.
- New report formats and campaign schemas need explicit format/version validation and malformed-input tests.

## Review fixes

- Bounded `retry_limit` at 64 during campaign expansion, reproduction, and minimization; added shared scenario validation and rejection tests for `4294967295`, malformed invariants, faults, and unknown fields.
- Restricted cleanup to `campaign-*.fault`, preserved other reproductions, handled stale symlinks, and switched campaign artifacts to temporary-file writes followed by rename.
- Validated campaign scenario IDs before output changes, adopted four-digit file-campaign indices, and added the minimization-fault const assertion.
- Added selected-invariant report metadata and `null` counts for unselected invariants across JSON, Markdown, and text; corrected the report documentation.
- Clarified that `duplicate_delivery` affects only the trace and documented stdout, report, and public API changes in `CHANGELOG.md`.
- Made conflicting operation-ID reuse return a `conflict` fault without a second record and pinned all 20 built-in campaign trace digests.
- Deferred MCP raw-byte capture for malformed downstream traffic; this review did not expand the MCP capture representation.
