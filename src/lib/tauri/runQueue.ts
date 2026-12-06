import { invoke } from "@tauri-apps/api/core";
import type { AskUserQuestionAnswers } from "../../types/agents";
import type {
  ExecutionState,
  LoadedExecution,
  MigrationPreview,
  RunBudgets,
  PhaseAgentAssignment,
  PhaseHandoffTopic,
  OutputType,
  PhasePipeline,
  RunPlan,
  RunReport,
  RunQueueStatus,
  RunRecoveryReview,
  RunWorktreeDiff,
  StallPolicy,
  LocalTaskView,
  LocalTaskDiff,
} from "../../types/runQueue";

/**
 * Load .loopdeck/execution.yaml (structured state). `file_present` is false when
 * the file doesn't exist yet (fresh default) — use it to branch on structured vs
 * legacy mode. Rust: get_execution_state(path) -> Result<LoadedExecution, AppError>
 */
export async function getExecutionState(
  path: string,
): Promise<LoadedExecution> {
  return invoke<LoadedExecution>("get_execution_state", { path });
}

/**
 * Retry a structured loop from execution history. The backend restores it as
 * the current loop with a new attempt number and sources its metadata from the PRD.
 * Rust: promote_loop_by_id(path, loop_id) -> Result<ExecutionState, AppError>
 */
export async function promoteLoopById(path: string, loopId: string): Promise<ExecutionState> {
  return invoke<ExecutionState>("promote_loop_by_id", { path, loopId });
}

/** Mark the persisted current loop as abandoned when work has stopped. */
export async function abandonCurrentLoop(
  path: string,
  reason: string,
): Promise<ExecutionState> {
  return invoke<ExecutionState>("abandon_current_loop", {
    path,
    reason,
    promoteNext: false,
  });
}

/**
 * Read-only migration preview for a project still on legacy .loopdeck/loops.md:
 * the planned execution.yaml + every unmatched/ambiguous record (preserved
 * verbatim, never fuzzy-matched). Writes nothing. Rust:
 * get_migration_preview(path) -> Result<MigrationPreview, AppError>
 */
export async function getMigrationPreview(
  path: string,
): Promise<MigrationPreview> {
  return invoke<MigrationPreview>("get_migration_preview", { path });
}

/**
 * Perform the confirmed legacy → structured migration: writes execution.yaml,
 * renames loops.md → loops.legacy.md (original preserved). Idempotent. Returns
 * the new structured state. Rust: apply_migration(path) -> Result<ExecutionState, AppError>
 */
export async function applyMigration(path: string): Promise<ExecutionState> {
  return invoke<ExecutionState>("apply_migration", { path });
}

/**
 * Write a non-authoritative Markdown snapshot of derived execution/delivery
 * progress to .loopdeck/execution-summary.md. Never read back as state.
 * Returns the written file's absolute path.
 * Rust: export_execution_summary(path) -> Result<String, AppError>
 */
export async function exportExecutionSummary(path: string): Promise<string> {
  return invoke<string>("export_execution_summary", { path });
}

/**
 * Build and persist a new run plan from a phase-picker selection
 * (prd-run-queue Phase 5): the given execution IDs, in selection order,
 * under one queue-time stall policy and draft-PR consent. Every phase starts
 * `queued` / interview `pending`. Replaces any existing plan for the project
 * outright; rejects if a run is already in progress or an ID doesn't
 * resolve to a real PRD checklist loop.
 * `assignments` (prd-role-foundations Phase 4) staffs phases with roster
 * agents; unlisted phases run with the default agent.
 * `handoffTopics` (prd-agent-handoff Phase 1) opts phases into a contract
 * artifact; unlisted phases emit nothing. Each topic is a unique kebab-case
 * slug fixed at queue time.
 * `outputTypes` selects phase outputs by execution ID. Omitted entries use
 * `code-branch`. A `doc` or `content` phase needs a `handoffTopics` entry.
 * `maxConcurrency` (prd-parallel-scheduling Phase 2) bounds concurrent phase
 * turns; omit to keep the backend's four-phase default.
 * `phasePipelines` configures document authors, content authors, and review gates.
 */
