---
prd: prd-unified-tasks
epic: ai-workflow-streamlining
milestone: "0.6.0"
status: proposed
description: >
  Get an idea or bug out of your head in one line, hand it to an agent now or
  later, and open a draft pull request after reviewing the result.
order: 35
---

# PRD — One Task Flow

## Overview

Replace **Quick task**, **New Codex task**, and the Board's standalone tasks with
one task list. It keeps the Codex task's saved attempts and diffs, gains Quick
task's agent choice and draft pull request delivery, and appears on the Board.

A task exists to offload an idea. Small changes and bug fixes should never need
an epic or a PRD, and writing one down should not require running it yet.

## Problem Statement

Project Overview has two launchers that both start an isolated agent task from a
prompt. Each has what the other lacks.

| | Quick task | New Codex task |
|---|---|---|
| Storage | The project's single run plan | Its own task list |
| Several tasks per project | No. A new task replaces the finished plan and is refused while work is queued | Yes |
| Attempts and diffs | Latest run only | Every attempt, with a saved Git tree |
| Completion evidence | A verdict and table in the agent's final message | Git state and an optional check command |
| Agent | The configured agent, Claude or Codex | Codex with default settings only |
| Starts from | The default branch | The current checkout's commit |
| Delivery | Draft pull request, if allowed at launch | None |

A user must pick between a task they can review and a task they can ship.
Neither launcher can save an idea without starting an agent.

The Board has a third kind of task. It saves one-line ideas in `docs/tasks.md`,
but cannot start an agent and leaves the checkout with uncommitted changes after
every edit.

## Goals

| Priority | Goal |
|---|---|
| P0 | Save an idea or bug from a single text field, without starting an agent or choosing any options. |
| P0 | See every idea, running task, and finished task in one list on the Board. |
| P0 | Start any task from its card, and create one from the Board or Overview. |
| P0 | Run a task with the configured agent and model, Claude or Codex. |
| P0 | Open a draft pull request containing exactly the version that was reviewed. |
| P0 | Keep Board tasks, Codex tasks, and unfinished Quick task runs usable after the update. |
| P1 | Recover a failed delivery without rerunning the agent or creating a second pull request. |

## Non-Goals

- Changing how PRD phases run, verify, or deliver through the run queue.
- Merging pull requests or marking them ready for review.
- Scheduling tasks, starting an agent by dragging a card, or custom columns.
- Moving epics or PRDs out of the repository.
- Syncing tasks between computers or with an issue tracker.
- Line comments and change requests. See [Diff review](prd-diff-review.md).
- Converting old Quick task runs into tasks.

## User flow

1. On the Board or Overview, the user selects **New task** and types the idea. **Start now** and **Save for
   later** are both available. The check command, agent, and starting branch are
   optional and collapsed.
2. A saved task appears in the Board's **Tasks** lane. The user can edit, move,
   delete, or start it later, or do the work themselves and mark it done.
3. A started task runs in its own worktree. Other tasks can run at the same time.
4. When it is ready, the user reviews the diff and any check result.
5. The user selects **Open draft PR**. The task then links to the pull request.

## Design

_Proposed. Review before accepting this PRD._

### Build on the task store

Extend `task_run.rs` and its task records. Quick task's run plan cannot hold
several tasks, and its completion depends on the agent printing a verdict. This
follows the direction in [Task-first runs](../../decisions/task-first-run-workflow.md).

New fields must have defaults so saved tasks still load.

### Saved ideas

- A saved task has text and no attempt. `decode` currently rejects a task without
  attempts, and `last()` panics on one, so both must change first.
- Choose the agent, starting commit, and worktree when the task starts, not when
  it is saved. An idea from last week should start from today's code.
- Never lose typed text. Keep it if saving or starting fails, or if the dialog
  closes.

### One list on the Board

The **Tasks** lane shows every task and is the only list. Overview keeps **New
task** and a count of tasks that need attention, linking to the Board. Selecting a
card opens its text, checklist, attempts, diff, and delivery.

| Task state | Column |
|---|---|
| No attempt | Where the user puts it: Backlog, Shortlist, In progress, or Done |
| Agent working | In progress |
| Waiting for an answer, stopped, failed check, or no changes | Needs attention |
| Ready to review, or pull request open | In review |
| Pull request merged | Done |
| Pull request closed without merging | Needs attention |

- The user can mark any task done unless its agent is working. Starting another
  attempt clears that mark.
- Moving a card never starts or stops an agent.
- `save` writes the worker's whole copy of a task. Change it to update only that
  worker's attempt, or edits to the card made during a run will be lost.

### Importing Board tasks

- Import `docs/tasks.md` once per project into SQLite, keeping IDs, titles,
  statuses, checklists, and any other text under each heading. The current parser
  ignores that other text.
- Save the tasks and the import marker in one transaction, so a crash or restart
  cannot duplicate tasks.
- If the file cannot be parsed, import nothing and show the reason.
- Leave the file unchanged and stop reading it. Tell the user it is no longer used.
- Tasks then stay on one computer, as other Board status already does. A second
  computer imports the file separately and does not see later changes.

### Agent

- Save the resolved agent and model when the task starts. Later attempts use the same
  one, because a session cannot move between providers.
- Give Claude and Codex one small task adapter: start or resume, send, report
  activity, and stop. Reuse the existing sessions behind it.
