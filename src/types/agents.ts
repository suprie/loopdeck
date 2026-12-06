/** Global agent configuration (mirrors Rust AgentConfig). */
export interface AgentConfig {
  harness?: "claude" | "codex";
  auth_token?: string;
  base_url?: string;
  model?: string;
  effort?: string;
  /**
   * Read-only signal from the backend: true when an auth token is stored in
   * the local secrets file. The plaintext token itself is never sent over IPC,
   * so the Settings UI uses this to show a "token stored" affordance.
   */
  has_auth_token?: boolean;
}

/**
 * Advisory role charter on a roster entry (prd-role-foundations Phase 1).
 * Mirrors Rust `RoleCharter`, flattened into the entry's IPC/YAML shape:
 * plain optional prose/lists, nothing parses or enforces them yet.
 */
export interface RoleCharter {
  persona_prompt?: string;
  allowed_skills?: string[];
  output_contract?: string;
}

/**
 * A reusable, globally-stored agent profile. `id` is stable and is the only
 * value persisted in a loop assignment; names can be safely edited later.
 * Mirrors Rust `NamedAgentConfig` (charter fields flattened alongside the
 * connection fields).
 */
export interface NamedAgentConfig extends AgentConfig, RoleCharter {
  id: string;
  name: string;
  /** The profile selected by default for a new loop assignment. */
  is_default: boolean;
}

/** Payload accepted when creating or editing a named profile. The auth token
 * remains write-only: `has_auth_token` is the only secret-related read value. */
export interface NamedAgentConfigInput extends AgentConfig {
  name: string;
}

/** A multi-agent logical run owns one loop and several isolated sub-runs. */
export type MultiAgentRunStatus =
  | "queued"
  | "running"
  | "waiting"
  | "done"
  | "failed"
  | "cancelled";

/** One assigned profile's independently isolated execution. */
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

/** The durable status snapshot for a multi-agent loop run. */
export interface MultiAgentRun {
  id: string;
  path: string;
  loop_id: string | null;
  status: MultiAgentRunStatus;
  started_at: string;
  completed_at: string | null;
  sub_runs: MultiAgentSubRun[];
}

/** Actions that can be applied to one independently managed sub-run. */
export type MultiAgentControlAction = "interrupt" | "retry";

/** A skill installed for a project, surfaced by the composer's `/`-skill
 *  discovery menu. Read from the active harness's project skill root:
 *  `.claude/skills` for Claude or `.agents/skills` for Codex.
 *
 *  `name` is the frontmatter `name` (e.g. `loopdeck:rust-expert`) — the
 *  invocation token the active harness recognizes, so the menu inserts it
 *  verbatim as `/<name>`. It is distinct from `directory`, the on-disk folder
 *  name (`loopdeck-rust-expert`). */
export interface SkillEntry {
  /** Frontmatter `name` — the invocation token the active harness recognizes. */
  name: string;
  /** On-disk skill directory name, e.g. `loopdeck-rust-expert`. */
  directory: string;
  /** Frontmatter `description`, shown under the name in the menu. Empty string
   *  if the SKILL.md has no `description:` field. */
  description: string;
  /** Frontmatter `argument-hint`, shown as a dimmed placeholder next to the
   *  skill name (e.g. `<prd-file-path>`) to cue the user what to type after.
   *  Empty string when the skill takes no arguments. */
  argumentHint: string;
}

/** Token usage + cost for an assistant turn (mirrors Rust UsageInfo). */
export interface UsageInfo {
  input_tokens: number;
  output_tokens: number;
  total_cost_usd: number;
}

/** Structured result from an agent turn (mirrors Rust AgentResponse). */
export interface AgentResponse {
  /** Concatenated assistant text deltas. */
  text: string;
  /** Raw thinking content, if the model returned any. */
  thinking: string | null;
  /** The complete final answer from the `result` event. */
  result: string;
  /** Token usage + cost, when reported. */
  usage: UsageInfo | null;
  /** Whether the turn ended in an error. */
  is_error: boolean;
  /** Wall-clock duration of the turn in milliseconds. */
  duration_ms: number;
  /** Claude session id (drives `--resume` across restarts). */
  session_id: string;
}

