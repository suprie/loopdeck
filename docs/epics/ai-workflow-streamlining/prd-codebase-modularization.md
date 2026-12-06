---
prd: prd-codebase-modularization
epic: ai-workflow-streamlining
milestone: "0.6.0"
status: proposed
description: >
  Fix duplicate IPC registration and doc/brand drift, then split oversized
  Rust backend and React frontend files into cohesive, maintainable modules.
order: 10
---

# PRD — Codebase Modularization

## Overview

Break up LoopDeck's oversized backend and frontend modules without changing
runtime behavior, while fixing the duplicate `get_phase_recovery` IPC handler
and aligning `AGENTS.md` and brand copy with the current codebase.

## Problem Statement

Core files have grown far past the 1,500-line threshold noted in
`.loopdeck/loops.md` (`commands/run_queue.rs` at 3,971 lines, `epic.rs` at 3,053,
`claude_session.rs` at 2,669, `commands/agent.rs` at 2,385, `codex_session.rs`
at 2,265, `Chat.tsx` at 1,405, `tauri.ts` at 1,257, `types/index.ts` at 1,249,
and `AgentPanel.tsx` at 1,228). `AppState` holds 9 independent `Mutex` maps,
`lib.rs` registers `get_phase_recovery` twice, and `AGENTS.md` still describes
the retired V1 12-command surface alongside mixed `LoopDeck` / `Selasar` naming.

## Goals

| Priority | Goal |
|---|---|
| P0 | Remove duplicate IPC registrations in `src-tauri/src/lib.rs` and ensure clean builds across Rust and TypeScript. |
| P0 | Split Rust modules exceeding ~1,500 lines into cohesive submodules with preserved unit tests and zero behavior drift. |
| P0 | Split `Chat.tsx`, `AgentPanel.tsx`, `src/lib/tauri.ts`, and `src/types/index.ts` into domain-scoped frontend modules. |
| P1 | Group `AppState` mutexes into domain registries with documented lock acquisition ordering. |
| P1 | Reconcile `AGENTS.md` and user-facing brand strings (`LoopDeck` vs `Selasar`). |

## Non-Goals

- Changing execution semantics, scheduling policy, or SQLite schemas.
- Redesigning UI layouts or adding new product features (handled in PRD 3).
- Touching `docs/epics/execution-foundations/` contracts.

## Design

_Design stub — structural split boundaries, barrel re-exports, and `AppState`
lock-ordering rules to be filled in before Phase 2 execution._

## Phases

### Phase 1 — Immediate correctness and doc alignment

- [ ] `modularize/dedup-ipc-handler` Remove the duplicate `get_phase_recovery` registration in `src-tauri/src/lib.rs` and verify `cargo clippy` and `cargo test`.
- [ ] `modularize/align-docs-and-brand` Update `AGENTS.md` to reflect the current multi-module IPC architecture and unify `LoopDeck` vs `Selasar` naming across docs and UI copy.

### Phase 2 — Split oversized Rust backend modules

- [ ] `modularize/split-run-queue` Extract executor loop, phase dispatch, and recovery helpers out of `commands/run_queue.rs` into dedicated submodules under `run_executor/`.
- [ ] `modularize/split-session-adapters` Split `claude_session.rs` and `codex_session.rs` into focused submodules for process lifecycle, stream parsing, control/parking, and tests.
- [ ] `modularize/split-epic-and-agent-cmds` Extract frontmatter parsing, checklist mutation, and validation submodules from `epic.rs` and slim down `commands/agent.rs`.
- [ ] `modularize/consolidate-app-state` Group the 9 `Mutex` maps in `AppState` into cohesive domain sub-structs with documented lock ordering.

### Phase 3 — Split oversized frontend modules and verify

- [ ] `modularize/split-chat-and-agent-panel` Extract message list, approval cards, and streaming controller hooks from `Chat.tsx` and `AgentPanel.tsx`.
- [ ] `modularize/split-ipc-and-types` Split `src/lib/tauri.ts` and `src/types/index.ts` into domain modules (`projects`, `agents`, `runQueue`, `epics`, `delivery`) with barrel re-exports.
- [ ] `modularize/verify-build-and-tests` Verify `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`, `tsc`, and `vite build` pass with zero regressions.

## Open Questions

- Should the unified product name in UI copy and window titles standardize on
  `LoopDeck` or `Selasar`? Resolve before `modularize/align-docs-and-brand`.
