---
prd: prd-diff-review
epic: ai-workflow-streamlining
milestone: "0.6.0"
status: proposed
description: >
  Let a developer read exactly what an agent changed, comment on specific lines,
  and send those comments back so the agent revises the same work.
order: 40
---

# PRD — Diff Review with Agent Feedback

## Overview

Replace Selasar's raw patch previews with one file-by-file diff viewer, then let
the user comment on lines of a finished task and select **Request
changes**. The agent continues in the same session and worktree, and the user
sees what changed since their last review.

This PRD uses "task" for one-off work stored by `task_run.rs`, and "run" for work
in the run queue. [One task flow](prd-unified-tasks.md) merges the two current
launchers into that task store. Phases 1 and 2 here can start before it. Phase 3
depends on it.

## Problem Statement

- **Diffs are hard to read.** Tasks and runs both print the patch into a
  `<pre>`, with no file list, line numbers, or colours. Each patch stops at
  64 KB, so one large lockfile can hide every file after it.
- **Run diffs miss finished work.** `git::worktree_diff` compares only staged
  and unstaged changes. New files appear by name without a diff. After the agent
  commits, the panel says "No uncommitted changes."
- **Review has no next step.** `retry_local_task` accepts only stopped attempts
  and failed checks. When a task is "Ready for review," the user can read the
  diff but cannot ask for a fix. They must start a new task and explain it again.

## Goals

| Priority | Goal |
|---|---|
| P0 | Read any change file by file, including committed and new files, for tasks and runs. |
| P0 | Comment on a line, a file, or the whole change of a task. |
| P0 | Send all draft comments as one change request that continues the same agent session and worktree. |
| P1 | See only what changed since the version last reviewed. |
| P1 | Update a task's existing draft pull request after another round. |
| P1 | Keep comments and earlier versions readable after a restart. |

## Non-Goals

- Messaging an agent while it is working. Comments go out between attempts.
- Requesting changes on runs. They get the viewer only, because a delivered
  phase may already have a pull request that must be updated too.
- General discussion threads, mentions, assignees, or agent replies per comment.
- Syncing comments with GitHub pull requests.
- Opening the first pull request, which belongs to One task flow, or merging one.
- Editing files or staging hunks inside the viewer.
- Board changes. Linking cards to tasks needs its own PRD.

## User flow

1. A task reaches "Ready for review." The user selects **Review changes**.
2. The viewer lists changed files with added and deleted line counts. The user
   opens files and adds comments, which save as drafts.
3. The user selects **Request changes**. The task returns to "Running" as a new
   attempt, and the comments are marked as sent with the version they refer to.
4. The agent finishes and any configured check runs again. The user opens the
   new version and switches between **Since last review** and **All changes**.
5. The user repeats this or stops. Nothing else is required to finish a review.

## Design

_Proposed. Review before accepting this PRD._

### Reading changes

One backend module returns a structured file list, then loads one file's diff at
a time. Both screens use the same React viewer.

| Source | Compare from | Compare to |
|---|---|---|
| Task, all changes | Task base commit | Attempt's saved Git tree |
| Task, since last review | Tree the last change request was written against | Attempt's saved Git tree |
| Run worktree | Merge base with the default branch | Current files, including uncommitted and untracked |

- Capture run worktrees through a temporary Git index, as `task_run::snapshot`
  does. Reading a diff must not change the user's real index or files.
- Apply size limits per file. Always return the complete file list. Show binary
  and oversized files as entries with a reason.
- Redact secrets **one line at a time**. The generic pattern in `secret_scan.rs`
  can match across line breaks, so redacting a whole patch can remove lines and
  shift every later line number.
- Keep the existing check that a run worktree belongs to the latest run.
- While a new attempt runs, or if it stops, show the latest saved version.
  `local_task_diff` currently reads only the last attempt, which has no tree yet.

### Storing comments

Each comment records its task, attempt, saved tree, file path, side (old or new),
line, quoted line text, body, and state (`draft` or `sent`). Whole-file and
whole-change comments omit the line fields.

Comments refer to an immutable saved tree, so they never need repositioning.
Older comments stay attached to the version they were written on.

Store comments in their own SQLite document. Do not add them to `LocalTask`: a
running worker holds a copy of the task and `save` replaces the stored record,
which would erase comments written during the run.

