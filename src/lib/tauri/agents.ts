import { invoke, Channel } from "@tauri-apps/api/core";
import { createAgentRosterClient } from "../agentRosterClient";
import type {
  AgentConfig,
  NamedAgentConfig,
  NamedAgentConfigInput,
  RoleCharter,
  MultiAgentRun,
  MultiAgentEvent,
  MultiAgentControlAction,
  Attachment,
  AgentResponse,
  ClaudeEvent,
  ConversationTurn,
  ConversationSummary,
  ApprovalDecision,
  AskUserQuestionAnswers,
  AskUserQuestionSpec,
  PendingQuestionEntry,
  PendingPermissionEntry,
  PendingPlanEntry,
  PlanApprovalDecision,
  SkillEntry,
} from "../../types/agents";

/**
 * Get the global agent configuration.
 * Rust: get_agent_config() -> Result<Option<AgentConfig>, AppError>
 */
export async function getAgentConfig(): Promise<AgentConfig | null> {
  return invoke<AgentConfig | null>("get_agent_config");
}

/**
 * Set (create or update) the global agent configuration.
 * Rust: set_agent_config(agent_config: AgentConfig) -> Result<AgentConfig, AppError>
 */
export async function setAgentConfig(config: AgentConfig): Promise<AgentConfig> {
  return invoke<AgentConfig>("set_agent_config", { agentConfig: config });
}

/**
 * Remove the stored auth token from the local secrets file.
 * Rust: clear_auth_token() -> Result<(), AppError>
 */
export async function clearAuthToken(): Promise<void> {
  return invoke<void>("clear_auth_token");
}


const agentRosterClient = createAgentRosterClient((command, args) =>
  invoke(command, args),
);

/** List the reusable global agent profiles (secrets are never returned). */
export async function listAgentConfigs(): Promise<NamedAgentConfig[]> {
  return agentRosterClient.list();
}

export async function createAgentConfig(
  config: NamedAgentConfigInput,
): Promise<NamedAgentConfig> {
  return agentRosterClient.create(config);
}

/** Update one profile by its immutable UUID. */
export async function updateAgentConfig(
  id: string,
  config: NamedAgentConfigInput,
): Promise<NamedAgentConfig> {
  return agentRosterClient.update(id, config);
}

/** Delete one profile by UUID. The backend rejects deleting the final profile. */
export async function deleteAgentConfig(id: string): Promise<void> {
  return agentRosterClient.delete(id);
}

/**
 * Replace one profile's advisory role charter (persona prompt, allowed
 * skills, output contract). Missing/empty fields clear the corresponding
 * charter entry; connection settings are untouched.
 */
export async function updateAgentCharter(
  id: string,
  charter: RoleCharter,
): Promise<NamedAgentConfig> {
  return agentRosterClient.updateCharter(id, charter);
}

/** Get the default profile's stable ID, or null when no profile exists. */
export async function getDefaultAgentConfig(): Promise<NamedAgentConfig | null> {
  return agentRosterClient.getDefault();
}

/** Select the default profile used to prefill a new loop assignment. */
export async function setDefaultAgentConfig(id: string): Promise<NamedAgentConfig> {
  return agentRosterClient.setDefault(id);
}

/**
 * Start the next development loop for a project.
 * Builds the next-loop prompt from `.loopdeck/loops.md` and sends it through
 * the shared agent pipeline (spawn/resume + record transcript).
 * Rust: agent_start_loop(path: String) -> Result<AgentResponse, AppError>
 */
export async function agentStartLoop(path: string): Promise<AgentResponse> {
  return invoke<AgentResponse>("agent_start_loop", { path });
}

/**
 * Send a free-form follow-up message to the project's agent session.
 * `attachments` are images pasted/dropped into the composer, sent as inline
 * base64 content blocks alongside the text.
 *
 * Rust: agent_send_message(
 *   path: String, prompt: String, attachments: Option<Vec<Attachment>>
 * ) -> Result<AgentResponse, AppError>
 */
