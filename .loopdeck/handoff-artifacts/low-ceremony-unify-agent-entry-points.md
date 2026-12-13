---
artifact: low-ceremony-unify-agent-entry-points
author_role: planner
phase: low-ceremony/unify-agent-entry-points
type: report
output_type: code-branch
created: 2026-12-13
summary: Agent Runner and Worker activity share one session view and one project-scoped contract for transcripts, streaming turns, and approvals.
---

## Summary

Both entry points mount `AgentSession` with the registered project path as the component key. `useAgentSession` handles the session lifecycle and typed Tauri calls. `SessionApprovals` renders user questions, tool approvals, and plan approvals.

## Requirements

- R1. Mount `AgentSession` from both `AgentRunner` and the project drawer's Worker activity tab.
- R2. Store live turns and pending interactions under the registered project path so they survive navigation.
- R3. Load completed turns and conversation history from the persisted transcript. Keep history selection and composer options local to each mounted view.
- R4. Use `SessionApprovals` and `useSessionApprovals` for cards and replies in both entry points. Reuse them on other drawer tabs.
- R5. Send each reply to its request ID and control path. Use the registered project path when the request has no control path.
- R6. Answer the current request before saving an Always allow rule to the registered project. Clear only the matching pending request after a successful reply.

## Constraints

- C1. Keep the drawer's run status companion and each entry point's project navigation.
- C2. Keep the existing Tauri commands and Zustand stores. The app has one command guard per project and one reply guard per backend request.

## Non-Goals

- Run queue consolidation and changes to the Epic, PRD, Phase, and Loop workflow.
- External session ingestion, cloud integrations, and writes to external AI session directories.
