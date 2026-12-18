export interface DiscoveredRepo {
  path: string;
  name: string;
  markers: string[];
  has_readme: boolean;
  has_loopdeck: boolean;
  has_graphify: boolean;
  detected_stack: string;
  description_preview: string;
  last_commit: string | null;
  last_modified: string | null;
}

export interface DirEntry {
  name: string;
  isDir: boolean;
  path: string;
}

export type ProjectStatus = "active" | "archived" | "nonactive" | "warning";

export type RunState = "idle" | "working" | "waiting" | "done";

export interface UncommittedStats {
  files: number;
  added: number;
  deleted: number;
}

export interface ProjectEntry {
  path: string;
  name: string;
  description: string;
  status: ProjectStatus;
  current_loop?: string;
  last_opened: string | null;
  created_at: string;
  last_commit_date: string | null;
  last_commit_message: string | null;
  last_modified: string | null;
  uncommitted: UncommittedStats;
  run_state: RunState;
  autonomous?: boolean;
  pinned?: boolean;
  next_steps_total: number;
  next_steps_done: number;
}

export interface ProjectMeta {
  name: string;
  description: string;
  status: string;
  created_at: string;
}

export interface ConfidenceBreakdown {
  extracted: number;
  inferred: number;
  ambiguous: number;
}

export interface GraphifyStats {
  present: boolean;
  node_count: number;
  edge_count: number;
  community_count: number;
  god_nodes: string[];
  confidence: ConfidenceBreakdown;
  built_at: string | null;
  graph_path: string;
  report_path: string | null;
  html_path: string | null;
}

export interface Decision {
  date: string;
  title: string;
  status: "proposed" | "accepted" | "superseded";
  context: string;
  consequences?: string;
}

export interface Loop {
  started: string;
  goal: string;
  status: "in_progress" | "completed" | "abandoned";
  completed?: string;
}

export interface NextStep {
  text: string;
  checked: boolean;
}

export interface LoopStatus {
  current: Loop | null;
  next_steps: NextStep[];
  history: Loop[];
}

export type RunsSection = "plan" | "live" | "report";
export type DetailTab =
  | "board"
  | "overview"
  | "decisions"
  | "loops"
  | "epics"
  | "agent"
  | "graph"
  | "runs"
  | `runs-${RunsSection}`;

export interface ProjectGitCommit {
  hash: string;
  subject: string;
  committed_at: string;
}

export interface ProjectGitWorktree {
  path: string;
  branch: string | null;
  kind: "project" | "loopdeck" | "external";
  changes: UncommittedStats | null;
}

export interface ProjectGitActivity {
  commits: ProjectGitCommit[];
  worktrees: ProjectGitWorktree[];
}
