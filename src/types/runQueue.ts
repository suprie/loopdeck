import type { AskUserQuestionSpec, ClaudeEvent } from "./agents";
import type { DeliveryLinks } from "./delivery";

// ── Structured execution state (.loopdeck/execution.yaml) — 0.2.1 ────
// Mirrors Rust `execution.rs` + `migration.rs`. Dates serialize as RFC3339
// strings (chrono). The ID is the join key; titles are presentation only.

/** A spec → runtime origin triple. Mirrors Rust `LoopOrigin`. */
export interface LoopOrigin {
  epic: string;
  prd: string;
  phase: string;
}

/** serde `rename_all = "lowercase"`. */
export type Outcome = "completed" | "abandoned";

/** Local Git delivery evidence (optional; Phase 6 enriches it). */
export interface GitEvidence {
  commit: string;
}

/** The loop currently in progress (`current:`). */
export interface ActiveLoop {
  id: string;
  title: string;
  origin: LoopOrigin;
  started_at: string;
  attempt: number;
  /** In-flight delivery links (branch, rubric). */
  delivery?: DeliveryLinks;
}

/** A planned-but-not-started loop (`queue:`). */
export interface QueuedLoop {
  id: string;
  title: string;
  origin: LoopOrigin;
  queued_at: string;
}

/** A finished loop (`history:`), completed or abandoned. */
export interface HistoryLoop {
  id: string;
  title: string;
  origin: LoopOrigin;
  outcome: Outcome;
  started_at: string;
  completed_at: string;
  attempt: number;
  git?: GitEvidence;
  /** Terminal delivery record (branch, commit, PR, rubric). */
  delivery?: DeliveryLinks;
  /** Present only for abandoned loops. */
  reason?: string;
}

/** The on-disk shape of `.loopdeck/execution.yaml`. */
export interface ExecutionState {
  schema_version: number;
  revision: number;
  current?: ActiveLoop;
  queue: QueuedLoop[];
  history: HistoryLoop[];
}

/** Where a loaded ExecutionState came from. Mirrors Rust `LoadSource` (PascalCase). */
export type LoadSource = "Default" | "Primary" | "BackupRecovered";

export interface LoadedExecution {
  state: ExecutionState;
  source: LoadSource;
  warnings: string[];
  /** Whether `execution.yaml` exists on disk (vs a fresh default). Lets the UI
   * branch on structured-vs-legacy mode (Phase 4 migration surface). */
  file_present: boolean;
}

/** A legacy record that could not be mapped to exactly one PRD loop. */
export interface UnmatchedRecord {
  label: string;
  title: string;
  section: "current" | "history";
  reason: string;
}

/** A Next Steps item that could not become a queue entry. */
export interface UnconvertedNextStep {
  text: string;
  checked: boolean;
}

/** The migration preview: planned state + everything that stayed unmatched. */
export interface MigrationPreview {
  planned: ExecutionState;
  current_matched: boolean;
  matched_history: number;
  unmatched: UnmatchedRecord[];
  unconverted_next_steps: UnconvertedNextStep[];
  execution_yaml_present: boolean;
  loops_md_present: boolean;
}


/** serde `rename_all = "snake_case"`. What happens to the rest of the queue
 * when a phase parks mid-run. Chosen once, at queue time. */
export type StallPolicy = "continue_independent" | "halt";

export type RunPhaseStatus =
  | "queued"
  /** Held by the dependency gate until every `depends_on` phase lands green. */
  | "waiting"
  | "running"
  | "parked"
  | "delivered"
  | "completed"
  | "failed"
  | "interrupted"
  | "killed";

/** A pre-flight clarifying question and its answer, pinned into the plan
 * before the run starts and injected into the phase's session prompt. */
export interface PinnedAnswer {
  question: string;
  answer: string;
}

/** serde `rename_all = "snake_case"`. Whether a queued phase's pre-flight
 * interview has been resolved — `queue_run` refuses to start while any
 * queued phase is still `pending`. */
export type InterviewStatus = "pending" | "answered" | "skipped";

/** Queue-time consent for the whole run. Selasar never asks again once the
 * run starts. */
export interface RunConsent {
  draft_pr_authorized: boolean;
}

/** Hard budget caps for the run. All optional: `undefined` means "use the
 * unattended-ship default," not "unbounded" — this module only records the
 * values it was queued with. */
export interface RunBudgets {
  per_phase_token_cap?: number;
  per_phase_wall_clock_secs?: number;
  total_run_wall_clock_secs?: number;
}

/** Worktree lifecycle state retained so a failed unattended run can be
 * inspected and a completed draft-PR run can prove it was cleaned up. */
export interface RunEnvironment {
  worktree_path?: string;
  worktree_branch?: string;
  worktree_kept: boolean;
}

export type OutputType = "code-branch" | "doc" | "content";

/** One queued phase, joined to the spec/execution layer by its stable
 * execution ID (never a free-text phase name). */