### Sending a change request

- Accept change requests from `Ready` and `ChecksNeedAttention`. Hold the
  existing worker lease from validation through launch.
- Create the attempt and mark its comments as sent in one transaction. A double
  click or crash must not send comments twice or lose them. If the attempt fails
  to start, its request stays on the attempt so a retry sends the same text.
- Compare the worktree with the reviewed tree first. If it differs, show the new
  version and ask the user to review it before sending.
- Start with `model_completed: false`. The current retry path treats a completed
  attempt as "rerun checks only" and would skip the agent.
- Send the comments, not the original task prompt, on a resumed session. Include
  each path, line, and quoted text, and tell the agent to change only what the
  comments ask for.
- If the agent can no longer resume the session, stop and offer a new session, as
  today. The new session receives the original task and the change request.
- If the resulting tree equals the reviewed tree, say "The agent made no
  further changes" and show its summary. `verify` compares only with the base, so it
  would otherwise report a new version that is ready for review.

### Updating a pull request

A change request on a delivered task does not push by itself. When the new version
is ready, **Update draft PR** adds one commit with its saved tree to the same
branch. Stop if the remote branch has commits Selasar did not create, or if the
pull request is merged or closed. Never force-push.

## Acceptance criteria

- A run whose agent committed everything still shows its full diff.
- A new file appears with its contents in both screens.
- A diff with one oversized file still shows every other file in full.
- Opening a diff leaves `git status` and the index unchanged.
- Three comments produce exactly one new attempt, using the same session ID,
  worktree, and branch. The agent receives all three with paths and lines.
- Comments drafted while an attempt runs are still present when it finishes.
- Draft and sent comments survive an app restart.
- After a second attempt, **Since last review** excludes changes from the first.
- A failed check after a change request shows "Checks need attention."
- Updating a delivered task keeps the same pull request and adds one commit.

## Phases

### Phase 1 — Prove a finished session can continue

- [ ] `diff-review/resume-completed-session` Verify with the installed Claude and Codex CLIs that a completed session resumes in its worktree after an app restart and applies a follow-up request; record the result and fallback in this PRD.

### Phase 2 — Readable diffs

- [ ] `diff-review/structured-diff-backend` Return a complete file list and per-file structured diffs between two Git trees, with per-file limits and line-safe redaction.
- [ ] `diff-review/run-worktree-snapshot` Compare a run worktree with its merge base, including committed and untracked files, without changing its index.
- [ ] `diff-review/shared-diff-viewer` Build a keyboard-accessible viewer with a file list, line numbers, and added and deleted styling.
- [ ] `diff-review/replace-patch-previews` Use the viewer in tasks and Last run, and remove both raw patch previews.

### Phase 3 — Comments and change requests

- [ ] `diff-review/comment-storage` Store draft and sent comments separately from task records, with typed commands to add, edit, delete, and list them.
- [ ] `diff-review/comment-ui` Add, edit, and delete draft comments on a line, a file, or the whole change of a task.
- [ ] `diff-review/request-changes-backend` Start one follow-up attempt from the drafts, covering duplicate sends, changed worktrees, and unavailable sessions.
- [ ] `diff-review/request-changes-ui` Add **Request changes**, show sent comments on their original version, and report attempts that made no further changes.
- [ ] `diff-review/update-draft-pr` Add **Update draft PR** for a delivered task, refusing merged, closed, or externally changed branches.
- [ ] `diff-review/since-last-review` Add the **Since last review** and **All changes** views.

### Phase 4 — Verification

- [ ] `diff-review/regression-tests` Cover the acceptance criteria with Rust and frontend tests, including renames, binary files, multi-line redaction, and comments written during a run.
- [ ] `diff-review/live-smoke` Complete two review rounds each on a real Claude task and a real Codex task in the desktop app, restarting the app between them.

## Risks

| Risk | Mitigation |
|---|---|
| An agent cannot reliably resume a completed session. | Test this first. If it fails, use a new session with the original task, the current worktree, and the comments. |
| The agent rewrites more than the comments asked for. | Limit the request in the prompt and make **Since last review** the default for later versions. |
| Large diffs make the drawer slow. | Load files on demand, collapse large files, and use the drawer's full-width mode. |

## Open Questions

1. Should runs without a pull request also accept change requests later?
