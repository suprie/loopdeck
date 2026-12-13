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

- The picker saves a fresh plan in the operational store. It validates loop IDs, roster assignments and the dependency graph before saving. Each selected phase starts queued with its interview pending. Without a dependency map, each phase waits for its predecessor. With a map, omitted phases have no prerequisites. The default concurrency limit is four.
- The plan records the stall policy and draft PR consent. Unassigned phases use the default agent. Code branches are the default output. Document and content phases require unique handoff topics. Phase pipelines specify authors and review gates.
- Replacement requires an inactive run. A completed or delivered phase with a recorded draft PR cannot be selected again in the replacement.
- The live handle records whether an executor is driving the plan. Saved phase statuses survive a restart and can require reconciliation. Starting a run checks for queued or waiting work, pending interviews and an active manual loop. The command returns after dispatch, so the UI polls for progress even when it has yet to see a plan.
- Each code phase uses a dedicated worktree and control key, so sibling phases cannot consume each other's answers, approvals, or interrupts. A fresh attempt can recreate a worktree from a surviving branch. Resuming work requires the original workspace if it may contain uncommitted changes.
- The phase watchdog covers bootstrap and provider execution. The remaining run budget constrains the phase budget. A timed-out phase can retain a draft for recovery, and pending sibling turns still need cleanup when the executor exits.
- Preflight answers and agent configuration belong to the run snapshot. When a review gate applies, handoff prompts use the approved upstream artifact. The receiving phase keeps the citation. Delivery recovery checks the saved PR URL and head before marking a loop complete. [Operational recovery](../epics/execution-foundations/operational-recovery.md) · [Parallel scheduling](../epics/role-based-orchestration/prd-parallel-scheduling.md) · [Handoff artifact contract](../epics/role-based-orchestration/handoff-artifact-contract.md)

### Parsing boundaries

- PRD frontmatter starts on the first line and ends at a standalone closing fence. Phase and loop parsers ignore headings and checkbox examples inside fenced code. They preserve authored order and use stable loop IDs for execution bookkeeping. [Spec layer](../epics/support-project-management/prd-spec-layer.md)
- A board move edits only the `status:` line between the frontmatter fences. A matching line in the body can be an example and must survive the edit. A missing field is an error.
