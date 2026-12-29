import type { AuditSlice, AskUserQuestionSpec, Epic, PhaseVerdict, RunPhase, RunPhaseStatus, RunPlan } from "../types";

export function describeAudit(audit: AuditSlice | null) {
  if (!audit) {
    return {
      summary: "unavailable",
      denials: [],
      emptyText: "Could not read this run's permission decisions.",
    };
  }
  if (audit.decision_count === 0) {
    return {
      summary: "nothing recorded",
      denials: [],
      emptyText: "No permission decisions were recorded for this run.",
    };
  }
  const denials = audit.floor_denials;
  return {
    summary: `${audit.auto_allow_count} auto-allowed · ${denials.length} floor denial${denials.length === 1 ? "" : "s"}`,
    denials,
    emptyText: "No floor denials.",
  };
}

export const STATUS_LABEL: Record<RunPhaseStatus, string> = {
  queued: "queued",
  waiting: "waiting",
  running: "running",
  parked: "parked",
  delivered: "needs linking",
  completed: "completed",
  failed: "failed",
  interrupted: "interrupted",
  killed: "killed",
};

export const STATUS_COLOR: Record<RunPhaseStatus, string> = {
  queued: "var(--muted-foreground)",
  waiting: "var(--muted-foreground)",
  running: "var(--primary)",
  parked: "var(--warning)",
  delivered: "var(--warning)",
  completed: "var(--success)",
  failed: "var(--destructive)",
  interrupted: "var(--warning)",
  killed: "var(--destructive)",
};

/** Extract structured AskUserQuestionSpec from a park_payload that contains
 *  a `__QUESTIONS__<json>__END__` marker written by the executor. */
export function parseParkedQuestions(reason?: string): { questions: AskUserQuestionSpec[] | null } {
  if (!reason) return { questions: null };
  const start = reason.indexOf("__QUESTIONS__");
  const end = reason.indexOf("__END__");
  if (start === -1 || end === -1 || end <= start) return { questions: null };
  try {
    // "__QUESTIONS__" is 13 chars. (The original RunQueuePanel copy sliced
    // from start + 14, dropping the JSON's leading "[" — this fix is why the
    // parser now lives in one tested place.)
    const json = reason.slice(start + 13, end);
    const parsed = JSON.parse(json);
    if (Array.isArray(parsed) && parsed.length > 0) {
      return { questions: parsed as AskUserQuestionSpec[] };
    }
  } catch {
    // JSON parse failed — fall through to plain text rendering.
  }
  return { questions: null };
}

// Display-only mirrors of `limits::DEFAULT_RUN_*`
// (src-tauri/src/limits.rs:102-108). `RunBudgets` fields are `Option<u64>`
// where None means "the backend applies these defaults at execute time," not
// "unbounded" — and no IPC exposes the constants (adding one would violate
// prd-night-run-surfaces' Non-Goals), so the gauges hardcode the same numbers
// for display math. MUST stay in sync with limits.rs.
export const DEFAULT_RUN_PHASE_TOKEN_CAP = 500_000;
export const DEFAULT_RUN_PHASE_WALL_CLOCK_SECS = 90 * 60;
export const DEFAULT_RUN_TOTAL_WALL_CLOCK_SECS = 8 * 60 * 60;

/** One of the night variant's three budget gauges, with fill math already
 *  resolved against the plan's caps (falling back to the defaults above). */
export interface BudgetGauge {
  id: "phase-tokens" | "phase-wall-clock" | "run-wall-clock";
  label: string;
  used: number;
  cap: number;
  unit: "tokens" | "secs";
}

/**
 * The 3 budget gauges (prd-night-run-surfaces Phase 1): tokens/phase,
 * wall-clock/phase, total-run wall-clock. Phases execute sequentially, so the
 * per-phase gauges track the worst phase so far — the phase that matters for
 * "am I about to blow a cap" — not the sum. The total gauge reads the plan's
 * own `wall_clock_secs` (run-level, includes parked wait time), not the sum
 * of per-phase clocks.
 */
