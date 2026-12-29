import type { AskUserQuestionSpec, ClaudeEvent } from "./agents";
import type { DeliveryLinks } from "./delivery";


export interface LoopOrigin {
  epic: string;
  prd: string;
  phase: string;
}

export type Outcome = "completed" | "abandoned";

export interface GitEvidence {
  commit: string;
}

export interface ActiveLoop {
  id: string;
  title: string;
  origin: LoopOrigin;
  started_at: string;
  attempt: number;
  delivery?: DeliveryLinks;
}

export interface QueuedLoop {
  id: string;
  title: string;
  origin: LoopOrigin;
  queued_at: string;
}

export interface HistoryLoop {
  id: string;
  title: string;
  origin: LoopOrigin;
  outcome: Outcome;
  started_at: string;
  completed_at: string;
  attempt: number;
  git?: GitEvidence;
  delivery?: DeliveryLinks;
  reason?: string;
}

export interface ExecutionState {
  schema_version: number;
  revision: number;
  current?: ActiveLoop;
  queue: QueuedLoop[];
  history: HistoryLoop[];
}

export type LoadSource = "Default" | "Primary" | "BackupRecovered";

export interface LoadedExecution {
  state: ExecutionState;
  source: LoadSource;
  warnings: string[];
  file_present: boolean;
}

export interface UnmatchedRecord {
  label: string;
  title: string;
  section: "current" | "history";
  reason: string;
}

export interface UnconvertedNextStep {
  text: string;
  checked: boolean;
}

export interface MigrationPreview {
  planned: ExecutionState;
  current_matched: boolean;
  matched_history: number;
  unmatched: UnmatchedRecord[];
  unconverted_next_steps: UnconvertedNextStep[];
  execution_yaml_present: boolean;
  loops_md_present: boolean;
}


export type StallPolicy = "continue_independent" | "halt";

export type RunPhaseStatus =
  | "queued"
  | "waiting"
  | "running"
  | "parked"
  | "delivered"
  | "completed"
  | "failed"
  | "interrupted"
  | "killed";

export interface PinnedAnswer {
  question: string;
  answer: string;
}

export type InterviewStatus = "pending" | "answered" | "skipped";

export interface RunConsent {
  draft_pr_authorized: boolean;
}

export interface RunBudgets {
  per_phase_token_cap?: number;
  per_phase_wall_clock_secs?: number;
  total_run_wall_clock_secs?: number;
}

export interface RunEnvironment {
  worktree_path?: string;
  worktree_branch?: string;
  worktree_kept: boolean;
}

export type OutputType = "code-branch" | "doc" | "content";

export interface RunPhase {
  quick_task_prompt?: string;
  execution_id: string;
  phase_kind?: RunPhaseKind;
  review_phase_id?: string;
  status: RunPhaseStatus;
  attempt: number;
  recovery_requested: boolean;
  interview: PinnedAnswer[];
  interview_status: InterviewStatus;
  depends_on: string[];
  assigned_agent?: string;
  park_payload?: string;
  token_usage: number;
  wall_clock_secs: number;
  assigned_agent_id?: string;
  assigned_agent_name?: string;
  handoff_topic?: string;
  output_type?: OutputType;
  worktree_path?: string;
  worktree_branch?: string;
  session_id?: string;
  resume_session_id?: string;
}

export interface PhaseAgentAssignment {
  execution_id: string;
  agent_id: string;
  agent_name?: string;
}

export interface PhaseHandoffTopic {
  execution_id: string;
  topic: string;
}

export type RunPhaseKind = "code-branch" | "doc" | "content" | "review-gate";

export interface PhasePipeline {
  execution_id: string;
  phase_kind: RunPhaseKind;
  review_phase_id?: string;
}

export interface RunPlan {
  id: string;
  project: string;
  created: string;
  consent: RunConsent;
  budgets: RunBudgets;
  environment: RunEnvironment;
  wall_clock_secs: number;
  stall_policy: StallPolicy;
  max_concurrency: number;
  phases: RunPhase[];
}

