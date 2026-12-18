---
artifact: low-ceremony-quick-task-launch
author_role: planner
phase: low-ceremony/quick-task-launch
type: plan
created: 2026-12-13
summary: Launch a verified task in an isolated Git worktree from a prompt or pasted issue using the existing RunPlan pipeline.
---

## Summary

Quick task is available in the project Overview. It starts one agent run and shows its status in Worker activity.

## Requirements

- **R1** Accept a one-line task or multiline issue text from the registered project. Preserve internal line breaks.
- **R2** Persist one phase in the existing `RunPlan`. Use its `quick_task_prompt` as the source for execution and recovery.
- **R3** Start the agent in a dedicated Git worktree through the queue executor.
- **R4** Verify the work against the task text. Use the existing verdict and verification table format.
- **R5** Require explicit consent before LoopDeck pushes the verified branch or opens a draft PR.
- **R6** Keep the worktree available for local review when verification passes and draft PR consent is off.

## Constraints

- **C1** Use the `launch_quick_task` command with `path`, `prompt`, and `draftPrAuthorized`. The command returns the new `RunPlan`.
- **C2** Preserve active or queued project runs when a user tries to launch a quick task.
- **C3** Treat the task text as the source of requirements. A quick task has no Epic or PRD checklist item.

## Non-Goals

- Replace the structured Epic and PRD workflow.
- Fetch issue details from external services.
- Consolidate queue, transcript, or report surfaces.
