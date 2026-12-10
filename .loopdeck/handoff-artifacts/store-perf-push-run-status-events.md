---
artifact: store-perf-push-run-status-events
author_role: planner
phase: store-perf/push-run-status-events
type: plan
output_type: code-branch
created: 2026-12-10
summary: Refresh run status and morning reports through Tauri events after project data changes.
---

## Summary

Use `run-status-changed` to signal that the current project data has changed. Use the existing status and report commands to read the latest data.

## Requirements

- R1. Emit `run-status-changed` after a successful run-plan, delivery, or report write.
- R2. Send the canonical project path as `project_path` and the change kind as `kind`.
- R3. Use `run_plan`, `delivery`, and `report` for persisted changes. Use `activity` when the live run handle changes.
- R4. Use the same canonical project identity for the event and the subscriber.
- R5. Subscribe before the first read. Refresh `RunQueuePanel` and `MorningReportTab` through the existing status and report commands.
- R6. Release subscriptions when the consumer closes or changes projects. Discard obsolete read results.

## Constraints

- C1. Keep the worktree available for executor delivery after verification.
- C2. Keep existing legacy YAML reads and exports compatible.

## Non-Goals

- SQLite pool and schema changes.
- Transition guard wiring.
- Cursor-based event replay.
