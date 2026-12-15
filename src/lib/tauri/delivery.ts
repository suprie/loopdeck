import { invoke } from "@tauri-apps/api/core";
import type {
  DeliveryReportResponse,
  RubricResult,
  ExternalWorktree,
  RetryOutcome,
} from "../../types/delivery";

export async function getDeliveryReport(path: string): Promise<DeliveryReportResponse> {
  return invoke<DeliveryReportResponse>("get_delivery_report", { path });
}

export async function runDeliveryRubric(path: string): Promise<RubricResult> {
  return invoke<RubricResult>("run_delivery_rubric", { path });
}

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

export async function retryDelivery(path: string, branch: string): Promise<RetryOutcome> {
  return invoke<RetryOutcome>("retry_delivery", { path, branch });
}
