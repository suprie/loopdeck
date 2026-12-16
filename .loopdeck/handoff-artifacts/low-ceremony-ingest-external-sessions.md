---
artifact: low-ceremony-ingest-external-sessions
author_role: planner
phase: low-ceremony/ingest-external-sessions
type: report
output_type: code-branch
created: 2026-12-13
summary: Show recent local Claude Code and Codex CLI transcripts in project Worker activity.
---

## Summary

Open External sessions in the project's Worker activity tab. Select a session to read user and assistant text.

## Requirements

- R1. Discover Claude Code transcripts in `CLAUDE_CONFIG_DIR/projects` or the default `~/.claude/projects`.
- R2. Discover Codex CLI transcripts in `CODEX_HOME/sessions` or the default `~/.codex/sessions`. Support plain and Zstandard-compressed JSONL.
- R3. Match transcript working directories to the canonical registered project path.
- R4. List the 50 most recently modified project matches per tool from the last 30 days.
- R5. Read the selected transcript on demand through project-scoped Tauri commands.
- R6. Render user and assistant text as plain text in a read-only dialog.

## Constraints

- C1. Keep the same session ID when a Codex rollout changes between plain and compressed storage.
- C2. Omit Codex transcripts with the LoopDeck originator and Claude transcripts with a recorded LoopDeck session ID.
- C3. Use read-only access for provider session folders.

## Non-Goals

- Cloud history, archived Codex sessions, and transcript editing.
- Other loops in the Low-Ceremony AI Workflow PRD.

## Evidence

- `src-tauri/src/external_sessions.rs` implements discovery, filtering, and transcript reads.
- `src-tauri/src/external_sessions/tests.rs` exercises both providers with synthetic files.
- `src/components/detail/ExternalSessionsDialog.tsx` implements the read-only viewer.