- Existing tasks load as Codex.
- Show approval requests on the task. `run_codex_with_binary` currently passes
  empty permission and plan slots, so those requests cannot reach the user.

### Starting point

Start from the default branch, as Quick task does, and let the user choose the
current checkout instead. A task started from an unmerged feature branch would
otherwise bring that branch's commits into its pull request. Save the chosen
branch and use it as the pull request base. If it does not exist on the remote,
disable delivery and say why.

### Delivery

- **Consent happens after review** (decided 2026-12-27). Selecting **Open draft PR** is the consent.
  This removes Quick task's launch checkbox, and with it the ability to open a
  pull request with nobody present. The run queue still supports that.
- Commit the attempt's saved tree, not whatever is in the worktree at that time.
  If the worktree has changed since, stop and offer to capture and review it.
- Block delivery when a configured check failed. When no check is configured,
  allow it and state "No checks configured" in the pull request.
- Scan the full diff for secrets before committing or pushing.
- Save progress after the commit, push, and pull request steps. A retry adopts an
  existing pull request for the same branch and commit.
- Reuse the Git and GitHub helpers behind `delivery_retry.rs`, but not its records.
  Those require a run plan and a passing verification table from the agent.
- Take open, merged, and closed status from the pull request cache described in
  [Local work status](../../decisions/local-work-status.md). Tasks have no loop ID,
  so match them by saved pull request URL.

### Retiring Quick task

Stop creating Quick task plans once **New task** can deliver. Keep reading,
resuming, and delivering plans already saved. Remove that code in a later release.

## Acceptance criteria

- The Board's **Tasks** lane is the only task list, and its tasks can be started.
- After import, every task from `docs/tasks.md` appears exactly once with its
  checklist and notes, including after a restart. `git status` stays clean when
  tasks change.
- Editing a card while its agent runs keeps both the edit and the agent's result.
- Merging a task's pull request moves its card to Done without a manual edit.
- Typing one line and selecting **Save for later** stores the task without
  creating a worktree or starting an agent, and it survives a restart.
- A saved task started after new commits land begins from the latest commit of its
  starting branch.
- Two tasks can run in one project while a PRD run is queued, and none replaces
  another.
- A task runs with Claude and with Codex, and each resumes after an app restart.
- A task that passes its check is ready even if the agent prints no verdict.
- The pull request's tree matches the reviewed tree exactly, and it contains no
  commits from an unrelated branch.
- Nothing is pushed before the user selects **Open draft PR**.
- Quitting the app after the push and retrying yields exactly one pull request.
- A failed check or detected secret prevents any push.
- Tasks saved by the previous version still open, and an unfinished Quick task
  run can still be resumed and delivered.

## Phases

Phase 1 is useful on its own: it gives ideas one home before agents change.

### Phase 1 — One list

- [ ] `unified-tasks/save-for-later` Save, edit, delete, and later start tasks that have no attempt yet, without a running worker overwriting edits.
- [ ] `unified-tasks/board-lane` Show all tasks in the Board's **Tasks** lane, with columns from task state, manual moves, and a detail view.
- [ ] `unified-tasks/import-board-tasks` Import `docs/tasks.md` once without losing content, then stop reading and writing it.

### Phase 2 — One agent-neutral task

- [ ] `unified-tasks/agent-adapter` Run tasks through a shared Claude and Codex adapter, saving the resolved agent and model with each task.
- [ ] `unified-tasks/approval-requests` Show pending approval requests on the task and return the user's answer to the running agent.
- [ ] `unified-tasks/starting-branch` Start tasks from the default branch or the current checkout, and save the pull request base.

### Phase 3 — Delivery

- [ ] `unified-tasks/deliver-saved-tree` Commit an attempt's saved tree, scan it, push it, and open a draft pull request, saving progress after each step.
- [ ] `unified-tasks/delivery-recovery` Resume interrupted deliveries and adopt an existing matching pull request.
- [ ] `unified-tasks/delivery-ui` Add **Open draft PR**, delivery errors with retry, and Board columns that follow the pull request.

### Phase 4 — One entry point

- [ ] `unified-tasks/new-task-launcher` Replace both launchers with **New task** on the Board and Overview, and replace Overview's task list with a link to the Board.
- [ ] `unified-tasks/retire-quick-task` Stop creating Quick task plans while keeping saved ones resumable and deliverable.

### Phase 5 — Verification

- [ ] `unified-tasks/regression-tests` Cover the acceptance criteria with fake providers and a fake GitHub CLI, including task import, older saved tasks, and interrupted deliveries.
- [ ] `unified-tasks/live-smoke` Deliver one Claude task and one Codex task from the desktop app to a test repository.

## Risks

| Risk | Mitigation |
|---|---|
| Claude and Codex differ in resume, approval, and usage behaviour. | Keep the adapter small and run the same contract tests against both. |
| Delivery logic drifts between tasks and the run queue. | Share the Git, GitHub, and secret-scan helpers. Keep only the state records separate. |
| Importing loses or duplicates ideas. | Import in one transaction, keep the original file, and test with notes, code fences, and malformed files. |
| Many tasks at once exhaust the machine or provider limits. | Measure during the smoke test, then decide on a limit. |

## Open Questions

1. Should there be a limit on tasks running at once in a project? There is none
   today.
2. When should finished worktrees be removed: after merge, or only on request?
