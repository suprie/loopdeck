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

### Provider session adapters

- A persistent provider process retains context across turns. Claude uses `--resume` when a new process needs the prior session. Resolve its executable to a vetted absolute path before selecting the project working directory, so a relative PATH entry cannot select a binary from the project. Pipe and drain stderr to keep diagnostics available without blocking the child. Spawn logs identify the executable and effective configuration without logging the auth token.
- Claude routes permission prompts over stdio because the child has no interactive terminal. Start in `default` so edit tools outside the CLI allow rules reach LoopDeck's approval policy. Keep user, project, and local settings enabled for curated or user-defined allow rules. The CLI enforces read-only Plan mode and supports `ExitPlanMode` for approval. Confirm a mode switch before sending the user turn by waiting for the matching successful control response. Skip unrelated lines, including startup initialization, within the handshake deadline. If the switch cannot be confirmed, abort the send and leave the cached mode unknown so the next send revalidates it. A normal send resets an unfinished Plan session to default, and an approved exit updates the cached mode because the CLI reverts internally.
- Close Claude stdin before reaping to give the child a bounded opportunity to flush resumable state. Keep stderr draining through the EOF grace period and force-kill window. Poll for exit off the Tokio worker where a runtime is available, and fall back to synchronous reaping during teardown without a runtime. The detached blocking task owns reaping and uses the synchronous kill request before the final poll.
- Claude user messages put image blocks before text and omit an empty text block when images are present because the API rejects that block. The bounded NDJSON reader discards oversized lines through their terminator and preserves a final in-limit line at EOF. The streaming idle timeout applies while waiting for stdout. A parked request waits under the interaction policy instead of the stdout timeout. Answer control requests before processing more content because the CLI waits for the reply.
- Claude Stop can signal a turn without taking its project lock and takes priority over stdout when both are ready. Emit the accumulated partial response to the UI on Stop and close the normalized event segment with the observed outcome. The terminal gate prevents duplicate terminal events. A reused process may start a segment without another provider initialization event. Cleanup clears parked prompts on every exit, and a closed UI channel can drop events while the turn continues. Count Claude assistant-message usage as it arrives so a budgeted run can stop between tool calls. Keep live task events and persisted task records aligned through the same extraction logic.
- Codex uses its Plan collaboration preset for interviews and has no Claude-style `ExitPlanMode` approval. Question and permission slots still use the shared provider interface. Code Mode is optional. The regular app-server, including user input, must work without its sidecar. The Code Mode host handles execution, while requests for unregistered client-declared dynamic tools receive an explicit unsupported response. Cap logged argument payloads so a large request cannot crowd out rolling diagnostics. Return a protocol error for unknown server requests so the peer can continue.
- Bound the Codex setup handshake, and allow an accepted turn to remain quiet while a tool runs. Stop has its own grace period so a wedged app-server releases the project. If resuming a missing provider thread fails before the task is sent, a fresh thread can use the recovery prompt without repeating the task. The first task consumes the pending role and writing guidance because the persistent thread carries it into later turns.
- In Codex, cache child tool context for approvals while keeping child events out of the parent transcript, usage budget, and terminal decision. A collaboration result can provide child IDs and statuses that were unavailable at item start. Use completed message text if deltas never arrived. Coalesce adjacent deltas of the same kind while preserving tool and thinking boundaries.

### Agent panel and transcript

