---
artifact: modularize-split-session-adapters
author_role: planner
phase: modularize/split-session-adapters
type: report
created: 2026-12-06
summary: Split the Claude and Codex session adapters into focused Rust submodules while preserving their behavior.
---

## Summary

The Rust adapter files retain session state, public exports, and `HarnessAdapter` implementations. Child modules own process lifecycle, stream parsing, control, parking, and tests.

## Requirements

- R1. Handle Claude process start and teardown in `src-tauri/src/claude_session/process.rs`.
- R2. Handle Claude stream reads and turns in `src-tauri/src/claude_session/stream.rs`.
- R3. Handle Claude control requests in `src-tauri/src/claude_session/control_requests.rs`.
- R4. Keep Claude parking deadlines and slots in `src-tauri/src/claude_session/parking.rs`.
- R5. Handle Codex process lifecycle and thread initialization in `src-tauri/src/codex_session/process.rs`.
- R6. Handle Codex turn events in `src-tauri/src/codex_session/stream.rs`.
- R7. Handle Codex JSON-RPC line transport in `src-tauri/src/codex_session/transport.rs`.
- R8. Handle Codex server requests and parked decisions in `src-tauri/src/codex_session/control.rs`.
- R9. Keep each adapter's existing unit tests in its `tests.rs` module.

## Constraints

- C1. Preserve the existing adapter paths and entry points used by the harness and provider event normalization.
- C2. Preserve process behavior, provider event payloads, control request order, and parking deadlines.

## Non-Goals

- Execution semantics, scheduling policy, and SQLite schema changes.
- UI changes, new product features, and edits to execution foundations contracts.
