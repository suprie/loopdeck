import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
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
  RunStatusChange,
  RunRecoveryReview,
  RunWorktreeDiff,
  StallPolicy,
  LocalTaskEdit,
  LocalTaskList,
  LocalTaskDiff,
} from "../../types/runQueue";

export async function getExecutionState(
  path: string,
): Promise<LoadedExecution> {
  return invoke<LoadedExecution>("get_execution_state", { path });
}

export async function promoteLoopById(path: string, loopId: string): Promise<ExecutionState> {
  return invoke<ExecutionState>("promote_loop_by_id", { path, loopId });
}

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

export async function getMigrationPreview(
  path: string,
): Promise<MigrationPreview> {
  return invoke<MigrationPreview>("get_migration_preview", { path });
}

export async function applyMigration(path: string): Promise<ExecutionState> {
  return invoke<ExecutionState>("apply_migration", { path });
}

export async function exportExecutionSummary(path: string): Promise<string> {
  return invoke<string>("export_execution_summary", { path });
}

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
  expectedPlan?: { id: string | null },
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
    expectedPlan,
  });
}

export async function queueRun(path: string, expectedPlanId?: string): Promise<void> {
  return invoke<void>("queue_run", { path, expectedPlanId });
}

export async function cancelRun(path: string): Promise<void> {
  return invoke<void>("cancel_run", { path });
}

export async function getRunStatus(path: string): Promise<RunQueueStatus> {
  return invoke<RunQueueStatus>("get_run_status", { path });
}

export function getRunProjectPath(path: string): Promise<string> {
  return invoke<string>("get_run_project_path", { path });
}

export function listenRunStatusChanges(
  onChange: (change: RunStatusChange) => void,
): Promise<UnlistenFn> {
  return listen<RunStatusChange>("run-status-changed", ({ payload }) => onChange(payload));
}

export function inspectRunRecovery(path: string, planId: string): Promise<RunRecoveryReview> {
  return invoke<RunRecoveryReview>("inspect_run_recovery", { path, planId });
}

export function getRunWorktreeDiff(path: string, planId: string, worktree: string): Promise<RunWorktreeDiff> {
  return invoke<RunWorktreeDiff>("get_run_worktree_diff", { path, planId, worktree });
}

export async function getRunReport(path: string): Promise<RunReport> {
  return invoke<RunReport>("get_run_report", { path });
}

export async function answerParkedQuestion(
  path: string,
  executionId: string,
  answers: AskUserQuestionAnswers,
): Promise<RunPlan> {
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

export async function updateRunBudgets(path: string, budgets: RunBudgets): Promise<RunPlan> {
  return invoke<RunPlan>("update_run_budgets", { path, budgets });
}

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

export async function relinkDeliveredPhase(
  path: string,
  executionId: string,
  replacementId: string,
): Promise<RunPlan> {
  return invoke<RunPlan>("relink_delivered_phase", { path, executionId, replacementId });
}

export async function requeueFailedRunPhases(path: string): Promise<RunPlan> {
  return invoke<RunPlan>("requeue_failed_run_phases", { path });
}

export async function runPhaseInterview(
  path: string,
  executionId: string,
): Promise<RunPlan> {
  return invoke<RunPlan>("run_phase_interview", { path, executionId });
}

export async function runBatchPhaseInterviews(
  path: string,
  executionIds: string[],
): Promise<RunPlan> {
  return invoke<RunPlan>("run_batch_phase_interviews", { path, executionIds });
}

export async function skipPhaseInterview(
  path: string,
  executionId: string,
): Promise<RunPlan> {
  return invoke<RunPlan>("skip_phase_interview", { path, executionId });
}

export function listLocalTasks(path: string): Promise<LocalTaskList> {
  return invoke("list_local_tasks", { path });
}

export function saveLocalTask(path: string, prompt: string, check?: string): Promise<string> {
  return invoke("save_local_task", { path, prompt, check });
}

export function startLocalTask(path: string, id: string): Promise<void> {
  return invoke("start_local_task", { path, id });
}

export function editLocalTask(path: string, id: string, edit: LocalTaskEdit): Promise<void> {
  return invoke("edit_local_task", { path, id, edit });
}

export function deleteLocalTask(path: string, id: string): Promise<void> {
  return invoke("delete_local_task", { path, id });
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

export function launchQuickTask(
  path: string,
  prompt: string,
  draftPrAuthorized: boolean,
): Promise<RunPlan> {
  return invoke<RunPlan>("launch_quick_task", { path, prompt, draftPrAuthorized });
}