/** A streaming event emitted by `agent_send_message_streaming` via Tauri Channel.
 * Mirrors Rust `ClaudeEvent` enum (tagged union, discriminated by `type`). */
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
      /** 1-based index of the attempt about to run (e.g. 2 for the first retry). */
      attempt: number;
      /** Configured maximum number of attempts (incl. the initial one). */
      max_attempts: number;
      /** Backoff in ms that was slept before this retry fires. */
      backoff_ms: number;
      /** The error text from the failed attempt that triggered the retry. */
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

/**
 * A streaming update attributed to one profile inside a multi-agent run.
 * `sub_run` is a complete replacement snapshot when present, so callers can
 * reconcile state even if an individual streaming event was missed.
 */
export interface MultiAgentEvent {
  run_id: string;
  agent_id: string;
  event: ClaudeEvent | null;
  sub_run?: MultiAgentSubRun;
}

/**
 * One selectable option in an `AskUserQuestion` question.
 * Mirrors Rust `AskUserQuestionOption`.
 */
export interface AskUserQuestionOption {
  /** Short pickable text, e.g. `"suprie/ngopi-yuk"`. */
  label: string;
  /** Longer explanation of what the option entails. */
  description: string;
}

/**
 * One question surfaced to the user via the `AskUserQuestion` tool.
 * Mirrors Rust `AskUserQuestionSpec`. Note the snake_case `multiSelect` is
 * preserved verbatim from the wire (Claude's contract uses camelCase here).
 */
export interface AskUserQuestionSpec {
  /** The full question text. Also the key in the `answers` map sent back. */
  question: string;
  /** Short tag rendered as a chip above the question. */
  header: string;
  /** The selectable options. */
  options: AskUserQuestionOption[];
  /** Whether the user may select multiple options (checkbox vs radio). */
  multiSelect: boolean;
}

/**
 * The user's answer to a single `AskUserQuestion` question, as sent back to
 * the backend via `agent_answer_question`. `labels` holds the selected canned
 * option(s); `otherText` holds free-text when the "Other…" affordance is used.
 */
export interface AskUserQuestionAnswer {
  /** Selected option label(s). One for single-select; 0+ for multi-select. */
  labels: string[];
  /** Free-text from the "Other…" input, when used. */
  otherText?: string;
}

/** Answers keyed by question text — the shape `agent_answer_question` expects. */
export type AskUserQuestionAnswers = Record<string, AskUserQuestionAnswer>;

/**
 * One project's pending `AskUserQuestion`, surfaced across the whole registry
 * by `listPendingQuestions`. Mirrors Rust `PendingQuestionEntry`. Carries the
 * project `path` so the frontend can route the answer back to
 * `agentAnswerQuestion`.
 */
export interface PendingQuestionEntry {
  /** Canonical registered project path. */
  path: string;
  requestId: string;
  questions: AskUserQuestionSpec[];
}

/**
 * One project's pending manual-approval request, surfaced across the whole
 * registry by `listPendingPermissions`. Mirrors Rust
 * `PendingPermissionEntry`. Carries the project `path` so the frontend can
 * route the Allow/Deny verdict back to `agentAnswerPermission`.
 */
export interface PendingPermissionEntry {
  /** Canonical registered project path. */
  path: string;
  requestId: string;
  toolName: string;
  input: string;
}

/**
 * Narrowing helper: true if a `ClaudeEvent` is an `ask_user_question`.
 * (TypeScript can't narrow a union of object literals by a string `type` field
 * without a little help when the types come from a mapped union.)
 */
export function isAskUserQuestionEvent(
  e: ClaudeEvent,
): e is ClaudeEvent & { type: "ask_user_question" } {
  return e.type === "ask_user_question";
}

