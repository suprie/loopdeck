---
artifact: modularize-split-ipc-and-types
author_role: planner
phase: modularize/split-ipc-and-types
type: report
output_type: code-branch
created: 2026-12-06
summary: Split frontend Tauri IPC wrappers and TypeScript types into domain modules while preserving both public import paths.
---

## Summary

`src/lib/tauri.ts` and `src/types/index.ts` re-export the five requested domains. Each barrel also re-exports a small `app` module for shared diagnostics.

`npm run build` passed TypeScript checking and the Vite build. `npm run test:frontend` passed all 43 tests.

## Requirements

- R1: The existing IPC barrel exposes the same 104 wrappers after the split.
- R2: The existing types barrel exposes the same 118 exports after the split.
- R3: Both barrels expose `projects`, `agents`, `runQueue`, `epics`, and `delivery`.

## Constraints

- C1: Keep command names, arguments, defaults, and wrapper bodies equivalent to the base checkout.
- C2: Keep existing consumer import paths valid.

## Non-Goals

- Backend refactors and execution behavior changes.
- UI redesign and new product features.
- Changes to execution-foundations contracts.
