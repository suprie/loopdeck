---
artifact: modularize-consolidate-app-state
author_role: planner
phase: modularize/consolidate-app-state
type: plan
output_type: code-branch
created: 2026-12-06
summary: Group AppState locks by domain and document the existing lock acquisition order.
---

## Summary

Group the locks in `src-tauri/src/commands/state.rs` by the work they protect.
The base has seven mutex-protected maps and one set beside the configuration mutex.

## Requirements

- R1. Group session handles and pending turn slots in a session state struct.
- R2. Group queued run handles and multi-agent coordination in run state.
- R3. Use one constructor at Tauri startup and in test fixtures.
- R4. Document lock order for run admission, session lookup, pending slots, and per-project manifest operations.
- R5. Release lookup guards before awaiting per-project locks.

## Constraints

- C1. Preserve the existing mutex types, keys, and guard lifetimes.
- C2. Keep configuration in its own mutex.
- C3. Keep each command on its existing IPC entry point.

## Non-Goals

- Execution semantics, scheduling policy, and SQLite schemas
- UI layouts and new product features
- Contracts under `docs/epics/execution-foundations/`
- Other loops in the codebase modularization PRD
