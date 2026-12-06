// Mirrors Rust `delivery.rs` — verified-delivery reconciliation
// (`prd-verified-delivery-reconciliation`). Enums serialize snake_case.

/** One per-criterion row of a PRD-verifier report. */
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

/** Persisted delivery links for a loop (branch, commit, PR, rubric). */
export interface DeliveryLinks {
  branch?: string;
  commit?: string;
  pr_url?: string;
  pr_provider?: string;
  rubric?: RubricResult;
}

/** serde `rename_all = "snake_case"`. */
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

/** One loop's reconciliation slice. Mirrors Rust `LoopDeliveryReport`. */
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
  /** Latest clean handoff — delivered branch/worktree retained, next run
   * starts fresh from the default branch (`clean-handoff`). */
  handoff?: HandoffRecord;
  /** Recoverable delivery awaiting the idempotent retry (`retry-recovery`). */
  retries: RetryState[];
}

/** Mirrors Rust `handoff::HandoffRecord`. */
export interface HandoffRecord {
  delivered_branch: string;
  pr_url: string;
  worktree: string;
  next_base: string;
  delivered_at: string;
}

/** serde `rename_all = "snake_case"`. */
export type DeliveryStage = "nothing_mutated" | "ready_to_commit" | "committed" | "pushed" | "finalizing";

/** The recoverable-delivery slice the report renders. */
export interface RetryState {
  record: DeliveryRetryRecord;
  next_action: string;
}

/** Mirrors Rust `delivery_retry::DeliveryRetryRecord`. */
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

/** serde `tag = "kind"`, `rename_all = "snake_case"`. */
export type RetryOutcome =
  | { kind: "requeued"; execution_ids: string[] }
  | { kind: "delivery_completed"; pr_url: string; resumed_from: DeliveryStage }
  | { kind: "still_blocked"; stage: DeliveryStage; reason: string };

/** serde `rename_all = "snake_case"`. */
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
