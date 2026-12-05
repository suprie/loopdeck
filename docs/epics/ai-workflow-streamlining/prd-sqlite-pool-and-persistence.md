---
prd: prd-sqlite-pool-and-persistence
epic: ai-workflow-streamlining
milestone: "0.6.0"
status: proposed
description: >
  Replace per-call thread/pool creation in operational_store.rs with a shared
  SQLite pool, push status events to retire 5-second UI polling, and wire
  existing pure transition guards.
order: 20
---

# PRD — SQLite Pool and Reactive Persistence

## Overview

Eliminate per-operation SQLite initialization overhead in
`src-tauri/src/operational_store.rs`, replace unconditional 5-second frontend
polling with backend push events, and wire the existing `transition.rs`
validation helpers into live run-queue and execution mutations.

## Problem Statement

Every call into `operational_store.rs` currently spawns a new `std::thread`,
constructs a fresh single-threaded Tokio runtime, opens a new `SqlitePool`, and
executes `CREATE TABLE IF NOT EXISTS` DDL before reading or writing a YAML blob.
Meanwhile, `RunQueuePanel` and `MorningReportTab` poll `get_run_status` /
`get_run_report` every 5 seconds unconditionally, and `transition.rs` remains
annotated with `#[allow(dead_code)]` in `lib.rs`.

## Goals

| Priority | Goal |
|---|---|
| P0 | Initialize a single shared `SqlitePool` and run schema/pragma setup once at app startup (with test-safe isolation). |
| P0 | Replace unconditional 5-second `setInterval` polling in `RunQueuePanel` and `MorningReportTab` with Tauri backend change events. |
| P1 | Wire `transition.rs` pure edge checks onto run-queue and execution mutations so invalid transitions always fail uniformly. |
| P1 | Remove stale `#[allow(dead_code)]` annotations on `transition` and `provider_event` once all intended paths are connected. |

## Non-Goals

- Replacing the relational schema migration planned in
  `execution-foundations/prd-operational-store.md`.
- Implementing full cursor-based event replay (covered by
  `execution-foundations/prd-run-event-replay.md`).
- Breaking compatibility with `.loopdeck/execution.yaml` and `.loopdeck/run-plan.yaml`
  reads/exports.

## Design

_Design stub — pool lifecycle ownership (managed Tauri state vs lazy singleton),
test DB isolation strategy, and Tauri event payload shape to be finalized
before implementation._

## Phases

### Phase 1 — Shared SQLite pool and startup DDL

- [ ] `store-perf/shared-sqlite-pool` Replace per-call `std::thread::spawn`, Tokio runtime creation, and `SqlitePool` construction in `operational_store.rs` with a shared managed pool.
- [ ] `store-perf/once-schema-init` Run SQLite `PRAGMA` configuration and schema initialization once per database handle instead of on every document read or write.

### Phase 2 — Reactive IPC and transition wiring

- [ ] `store-perf/push-run-status-events` Emit Tauri events on run-plan and delivery/report mutations so `RunQueuePanel` and `MorningReportTab` refresh reactively instead of polling every 5 seconds.
- [ ] `store-perf/wire-dead-code-foundations` Wire `transition.rs` edge validation into run-queue and execution state mutations and remove unused `#[allow(dead_code)]` attributes in `lib.rs`.

### Phase 3 — Verification

- [ ] `store-perf/benchmark-and-test-store` Add concurrent read/write, parallel-phase contention, and reactive event-refresh tests covering the pooled store and UI hooks.

## Open Questions

- Should `operational_store` expose async methods directly to async Tauri
  commands while keeping a thin `block_in_place` / handle wrapper only for
  remaining sync callers?
