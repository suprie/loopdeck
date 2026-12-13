# Central operational state and interrupted-run recovery

Implemented slice: queued unattended runs persist run plans and execution
snapshots in `operational.sqlite3` under `directories::ProjectDirs`' per-user
local data directory (`com`, `loopdeck`, `LoopDeck`). The database is outside
the repository. Authored project instructions, specifications, and decisions
remain repository files.

## Ownership and migration

- `operational_documents` stores schema-versioned run-plan and execution
  snapshots, with import source and timestamps. This is an incremental storage
  boundary, not the complete normalized operational-store schema.
- Linked worktree roots share the main checkout's operational state and
  active-run checks. The main checkout supplies the initial legacy YAML.
  Separately registered subdirectories keep their own operational state.
- A missing central record imports a validated legacy document once. Legacy
  files are retained unchanged; subsequent runtime writes go to SQLite.
  A valid execution YAML backup can be imported if the legacy primary is
  malformed. A malformed SQLite record is reported and preserved.
- Execution revision checks run inside a write transaction. SQLite writes
  have a bounded busy timeout; short in-process operations are serialized.
- Project identity currently follows the canonical main-checkout path.
  Repository relocation and separate Git-directory layouts need a later
  stable-ID/alias migration.

### Execution progress and legacy loops

The Tauri commands and `loopdeck state` CLI share the Rust transitions for
the current loop, queue and history. The caller owns persistence so the
transition rules can run without a database, provider or clock. Saves check
the expected revision. Dates use RFC 3339. A stable loop ID joins an execution
record to its PRD item even when the displayed title changes.

The compatibility flags `file_present` and `execution_file_present` distinguish
saved execution state from an empty default. A SQLite record is sufficient.
Progress uses recorded completion when available and falls back to a checked
box or authored history for items without a record. The UI can still display
epics if the progress request fails. It surfaces unmatched execution IDs for
review and keeps authored checkboxes separate from delivery evidence.

Migration preview reads the legacy `loops.md` without changing it. Either an
existing execution snapshot or a legacy execution YAML file blocks a fresh
migration. Match the exact title within the recorded epic and PRD when both
are known. Otherwise search all PRDs for the exact title. Only a unique match
can supply a stable ID. Report unmatched records and unconverted next steps
in the preview. Report labels are for display only.

On confirmation, recompute the preview in Rust and validate it. Reject an
existing `loops.legacy.md` before saving so a rename cannot overwrite an
older archive. Save the snapshot at expected revision zero, then rename
`loops.md` to `loops.legacy.md` to preserve the complete original. A failed
save leaves the source in place. If the process stops between the save and
rename, the next apply finishes the pending rename when the source exists
and the archive is absent. It then loads the saved state.

## Continue an unfinished queued loop

After restart, the scheduler requeues running phases with a retained worktree
and saved session. It parks the other interrupted phases. Use **Continue
unfinished** in the run queue to retry parked phases. Completed and delivered
phases stay complete. Continuation reuses the recorded worktree and its edits
when the worktree survives.

Each phase retains its dispatch count, native provider session ID, and previous
failure/park reason. Provider start events checkpoint the session before a final
response exists. Continuation supplies the queued task contract plus recovery
instructions to inspect existing files/diffs and complete only remaining work.
Each phase runs in a separate turn. Plans with a legacy shared worktree run one
phase at a time so two phases cannot write to that worktree concurrently.

The total wall-clock budget includes elapsed time saved by earlier attempts.
Raise the limit before continuing a run that exhausted its total budget.

Compatible native sessions are resumed. Codex falls back before task dispatch
when its saved thread is explicitly missing. Claude can fall back on an explicit
missing-session response with no tool activity. Authentication, transport, and
ambiguous execution failures are surfaced; they are not blindly replayed.

## Compatibility and remaining work

- Interactive chat retains its existing native-session behavior; **Start next
  loop** still explicitly starts a fresh interactive conversation. This slice
  changes the queued-run continuation flow.
- Session JSONL, multi-agent manifests, delivery retry records, handoff files,
  and authored PRD completion bookkeeping remain on their existing paths.
- Durable event replay, pending-decision migration, normalized attempt history,
  portable exports, and database backup/restore UI remain future work.
- Before reverting to a file-only application version, stop LoopDeck and
  preserve the database together with any SQLite WAL/SHM sidecars. Legacy YAML
  is the original import snapshot, not an up-to-date export of new runs.

Recovery is covered by real temporary Git worktree/database tests and a fake
Codex transport. Live-provider interruption/resumption remains a manual smoke
test; no live model calls are made by the test suite.
