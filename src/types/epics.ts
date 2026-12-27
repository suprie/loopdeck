export interface Epic {
  slug: string;
  title: string;
  milestone: string;
  status: "proposed" | "in_progress" | "completed" | "abandoned";
  description: string;
  started?: string;
  completed?: string;
  owner?: string;
  dir: string;
  prds: Prd[];
}

export type PrdStatus = "proposed" | "accepted" | "backlog" | "shortlisted" | "in_progress" | "needs_attention" | "completed";

export interface Prd {
  slug: string;
  epic: string;
  status: PrdStatus;
  description: string;
  milestone?: string;
  file: string;
  order?: number;
  phases: PrdPhase[];
}

export interface PrdPhase {
  name: string;
  loops: PrdLoop[];
}

export interface PrdLoop {
  title: string;
  checked: boolean;
  done_in_history: boolean;
  id?: string;
}


export type ExecutionStatus =
  | "planned"
  | "queued"
  | "in_progress"
  | "completed"
  | "abandoned"
  | "unmatched";

export type DeliveryStatus = "planned" | "implemented" | "committed" | "in_review" | "shipped" | "closed";

export type CommitReachability = "missing" | "reachable" | "unreachable";

export interface LoopProgress {
  execution: ExecutionStatus;
  delivery: DeliveryStatus;
  complete: boolean;
  pr_url?: string;
  pr_checked_at?: string;
  commit?: string;
  commit_reachability: CommitReachability;
  discrepancy?: string;
}

export interface ProgressCount {
  completed: number;
  in_review: number;
  total: number;
}

export interface UnmatchedExecution {
  id: string;
  title: string;
  execution: ExecutionStatus;
}

export interface ProgressSnapshot {
  loops: Record<string, LoopProgress>;
  prds: Record<string, ProgressCount>;
  epics: Record<string, ProgressCount>;
  unmatched: UnmatchedExecution[];
  active_loop_id: string | null;
  execution_file_present: boolean;
}

export type ProjectTaskStatus = "backlog" | "in_progress" | "done";

export interface ProjectTask {
  id: string;
  title: string;
  status: ProjectTaskStatus;
  checklist: { title: string; checked: boolean }[];
}

export type ProjectTaskEdit =
  | { kind: "create"; title: string }
  | { kind: "set_status"; id: string; status: ProjectTaskStatus }
  | { kind: "add_check"; id: string; title: string }
  | { kind: "set_check"; id: string; index: number; title: string; checked: boolean };