export async function createRunPlan(
  path: string,
  executionIds: string[],
  stallPolicy: StallPolicy,
  draftPrAuthorized: boolean,
  budgets: RunBudgets,
  assignments: PhaseAgentAssignment[] = [],
  handoffTopics: PhaseHandoffTopic[] = [],
  maxConcurrency?: number,
  dependencies?: Record<string, string[]>,
  phasePipelines?: PhasePipeline[],
  outputTypes?: Record<string, OutputType>,
): Promise<RunPlan> {
  return invoke<RunPlan>("create_run_plan", {
    path,
    executionIds,
    stallPolicy,
    draftPrAuthorized,
    budgets,
    assignments,
    handoffTopics,
    maxConcurrency,
    dependencies,
    phasePipelines,
    outputTypes,
  });
}

/**
 * Start executing a project's queued .loopdeck/run-plan.yaml in the
 * background (prd-run-queue Phase 2). Returns immediately — a run is
 * typically hours long; poll `getRunStatus` rather than awaiting completion.
 * Rejects if no plan is queued, a run is already active, no phase is
 * `queued`, or a loop is already `current` in execution.yaml.
 * Rust: queue_run(path) -> Result<(), AppError>
 */
export async function queueRun(path: string): Promise<void> {
  return invoke<void>("queue_run", { path });
}

/**
 * Cancel the in-progress run for a project: fires the run's cancel flag and
 * interrupts any in-flight turn, so cancellation takes effect immediately
 * rather than waiting for the current phase to finish. Errors if no run is
 * active. Rust: cancel_run(path) -> Result<(), AppError>
 */
export async function cancelRun(path: string): Promise<void> {
  return invoke<void>("cancel_run", { path });
}

/**
 * Read the current run plan (and its live per-phase status) for a project.
 * `null` when no plan has ever been queued.
 * Rust: get_run_status(path) -> Result<RunQueueStatus, AppError>
 */
export async function getRunStatus(path: string): Promise<RunQueueStatus> {
  return invoke<RunQueueStatus>("get_run_status", { path });
}

export function inspectRunRecovery(path: string, planId: string): Promise<RunRecoveryReview> {
  return invoke<RunRecoveryReview>("inspect_run_recovery", { path, planId });
}

export function getRunWorktreeDiff(path: string, planId: string, worktree: string): Promise<RunWorktreeDiff> {
  return invoke<RunWorktreeDiff>("get_run_worktree_diff", { path, planId, worktree });
}

/**
 * Morning report read model — joins the on-disk run plan with derived
 * per-phase verdict labels and the overnight audit slice (prd-wake-up Phase 2).
 * Rust: get_run_report(path) -> Result<RunReport, AppError>
 */
export async function getRunReport(path: string): Promise<RunReport> {
  return invoke<RunReport>("get_run_report", { path });
}

/**
 * Answer a parked phase's AskUserQuestion, pin the answers into its interview,
 * and requeue it (prd-wake-up Phase 2). Returns the updated plan.
 * Rust: answer_parked_question(path, execution_id, answers) -> Result<RunPlan, AppError>
 */
export async function answerParkedQuestion(
  path: string,
  executionId: string,
  answers: AskUserQuestionAnswers,
): Promise<RunPlan> {
  // Convert camelCase `otherText` to snake_case `other_text`, same as agentAnswerQuestion.
  const wire: Record<string, { labels: string[]; other_text?: string }> = {};
  for (const [q, a] of Object.entries(answers)) {
    wire[q] = { labels: a.labels ?? [] };
    if (a.otherText != null && a.otherText.trim() !== "") {
      wire[q].other_text = a.otherText;
    }
  }
  return invoke<RunPlan>("answer_parked_question", {
    path,
    executionId,
    answers: wire,
  });
}

/** Update a stopped run's limits while retaining all phase progress. */
export async function updateRunBudgets(path: string, budgets: RunBudgets): Promise<RunPlan> {
  return invoke<RunPlan>("update_run_budgets", { path, budgets });
}