- Streaming output and pending interactions live in project-keyed stores so Tauri channel events can reach them after the panel unmounts. Component state writes still require a mounted panel. On return, the panel restores pending cards from backend snapshots and keeps the composer and Start blocked while a turn is parked. Manual approvals and questions can also belong to queued runs, so an empty interactive snapshot leaves cards with a run control path intact. A new plan request ID can replace the previous card after the agent revises its plan. Responses and resolution events match the request being resolved before clearing a card.
- A synchronous guard blocks repeat sends before React commits its busy state. The guard stays held through the transcript reload. Stop requests an interrupt and relies on turn completion to clear busy, so a new send cannot start while the provider is stopping. Reopening a busy session polls for a longer transcript or an idle provider and refreshes the conversation list on completion. History and pending-state probes are best-effort so failures leave the panel usable.
- The live user bubble lives outside the persisted transcript. An optimistic append can race a transcript reload and duplicate the user message. A reload can already contain that message, so the message list checks for matching user text before showing the pending bubble. On completion the streamed reply stays visible until the persisted record is loaded. A failed invocation can still leave a recorded user turn, so recovery attempts the same reload.
- Starting a loop creates a fresh conversation. The panel rereads the active transcript even when it already has the active view selected, so the previous loop's turns do not appear under the new stream. Browsing an archive has no side effects. Sending from it promotes it to active first so the provider can resume that context. Claude plan mode applies to one send and resets as soon as the message is submitted. The composer hides the toggle until Claude support is confirmed. Image attachments can be sent with an empty text prompt.
- Pending cards sit above the composer and outside the transcript scroller so users can act on a parked turn while reading history. Question and live task events have dedicated surfaces. Both legacy and ordered transcript rendering omit question tool rows to avoid duplicating the pinned question card, and the task panel briefly retains the completed task list. “Always allow” resolves the live approval before writing the rule for later sessions. A failed approval skips the write. A failed rule write leaves the granted approval in effect and surfaces an error.
- New transcripts render content blocks in provider arrival order, coalescing adjacent deltas of the same kind. Older transcripts still use their grouped thinking, tools, and text fields. Machine-generated loop prompts are grouped as compact activity markers so they do not obscure human messages. Task lifecycle records remain persisted while live task details have their own panel. The scroll hook follows live content while the reader is near the bottom and returns to the latest turn when the transcript is replaced.
- Retry events fill the gap between an overload failure and its delayed retry. Live and persisted overload views use the same amber status so the transcript swap does not flash a hard failure. Overload classification uses result text and preserves the original diagnostic on disk. After retry exhaustion, the user can resend the last prompt. Interrupt labels reflect the recorded interruption kind.
- The transcript's “auto-approved” marker pairs the project autonomy flag with the tool types that normally require manual approval, mirroring the backend list and MCP prefix. It is a project-level cue for review. The marker alone cannot establish why an individual invocation was approved.

### Scheduled phases

- The Board passes the reviewed plan ID when starting work. The executor reloads the saved plan and rejects a different ID so a replacement cannot inherit consent for the earlier plan.
- Each code phase uses a dedicated worktree and control key, so sibling phases cannot consume each other's answers, approvals, or interrupts. A fresh attempt can recreate a worktree from a surviving branch. Resuming work requires the original workspace if it may contain uncommitted changes.
- The phase watchdog covers bootstrap and provider execution. The remaining run budget constrains the phase budget. A timed-out phase can retain a draft for recovery, and pending sibling turns still need cleanup when the executor exits.
- Preflight answers and agent configuration belong to the run snapshot. When a review gate applies, handoff prompts use the approved upstream artifact. The receiving phase keeps the citation. Delivery recovery checks the saved PR URL and head before marking a loop complete. [Operational recovery](../epics/execution-foundations/operational-recovery.md) · [Parallel scheduling](../epics/role-based-orchestration/prd-parallel-scheduling.md) · [Handoff artifact contract](../epics/role-based-orchestration/handoff-artifact-contract.md)
- On startup, a saved `Running` phase has no live worker. The next queue attempt requeues it for automatic resume only when its workspace and provider session both survive. Otherwise it parks with a reason for the morning report. A saved `Waiting` phase is requeued so the executor can reevaluate its dependencies and park it if an upstream phase has failed. The queue and status commands reconcile before treating saved state as active.

### Parsing boundaries

- PRD frontmatter starts on the first line and ends at a standalone closing fence. Phase and loop parsers ignore headings and checkbox examples inside fenced code. They preserve authored order and use stable loop IDs for execution bookkeeping. [Spec layer](../epics/support-project-management/prd-spec-layer.md)
- Epic reads report missing frontmatter separately from invalid YAML. The PRD list skips malformed files and uses explicit order, then the README's PRD Index, then filename. Only the PRD Index contributes README ordering so links in other sections do not affect the list. Reads never persist order. The explicit migration fills missing ranks after the highest existing rank, leaving already ranked PRDs alone. An explicit reorder requires the full current filename set before writing to prevent stale clients from omitting files and to restrict writes to known PRDs. Status and order edits target YAML frontmatter so body examples remain intact.
- The manual checklist toggle matches the first item by its trimmed display title, ignoring a leading stable ID. It resolves the path under the canonical epic root before checking file existence so the UI can distinguish a missing PRD from an invalid path. Delivery uses idempotent completion after recording the PR URL. It accepts the PRD slug used in delivery and the filename used by the UI.
- ID assignment matches the first item by display title, refuses to overwrite an existing ID, and preserves the checkbox prefix and the surrounding document. IDs are namespaced by epic, so assignment checks existing IDs in that epic. Project-wide validation checks Phase checklist items outside fenced code. It accepts legacy ID-less items and ordinary backticked terms without a slash. It flags malformed slash-bearing ID candidates and reports each occurrence of a duplicate.
