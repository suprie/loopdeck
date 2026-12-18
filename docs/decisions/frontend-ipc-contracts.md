# ADR — Frontend IPC contracts across domain modules

**Status** Accepted

## Context

The frontend separates Tauri wrappers and wire types by domain. The
`src/lib/tauri.ts` and `src/types/index.ts` barrels remain the public import
paths. The Rust commands and serializable types define the wire shapes.
Several caller obligations span commands, events, and persisted data.

## Decision

### Agents and conversations

- Profile IDs remain stable when names change and are the identifiers stored
  in assignments. The default profile prefills new assignments. The final
  profile cannot be deleted. Profile responses expose `has_auth_token` so
  Settings can show secret presence without receiving the token. Replacing a
  role charter clears omitted or empty entries without changing connection
  settings. [Role foundations](../epics/role-based-orchestration/prd-role-foundations.md)
- Streaming commands emit incremental content on the Tauri channel and carry
  the aggregate response in the terminal result event. Starting the next loop
  begins a fresh conversation. Sending a follow-up continues the active one.
  Interrupt ends the current turn while preserving context. Reset drops the
  live session and archives the transcript. When a view remounts after losing
  its channel, it reads busy and pending-request snapshots and polls the
  transcript until the turn is persisted.
  [Agent session and queue boundaries](agent-session-and-queue-boundaries.md)
- Conversation history uses `active` or an archive stem such as
  `archive-20260703T101811Z` to look up a transcript. A missing archive
  yields an empty transcript. Following up from history promotes that archive,
  preserves the prior active transcript in history, and drops the live session
  so the next send can resume the promoted transcript's provider context when
  it has a session ID.
- Preserve assistant blocks in arrival order for rendering. Before blocks
  were recorded, transcripts used separate text, thinking, and tool-call
  fields. Older user turns without a source are treated as typed prompts.
  Generated loop turns carry the loop title for the history label and use a
  compact row in the transcript. Task updates correlate to creates by the
  provider's stable task ID, for example `"10"`.
- Image attachments are stored inline using standard base64 without a
  `data:` prefix. The composer downscales images before sending. Paste
  and file picking supply a browser `File`. Native drops supply a filesystem
  path, so they use the backend reader to obtain the original image.
- Manual approval, question, and plan snapshots leave the pending response
  available for the originating request ID. Registry-wide snapshots let the
  drawer surface requests from other projects on launch, focus, and refresh.
  Question responses are keyed by question text. The wrapper serializes
  `otherText` as `other_text`. The incoming question field `multiSelect`
  keeps the provider's spelling. A rejected plan passes the user's feedback
  back to the provider for revision. Permission decisions are transient
  events. A manual approval emits a pending event before resolution, while
  an automatic decision emits its resolved event.
- Claude's persistent allow rule applies to future sessions when settings
  load at spawn. The approval card still resolves the current request through
  the pending-response command. Rules use Claude's format, such as
  `Bash(cmd:*)` and `Read(*)`.
- A multi-agent run starts one isolated sub-run per assigned profile. Live
  updates identify both run and agent, and a supplied `sub_run` replaces
  the frontend snapshot so a missed event does not leave it out of date.

### Projects and composer

- Registry removal leaves repository files in place. Autonomous mode is off
  by default and applies on the next spawned session, subject to the
  destructive-command floor. Pins belong to the local registry.
  [Rail and drawer behavior](rail-and-drawer-run-status.md)
- File mentions use forward-slash project-relative paths such as
  `src/components/detail/Chat.tsx`. The root browser uses an empty subdirectory
  and lists folders before files. Typing a filter searches the tree with a
  case-insensitive ranking of exact basename, basename prefix, basename
  substring, and path substring, with depth breaking ties. The backend prunes
  hidden and dependency or build directories and defaults to 50 search hits.
- Skill discovery reads the active harness's project skills, including
  `.claude/skills` for Claude and `.agents/skills` for Codex. It sorts by
  the frontmatter name, which the composer inserts as `/<name>`. The
  directory name may differ, for example `loopdeck-rust-expert` can expose
  `loopdeck:rust-expert`. Missing descriptions and argument hints are empty
  strings. An unreadable skills directory yields an empty menu.
- Graphify statistics read an existing graph. A missing or unreadable
  `graphify-out/graph.json` sets `present` to false so the UI can hide the
  Graph tab. Diagnostics lists retained log file names and sizes. Users can
  open the log directory separately to inspect file contents.

### Specs, execution, and delivery

- Stable loop IDs join authored checklists to runtime records. Titles serve
  as display text. Structured records supply completion where available,
  with authored checkboxes filling gaps. The execution presence flag
  distinguishes a loaded structured state from a fresh default, including
  when the state lives in the central store. Migration previews preserve
  ambiguous and unmatched legacy entries without guessing. Applying a
  migration preserves the original as `loops.legacy.md` and can finish
  that rename on retry. The Markdown execution summary is a one-way export.
  [Structured execution and migration](../epics/support-project-management/prd-structured-execution-state.md)
- Epic ordering uses explicit PRD ranks once present. Backfill derives ranks
  from the existing order. Reorder submits the full list of PRD filenames.
  Spec reads and writes use paths relative to `docs/epics/`, such as
  `<slug>/prd-x.md`.
  [Spec layer](../epics/support-project-management/prd-spec-layer.md)
- Queue-time staffing, handoff topics, consent, and preflight answers belong
  to the run plan. An unstated output type defaults to `code-branch`.
  Document and content phases require a handoff topic. The default
  concurrency is four. Interactive preflight calls wait through any pending
  questions, so the UI must remain available to answer. Starting a queued
  run returns early. The UI reads status and receives detached events through
  the backend broadcast, since a background phase cannot depend on a
  frontend-owned channel.
  [Run queue](../epics/overnight-orchestration/prd-run-queue.md) ·
  [Parallel scheduling](../epics/role-based-orchestration/prd-parallel-scheduling.md) ·
  [Agent handoff](../epics/role-based-orchestration/prd-agent-handoff.md)
- Delivery reports reconcile recorded evidence with Git and checklist state.
  The report uses the recorded PR link. The active-loop rubric waits for the
  verifier turn and saves the verdict. Retrying delivery resumes from the
  recorded stage, while relinking repairs the checklist link without rerunning
  the agent. Worktree detection only classifies existing worktrees.
  [Verified delivery](../epics/reliable-delivery-bookkeeping/prd-verified-delivery-reconciliation.md)

## Consequences

Both public barrels can keep their callers stable as their domain modules
move. Changes to provider behavior and persisted formats should update the
owning backend contract and the relevant decision or spec.
