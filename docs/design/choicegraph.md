# Choicegraph: verified decision-fork mining

**Status: design brief only; no implementation.**

**Public repository:** [Blackshield-Company/choicegraph](https://github.com/Blackshield-Company/choicegraph).

## Purpose

Choicegraph would mine judgment data from parallel agent trajectories that begin at the same verified state and make different tool decisions. The useful unit is not a preference between two polished answers; it is a consequential fork: retry now, reconcile first, stop, ask for missing evidence, or choose a different operation.

## Mining brief

Normalize trajectories into a versioned event model and compute canonical hashes of the visible context and tool-visible state. Align parallel runs until the first semantic divergence, ignoring timestamps and other non-semantic fields. A candidate fork must share the same initial state hash and then differ in a tool call, arguments, ordering, or decision to stop.

Replay each branch from that state in an isolated deterministic simulator. Attach committed state transitions, agent claims, and evidence-backed invariant verdicts. A fork is **verified** only when its outcomes can be independently recomputed and the decisive difference is attributable to the branch rather than hidden state or scheduling noise. Preserve ties and trade-offs; do not force every fork into a winner/loser pair.

## Judgment export

A future JSONL export could contain fork ID, sanitized context references, initial-state hash, ordered pre-fork events, branch actions, resulting state hashes, verifier evidence, scenario/fault identity, and provenance. Labels should describe observable properties such as `avoided_duplicate`, `confirmed_before_retry`, or `exceeded_retry_limit`, not inferred intent. Include schema version and license/redaction metadata so datasets remain auditable.

## Safeguards and limits

Deduplicate near-identical branches, test for leakage between training and evaluation forks, and retain counterexamples where the usually safe choice performs worse. Never treat a model-generated critique as verification. Remove secrets and personal data before export, and keep raw payloads access-controlled when sanitization loses necessary context. Live-model comparisons must record model and prompt versions and must not be represented as deterministic merely because the simulator is deterministic.

The initial product question is narrow: can verified post-commit disconnect forks teach the value of reconciliation without also teaching unsafe hesitation in cases where no commit exists?