/** Requeue a retryable terminal phase (plus dependents parked solely because of it). */
export async function requeueRunPhase(
  path: string,
  executionId: string,
  expectedRunId?: string,
  freshRecoveryAttempt?: number,
): Promise<RunPlan> {
  return invoke<RunPlan>("requeue_run_phase", { path, executionId, expectedRunId, freshRecoveryAttempt });
}

export function getPhaseRecovery(path: string, runId: string, executionId: string) {
  return invoke<"start" | "resume" | "savedFiles" | "missing" | "wrongBranch">(
    "get_phase_recovery", { path, runId, executionId },
  );
}

export function getPhaseActivity(path: string, runId: string, executionId: string, attempt: number, offset: number) {
  return invoke<{ events: import("../../types/runEvent").RunEvent[]; next_offset: number; has_more: boolean }>(
    "get_phase_activity", { path, runId, executionId, attempt, offset },
  );
}

/** Repair the PRD link for delivered work without rerunning the agent. */
export async function relinkDeliveredPhase(
  path: string,
  executionId: string,
  replacementId: string,
): Promise<RunPlan> {
  return invoke<RunPlan>("relink_delivered_phase", { path, executionId, replacementId });
}

/**
 * Requeue every retryable terminal phase (parked/failed/interrupted/killed)
 * at once — the mass-retry path for a run that died wholesale. The next
 * queue_run executes them as one combined session (single verify→ship),
 * not N per-phase sessions.
 * Rust: requeue_failed_run_phases(path) -> Result<RunPlan, AppError>
 */
export async function requeueFailedRunPhases(path: string): Promise<RunPlan> {
  return invoke<RunPlan>("requeue_failed_run_phases", { path });
}

/**
 * Run one queued phase's pre-flight interview turn (prd-run-queue Phase 3):
 * a bounded session whose `AskUserQuestion` calls render as the same
 * question cards chat already shows. Awaits the whole turn, including any
 * parked question, so it only resolves once the user has answered (or the
 * agent decided nothing was ambiguous) — call this from an active UI
 * session, not a background poll. Pins the answers into the phase's
 * `interview` and marks `interview_status` "answered".
 * Rust: run_phase_interview(path, execution_id) -> Result<RunPlan, AppError>
 */
export async function runPhaseInterview(
  path: string,
  executionId: string,
): Promise<RunPlan> {
  return invoke<RunPlan>("run_phase_interview", { path, executionId });
}

/** Run one combined pre-flight interview for all selected queued phases. */
export async function runBatchPhaseInterviews(
  path: string,
  executionIds: string[],
): Promise<RunPlan> {
  return invoke<RunPlan>("run_batch_phase_interviews", { path, executionIds });
}

/**
 * Explicitly skip a queued phase's pre-flight interview — no session is
 * run; `interview_status` becomes "skipped", unblocking `queueRun` for a
 * phase judged unambiguous.
 * Rust: skip_phase_interview(path, execution_id) -> Result<RunPlan, AppError>
 */
export async function skipPhaseInterview(
  path: string,
  executionId: string,
): Promise<RunPlan> {
  return invoke<RunPlan>("skip_phase_interview", { path, executionId });
}

export function listLocalTasks(path: string): Promise<LocalTaskView[]> {
  return invoke("list_local_tasks", { path });
}

export function launchLocalTask(path: string, prompt: string, check?: string): Promise<void> {
  return invoke("launch_local_task", { path, prompt, check });
}

export function retryLocalTask(path: string, id: string, resume = false): Promise<void> {
  return invoke("retry_local_task", { path, id, resume });
}

export function stopLocalTask(id: string): Promise<void> {
  return invoke("stop_local_task", { id });
}

export function answerLocalTask(
  id: string,
  requestId: string,
  answers: AskUserQuestionAnswers,
): Promise<void> {
  return invoke("answer_local_task", { id, requestId, answers });
}

export function localTaskDiff(path: string, id: string): Promise<LocalTaskDiff> {
  return invoke("local_task_diff", { path, id });
}
