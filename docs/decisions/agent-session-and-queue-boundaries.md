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
- Retry only transient overload responses while attempts and cumulative backoff remain within bounds. Providers can report overload through a completed response with an error flag, so classify the result before surfacing the error. Keep recording outside the retry loop so a single exchange appears in the transcript. Streaming retries notify the live UI and, when attached, the normalized run event channel. The retry signal describes an attempt boundary. The final result determines the turn outcome.
- If a send fails before an assistant result arrives, reconcile the recorded user turn with a terminal entry when it is still unanswered. If the provider returns an assistant result carrying an error, record its diagnostic and session ID before surfacing the failure so the user can see the error and resume when available. Preserve thinking, tool calls, and ordered content blocks with the result so transcript replay can show the original exchange.

### Scheduled phases

- Each code phase uses a dedicated worktree and control key, so sibling phases cannot consume each other's answers, approvals, or interrupts. A fresh attempt can recreate a worktree from a surviving branch. Resuming work requires the original workspace if it may contain uncommitted changes.
- The phase watchdog covers bootstrap and provider execution. The remaining run budget constrains the phase budget. A timed-out phase can retain a draft for recovery, and pending sibling turns still need cleanup when the executor exits.
- Preflight answers and agent configuration belong to the run snapshot. When a review gate applies, handoff prompts use the approved upstream artifact. The receiving phase keeps the citation. Delivery recovery checks the saved PR URL and head before marking a loop complete. [Operational recovery](../epics/execution-foundations/operational-recovery.md) · [Parallel scheduling](../epics/role-based-orchestration/prd-parallel-scheduling.md) · [Handoff artifact contract](../epics/role-based-orchestration/handoff-artifact-contract.md)

### Parsing boundaries

- PRD frontmatter starts on the first line and ends at a standalone closing fence. Phase and loop parsers ignore headings and checkbox examples inside fenced code. They preserve authored order and use stable loop IDs for execution bookkeeping. [Spec layer](../epics/support-project-management/prd-spec-layer.md)
- Epic reads report missing frontmatter separately from invalid YAML. The PRD list skips malformed files and uses explicit order, then the README's PRD Index, then filename. Only the PRD Index contributes README ordering so links in other sections do not affect the list. Reads never persist order. The explicit migration fills missing ranks after the highest existing rank, leaving already ranked PRDs alone. An explicit reorder requires the full current filename set before writing to prevent stale clients from omitting files and to restrict writes to known PRDs. Status and order edits target YAML frontmatter so body examples remain intact.
- The manual checklist toggle matches the first item by its trimmed display title, ignoring a leading stable ID. It resolves the path under the canonical epic root before checking file existence so the UI can distinguish a missing PRD from an invalid path. Delivery uses idempotent completion after recording the PR URL. It accepts the PRD slug used in delivery and the filename used by the UI.
- ID assignment matches the first item by display title, refuses to overwrite an existing ID, and preserves the checkbox prefix and the surrounding document. IDs are namespaced by epic, so assignment checks existing IDs in that epic. Project-wide validation checks Phase checklist items outside fenced code. It accepts legacy ID-less items and ordinary backticked terms without a slash. It flags malformed slash-bearing ID candidates and reports each occurrence of a duplicate.
