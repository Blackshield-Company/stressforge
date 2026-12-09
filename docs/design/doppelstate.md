# Doppelstate: stateful simulators from captured API traffic

**Status: design brief only; no implementation.**

**Public repository:** [Blackshield-Company/doppelstate](https://github.com/Blackshield-Company/doppelstate).

## Purpose

Doppelstate would turn sanitized API captures into local, stateful test doubles that reproduce resource transitions and failure ambiguity. Unlike a static mock that returns a recorded response regardless of history, a Doppelstate simulator would know whether an operation committed, what a later lookup should reveal, and when a retry creates a duplicate.

## Construction brief

Start with a reviewed capture and redact credentials, tokens, personal data, and secret payload fields. Group requests by service and resource, normalize volatile transport details, and infer candidate operations from repeated request/response shapes. A human-readable state machine should be the intermediate artifact: resources, legal transitions, identity keys, error classes, and evidence available to callers.

Generate identifiers, clocks, and ordering from explicit scenario seeds. Initial state belongs in the artifact, and every mutation should emit an ordered transition. Replay must compare both responses and final state. Unknown requests should fail loudly rather than silently falling through to a live service.

Fault injection needs a precise commit point. A timeout or rate limit can occur before a transition; disconnect-after-commit must apply the transition and then hide the response. Other useful schedules include delayed visibility, stale reads, partial batches, and contradictory responses, each with deterministic ordering rather than sleeps or random global state.

## Validation and limits

Conformance fixtures should replay captured baseline interactions, then probe retries and lookups that the original capture did not contain. A capture demonstrates observed behavior, not a complete API contract, so inferred transitions need confidence and review metadata. Contract schemas, producer fixtures, and targeted live contract tests can supplement captures without becoming part of deterministic replay.

The first useful Doppelstate simulator is deliberately narrow: one payment-like resource with charge, refund, and operation lookup, plus pre-commit errors and post-commit disconnects. Broader protocol claims require evidence across more services and captures.