export async function agentSendMessage(
  path: string,
  prompt: string,
  attachments: Attachment[] = [],
): Promise<AgentResponse> {
  return invoke<AgentResponse>("agent_send_message", {
    path,
    prompt,
    attachments,
  });
}

/**
 * Read an image file from disk into an inline-base64 attachment.
 *
 * Only needed for the composer's drag-and-drop path: Tauri delivers a drop as
 * a filesystem path rather than as bytes, so the file has to be read by the
 * backend. Paste and the file picker hand the webview a `File` directly and
 * skip this entirely. Returned at original size — the caller downscales.
 *
 * Rust: agent_read_image_attachment(path: String) -> Result<Attachment, AppError>
 */
export async function agentReadImageAttachment(
  path: string,
): Promise<Attachment> {
  return invoke<Attachment>("agent_read_image_attachment", { path });
}

/**
 * Start the next development loop with streaming events via Tauri Channel.
 *
 * Builds the next-loop prompt from `.loopdeck/loops.md` and sends it through
 * the shared agent pipeline, emitting each assistant content block as a
 * `ClaudeEvent` on `onEvent` as it arrives. The terminal `ClaudeEvent::Result`
 * carries the full aggregated response.
 *
 * Rust: agent_start_loop_streaming(
 *   path: String, on_event: Channel<ClaudeEvent>
 * ) -> Result<(), AppError>
 */
export async function agentStartLoopStreaming(
  path: string,
  onEvent: Channel<ClaudeEvent>,
): Promise<void> {
  return invoke<void>("agent_start_loop_streaming", { path, onEvent });
}


/**
 * Start one logical loop as independently isolated sub-runs, one per assigned
 * profile. The backend emits `MultiAgentEvent`s tagged with both run and agent
 * IDs through `onEvent` while the returned snapshot establishes the run card.
 */
export async function agentStartMultiLoopStreaming(
  path: string,
  agentIds: string[],
  onEvent: Channel<MultiAgentEvent>,
): Promise<MultiAgentRun> {
  return invoke<MultiAgentRun>("agent_start_multi_loop_streaming", {
    path,
    agentIds,
    onEvent,
  });
}

/** Read a persisted multi-agent run snapshot (current or historical). */
export async function agentGetMultiAgentRun(
  path: string,
  runId: string,
): Promise<MultiAgentRun> {
  return invoke<MultiAgentRun>("agent_get_multi_agent_run", { path, runId });
}

/** List the newest multi-agent runs for a project. */
export async function agentListMultiAgentRuns(path: string): Promise<MultiAgentRun[]> {
  return invoke<MultiAgentRun[]>("agent_list_multi_agent_runs", { path });
}

/** Interrupt or retry exactly one assigned profile's sub-run. */
export async function agentControlMultiAgentRun(
  path: string,
  runId: string,
  agentId: string,
  action: MultiAgentControlAction,
): Promise<MultiAgentRun> {
  return invoke<MultiAgentRun>("agent_control_multi_agent_run", {
    path,
    runId,
    agentId,
    action,
  });
}

/**
 * Send a free-form follow-up message with streaming events via Tauri Channel.
 *
 * Each assistant content block is emitted on `onEvent` as a `ClaudeEvent` as it
 * arrives, so the UI can render tokens immediately. The terminal
 * `ClaudeEvent::Result` carries the full aggregated response (usage, duration,
 * session_id, etc.), so the caller doesn't need to await a return value.
 *
 * `planMode`: when true, the turn runs under the CLI's `plan` permission mode
 * (mirrors Claude Code's shift-tab toggle) — the agent is restricted to
 * read-only tools plus `ExitPlanMode`, which surfaces a `plan_approval`
 * channel event instead of letting the agent edit anything.
 *
 * `attachments` are images pasted/dropped into the composer, sent as inline
 * base64 content blocks ahead of the text block.
 *
 * Rust: agent_send_message_streaming(
 *   path: String, prompt: String, attachments: Option<Vec<Attachment>>,
 *   on_event: Channel<ClaudeEvent>, plan_mode: bool
 * ) -> Result<(), AppError>
 */
