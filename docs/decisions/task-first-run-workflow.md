# Task-first runs

**Status** Proposed · 2026-12-06

## Why change the workflow

The queue currently runs phases from authored plans. Its preflight interview can gate the entire queue. During execution, the worker extracts a verification verdict from the provider's final text. Draft delivery also resolves the original PRD checklist item and checks evidence against the worktree. A recorded overnight incident shows the failure mode. Six phases parked because their final messages omitted a verdict marker even though the agent had reported it earlier. The marker still could only describe what the agent claimed to have verified. [Run plan](../../src-tauri/src/runplan.rs#L62) · [Executor](../../src-tauri/src/commands/run_queue/executor.rs#L662) · [Incident record](../../.loopdeck/decisions-archive.md#2026-08-04--run-queue-reliability-verdict-marker-must-survive-to-the-final-message-branch-names-are-now-descriptive)

The existing [Low-Ceremony AI Workflow proposal](../epics/ai-workflow-streamlining/prd-low-ceremony-ai-workflow.md) calls for quick tasks and a unified run view. This proposal fills in the execution and review model for that work.

## Start with a task

Enter a request and select a repository. LoopDeck saves a **task** with the request, base commit, and optional check requirements. An issue or PRD item can supply the request. LoopDeck snapshots the text at launch and keeps the source link. Editing, moving, or deleting the source leaves the task runnable and its result reviewable. If a linked checklist entry disappears, the task shows that its source link needs attention.

Each **attempt** records one execution of a task. LoopDeck opens an isolated worktree, starts an agent, and shows progress in the task detail. The agent can plan its work internally. A question appears only when progress genuinely depends on a user decision or a required approval. The task parks with that exact request, and other runnable tasks proceed.

## Make every stop explainable

One backend module owns attempt state in SQLite. The queue, task detail, and morning summary read the same state. Claude and Codex adapters supply lifecycle events, provider errors, and available session references. Model summaries are shown as context. Completion and delivery are determined from recorded execution, Git, and check evidence.

While an attempt is active, show what LoopDeck is doing and when it last observed progress. If the attempt stops, save the last confirmed step, the reason and its source, the worktree and change summary when available, and the next action. Keep a redacted activity log. When a provider supplies no explanation, show the facts LoopDeck observed. For example, “Codex exited before reporting a result. Exit code 1. Three changed files are saved.”

| What happened | What the task shows | Available action |
| --- | --- | --- |
| Agent is active | Current activity and last event | Stop |
| Agent requires a decision or approval | Needs input, with the exact request | Respond or cancel |
| Provider exited, timed out, or lost its session | Stopped, with the observed cause and retained changes | Resume the saved session when supported, or explicitly start a new session on the saved worktree |
| App quit during an attempt | Recovering while LoopDeck checks the recorded process and worktree, then resumed or stopped with evidence | Resume if available, or inspect changes |
| Checks failed or required evidence is unavailable | Checks need attention, with failed commands or missing checks | Inspect results or rerun checks |
| Required checks passed on the saved revision | Ready for review, with the diff and check results | Review changes |
| Draft creation failed after verification | Delivery failed, with the verified commit and Git or hosting error | Retry delivery from that commit |

Running attempts have a deadline even when provider events stop. Restart reconciliation verifies process ownership before resuming or starting anything and resolves to an observed outcome within a bounded time. Persist the attempt outcome and reason together. Keep prior attempts in history. Retry paths reuse the retained worktree only after validating its identity, and reuse completed checks only if the revision and check requirements still match. A delivery retry reconciles the existing PR and its head before trying to create one.

## Review the result once

Show one review item per task when its diff is ready. That item includes the request, diff, check results for the exact revision, and any unresolved limitations. A task with no configured checks can present its diff for manual review with “No checks configured.” An explicitly required check that fails or cannot run remains visible as a blocker. Changes after verification invalidate the affected evidence. A run with no diff shows that outcome without creating a code review item.

Opening a draft PR is a delivery action available under the existing consent policy and with the required evidence. If a draft exists, the task's review item links to it. LoopDeck does not add a second approval step for the same diff. Provider approval prompts still apply when an action needs them. Morning summaries link to the same task items and never create extra reviews.

## Build the first slice

Implement one end-to-end path in LoopDeck behind a separate task launch entry. A prompt starts a local Codex attempt in an isolated worktree. The task remains visible after restart and offers either a single diff review or a stopped attempt with a reason and recovery action. Use a test provider adapter for failure injection, then exercise the real Codex adapter. Reuse worktree, provider-event, and persistence primitives where they already meet the contract. Add Claude and draft delivery once the local path demonstrates the intended behavior. Existing queued plans stay in their current workflow during rollout. A later change can launch tasks from PRD items; conversion of live runs can be evaluated separately.

Acceptance scenarios for the first slice:

- Launch from a single sentence in a repository without a PRD. A changed revision with passing checks reaches one review item even if the final provider message contains no verdict marker.
- Exit the provider after it edits a file. Open the task after restarting LoopDeck and see the observed cause and retained file, with an appropriate recovery action.
- Quit LoopDeck during execution. Relaunch to a bounded reconciliation that either reconnects to the same attempt or records a stop, with no duplicate worker.
- Make a configured check fail or leave no repository diff. See the actual outcome in the same task detail. Neither case produces a passing, review-ready change.

The main trade-off is that a single task may produce too large a diff. Start with one independently reviewable change per task. Split a larger request when its changes can be reviewed independently. Revisit grouping after seeing how much the review inbox grows in real use.

## Local trial

In Project Overview, **New Codex task** starts a run from the selected checkout's current commit. An optional check command runs directly in the isolated worktree. The review opens the saved Git snapshot, including new files. Restart recovery keeps the worktree and attempt history and offers a saved Codex session when one is available. If Codex can no longer resume that session, the task shows why and offers a fresh session on the same worktree.

The installed Codex CLI completed a test task in a temporary repository and passed its configured check. Fixture tests cover result handling without a verdict marker, provider exit after an edit, restart reconciliation, and failing or mutating checks.