/** A tool call rendered in the streaming activity list. */
export interface ToolCall {
  name: string;
  /** Raw tool input as a JSON string (from the backend). */
  input: string;
}

export interface TaskRecord {
  /** Claude's stable task identifier, e.g. `"10"`. Correlates updates to creates. */
  id: string;
  /** The task title / subject text. */
  subject: string;
  /** What happened — `"created"`, `"updated"`, `"completed"`, `"deleted"`, or a
   *  best-effort raw verb. Never empty. */
  status: string;
}

/**
 * A single assistant content block, recorded in **arrival order**.
 *
 * Mirrors Rust `ContentBlockRecord`. The ordered sequence is the canonical
 * view used for rendering — it preserves how a turn interleaved (e.g.
 * thinking → text → tool_use → thinking → text) instead of the fixed
 * grouping the flattened `text` / `thinking` / `tool_calls` fields force.
 */
export type ContentBlock =
  | { type: "text"; text: string }
  | { type: "thinking"; thinking: string }
  | { type: "tool_use"; name: string; input: string };

/**
 * A permission decision made by the Selasar policy layer in response to a
 * Claude `control_request`. Ephemeral narration — not part of the persisted
 * transcript.
 *
 * - `"pending"` — a mutating/executing tool (Bash/Edit/Write/…) needs manual
 *   approval; the agent turn is parked until the user resolves it. Emitted
 *   BEFORE the `control_response` is written.
 * - `"allow"` / `"auto-allow"` / `"deny"` — the resolved verdict. For manual-approval tools
 *   this is emitted a second time (after the user's choice); for auto-decided
 *   tools (read-only under allow-by-default, or destructive-floor denies) it's
 *   the only emission and serves as post-hoc narration.
 */
export interface PermissionDecision {
  /** Matches the originating control_request. */
  request_id: string;
  /** Tool name, e.g. "Bash", "Edit". */
  tool_name: string;
  /** Raw tool input as a JSON string. */
  input: string;
  /** `"pending"` (awaiting user), or an allow/deny verdict (resolved). */
  decision: "allow" | "auto-allow" | "deny" | "pending";
  /** Why Selasar allowed/denied. Empty for pending and plain allows. */
  reason: string;
}

/**
 * An `ExitPlanMode` approval decision. Mirrors Rust `ClaudeEvent::PlanApproval`
 * — same pending/resolved shape as `PermissionDecision`, but carries the
 * proposed plan text instead of a tool name/input.
 */
export interface PlanApprovalEvent {
  /** Matches the originating control_request; echoed back in `agentAnswerPlan`. */
  request_id: string;
  /** The plan text Claude wrote (markdown), as passed to `ExitPlanMode`. */
  plan: string;
  /** `"pending"` (awaiting user), `"allow"` / `"deny"` (resolved), or
   *  `"auto-allow"` (an autonomous project skipped the human review). */
  decision: "allow" | "deny" | "pending" | "auto-allow";
  /** The user's feedback on a reject, surfaced to the model. Empty otherwise. */
  reason: string;
}

/**
 * One project's pending `ExitPlanMode` request, surfaced across the whole
 * registry by `listPendingPlans`. Mirrors Rust `PendingPlanEntry`.
 */
export interface PendingPlanEntry {
  /** Canonical registered project path. */
  path: string;
  requestId: string;
  plan: string;
}

/**
 * The user's verdict on a pending plan approval, sent back via
 * `agentAnswerPlan`. `approve: false` keeps the agent in plan mode; `feedback`
 * is surfaced to the model so it can revise.
 */
export interface PlanApprovalDecision {
  approve: boolean;
  feedback?: string;
}

/**
 * The user's verdict on a pending manual-approval request, sent back via
 * `agent_answer_permission`. `allow: false` denies the tool call; `reason`
 * is optional and only meaningful on a deny (surfaced to the model).
 */
