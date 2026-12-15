---
artifact: store-perf-shared-sqlite-pool
author_role: planner
phase: store-perf/shared-sqlite-pool
type: plan
created: 2026-12-10
summary: Pool lifecycle and caller contract for the operational SQLite store.
---

## Summary

The operational store uses one process-wide SQLite pool for async and synchronous callers. Desktop startup initializes the pool before run recovery.

## Requirements

- R1. Use the operational store's managed pool for all operational document queries.
- R2. Await the async store API from async commands that read or write operational documents.
- R3. Use the shared runtime bridge for synchronous callers such as the state CLI.
- R4. Run schema setup when the pool opens. Set connection pragmas on each physical connection when it opens.
- R5. Preserve legacy snapshot import and linked worktree identity.
- R6. Preserve execution revision checks and transactional document updates.

## Constraints

- C1. Keep the production database path and schema compatible with existing installations.
- C2. Isolate test databases from the production store and from other test processes.
- C3. Log startup initialization failures. Let later store operations retry initialization.

## Non-Goals

- Reactive IPC events and polling changes.
- Transition guard wiring.
- Relational schema migration and cursor-based event replay.
