export interface AgentConfig {
  harness?: "claude" | "codex";
  auth_token?: string;
  base_url?: string;
  model?: string;
  effort?: string;
  has_auth_token?: boolean;
}

export interface RoleCharter {
  persona_prompt?: string;
  allowed_skills?: string[];
  output_contract?: string;
}

export interface NamedAgentConfig extends AgentConfig, RoleCharter {
  id: string;
  name: string;
  is_default: boolean;
}

export interface NamedAgentConfigInput extends AgentConfig {
  name: string;
}

export type MultiAgentRunStatus =
  | "queued"
  | "running"
  | "waiting"
  | "done"
  | "failed"
  | "cancelled";

export interface MultiAgentSubRun {
  id: string;
  agent_id: string;
  agent_name: string;
  harness: "claude" | "codex";
  model: string | null;
  status: MultiAgentRunStatus;
  branch: string | null;
  worktree: string | null;
  result: string | null;
  error: string | null;
  started_at: string | null;
  completed_at: string | null;
}

export interface MultiAgentRun {
  id: string;
  path: string;
  loop_id: string | null;
  status: MultiAgentRunStatus;
  started_at: string;
  completed_at: string | null;
  sub_runs: MultiAgentSubRun[];
}

export type MultiAgentControlAction = "interrupt" | "retry";

export interface SkillEntry {
  name: string;
  directory: string;
  description: string;
  argumentHint: string;
}

export interface UsageInfo {
  input_tokens: number;
  output_tokens: number;
  total_cost_usd: number;
}

export interface AgentResponse {
  text: string;
  thinking: string | null;
  result: string;
  usage: UsageInfo | null;
  is_error: boolean;
  duration_ms: number;
  session_id: string;
}

export type ClaudeEvent =
  | { type: "text_delta"; text: string }
  | { type: "thinking_delta"; thinking: string }
  | { type: "tool_use"; name: string; input: string }
  | { type: "task_update"; task: TaskRecord }
  | { type: "permission_request" } & PermissionDecision
  | { type: "ask_user_question"; request_id: string; tool_name: string; questions: AskUserQuestionSpec[] }
  | { type: "plan_approval" } & PlanApprovalEvent
  | {
      type: "retrying";
      attempt: number;
      max_attempts: number;
      backoff_ms: number;
      error: string;
    }
  | {
      type: "result";
      text: string;
      thinking: string | null;
      result: string;
      usage: UsageInfo | null;
      is_error: boolean;
      duration_ms: number;
      session_id: string;
    };

export interface MultiAgentEvent {
  run_id: string;
  agent_id: string;
  event: ClaudeEvent | null;
  sub_run?: MultiAgentSubRun;
}

export interface AskUserQuestionOption {
  label: string;
  description: string;
}

export interface AskUserQuestionSpec {
  question: string;
  header: string;
  options: AskUserQuestionOption[];
  multiSelect: boolean;
}

export interface AskUserQuestionAnswer {
  labels: string[];
  otherText?: string;
}

export type AskUserQuestionAnswers = Record<string, AskUserQuestionAnswer>;

export interface PendingQuestionEntry {
  path: string;
  requestId: string;
  questions: AskUserQuestionSpec[];
}

export interface PendingPermissionEntry {
  path: string;
  requestId: string;
  toolName: string;
  input: string;
}

export function isAskUserQuestionEvent(
  e: ClaudeEvent,
): e is ClaudeEvent & { type: "ask_user_question" } {
  return e.type === "ask_user_question";
}

export interface ToolCall {
  name: string;
  input: string;
}

export interface TaskRecord {
  id: string;
  subject: string;
  status: string;
}

export type ContentBlock =
  | { type: "text"; text: string }
  | { type: "thinking"; thinking: string }
  | { type: "tool_use"; name: string; input: string };

export interface PermissionDecision {
  request_id: string;
  tool_name: string;
  input: string;
  decision: "allow" | "auto-allow" | "deny" | "pending";
  reason: string;
}

export interface PlanApprovalEvent {
  request_id: string;
  plan: string;
  decision: "allow" | "deny" | "pending" | "auto-allow";
  reason: string;
}

export interface PendingPlanEntry {
  path: string;
  requestId: string;
  plan: string;
}

export interface PlanApprovalDecision {
  approve: boolean;
  feedback?: string;
}

export interface ApprovalDecision {
  allow: boolean;
  reason?: string;
}

export interface ConversationSummary {
  id: string;
  kind: "active" | "archived";
  started_ts: string;
  last_ts: string;
  turn_count: number;
  first_user_excerpt: string;
  loop_title: string | null;
}

export interface Attachment {
  media_type: string;
  data: string;
}

export interface ConversationTurn {
  ts: string;
  role: "user" | "assistant";
  source?: "user" | "loop" | "";
  text: string;
  attachments?: Attachment[];
  session_id?: string;
  is_error?: boolean;
  interrupt_kind?: "stopped" | "interrupted" | "process_exited" | "approval_timeout" | "question_timeout";
  usage?: UsageInfo;
  duration_ms?: number;
  thinking?: string;
  tool_calls?: ToolCall[];
  blocks?: ContentBlock[];
  tasks?: TaskRecord[];
}

export type ExternalSessionTool = "claude" | "codex";

export interface ExternalSession {
  id: string;
  tool: ExternalSessionTool;
  updated_at: string;
  title: string;
}

export interface ExternalSessionMessage {
  role: "user" | "assistant";
  text: string;
}