export async function agentSendMessageStreaming(
  path: string,
  prompt: string,
  onEvent: Channel<ClaudeEvent>,
  planMode: boolean = false,
  attachments: Attachment[] = [],
): Promise<void> {
  return invoke<void>("agent_send_message_streaming", {
    path,
    prompt,
    attachments,
    onEvent,
    planMode,
  });
}

/**
 * Answer a pending `AskUserQuestion` for the given project.
 *
 * Called by the frontend when the user submits the question card. The answers
 * are delivered to the backend's parked read loop (keyed by `request_id` and
 * the project path), which writes the `control_response` carrying
 * `updatedInput.answers` and the agent turn resumes.
 *
 * Rust: agent_answer_question(
 *   path: String, request_id: String, answers: HashMap<String, AnswerWire>
 * ) -> Result<(), AppError>
 *
 * The wire shape of `AnswerWire` is `{ labels: string[], other_text?: string }`
 * (snake_case on the Rust side); we send `otherText` and rely on serde's
 * `#[serde(rename)]`-friendly defaults — actually the struct uses
 * `#[serde(default)]` without a rename, so we must send `other_text`.
 */
export async function agentAnswerQuestion(
  path: string,
  requestId: string,
  answers: AskUserQuestionAnswers,
): Promise<void> {
  // Convert the frontend's camelCase `otherText` to the snake_case the Rust
  // `AnswerWire` struct expects (`other_text`). `labels` is already lowercase.
  const wire: Record<string, { labels: string[]; other_text?: string }> = {};
  for (const [q, a] of Object.entries(answers)) {
    wire[q] = { labels: a.labels ?? [] };
    if (a.otherText != null && a.otherText.trim() !== "") {
      wire[q].other_text = a.otherText;
    }
  }
  return invoke<void>("agent_answer_question", {
    path,
    requestId,
    answers: wire,
  });
}

/**
 * Load the persisted conversation transcript for the Agent tab.
 * Rust: agent_get_conversation(path: String) -> Result<Vec<ConversationTurn>, AppError>
 */
export async function agentGetConversation(path: string): Promise<ConversationTurn[]> {
  return invoke<ConversationTurn[]>("agent_get_conversation", { path });
}

/**
 * List all conversations (active + archived) for the history UI.
 *
 * Returns one `ConversationSummary` per transcript file, sorted newest-first.
 * Each row's `id` is the handle to pass to `agentGetConversationById`.
 *
 * Rust: agent_list_conversations(path: String) -> Result<Vec<ConversationSummary>, AppError>
 */
export async function agentListConversations(
  path: string,
): Promise<ConversationSummary[]> {
  return invoke<ConversationSummary[]>("agent_list_conversations", { path });
}

/**
 * Load a specific conversation by id (`"active"` or an archive stem).
 *
 * Used by the history viewer to open a past conversation read-only. Returns
 * an empty vec for an unknown id (e.g. an archive deleted out of band).
 *
 * Rust: agent_get_conversation_by_id(path: String, id: String) -> Result<Vec<ConversationTurn>, AppError>
 */
export async function agentGetConversationById(
  path: string,
  id: string,
): Promise<ConversationTurn[]> {
  return invoke<ConversationTurn[]>("agent_get_conversation_by_id", { path, id });
}

/**
 * Promote an archived conversation to active so the user can continue it.
 *
 * Archives the current active transcript aside (it survives in history) and
 * seeds a fresh active transcript with the named conversation's turns. Returns
 * the conversation's `session_id` (so the agent can `--resume` its context), or
 * `null` when the source has no session_id (empty / no assistant turns).
 *
 * Called by the frontend when the user sends a follow-up while viewing an
 * archived conversation — at that moment we make the archive "live" so the new
 * turn appends to it naturally.
 *
 * Rust: agent_promote_to_active(
 *   path: String, id: String
 * ) -> Result<Option<String>, AppError>
 */
export async function agentPromoteToActive(
  path: string,
  id: string,
): Promise<string | null> {
  return invoke<string | null>("agent_promote_to_active", { path, id });
}

