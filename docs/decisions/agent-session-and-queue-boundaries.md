# ADR — Agent session and queue module boundaries

**Status** Accepted

## Context

The backend module split separated provider IPC, transcript recording, queue execution, and recovery. Several invariants span the new modules.

## Decision

### Agent turns

- The project turn lock serializes interactive sends and fresh sessions. A user turn is recorded before the provider receives it. A known terminal outcome can close an unanswered turn while that lock is held. Startup can close an unfinished turn after the previous process has gone away. A transcript read can happen during streaming and cannot establish that the turn has ended.
- A provider registers a pending request with its response sender before exposing it to the frontend. Snapshot reads clone the payload without consuming the sender. An answer validates the request ID before consuming the sender, so a stale card cannot resolve a newer request. The picker and drawer read the same frontend projection. A snapshot that raced with a live event cannot overwrite the newer state.
- Interactive turns wait for a response or Stop. Budgeted runs keep their deadline. On a deliberate stop, the transcript records the user action. On an observed provider failure, it records the diagnostic. Startup recovery uses a neutral interruption message when the cause is unknown.
- Claude handles question and plan controls explicitly. Tool approvals consult the destructive-command floor before project autonomy or role rules can allow a call. Provider-specific request and response shapes belong in the session adapters. The queue publishes normalized activity for detached consumers. [Provider event contract](../epics/execution-foundations/provider-event-contract.md)

### Scheduled phases

- Each code phase uses a dedicated worktree and control key, so sibling phases cannot consume each other's answers, approvals, or interrupts. A fresh attempt can recreate a worktree from a surviving branch. Resuming work requires the original workspace if it may contain uncommitted changes.
- The phase watchdog covers bootstrap and provider execution. The remaining run budget constrains the phase budget. A timed-out phase can retain a draft for recovery, and pending sibling turns still need cleanup when the executor exits.
- Preflight answers and agent configuration belong to the run snapshot. When a review gate applies, handoff prompts use the approved upstream artifact. The receiving phase keeps the citation. Delivery recovery checks the saved PR URL and head before marking a loop complete. [Operational recovery](../epics/execution-foundations/operational-recovery.md) · [Parallel scheduling](../epics/role-based-orchestration/prd-parallel-scheduling.md) · [Handoff artifact contract](../epics/role-based-orchestration/handoff-artifact-contract.md)
- On startup, a saved `Running` phase has no live worker. The next queue attempt requeues it for automatic resume only when its workspace and provider session both survive. Otherwise it parks with a reason for the morning report. A saved `Waiting` phase is requeued so the executor can reevaluate its dependencies and park it if an upstream phase has failed. The queue and status commands reconcile before treating saved state as active.

### Parsing boundaries

- PRD frontmatter starts on the first line and ends at a standalone closing fence. Phase and loop parsers ignore headings and checkbox examples inside fenced code. They preserve authored order and use stable loop IDs for execution bookkeeping. [Spec layer](../epics/support-project-management/prd-spec-layer.md)
