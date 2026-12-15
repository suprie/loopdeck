---
artifact: modularize-split-run-queue
author_role: planner
phase: modularize/split-run-queue
type: plan
output_type: code-branch
created: 2026-12-06
summary: Extract the run queue executor, phase dispatch, and recovery helpers into dedicated Rust modules.
---

## Summary

Move unattended run execution into `src-tauri/src/run_executor/`. Keep the existing Tauri command entry points in `commands/run_queue`.

## Requirements

- R1. Put the executor loop and its run lifecycle helpers under `run_executor/`.
- R2. Put phase preparation, dispatch, and outcome handling under `run_executor/`.
- R3. Put phase recovery and retry helpers under `run_executor/`.
- R4. Preserve existing run executor and unattended queue unit tests.
- R5. Preserve Tauri command names, arguments, return types, and registration paths.

## Constraints

- C1. Preserve execution state transitions and the order of persistence and event emission.
- C2. Leave the verified changes in the worktree for LoopDeck delivery.

## Non-Goals

- Changes to execution semantics, scheduling policy, or SQLite schemas.
- UI redesign or new product features.
- Changes to contracts under `docs/epics/execution-foundations/`.
- Work assigned to other PRD loops.