/**
 * Resolve a pending manual-approval request (Allow / Deny).
 *
 * Called when the user clicks Allow or Deny on the approval card. Delivers the
 * verdict to the backend's parked read loop, which writes the `control_response`
 * and the agent turn resumes (or, on deny, recovers).
 *
 * Rust: agent_answer_permission(
 *   path: String, request_id: String, decision: ApprovalWire
 * ) -> Result<(), AppError>
 */
export async function agentAnswerPermission(
  path: string,
  requestId: string,
  decision: ApprovalDecision,
): Promise<void> {
  return invoke<void>("agent_answer_permission", {
    path,
    requestId,
    decision,
  });
}

/**
 * Resolve a pending `ExitPlanMode` request (Approve / Reject).
 *
 * Called when the user clicks Approve or Reject on the plan card. Delivers
 * the verdict to the backend's parked read loop, which writes the matching
 * `control_response`. On approve, the CLI reverts out of plan mode and the
 * agent starts executing; on reject, the model is expected to revise the
 * plan and call `ExitPlanMode` again.
 *
 * Rust: agent_answer_plan(
 *   path: String, request_id: String, decision: PlanApprovalWire
 * ) -> Result<(), AppError>
 */
export async function agentAnswerPlan(
  path: string,
  requestId: string,
  decision: PlanApprovalDecision,
): Promise<void> {
  return invoke<void>("agent_answer_plan", {
    path,
    requestId,
    decision,
  });
}

/**
 * Persist an "always allow" permission rule into `.claude/settings.local.json`.
 *
 * The "Always allow" button on the approval card: in addition to resolving the
 * current approval (done via `agentAnswerPermission`), the rule is written so
 * future calls of the same tool/command short-circuit via Claude Code's own
 * allow-list instead of prompting again. The rule string is built in the
 * frontend in the canonical Claude Code format (`Bash(cmd:*)`, `Read(*)`, …).
 *
 * Takes effect on the NEXT spawned session (settings are loaded at spawn); the
 * current approval still needs its normal verdict, which the frontend fires
 * alongside this call.
 *
 * Rust: agent_add_allow_rule(path: String, rule: String) -> Result<(), AppError>
 */
export async function agentAddAllowRule(path: string, rule: string): Promise<void> {
  return invoke<void>("agent_add_allow_rule", { path, rule });
}

/**
 * Gracefully interrupt the in-flight agent turn (Stop button).
 *
 * Ends the current turn gracefully — the live process keeps its conversation
 * context, so the next send resumes the same conversation (unlike
 * `agentResetSession`, which kills both). No-op when no turn is in flight, so
 * the Stop button stays responsive either way.
 *
 * Rust: agent_interrupt(path: String) -> Result<(), AppError>
 */
export async function agentInterrupt(path: string): Promise<void> {
  return invoke<void>("agent_interrupt", { path });
}

/**
 * Reset the project's agent session: drop the live process and archive the
 * transcript so the next Start is a fresh conversation.
 * Rust: agent_reset_session(path: String) -> Result<(), AppError>
 */
export async function agentResetSession(path: string): Promise<void> {
  return invoke<void>("agent_reset_session", { path });
}

/**
 * Report whether an agent turn is currently in flight for the project.
 *
 * Used by AgentPanel to reconcile `busy` state after the component unmounts
 * (user navigated away mid-turn) and remounts. The Tauri Channel the previous
 * mount subscribed to is gone, so streaming events from the still-running
 * backend can no longer reach the UI — this command lets a fresh mount detect
 * the in-flight turn, show an honest "Agent is working…" state, and poll the
 * transcript until the persisted assistant turn lands.
 * Rust: agent_is_busy(path: String) -> Result<bool, AppError>
 */
export async function agentIsBusy(path: string): Promise<boolean> {
  return invoke<boolean>("agent_is_busy", { path });
}

/**
 * Read the pending manual-approval payload for a project, if any.
 *
 * Does NOT consume the sender — only the payload. Used by AgentPanel to
 * re-render the Allow/Deny card after navigating away and back: the original
 * permission_request event arrived on a Tauri Channel whose subscriber
 * unmounted, so this is the only source of truth for the parked prompt.
 * Rust: agent_pending_permission(path: String) -> Result<Option<PendingPermissionInfo>, AppError>
 */
