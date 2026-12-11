# Changelog

## Unreleased

- Bound retry limits to 64 and apply shared scenario validation to campaign expansion, reproduction, and minimization.
- Use four-digit indices for file-campaign scenario IDs and reject unsafe output-path IDs.
- Limit cleanup to `campaign-*.fault`, remove matching stale symlinks, and write campaign artifacts through temporary files and atomic renames.
- Add `CampaignReport.selected_invariants` and top-level JSON `selected_invariants`. Unselected failure-class counts are now `null` in JSON, Markdown, summary text, and campaign stdout; text output also includes a `selected_invariants=` line.
- Return a `conflict` fault without another payment record when an operation ID is reused with different parameters. The 20 built-in campaign trace digests are unchanged.
- Clarify that `duplicate_delivery` changes only the recorded trace and does not deliver a second result to the agent.
