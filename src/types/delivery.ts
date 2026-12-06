export type CriterionStatus = "pass" | "partial" | "fail";

export interface CriterionResult {
  criterion: string;
  status: CriterionStatus;
  note?: string;
}

export type RubricVerdict = "pass" | "warn" | "fail";

export interface RubricResult {
  verdict: RubricVerdict;
  checked_at: string;
  criteria: CriterionResult[];
}

export interface DeliveryLinks {
  branch?: string;
  commit?: string;
  pr_url?: string;
  pr_provider?: string;
  rubric?: RubricResult;
}

export type MismatchKind =
  | "branch_missing"
  | "commit_diverged"
  | "wrong_branch"
  | "pr_link_missing"
  | "rubric_missing"
  | "rubric_not_passing"
  | "checklist_incomplete"
  | "checklist_premature";

export type GateBlock =
  | "loop_not_pending"
  | "branch_mismatch"
  | "prd_link_missing"
  | "rubric_missing"
  | "rubric_not_passing";

export interface LoopDeliveryReport {
  loop_id: string;
  title: string;
  in_progress: boolean;
  links?: DeliveryLinks;
  mismatches: MismatchKind[];
  gate_blocks: GateBlock[];
}

export interface DeliveryReportResponse {
  loops: LoopDeliveryReport[];
  handoff?: HandoffRecord;
  retries: RetryState[];
}

export interface HandoffRecord {
  delivered_branch: string;
  pr_url: string;
  worktree: string;
  next_base: string;
  delivered_at: string;
}

export type DeliveryStage = "nothing_mutated" | "ready_to_commit" | "committed" | "pushed" | "finalizing";

export interface RetryState {
  record: DeliveryRetryRecord;
  next_action: string;
}

export interface DeliveryRetryRecord {
  execution_ids: string[];
  branch: string;
  worktree: string;
  stage: DeliveryStage;
  reason: string;
  rubric?: RubricResult;
  pr_title: string;
  recorded_at: string;
}

export type RetryOutcome =
  | { kind: "requeued"; execution_ids: string[] }
  | { kind: "delivery_completed"; pr_url: string; resumed_from: DeliveryStage }
  | { kind: "still_blocked"; stage: DeliveryStage; reason: string };

export type WorktreeClass =
  | "managed"
  | "legacy_run"
  | "legacy_multi_agent"
  | "claude_harness"
  | "user_manual";

export interface ExternalWorktree {
  path: string;
  branch?: string;
  classification: WorktreeClass;
  label: string;
}