export interface ApprovalDecision {
  allow: boolean;
  reason?: string;
}

/**
 * One row in the conversation history list (mirrors Rust `ConversationSummary`).
 *
 * `id` is `"active"` for the live transcript or an archive stem (e.g.
 * `"archive-20260703T101811Z"`); pass it to `agentGetConversationById` to load
 * the turns. Built by `agent_list_conversations`, sorted newest-first.
 */
export interface ConversationSummary {
  /** `"active"` or an archive stem — the handle for loading turns. */
  id: string;
  /** `"active"` for the live transcript, `"archived"` otherwise. */
  kind: "active" | "archived";
  /** ISO-8601 timestamp of the first turn. Empty when no turns survived. */
  started_ts: string;
  /** ISO-8601 timestamp of the last turn. Drives newest-first sort. */
  last_ts: string;
  /** Total turn count (user + assistant) for the row badge. */
  turn_count: number;
  /** First user prompt, truncated to one line — the row preview. */
  first_user_excerpt: string;
  /**
   * The loop/step title when the first user turn was auto-built by "Start
   * next loop", instead of typed by the human. Preferred over
   * `first_user_excerpt` for the row label. `null` for human-typed
   * conversations.
   */
  loop_title: string | null;
}

/**
 * An image the human attached to a user turn.
 *
 * Stored inline as base64 in the transcript (no sidecar files on disk), and
 * passed straight through to the agent as an Anthropic `image` content block.
 * The composer downscales and re-encodes before building this, so `data` is
 * always unwrapped standard base64 with no `data:` URI prefix — the backend
 * rejects anything else.
 */
export interface Attachment {
  /** IANA media type; one of image/png, image/jpeg, image/gif, image/webp. */
  media_type: string;
  /** Base64 of the raw image bytes, without a `data:` prefix. */
  data: string;
}

export interface ConversationTurn {
  /** ISO-8601 timestamp. */
  ts: string;
  /** "user" for prompts, "assistant" for replies. */
  role: "user" | "assistant";
  /**
   * Who originated a user turn:
   * - `"user"` (default, including old transcripts): the human typed it into
   *   the composer.
   * - `"loop"`: the backend auto-built it from `.loopdeck/loops.md` when the
   *   user clicked "Start next loop". Rendered as a compact system row, not a
   *   chat bubble, so the long boilerplate doesn't drown out real messages.
   * Empty string on assistant turns.
   */
  source?: "user" | "loop" | "";
  /** Turn body — user prompt text or assistant result text. */
  text: string;
  /**
   * Images attached to this user turn, in composer order. Absent on assistant
   * turns, on auto-generated loop prompts, and on transcripts written before
   * attachments existed.
   */
  attachments?: Attachment[];
  /** Claude session id (assistant turns only; absent on user turns). */
  session_id?: string;
  /** Whether the assistant turn was an error. Always false for user turns. */
  is_error?: boolean;
  interrupt_kind?: "stopped" | "interrupted" | "process_exited" | "approval_timeout" | "question_timeout";
  /** Token usage + cost (assistant turns only, when reported). */
  usage?: UsageInfo;
  /** Wall-clock duration in milliseconds (assistant turns only). */
  duration_ms?: number;
  /** The model's extended-thinking chain (assistant turns only, when present). */
  thinking?: string;
  /** Tool calls the assistant made during the turn, in order. */
  tool_calls?: ToolCall[];
  /**
   * The assistant content blocks for the turn, in arrival order. The canonical
   * order-preserving view; `text` / `thinking` / `tool_calls` are the flattened
   * legacy view. Old transcripts without this key load as undefined — the UI
   * then falls back to the flattened fields.
   */
  blocks?: ContentBlock[];
  /**
   * Task lifecycle events (Task/TodoWrite creates / updates) observed during
   * the turn, in arrival order. Empty/absent on turns with no task activity;
   * old transcripts load as undefined.
   */
  tasks?: TaskRecord[];
}
