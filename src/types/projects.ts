/** A repository discovered during directory scanning. */
export interface DiscoveredRepo {
  path: string;
  name: string;
  markers: string[];
  has_readme: boolean;
  has_loopdeck: boolean;
  /** Whether `graphify-out/graph.json` is present (Graphify already ran). */
  has_graphify: boolean;
  /** Human-readable technology stack, e.g. "Rust, JavaScript/TypeScript". */
  detected_stack: string;
  /** Lightweight description preview generated from the detected stack. */
  description_preview: string;
  last_commit: string | null;
  last_modified: string | null;
}

/** A child entry (file or folder) of a project directory, for the `@`-mention
 *  autocomplete in the chat composer. `path` is project-relative (forward
 *  slashes) so it can be inserted verbatim as `@<path>`. */
export interface DirEntry {
  /** Entry basename, e.g. `Chat.tsx`. */
  name: string;
  /** Whether the entry is a directory. */
  isDir: boolean;
  /** Project-relative path, e.g. `src/components/detail/Chat.tsx`. */
  path: string;
}

/** Project status from Rust ProjectStatus enum. */
export type ProjectStatus = "active" | "archived" | "nonactive" | "warning";

/**
 * Live agent run state for a project, derived per `list_projects` call from
 * the in-flight session + any pending manual approval / AskUserQuestion.
 * Mirrors Rust `RunState` (serde `rename_all = "lowercase"`).
 *
 * - `idle` — no live session, or session exists but no turn is in flight.
 * - `working` — a streaming agent turn is in flight right now.
 * - `waiting` — the in-flight turn is parked awaiting the user (a manual
 *   permission approval or an `AskUserQuestion` answer).
 * - `done` — surfaced by the frontend when a turn just finished (transient).
 */
export type RunState = "idle" | "working" | "waiting" | "done";

/** Aggregate diff stats for an uncommitted working tree. Mirrors Rust struct. */
export interface UncommittedStats {
  files: number;
  added: number;
  deleted: number;
}

/** A registered project entry from the global config. */
export interface ProjectEntry {
  path: string;
  name: string;
  description: string;
  status: ProjectStatus;
  /** Content of .loopdeck/current-loop.md, if present. */
  current_loop?: string;
  last_opened: string | null;
  created_at: string;
  /** ISO 8601 timestamp of the last git commit (refreshed on startup/rescan). */
  last_commit_date: string | null;
  /** Subject line of the last git commit. */
  last_commit_message: string | null;
  /** ISO 8601 timestamp of the most recently modified file. */
  last_modified: string | null;
  /** Uncommitted working-tree diff stats (refreshed on startup/rescan). Older
   *  configs without this field load as all-zero. */
  uncommitted: UncommittedStats;
  /** Live agent run state — derived at read time, not persisted. Older configs
   *  without this field load as `idle`. */
  run_state: RunState;
  /**
   * Per-project autonomous mode: when true, the agent self-approves
   * floor-clearing tool calls (Edit/Write, safe Bash, MCP, WebFetch) so loops
   * run unattended. The destructive floor still applies. Older configs without
   * this field load as `false` (confirm-changes). Optional on the wire because
   * the backend `skip_serializing_if`s it when false.
   */
  autonomous?: boolean;
  /**
   * Pinned to the rail (`prd-rail-corridor-shell` Phase 1): past 5 registered
   * projects, only pinned projects (plus a fixed overflow door) show in the
   * 72px rail. Per-machine, not synced. Optional on the wire because the
   * backend `skip_serializing_if`s it when false.
   */
  pinned?: boolean;
  /**
   * Total `## Next Steps` checklist items parsed from `.loopdeck/loops.md`,
   * refreshed on every `list_projects` call. Ephemeral — not persisted when
   * zero, so older/quiet projects load as `0`.
   */
  next_steps_total: number;
  /** Checked (`- [x]`) items within `next_steps_total`. Same ephemeral rationale. */
  next_steps_done: number;
}

/** Content of .loopdeck/project.yaml. */
export interface ProjectMeta {
  name: string;
  description: string;
  status: string;
  created_at: string;
}

/** Per-confidence link counts for a Graphify knowledge graph. */
export interface ConfidenceBreakdown {
  /** Links extracted directly from source (AST-level certainty). */
  extracted: number;
  /** Links inferred by an LLM backend (plausible but not provable). */
  inferred: number;
  /** Links the extractor flagged as ambiguous. */
  ambiguous: number;
}

/** Summary of a project's Graphify knowledge graph.
 *  `present: false` means no readable `graphify-out/graph.json` was found —
 *  the UI should hide the Graph tab rather than render empty stats. Selasar
 *  only reads Graphify's output and never runs it. */
export interface GraphifyStats {
  /** `false` when `graphify-out/graph.json` is missing or unparseable. */
  present: boolean;
  /** Number of nodes in the graph. */
  node_count: number;
  /** Number of links (edges) in the graph. */
  edge_count: number;
  /** Number of distinct community partitions. */
  community_count: number;
  /** Labels of the highest-degree nodes (most connected first), capped at 10. */
  god_nodes: string[];
  /** Distribution of link confidence values. */
  confidence: ConfidenceBreakdown;
  /** Build date parsed from `GRAPH_REPORT.md` (`YYYY-MM-DD`), if present. */
  built_at: string | null;
  /** Absolute path to `graphify-out/graph.json`. */
  graph_path: string;
  /** Absolute path to `graphify-out/GRAPH_REPORT.md`, if it exists. */
  report_path: string | null;
  /** Absolute path to `graphify-out/graph.html`, if it exists. */
  html_path: string | null;
}

/** A single architectural decision record from .loopdeck/decisions.md. */
export interface Decision {
  date: string;
  title: string;
  status: "proposed" | "accepted" | "superseded";
  context: string;
  consequences?: string;
}

/** A single development loop from .loopdeck/loops.md. */
export interface Loop {
  started: string;
  goal: string;
  status: "in_progress" | "completed" | "abandoned";
  completed?: string;
}

/** A single checklist item under `## Next Steps` in loops.md. Mirrors Rust `NextStep`. */
export interface NextStep {
  text: string;
  /** Whether the box is checked (`- [x]`). */
  checked: boolean;
}

/** Full loop status from .loopdeck/loops.md. */
export interface LoopStatus {
  current: Loop | null;
  next_steps: NextStep[];
  history: Loop[];
}

/** Tab navigation within ProjectDetail. */
export type DetailTab = "overview" | "decisions" | "loops" | "epics" | "agent" | "graph";
