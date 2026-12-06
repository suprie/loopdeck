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

### Application state and lock ordering

Tauri owns one `AppState`. `AgentSessionRegistry` owns live harness
sessions and their question, permission, plan, and interrupt slots.
`RunRegistry` owns live queued-run handles, multi-agent admission, and
per-project manifest locks. The queued-run handle map starts empty at
startup. Recovery reconciles persisted phases before the app accepts work.
[Interrupted-run recovery](../epics/execution-foundations/operational-recovery.md#continue-an-unfinished-queued-loop)

- Release synchronous guards before awaiting. Clone the per-path session or
  manifest mutex's `Arc` under its registry lock, release the registry lock,
  then await the per-path mutex. The session registry retains its `Arc` so
  the provider process survives between turns.
- When relocating a worktree, resolve the project and release the config
  guard before locking `runs.run_handles` and then `sessions.claude_sessions`.
  A session cache miss keeps the session map locked through spawn and insert
  to prevent duplicate processes for the path. Before spawning, it reads
  permission policy under `config`, so the session map precedes `config`.
  Read the agent configuration before taking the session map.
- Use `try_lock` to inspect a per-path session while holding the session
  map. Streaming holds the per-path guard for the full turn and can take
  control maps individually. This serializes turns for one path and lets
  different paths run concurrently.
- When observing pending requests across maps, acquire permissions, then
  answers, then plans. When acquiring a control map and its per-path slot,
  acquire the map first.
- Multi-agent retry can acquire the admission-set lock and read `config`
  while holding the project manifest guard. Interrupt can acquire the
  interrupt map and slot under the manifest guard. Release the admission-set
  guard before awaiting the manifest mutex.

### Scheduled phases

- Each code phase uses a dedicated worktree and control key, so sibling phases cannot consume each other's answers, approvals, or interrupts. A fresh attempt can recreate a worktree from a surviving branch. Resuming work requires the original workspace if it may contain uncommitted changes.
- The phase watchdog covers bootstrap and provider execution. The remaining run budget constrains the phase budget. A timed-out phase can retain a draft for recovery, and pending sibling turns still need cleanup when the executor exits.
- Preflight answers and agent configuration belong to the run snapshot. When a review gate applies, handoff prompts use the approved upstream artifact. The receiving phase keeps the citation. Delivery recovery checks the saved PR URL and head before marking a loop complete. [Operational recovery](../epics/execution-foundations/operational-recovery.md) · [Parallel scheduling](../epics/role-based-orchestration/prd-parallel-scheduling.md) · [Handoff artifact contract](../epics/role-based-orchestration/handoff-artifact-contract.md)

### Parsing boundaries

- PRD frontmatter starts on the first line and ends at a standalone closing fence. Phase and loop parsers ignore headings and checkbox examples inside fenced code. They preserve authored order and use stable loop IDs for execution bookkeeping. [Spec layer](../epics/support-project-management/prd-spec-layer.md)
