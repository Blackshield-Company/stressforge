# Changelog

## Unreleased

- Breaking: `CampaignFile` has a new public `matrix` field, so downstream struct literals must provide it. New `Fault::ScheduledLatency`, `Fault::ScheduledTimeout`, and `TraceEvent::ScheduledLatencyObserved` variants break exhaustive downstream matches; `Fault` and `TraceEvent` are now `#[non_exhaustive]` to make future variant additions non-breaking.
- Add opt-in campaign `matrix` expansion across agents, fault sets, and explicit seeds with deterministic ordering, duplicate/product/input bounds, and per-agent Markdown totals. Existing scenario-list campaigns and built-in trace digests are unchanged.
- Add `stressforge init` to create a no-clobber external-agent project containing a standard-library Python agent, runnable external matrix campaign, and README.
- Run Unix external agents in their own process group and signal that group on timeout or error cleanup; non-Unix cleanup remains direct-child-only, and descendants that escape the group remain outside the boundary.
- Add deterministic `scheduled_latency` and `scheduled_timeout` faults keyed by 1-based payment-attempt ordinal, with explicit commit/no-commit effects, logical trace metadata only, and no wall-clock sleeping.
- Add `compare --markdown`, `--fail-on-removed`, and `--fail-on-changed`; output is emitted before the documented exit-3 gate and default regression behavior is unchanged.
- Add multiple-in-flight MCP response/capture ordering coverage and an exact protocol support matrix without claiming formal conformance.
- Bound campaign file input to 16 MiB and validate direct scheduled-fault execution before running an agent.
- Polish top-level help with external-agent scope and the stable exit-code summary.

- Breaking: `run_scenario` now returns `Result` and rejects external agents instead of manufacturing a failed trace; external `.fault` files remain unsupported by the scripted minimizer. `ExternalOptions` also includes campaign-byte and environment controls.
- Bound retry limits to 64 and apply shared scenario validation to campaign expansion, reproduction, and minimization.
- Use four-digit indices for file-campaign scenario IDs and reject unsafe output-path IDs.
- Limit cleanup to `campaign-*.fault`, remove matching stale symlinks, and write campaign artifacts through temporary files and atomic renames.
- Add `CampaignReport.selected_invariants` and top-level JSON `selected_invariants`. Unselected failure-class counts are now `null` in JSON, Markdown, summary text, and campaign stdout; text output also includes a `selected_invariants=` line.
- Return a `conflict` fault without another payment record when an operation ID is reused with different parameters. The 20 built-in campaign trace digests are unchanged.
- Breaking: `duplicate_delivery` now adds observation events to scripted traces, so affected saved traces and reproductions have new hashes and older trace readers reject the new event. Built-in campaign traces are unchanged because they do not select this fault.
- Add `stressforge run` for direct-argv external agent subprocesses and explicit external campaigns, with bounded NDJSON, 256-byte protocol identifiers/targets, total campaign trace bytes, overall/idle/write timeouts including startup, stale-report cleanup, optional empty subprocess environments, duplicate acknowledgements, and deterministic traces.
- Add opt-in `bounded_total_attempts`, `refund_without_charge`, and `amount_mismatch` invariants. Null scenario selections retain the original three invariants and built-in trace hashes.
- Add `stressforge compare` with validated bounded report readers, stable-ID regression/fix classification, definition-change reporting, deterministic JSON/human output, and exit code 3 for regressions. Reports with only the original three failure-class keys remain compatible.
- Expose versioned campaign report serialization types and enrich JUnit with trace hashes, reproduction metadata, and invariant evidence properties. Built-in agents retain `scripted.*` classnames; external agents use `external.*`.
- Add opt-in `stressforge-mcp-capture/v2` via `mcp-proxy --raw-capture`. Malformed downstream events contain only fixed-size redacted metadata and hashes, never raw bytes; capture v1 remains the default and unchanged. Capture writes now replace destination symlinks by atomic rename.
- Reject a symlinked final campaign output directory, replace destination file symlinks by atomic rename, and follow symlinked ancestor directories like ordinary shell redirection. Bound external-agent timeout configuration to one hour.
- Validate campaign-report invariant selections, verdict/class consistency, exact reproduction names, per-agent totals, and failure-class totals during comparison. Treat null and explicit default scenario invariant selections as identical definitions.
- Validate external options before campaign cleanup, remove stale campaign reproductions on failed runs, and document that `--env-clear` empties `PATH` and therefore requires an absolute agent command.
