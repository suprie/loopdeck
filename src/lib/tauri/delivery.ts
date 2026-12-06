import { invoke } from "@tauri-apps/api/core";
import type {
  DeliveryReportResponse,
  RubricResult,
  ExternalWorktree,
  RetryOutcome,
} from "../../types/delivery";

/**
 * Build the pre-mutation verification and discrepancy report: the active
 * loop plus recent deliveries, each reconciled against live Git and PRD
 * checklist state. PR state comes from the persisted link only.
 * Rust: get_delivery_report(path) -> Result<DeliveryReportResponse, AppError>
 */
export async function getDeliveryReport(path: string): Promise<DeliveryReportResponse> {
  return invoke<DeliveryReportResponse>("get_delivery_report", { path });
}

/**
 * Run the PRD rubric fresh for the active loop (agent verifier turn in the
 * main worktree) and retain the result on its delivery links. Resolves only
 * when the verifier turn finishes — call from an active UI session.
 * Rust: run_delivery_rubric(path) -> Result<RubricResult, AppError>
 */
export async function runDeliveryRubric(path: string): Promise<RubricResult> {
  return invoke<RubricResult>("run_delivery_rubric", { path });
}

/**
 * Detect linked worktrees outside the managed `.loopdeck/runs/` directory,
 * each classified. Detect-only — nothing is moved or deleted.
 * Rust: detect_external_worktrees(path) -> Result<Vec<ExternalWorktree>, AppError>
 */
export async function detectExternalWorktrees(path: string): Promise<ExternalWorktree[]> {
  return invoke<ExternalWorktree[]>("detect_external_worktrees", { path });
}

export async function relocateLegacyRunWorktree(
  path: string,
  worktree: string,
  branch: string,
): Promise<void> {
  return invoke<void>("relocate_legacy_run_worktree", { path, worktree, branch });
}

/**
 * The one idempotent retry for a failed delivery: resumes from the recorded
 * stage (push the committed branch, adopt or create the draft PR, finish the
 * bookkeeping) and reports what it did.
 * Rust: retry_delivery(path, branch) -> Result<RetryOutcome, AppError>
 */
export async function retryDelivery(path: string, branch: string): Promise<RetryOutcome> {
  return invoke<RetryOutcome>("retry_delivery", { path, branch });
}
