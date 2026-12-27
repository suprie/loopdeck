---
title: AI Workflow Streamlining & Codebase Hardening
slug: ai-workflow-streamlining
milestone: "0.6.0"
status: proposed
started: 2026-12-05
owner: Suprie
description: >
  Let a developer launch, track, and review AI-assisted work in any repository
  without upfront PRD ceremony, while splitting oversized backend/frontend
  modules and eliminating SQLite and polling overhead.
---

# Epic — AI Workflow Streamlining & Codebase Hardening

## Motivation

Selasar has grown from a V1 repository scanner into an 80+ command multi-provider
orchestrator supporting Claude Code, Codex, DAG phase scheduling, worktree
isolation, and overnight runs. That rapid growth left three compounding
friction points:

1. **Codebase sprawl:** core modules (`commands/run_queue.rs`, `epic.rs`,
   `claude_session.rs`, `codex_session.rs`, `Chat.tsx`, `AgentPanel.tsx`) have
   grown to 1,200–4,000 lines each, `lib.rs` carries a duplicate IPC handler
   entry (`get_phase_recovery`), and `AGENTS.md` / UI copy still mix V1 and
   `Selasar` naming.
2. **Store and polling overhead:** `operational_store.rs` still spawns a new
   thread, Tokio runtime, and `SqlitePool` with `CREATE TABLE IF NOT EXISTS`
   DDL on every document read/write, while `RunQueuePanel` and
   `MorningReportTab` poll every 5 seconds unconditionally.
3. **High ceremony for normal AI projects:** users get the best tracking only
   when work is authored as `Epic -> PRD -> Phase -> Loop` markdown inside
   Selasar, and must navigate overlapping queue/night/agent surfaces.

This epic complements `execution-foundations` (which owns the relational
operational store schema, event replay cursor, and attention summary) by
modularizing the oversized files, fixing pooled SQLite access and reactive
updates, and adding a zero-ceremony path for day-to-day AI project management.

## Scope

- Fix immediate IPC registration and documentation/branding drift (`lib.rs`,
  `AGENTS.md`, `LoopDeck` vs `Selasar` copy).
- Split oversized Rust backend and React frontend modules into focused,
  testable submodules and consolidate `AppState` locks.
- Replace per-call `SqlitePool` / thread creation in `operational_store.rs` with
  a shared startup pool and replace unconditional 5-second UI polling with
  push events.
- Add a low-ceremony AI workflow: launch an isolated task/branch from a
  one-line prompt or issue without authoring a PRD, summarize git/AI changes in
  Overview, and ingest external Claude/Codex CLI transcripts read-only.
- Merge overlapping RunQueue/NightRun UI surfaces and align `/agent` with the
  drawer `Worker activity` tab, using platform-neutral copy.

## Non-Goals

- Re-speccing or replacing `docs/epics/execution-foundations/` PRDs
  (`prd-operational-store`, `prd-run-event-replay`, `prd-attention-view`).
- Cloud sync, team collaboration, or automatic PR merging.
- Replacing `.loopdeck/` or `docs/epics/` markdown specs for power users who
  prefer structured PRDs.
- Adding remote/cloud agent providers outside local CLI harnesses.

## PRD Index

| PRD | Order | Reviewable result |
|---|---:|---|
| [Codebase modularization](prd-codebase-modularization.md) | 10 | Duplicate IPC fix, aligned docs/branding, and split Rust/TS modules |
| [SQLite pool and reactive persistence](prd-sqlite-pool-and-persistence.md) | 20 | Shared SQLite pool, reactive run-status events, and wired transition checks |
| [Low-ceremony AI workflow](prd-low-ceremony-ai-workflow.md) | 30 | Zero-PRD quick tasks, external AI transcript capture, and unified run/agent UI |
| [One task flow](prd-unified-tasks.md) | 35 | One Board list to save, start, and track one-off tasks, with saved attempts and draft pull request delivery |
| [Diff review with agent feedback](prd-diff-review.md) | 40 | File-by-file diffs, line comments, and change requests that continue the same agent session |

**Dependency order:** PRD 1 (`prd-codebase-modularization`) clears structural
conflicts in `commands/run_queue.rs`, `lib.rs`, and the drawer components first.
PRD 2 (`prd-sqlite-pool-and-persistence`) builds on the cleaner command/store
boundaries and coordinates with `execution-foundations/prd-operational-store`.
PRD 3 (`prd-low-ceremony-ai-workflow`) lands the user-facing UX simplifications
onto the unified components and event-driven store.
PRD 4 (`prd-unified-tasks`) merges the two task launchers PRD 3 left behind with
the Board's standalone tasks.
PRD 5 (`prd-diff-review`) adds review and follow-up to that merged flow. Its
session check and viewer can start earlier; its change requests cannot.

## Architecture Decisions

### ADR-1: Complement `execution-foundations` without parallel state schemas — fill in

- **Status**: proposed
- **Context**: `docs/epics/execution-foundations/` already defines the target
  relational schema (`prd-operational-store.md`) and event replay model
  (`prd-run-event-replay.md`).
- **Consequences**: `prd-sqlite-pool-and-persistence` optimizes connection/pool
  lifecycle and push events on the existing store boundary without introducing
  a competing schema.

## Success Criteria

- `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`, `tsc`, and
  `vite build` pass with zero duplicate IPC handlers or oversized (>1,500-line)
  backend command/session files.
- `operational_store.rs` reuses a single startup-initialized `SqlitePool` and
  run-queue/morning-report UI updates reactively without unconditional 5-second
  polling.
- A user can import a repository, launch an isolated AI task from a single
  prompt, and see recent git commits plus external Claude/Codex CLI activity in
  one place without writing a PRD or `Epic` file first.
- `RunQueuePanel` and the `NightRunTab` / `MorningReportTab` / `PlanTonightWizard`
  surfaces share one canonical run-status and report view.

## Risks

| Risk | Mitigation |
|---|---|
| Refactoring `commands/run_queue.rs`, `claude_session.rs`, and `codex_session.rs` introduces subtle regression in unattended runs or conflicts with `execution-foundations`. | Split purely by module boundary first with no behavior changes; keep existing unit/contract tests green after each extracted file and coordinate before modifying `transition.rs` or `provider_event.rs`. |
| Ingesting external Claude/Codex CLI transcripts misattributes or duplicates Selasar-managed turns. | Mark externally discovered sessions strictly read-only with distinct source provenance, never mixing them into Selasar's active writable transcript (`active.jsonl`). |
