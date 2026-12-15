---
artifact: store-perf-wire-dead-code-foundations
author_role: planner
phase: store-perf/wire-dead-code-foundations
type: plan
created: 2026-12-10
summary: Define the lifecycle checks for queue and execution mutations, including retries and verified delivery recovery.
---

## Summary

Queue and execution mutations use the lifecycle rules in `src-tauri/src/transition.rs`.
The phase keeps the existing serialized state formats.

## Requirements

- R1. Validate phase status changes before saving the run plan.
- R2. Validate execution promotion and resolution before saving the new revision.
- R3. Use the retry rule to start another attempt after an unsuccessful phase.
- R4. Use verified delivery evidence to reconcile an earlier phase status.
- R5. Return `AppError::InvalidTransition` for rejected edges.
- R6. Remove the dead-code attributes on `transition` and `provider_event` in `src-tauri/src/lib.rs`.

## Constraints

- C1. Preserve pre-dispatch failure, cancellation, and park paths.
- C2. Preserve idempotent retry of delivery bookkeeping when the same delivery was already recorded.
- C3. Preserve execution revision checks and compatibility with existing state snapshots.

## Non-Goals

- Changes to SQLite pooling or schema.
- Changes to reactive IPC or event replay.
