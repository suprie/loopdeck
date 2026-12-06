/**
 * A parsed epic from docs/epics/<slug>/README.md, with its PRDs attached.
 * Mirrors Rust `Epic` in epic.rs.
 */
export interface Epic {
  slug: string;
  title: string;
  milestone: string;
  status: "proposed" | "in_progress" | "completed" | "abandoned";
  description: string;
  started?: string;
  completed?: string;
  owner?: string;
  /** Path to the epic directory (back-reference for the promote action). */
  dir: string;
  prds: Prd[];
}

export interface Prd {
  /** PRD slug — the `prd:` frontmatter field (filename without `.md`). */
  slug: string;
  /** Parent epic slug. */
  epic: string;
  status: "proposed" | "accepted" | "completed";
  description: string;
  milestone?: string;
  /** Filename of the PRD file (back-reference for the promote action). */
  file: string;
  /** Explicit delivery-order rank (lower first). Absent until backfilled — see `migratePrdOrder`. */
  order?: number;
  phases: PrdPhase[];
}

/** A `### Phase N — Name` section within a PRD's `## Phases`. */
export interface PrdPhase {
  name: string;
  loops: PrdLoop[];
}

/**
 * A single checklist item inside a phase — the atomic unit the
 * promote-to-loop action acts on.
 */
export interface PrdLoop {
  title: string;
  checked: boolean;
  /** Read-only sync from loops.md History: true when a history goal matches. */
  done_in_history: boolean;
  /**
   * Stable, project-scoped loop ID `<prd-short-slug>/<loop-slug>`, parsed from
   * a leading backtick token. Undefined for legacy ID-less items — those cannot
   * be promoted. Titles are presentation; the ID is identity (Phase 3 join key).
   */
  id?: string;
}

// ── Derived progress (Phase 5) — mirrors Rust `progress.rs` ─────────────────

/** Execution status derived from stable-ID joins against execution.yaml. */
export type ExecutionStatus =
  | "planned"
  | "queued"
  | "in_progress"
  | "completed"
  | "abandoned"
  | "unmatched";

/** Local-first delivery status; `in_review`/`shipped` need an optional remote provider. */
export type DeliveryStatus = "planned" | "implemented" | "committed" | "in_review" | "shipped";

/** Whether recorded commit evidence is provably reachable from HEAD. */
export type CommitReachability = "missing" | "reachable" | "unreachable";

/** Derived state for a single stable loop ID. Mirrors Rust `LoopProgress`. */
export interface LoopProgress {
  execution: ExecutionStatus;
  delivery: DeliveryStatus;
  commit?: string;
  commit_reachability: CommitReachability;
  /** Set when the authored checkbox and the derived execution state disagree. */
  discrepancy?: string;
}

/**
 * Completed/total counts for a PRD or epic. Structured records win per loop;
 * authored completion fills loops without a structured record.
 */
export interface ProgressCount {
  completed: number;
  total: number;
}

/** An execution.yaml record whose ID has no matching PRD checklist item. */
export interface UnmatchedExecution {
  id: string;
  title: string;
  execution: ExecutionStatus;
}

/** Read model joining the spec layer to execution.yaml by stable ID. Mirrors Rust `ProgressSnapshot`. */
export interface ProgressSnapshot {
  /** Keyed by stable loop ID. */
  loops: Record<string, LoopProgress>;
  /** Keyed by `<epic>/<prd>`. */
  prds: Record<string, ProgressCount>;
  /** Keyed by epic slug. */
  epics: Record<string, ProgressCount>;
  unmatched: UnmatchedExecution[];
  /** False when the project has no execution.yaml yet (legacy/empty mode). */
  execution_file_present: boolean;
}
