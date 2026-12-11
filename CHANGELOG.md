# Changelog

## Unreleased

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