export interface RunQueueStatus {
  plan: RunPlan | null;
  active: boolean;
}

export interface RunStatusChange {
  project_path: string;
  kind: "run_plan" | "delivery" | "report" | "activity";
}

export interface RunWorktreeChange {
  status: string;
  path: string;
  original_path: string | null;
}

export type RunWorktreeReview = { path: string; execution_ids: string[] } & (
  | { state: "available"; branch: string | null; changes: RunWorktreeChange[] }
  | { state: "missing" | "unavailable" }
);

export interface RunRecoveryReview {
  worktrees: RunWorktreeReview[];
  recovered: boolean;
  reconciliation_error: string | null;
}

export interface RunWorktreeDiff {
  staged: string;
  unstaged: string;
  truncated: boolean;
}

export type PhaseVerdict =
  | "pass"
  | "warn"
  | "block"
  | "killed"
  | "failed"
  | "parked"
  | "queued"
  | "running"
  | "waiting";

export interface PhaseReportEntry {
  execution_id: string;
  status: RunPhaseStatus;
  verdict: PhaseVerdict;
  assigned_agent?: string;
  draft_pr_url?: string;
  artifact_path?: string;
  reason?: string;
  assigned_agent_name?: string;
  token_usage: number;
  wall_clock_secs: number;
}

export interface AuditSlice {
  decision_count: number;
  auto_allow_count: number;
  floor_denials: string[];
}

export type CitationResult = "pass" | "partial" | "missing";

export interface HandoffLedgerEntry {
  run_id?: string;
  from_role: string;
  to_role: string;
  artifact_path: string;
  citation: CitationResult;
}

export interface AdjudicationReportEntry {
  execution_id: string;
  decider: string;
  decision: {
    options: string[];
    verdict: { winner: number | null; rationale: string };
    human_winner: number | null;
  } | null;
  reviews: {
    artifact_topic: string;
    verdict: { outcome: string; rationale: string };
  }[];
  escalation: {
    trigger: string;
    reason: string;
    retry_required: boolean;
    resolution: string | null;
  } | null;
}

export interface RunReport {
  plan: RunPlan;
  phases: PhaseReportEntry[];
  audit: AuditSlice | null;
  handoffs: HandoffLedgerEntry[];
  adjudications: AdjudicationReportEntry[];
}

export interface RunQueueEvent {
  project_path: string;
  execution_id: string;
  event: ClaudeEvent;
}

export type LocalTaskStatus =
  | "running"
  | "stopped"
  | "checks_need_attention"
  | "ready"
  | "no_changes";

export interface LocalTaskAttempt {
  id: string;
  status: LocalTaskStatus;
  activity: { at: string; message: string }[];
  reason: string | null;
  summary: string | null;
  check_output: string | null;
  tree: string | null;
  model_completed: boolean;
  session_id: string | null;
}

export type LocalTaskPlacement = "backlog" | "shortlist" | "in_progress" | "done";

export type LocalTaskEdit =
  | { kind: "set_prompt"; prompt: string }
  | { kind: "move"; placement: LocalTaskPlacement }
  | { kind: "add_check"; title: string }
  | { kind: "set_check"; index: number; title: string; checked: boolean };

export interface LocalTaskList {
  tasks: LocalTaskView[];
  imported_board_tasks: number | null;
  import_error: string | null;
}

export interface LocalTaskView {
  task: {
    id: string;
    prompt: string;
    placement: LocalTaskPlacement;
    checklist: { title: string; checked: boolean }[];
    base: string | null;
    check: string[] | null;
    worktree: string;
    attempts: LocalTaskAttempt[];
  };
  question: { request_id: string; questions: AskUserQuestionSpec[] } | null;
  retained_files: { path: string; status: string; original_path: string | null }[] | null;
}

export interface LocalTaskDiff {
  patch: string;
  truncated: boolean;
}
