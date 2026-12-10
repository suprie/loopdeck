---
artifact: modularize-align-docs-and-brand
author_role: planner
phase: modularize/align-docs-and-brand
type: report
created: 2026-12-06
summary: Documents the multi-module IPC architecture and applies Selasar to current product documentation, UI copy, and window titles.
---

## Summary

`AGENTS.md` maps Tauri registration to the Rust command domains and TypeScript wrappers. `CLAUDE.md` points to that map.

Current product docs, bundled skill prose, task recovery copy, and agent prompts use Selasar. The Iced prototype title also uses Selasar.

## Requirements

- **R1** Map the existing IPC domains in `AGENTS.md`. Evidence is in `src-tauri/src/commands/mod.rs` and `src-tauri/src/lib.rs`. The typed client is `src/lib/tauri.ts`.
- **R2** Use Selasar as the product name. Evidence is in `README.md`, `src-tauri/src/task_run.rs`, `index.html`, `src-tauri/tauri.conf.json`, and `prototypes/iced-workspace/src/main.rs`.

## Constraints

- **C1** Preserve `.loopdeck/`, skill identifiers, config and log paths, and other machine identifiers for compatibility.
- **C2** Preserve literal historical references and the execution-foundations contracts.

## Non-Goals

- IPC deduplication belongs to `modularize/dedup-ipc-handler`.
- The phase covers documentation and copy. Execution semantics, scheduling, SQLite schemas, and UI layouts are outside its scope.