export async function agentPendingPermission(
  path: string,
): Promise<{ requestId: string; toolName: string; input: string } | null> {
  return invoke<{ requestId: string; toolName: string; input: string } | null>(
    "agent_pending_permission",
    { path },
  );
}

/**
 * Read the pending AskUserQuestion payload for a project, if any.
 *
 * Counterpart of `agentPendingPermission` for the question card. Does NOT
 * consume the sender.
 * Rust: agent_pending_question(path: String) -> Result<Option<PendingQuestionInfo>, AppError>
 */
export async function agentPendingQuestion(
  path: string,
): Promise<{ requestId: string; questions: AskUserQuestionSpec[] } | null> {
  return invoke<{ requestId: string; questions: AskUserQuestionSpec[] } | null>(
    "agent_pending_question",
    { path },
  );
}

/**
 * List every project with a pending `AskUserQuestion`, across the whole
 * registry. The cross-project aggregate of `agentPendingQuestion`.
 *
 * The frontend calls this on app launch, on window focus, and on manual
 * refresh to surface "stuck" prompts — ones parked while the user was on
 * another view or had the Mac locked, so the per-project question card never
 * rendered.
 *
 * Rust: list_pending_questions() -> Result<Vec<PendingQuestionEntry>, AppError>
 */
export async function listPendingQuestions(): Promise<PendingQuestionEntry[]> {
  return invoke<PendingQuestionEntry[]>("list_pending_questions");
}

/**
 * List every project with a pending manual-approval request, across the whole
 * registry. The cross-project aggregate of `agentPendingPermission`, and the
 * permission-side mirror of `listPendingQuestions`.
 *
 * The frontend calls this on app launch, on window focus, and on manual
 * refresh to surface "stuck" approvals — ones parked while the user was on
 * another view or had the Mac locked, so the per-project approval card never
 * rendered (and would otherwise auto-deny on the 10-min timeout).
 *
 * Rust: list_pending_permissions() -> Result<Vec<PendingPermissionEntry>, AppError>
 */
export async function listPendingPermissions(): Promise<PendingPermissionEntry[]> {
  return invoke<PendingPermissionEntry[]>("list_pending_permissions");
}

/**
 * Read the pending `ExitPlanMode` payload for a project, if any.
 *
 * Counterpart of `agentPendingPermission` for the plan-approval card. Does
 * NOT consume the sender.
 * Rust: agent_pending_plan(path: String) -> Result<Option<PendingPlanInfo>, AppError>
 */
export async function agentPendingPlan(
  path: string,
): Promise<{ requestId: string; plan: string } | null> {
  return invoke<{ requestId: string; plan: string } | null>("agent_pending_plan", { path });
}

/**
 * List every project with a pending `ExitPlanMode` request, across the whole
 * registry. The cross-project aggregate of `agentPendingPlan`, and the
 * plan-side mirror of `listPendingPermissions`.
 *
 * Rust: list_pending_plans() -> Result<Vec<PendingPlanEntry>, AppError>
 */
export async function listPendingPlans(): Promise<PendingPlanEntry[]> {
  return invoke<PendingPlanEntry[]>("list_pending_plans");
}

/**
 * List the skills installed for a project, for the composer's `/`-skill
 * discovery menu.
 *
 * Reads `<repo>/.claude/skills/<dir>/SKILL.md` (the files `copy_skills` writes
 * during project bootstrap) and parses each frontmatter for `name` (the
 * invocation token) and `description`. A project that hasn't been bootstrapped
 * yet — no `.claude/skills/` — returns an empty array, not an error; the menu
 * shows "no skills" in that case. Results are sorted by name.
 *
 * Rust: list_skills(path: String) -> Result<Vec<SkillEntry>, AppError>
 */
export async function listSkills(path: string): Promise<SkillEntry[]> {
  return invoke<SkillEntry[]>("list_skills", { path });
}
