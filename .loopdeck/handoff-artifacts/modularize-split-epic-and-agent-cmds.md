---
artifact: modularize-split-epic-and-agent-cmds
author_role: planner
phase: modularize/split-epic-and-agent-cmds
type: report
created: 2026-12-06
summary: Split epic parsing, checklist mutation, and validation. Moved agent send, retry, and recording helpers.
---
## Summary

In `src-tauri/src/epic/`, `frontmatter.rs` handles YAML parsing and PRD metadata updates.
`checklist.rs` handles checkbox changes and loop ID assignment.
`validation.rs` reports malformed and duplicate loop IDs.

`src-tauri/src/commands/agent/send.rs` owns send, retry, and recording helpers for existing sessions.
The fresh-session pipeline uses the same retry helpers.

## Constraints

- C1 — Keep existing public epic entry points available through `src-tauri/src/epic.rs`.
- C2 — Keep existing IPC handlers in `src-tauri/src/commands/agent.rs`.
- C3 — Keep `commands::agent::mark_turn_terminal` available to the run queue executor.
