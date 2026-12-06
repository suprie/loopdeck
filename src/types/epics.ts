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

export interface Prd {
  slug: string;
  epic: string;
  status: "proposed" | "accepted" | "completed";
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

export type DeliveryStatus = "planned" | "implemented" | "committed" | "in_review" | "shipped";

export type CommitReachability = "missing" | "reachable" | "unreachable";

export interface LoopProgress {
  execution: ExecutionStatus;
  delivery: DeliveryStatus;
  commit?: string;
  commit_reachability: CommitReachability;
  discrepancy?: string;
}

export interface ProgressCount {
  completed: number;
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
  execution_file_present: boolean;
}
