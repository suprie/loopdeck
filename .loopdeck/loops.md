# Loops

_Older loops archived to [loops-archive.md](./loops-archive.md)._

## Current

- **Status**: in_progress — all six `prd-parallel-scheduling` loops are implemented in worktree `run/parallel-scheduling-one-turn-per-phase-plus5-d13a619fe69b`: per-phase turns, dependency-aware fan-out with per-phase worktrees, the `Waiting` gate, multi-phase restart reconciliation, per-phase budgets, and scheduler property/worktree tests. Verify gate is PASS; PR #113 was merged.
- **Next**: Run a real overnight plan with two disjoint phases to confirm concurrent draft PRs on the user's machine.

## Next Steps

- [x] Reconcile PR #149 with the extracted session hooks and share approval handling across Agent Runner and the drawer.

- [x] Resolve PR #140 against the split executor and preserve SQLite migrations, connection reuse, and run-status notifications. See [SQLite pool runtime](../docs/epics/ai-workflow-streamlining/sqlite-pool-runtime.md).
- [x] Audit workspace navigation and planner comments and record the [results](../docs/comment-audit.md#workspace-and-planner-audit--2026-12-15).

- [x] Open projects on the Board and support manual task and PRD progress, explicit AI selection, and project conversation drafts.

- [x] Resolve PR #142 against the split run executor and IPC modules. See [run status notifications](../docs/epics/ai-workflow-streamlining/run-status-invalidation.md).

- [x] Resolve PR #143 against the new executor module layout and preserve transition validation through dispatch and recovery.

- [x] Resolve PR #127 against main and preserve verified code delivery alongside artifact phase recovery.

- [x] Surface the last queued run, recorded work locations, and recovery actions on Project Overview.
- [x] Verify live Codex recovery in the macOS app after a forced quit with an uncommitted edit and resume from Project Overview.
- [x] Add direct Resume to Project Overview and verify that the Morning Report treats recovered phases as queued.
- [x] Reconcile verified existing pull requests on Project Overview and show retained staged, unstaged, and untracked worktree changes.
- [x] Add phase-level recovery guidance for provider errors, interruptions, and delivery on Project Overview.
- [x] Complete the second source-comment cleanup pass. See [the comment audit](../docs/comment-audit.md).
- [ ] Review remaining compatibility and implementation notes with `/delete-comment`.
- [x] Split oversized Rust production modules into files organized by responsibility.
- [x] Split the epic tests into focused parsing, editing, and loop ID suites.
- [x] Clear the comment ratchet on PR #128 and preserve the module boundaries in an ADR.
- [x] Audit the extracted session adapters for PR #132 and preserve provider invariants in the [session ADR](../docs/decisions/agent-session-and-queue-boundaries.md).
- [ ] Smoke-test queued-loop continuation with live Codex/Claude after interruption; verify retained edits and shared state.
- [ ] Smoke-test the verified commit retry and post-PR completion with a live draft PR.
- [x] Add safe legacy run worktree relocation and fix delivery reporting for retained branches.
- [x] Repair draft delivery after the phase watchdog and rerun both independent phases to completion.
- [x] Address PR #113 review findings for planning, phase isolation, restart recovery, budgets, and delivery retries.
- [x] Resolve PR #113 against agent-handoff support on main; preserve bounded injection, citation attribution, and waiting-phase restart recovery.
- [x] Review & merge: https://github.com/suprie/loopdeck/pull/113
- [x] `role-based-orchestration` / `prd-parallel-scheduling` — all six loops (one-turn-per-phase, parallel-batches, gated-start, restart-reconcile, budget-split, tests).
- [x] Fix the Claude control_response schema and commit it.
- [x] Create a fresh run worktree and plan from `feat/provider-event-fixtures`.
- [x] `execution-foundations` / `prd-provider-contract` Phase 2 — normalize Claude and Codex provider output into the versioned `RunEvent` envelope.
- [x] `execution-foundations` / `prd-provider-contract` Phase 3 — fixture-based contract tests plus the migrated consumer's projection test.
- [ ] Review & merge draft PR #110: https://github.com/suprie/loopdeck/pull/110
- [ ] Review & merge: https://github.com/suprie/loopdeck/pull/109
- [ ] Re-run a single overnight phase with `loopdeck::codex_lifecycle` and `loopdeck::run_queue` logs enabled; compare the last lifecycle event with the watchdog decision.
- [ ] Run the overnight pre-flight smoke again after the Codex handshake fix
- [ ] Review and publish the new beta corporate site in `website/`
- [ ] Confirm the generated product screenshot’s text artifacts are acceptable for public beta branding
- [ ] Review the transparent product visual on the dark website background
- [ ] Review the transparent-corner Selasar icon at small sizes
- [ ] Review & merge: https://github.com/suprie/loopdeck/pull/102
- [ ] Review & merge the draft PR for this run (see final chat message for URL)
- [ ] Review & merge the night-run Phase 3 draft PR: https://github.com/suprie/loopdeck/pull/92
- [ ] `prd-night-run-surfaces` Phase 4 manual smoke: real queued run planned via the wizard, through the night variant, into the morning report (verdicts/parked/kills match the actual `RunReport`)
- [ ] Human smoke of `DeliveryReportTab` (RetryCard/HandoffBanner) in the running app (Tauri webview not drivable headless)

## History

### 2026-12-07 — Document AppState lock ordering
- **Status**: completed
- **Completed**: 2026-12-07
- **Summary**: Moved lock ordering into the [session and queue ADR](../docs/decisions/agent-session-and-queue-boundaries.md#application-state-and-lock-ordering) and cleared the source comment ratchet on PR #134.

### 2026-12-06 — Recheck verified delivery before completion
- **Status**: completed
- **Completed**: 2026-12-06
- **Summary**: Revalidate the saved pull request URL, branch, and head commit immediately before recording delivery completion. Add a retry regression for a changed PR head and remove comments rejected by CI.

### 2026-12-06 — Surface pending input and expand project conversations
- **Status**: completed
- **Completed**: 2026-12-06
- **Summary**: Added picker and rail indicators, made Stop clear pending requests and record a distinct transcript outcome, and gave the drawer a full-width mode that keeps the active conversation mounted.

### 2026-12-06 — Trial task-first Codex runs
- **Status**: completed
- **Completed**: 2026-12-06
- **Summary**: Added PRD-free Codex tasks to Project Overview with isolated worktrees, saved diffs, and recovery reasons, then verified the workflow with a live Codex run in a temporary repository.

### 2026-12-05 — Refactor Rust backend for maintainability
- **Status**: completed
- **Completed**: 2026-12-05
- **Summary**: Split the largest backend files by responsibility, moved tests beside their implementation, and simplified transcript filtering and Codex request construction.

### 2026-11-24 — Harden operational state import and recovery
- **Status**: completed
- **Completed**: 2026-11-24
- **Summary**: Preserved malformed SQLite execution records for diagnosis and made legacy run-plan import persist the same data it validates.

### 2026-11-24 — Integrate run recovery with parallel scheduling
- **Status**: completed
- **Completed**: 2026-11-24
- **Summary**: Resolved PR #115 against the per-phase scheduler and carried forward SQLite state, session recovery, and editable budgets.

### 2026-11-24 — Address orchestration recovery review
- **Status**: completed
- **Completed**: 2026-11-24
- **Summary**: Isolated nested projects, serialized budget edits and requeueing, preserved provider checkpoints when regrouping phases, and carried saved wall-clock usage forward on continuation.

### 2026-10-30 — Prepare orchestration recovery PR
- **Status**: completed
- **Completed**: 2026-10-30
- **Summary**: Packaged shared SQLite operational state, interrupted-loop continuation, editable budgets, sub-agent activity, and shared writing guidance. Integrated the merged handoff implementation before final verification. Runtime execution and delivery snapshots remain local.