export interface RunPhase {
  execution_id: string;
  phase_kind?: RunPhaseKind;
  review_phase_id?: string;
  status: RunPhaseStatus;
  /** Provider dispatch count, retained across interruption and continuation. */
  attempt: number;
  recovery_requested: boolean;
  interview: PinnedAnswer[];
  interview_status: InterviewStatus;
  /** Other phases in this plan (by `execution_id`) that must complete before
   * this one is eligible under `continue_independent`. */
  depends_on: string[];
  /** Roster id of the agent this phase is assigned to (prd-role-foundations
   * Phase 4). Absent = the default agent. Validated against the roster at
   * `create_run_plan` time; the executor parks the phase if the entry is
   * gone by run time. */
  assigned_agent?: string;
  /** Set when `status` is `parked` (Phase 4) or `failed` (Phase 2: the
   * non-green verdict or turn error) — the reason shown in the morning
   * report. */
  park_payload?: string;
  token_usage: number;
  wall_clock_secs: number;
  /** Roster entry this phase is staffed with (`prd-role-foundations`
   * Phase 4). Absent = the default agent (every pre-assignment plan). */
  assigned_agent_id?: string;
  /** Roster entry name captured at queue time — durable per-role
   * attribution for the run report. */
  assigned_agent_name?: string;
  /** Stable handoff artifact topic configured for this phase
   * (`prd-agent-handoff` Phase 1). Absent = the phase has no artifact
   * contract; the executor emits nothing for it. */
  handoff_topic?: string;
  /** Defaults to `code-branch` when omitted. */
  output_type?: OutputType;
  /** This phase's own isolated worktree (`prd-parallel-scheduling`). One
   * worktree per in-flight phase keeps provider sessions keyed honestly. */
  worktree_path?: string;
  /** Branch cut for the phase worktree from the repository default branch. */
  worktree_branch?: string;
  /** Provider session id of this phase's last turn. */
  session_id?: string;
  /** Session id the next turn resumes after a safe restart auto-resume. */
  resume_session_id?: string;
}

/** Queue-time per-phase staffing choice passed to `create_run_plan`
 * (`prd-role-foundations` Phase 4). Phases left out stay on the default
 * agent; `agent_name` is resolved server-side from the roster. Mirrors Rust
 * `PhaseAgentAssignment`. */
export interface PhaseAgentAssignment {
  execution_id: string;
  agent_id: string;
  agent_name?: string;
}

/** Queue-time stable Markdown artifact topic for a phase that publishes a
 * handoff (`prd-agent-handoff` Phase 1). Topics are explicit — the executor
 * never derives one from the execution id. Mirrors Rust `PhaseHandoffTopic`. */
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

/** The centrally persisted run plan; legacy YAML is imported once. */
export interface RunPlan {
  id: string;
  project: string;
  created: string;
  consent: RunConsent;
  budgets: RunBudgets;
  environment: RunEnvironment;
  wall_clock_secs: number;
  stall_policy: StallPolicy;
  /** Maximum phases the executor may run at the same time. Defaults to 4. */
  max_concurrency: number;
  phases: RunPhase[];
}

export interface RunQueueStatus {
  plan: RunPlan | null;
  active: boolean;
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
  /** Blocked on an unmet upstream handoff dependency. */
  | "waiting";

export interface PhaseReportEntry {
  execution_id: string;
  status: RunPhaseStatus;
  verdict: PhaseVerdict;
  /** Roster id of the agent the phase was assigned to (per-role
   * attribution); absent = the default agent. */
  assigned_agent?: string;
  /** Extracted from Completed phases that shipped a draft PR. */
  draft_pr_url?: string;
  artifact_path?: string;
  /** Verbatim park/kill/fail reason from `park_payload`. */
  reason?: string;
  /** Per-role attribution: the roster entry name captured at queue time.
   * Absent = the default agent. */
  assigned_agent_name?: string;
  token_usage: number;
  wall_clock_secs: number;
}

/** Audit summary for the overnight run window. Mirrors Rust `AuditSlice`. */
export interface AuditSlice {
  auto_allow_count: number;
  floor_denials: string[];
}

/** Coverage-only citation outcome. Mirrors Rust `CitationResult`. */
export type CitationResult = "pass" | "partial" | "missing";

/** One auditable handoff in the run report. Mirrors Rust
 * `HandoffLedgerEntry` (`prd-agent-handoff` Phase 3). */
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
  audit: AuditSlice;
  /** Handoffs attributed to this run (filtered from the project ledger). */
  handoffs: HandoffLedgerEntry[];
  adjudications: AdjudicationReportEntry[];
}

/** A detached run-queue phase's live event, broadcast by the backend because
 * background executors cannot hold a frontend-owned Tauri IPC Channel. */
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

export interface LocalTaskView {
  task: {
    id: string;
    prompt: string;
    base: string;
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