export function budgetGauges(plan: RunPlan): BudgetGauge[] {
  const worstPhaseTokens = Math.max(0, ...plan.phases.map((p) => p.token_usage));
  const worstPhaseSecs = Math.max(0, ...plan.phases.map((p) => p.wall_clock_secs));
  return [
    {
      id: "phase-tokens",
      label: "Tokens / phase",
      used: worstPhaseTokens,
      cap: plan.budgets.per_phase_token_cap ?? DEFAULT_RUN_PHASE_TOKEN_CAP,
      unit: "tokens",
    },
    {
      id: "phase-wall-clock",
      label: "Wall clock / phase",
      used: worstPhaseSecs,
      cap: plan.budgets.per_phase_wall_clock_secs ?? DEFAULT_RUN_PHASE_WALL_CLOCK_SECS,
      unit: "secs",
    },
    {
      id: "run-wall-clock",
      label: "Total run",
      used: plan.wall_clock_secs,
      cap: plan.budgets.total_run_wall_clock_secs ?? DEFAULT_RUN_TOTAL_WALL_CLOCK_SECS,
      unit: "secs",
    },
  ];
}

export interface ParkedCard {
  phase: RunPhase;
  questions: AskUserQuestionSpec[] | null;
}

export function parkedInbox(plan: RunPlan): ParkedCard[] {
  return plan.phases
    .filter((p) => p.status === "parked")
    .map((p) => ({ phase: p, questions: parseParkedQuestions(p.park_payload).questions }));
}

/** Fill percentage for a gauge bar, clamped to [0, 100] — a blown cap pins
 *  the bar full rather than overflowing the track. */
export function gaugePercent(used: number, cap: number): number {
  if (cap <= 0) return 0;
  return Math.min(100, (used / cap) * 100);
}

/** `1_234_567` → `"1,234,567"`. */
export function formatTokens(n: number): string {
  return n.toLocaleString();
}

export function isRunnablePhase(phase: RunPhase): boolean {
  return phase.status === "queued" || phase.status === "waiting";
}

/** True when any PRD loop is queueable for an overnight run — has a stable
 *  execution ID (the join key create_run_plan needs) and isn't checked off or
 *  recorded in history. Mirrors EpicsPanel's per-loop picker-checkbox gate
 *  (`!done && !noId`); gates the drawer header's "Plan tonight" entry point
 *  (prd-night-run-surfaces Phase 2 item 3). */
export function hasQueueablePhases(epics: Epic[]): boolean {
  for (const epic of epics) {
    for (const prd of epic.prds) {
      for (const phase of prd.phases) {
        for (const loop of phase.loops) {
          if (loop.id && !loop.checked && !loop.done_in_history) return true;
        }
      }
    }
  }
  return false;
}

export function phasePredecessor(
  earlier: string[],
  configured: string | undefined,
): string | undefined {
  if (configured === undefined) return earlier[earlier.length - 1];
  return earlier.includes(configured) ? configured : undefined;
}

/** Seconds → `"Xh Ym"` past an hour, else `"Xm Ys"`, else `"Ys"`. */
export function formatDuration(secs: number): string {
  if (secs >= 3600) return `${Math.floor(secs / 3600)}h ${Math.floor((secs % 3600) / 60)}m`;
  if (secs >= 60) return `${Math.floor(secs / 60)}m ${secs % 60}s`;
  return `${secs}s`;
}

export const VERDICT_LABEL: Record<PhaseVerdict, string> = {
  pass: "PASS",
  warn: "WARN",
  block: "BLOCK",
  killed: "KILLED",
  failed: "FAILED",
  parked: "PARKED",
  queued: "QUEUED",
  running: "RUNNING",
  waiting: "WAITING",
};

export const VERDICT_COLOR: Record<PhaseVerdict, string> = {
  pass: "var(--success)",
  warn: "var(--warning)",
  block: "var(--destructive)",
  killed: "var(--destructive)",
  failed: "var(--destructive)",
  parked: "var(--warning)",
  queued: "var(--muted-foreground)",
  running: "var(--primary)",
  waiting: "var(--muted-foreground)",
};
