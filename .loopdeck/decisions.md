# Decisions

_Older decisions archived to [decisions-archive.md](./decisions-archive.md)._

## 2026-10-30 — Edit budgets on stopped run plans
- **Status**: accepted
- **Context**: A phase stopped by its token or time limit needs a higher budget without replacing the run plan.
- **Consequences**: A typed IPC command validates and saves budget changes only for inactive runs. Phase outcomes, provider sessions, and retained worktrees remain available to the existing continuation path.

## 2026-10-30 — Execute run-plan phases one turn each with a ready-set scheduler
- **Status**: accepted
- **Context**: The run queue merged every queued phase into one LLM turn, so roles could not be attributed, budgeted per phase, or run concurrently. `prd-parallel-scheduling` makes the phase the unit of execution.
- **Consequences**: `scheduler.rs` validates the dependency graph (cycles rejected at plan creation and run start) and selects a ready set. Each phase runs in its own worktree and branch cut from the default branch, with its own provider session, token budget, and watchdog. `RunPlan.max_concurrency` defaults to four and is configurable in the plan-tonight picker. Dependents enter `Waiting` and are released only when every upstream is Completed or Delivered; a non-green upstream fails its dependents while independent in-flight phases continue. Restart reconciliation auto-resumes a phase only when its worktree and saved session both survive, and parks the rest with a reason. Dependents receive upstream output only as seeded handoff artifacts, never as unmerged branch code.

## 2026-11-24 — Track unattended activity and recovery by phase
- **Status**: accepted
- **Context**: Parallel turns can finish or require recovery independently.
- **Consequences**: The planner accepts explicit dependencies, live activity and session identity belong to each phase, and delivery retries are keyed by branch.

## 2026-11-24 — Recover verified drafts after a phase deadline
- **Status**: accepted
- **Context**: A provider turn can time out after publishing its draft and before reporting the URL.
- **Consequences**: The executor stops the turn, then checks the exact draft branch, commit, phase metadata, and passing rubric before completing delivery.

## 2026-11-27 — Prototype the project workspace in Iced
- **Status**: accepted
- **Context**: Compare Iced's desktop interaction with the existing LoopDeck workspace using real projects and chat.
- **Consequences**: A standalone macOS crate reads the project registry and runs read-only Codex turns with CLI session resumption.

## 2026-11-27 — Stream Iced replies through the Codex app server
- **Status**: accepted
- **Context**: Codex chat needs to display text before a turn completes.
- **Consequences**: The Iced prototype subscribes to read-only app-server turns and reconciles streamed text with completed message items.

## 2026-11-27 — Show Codex tool calls in the Iced transcript
- **Status**: accepted
- **Context**: The prototype should show which tools Codex is using during a chat turn.
- **Consequences**: The transcript interleaves tool activity with reply text and updates tool status in place by Codex item ID.

## 2026-11-28 — Scope Codex turn events to the active thread
- **Status**: accepted
- **Context**: A child completion ended an unattended parent turn before it returned a verification verdict.
- **Consequences**: Route turn notifications by thread and turn ID. Retain child tool context for approval requests.

## 2026-11-29 — Session heartbeat
- **Status**: proposed
- **Context**: AI session active on Selasar development.

## 2026-12-02 — Ratchet source comments against the target revision
- **Status**: accepted
- **Context**: Existing comments need review and permanent removals.
- **Consequences**: CI rejects additions and edits to in-scope source comments while preserving existing occurrences until reviewed.
- **Detail**: docs/decisions/comment-lint-ratchet.md

## 2026-12-03 — Session heartbeat
- **Status**: proposed
- **Context**: AI session active on Selasar development.

## 2026-12-03 — Preserve verified work across delivery retries
- **Status**: accepted
- **Context**: A commit failure could restart implementation and a successful PR could leave manual bookkeeping.
- **Consequences**: Delivery retries use a saved Git checkpoint, and structured completion drives progress by stable PRD loop ID.
- **Detail**: docs/epics/reliable-delivery-bookkeeping/prd-verified-delivery-reconciliation.md

## 2026-12-03 — Replay Run Queue phase attempts and confirm fresh recovery
- **Status**: accepted
- **Context**: Investigating a failed phase requires its earlier tool results and a clear explanation of what retry will reuse.
- **Consequences**: The Run Queue reads redacted activity from per-attempt logs in app data. If the provider cannot resume the saved session, the phase pauses until the user confirms a new agent on the verified worktree.

## 2026-12-05 — Relocate idle legacy run worktrees on request
- **Status**: accepted
- **Context**: Moving a worktree with a saved run or delivery checkpoint would invalidate its recorded path.
- **Consequences**: The Delivery Report offers an explicit Git move for clean legacy run worktrees. Worktrees referenced by runs, retries, or the last handoff stay at their recorded paths.

## 2026-12-05 — Apply current delivery gates to legacy retries
- **Status**: accepted
- **Context**: Older retry records could adopt a PR by branch name alone and edit the authored checklist before saving completion.
- **Consequences**: Retry and Project Overview recovery require passing evidence and a matching PR head. They save a finalization checkpoint before recording completion by stable ID. An unlinked recovered PR stays Delivered pending relinking.

## 2026-12-05 — Give Rust backend responsibilities dedicated modules
- **Status**: accepted
- **Context**: Large production files mixed command handlers, run orchestration, provider wire details, and unit tests.
- **Consequences**: Keep tests beside their implementation and give queue recovery, interviews, worktrees, event publishing, provider protocol details, and PRD Markdown parsing dedicated modules.
- **Detail**: docs/decisions/agent-session-and-queue-boundaries.md

## 2026-12-06 — Start LoopDeck runs from a task
- **Status**: proposed
- **Context**: PRD and model verdict dependencies can leave work parked, and phase review adds overhead.
- **Consequences**: Runs would save their own task, attempt outcomes, and check evidence, with one review item per diff.
- **Detail**: docs/decisions/task-first-run-workflow.md

## 2026-12-06 — Keep interactive requests open until answered or stopped
- **Status**: accepted
- **Context**: An agent can need input while its chat is out of view.
- **Consequences**: Rust owns each live request. The picker, rail, and drawer use the same frontend projection. Interactive waits end on a response or Stop, while unattended runs retain their budgets.

## 2026-12-10 — Session heartbeat
- **Status**: proposed
- **Context**: AI session active on Selasar development.

## 2026-12-15 — Track Board tasks in Git
- **Status**: superseded by 2026-12-27 — One task list for Board ideas and agent tasks
- **Context**: Quick tasks need to travel with a project.
- **Consequences**: Store stable IDs and checklists in `docs/tasks.md`. Users mark tasks done explicitly.

## 2026-12-19 — Share agent approvals across views
- **Status**: accepted
- **Context**: The drawer and Agent Runner can display the same backend request.
- **Consequences**: Both use AgentPanel and share a reply guard keyed by kind, control path and request ID. A successful reply clears only the matching request.

## 2026-12-27 — Keep work status out of Git
- **Status**: accepted
- **Context**: Progress stored in PRDs appeared only after a merge and pull, and caused bookkeeping commits.
- **Consequences**: SQLite holds run and Board status, and GitHub decides when delivered work is done. Agents no longer edit PRD status or `loops.md`.
- **Detail**: docs/decisions/local-work-status.md

## 2026-12-27 — One task list for Board ideas and agent tasks
- **Status**: accepted
- **Context**: Board tasks lived in `docs/tasks.md` and could not start an agent, so ideas had two homes. This reverses the 2026-12-15 choice to track Board tasks in Git.
- **Consequences**: The Board's Tasks lane uses `task_run` records in SQLite. `docs/tasks.md` is imported once and then ignored. Workers save only their own attempt. Tasks no longer travel with the repository.
- **Detail**: docs/decisions/one-task-list.md

## 2026-12-28 — Save permission decisions with their run
- **Status**: accepted
- **Context**: The morning report searched shared logs, never matched floor denials, and missed Codex.
- **Consequences**: `RunEventSink` saves Claude and Codex approvals to SQLite by project, run, phase, and attempt. The report reads those records and says when none exist.
- **Detail**: docs/decisions/run-permission-records.md
