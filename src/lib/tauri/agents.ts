import { invoke, Channel } from "@tauri-apps/api/core";
import { createAgentRosterClient } from "../agentRosterClient";
import type {
  ExternalSession, ExternalSessionMessage, ExternalSessionTool,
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

export async function getAgentConfig(): Promise<AgentConfig | null> {
  return invoke<AgentConfig | null>("get_agent_config");
}

export async function setAgentConfig(config: AgentConfig): Promise<AgentConfig> {
  return invoke<AgentConfig>("set_agent_config", { agentConfig: config });
}

export async function clearAuthToken(): Promise<void> {
  return invoke<void>("clear_auth_token");
}


const agentRosterClient = createAgentRosterClient((command, args) =>
  invoke(command, args),
);

export async function listAgentConfigs(): Promise<NamedAgentConfig[]> {
  return agentRosterClient.list();
}

export async function createAgentConfig(
  config: NamedAgentConfigInput,
): Promise<NamedAgentConfig> {
  return agentRosterClient.create(config);
}

export async function updateAgentConfig(
  id: string,
  config: NamedAgentConfigInput,
): Promise<NamedAgentConfig> {
  return agentRosterClient.update(id, config);
}

export async function deleteAgentConfig(id: string): Promise<void> {
  return agentRosterClient.delete(id);
}

export async function updateAgentCharter(
  id: string,
  charter: RoleCharter,
): Promise<NamedAgentConfig> {
  return agentRosterClient.updateCharter(id, charter);
}

export async function getDefaultAgentConfig(): Promise<NamedAgentConfig | null> {
  return agentRosterClient.getDefault();
}

export async function setDefaultAgentConfig(id: string): Promise<NamedAgentConfig> {
  return agentRosterClient.setDefault(id);
}

export async function agentStartLoop(path: string): Promise<AgentResponse> {
  return invoke<AgentResponse>("agent_start_loop", { path });
}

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

export async function agentReadImageAttachment(
  path: string,
): Promise<Attachment> {
  return invoke<Attachment>("agent_read_image_attachment", { path });
}

export async function agentStartLoopStreaming(
  path: string,
  onEvent: Channel<ClaudeEvent>,
): Promise<void> {
  return invoke<void>("agent_start_loop_streaming", { path, onEvent });
}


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

export async function agentGetMultiAgentRun(
  path: string,
  runId: string,
): Promise<MultiAgentRun> {
  return invoke<MultiAgentRun>("agent_get_multi_agent_run", { path, runId });
}

export async function agentListMultiAgentRuns(path: string): Promise<MultiAgentRun[]> {
  return invoke<MultiAgentRun[]>("agent_list_multi_agent_runs", { path });
}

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

export async function agentAnswerQuestion(
  path: string,
  requestId: string,
  answers: AskUserQuestionAnswers,
): Promise<void> {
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

export async function agentGetConversation(path: string): Promise<ConversationTurn[]> {
  return invoke<ConversationTurn[]>("agent_get_conversation", { path });
}

export async function agentListConversations(
  path: string,
): Promise<ConversationSummary[]> {
  return invoke<ConversationSummary[]>("agent_list_conversations", { path });
}

export async function agentGetConversationById(
  path: string,
  id: string,
): Promise<ConversationTurn[]> {
  return invoke<ConversationTurn[]>("agent_get_conversation_by_id", { path, id });
}

export async function agentPromoteToActive(
  path: string,
  id: string,
): Promise<string | null> {
  return invoke<string | null>("agent_promote_to_active", { path, id });
}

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

export async function agentAddAllowRule(path: string, rule: string): Promise<void> {
  return invoke<void>("agent_add_allow_rule", { path, rule });
}

export async function agentInterrupt(path: string): Promise<void> {
  return invoke<void>("agent_interrupt", { path });
}

export async function agentResetSession(path: string): Promise<void> {
  return invoke<void>("agent_reset_session", { path });
}

export async function agentIsBusy(path: string): Promise<boolean> {
  return invoke<boolean>("agent_is_busy", { path });
}

export async function agentPendingPermission(
  path: string,
): Promise<{ requestId: string; toolName: string; input: string } | null> {
  return invoke<{ requestId: string; toolName: string; input: string } | null>(
    "agent_pending_permission",
    { path },
  );
}

export async function agentPendingQuestion(
  path: string,
): Promise<{ requestId: string; questions: AskUserQuestionSpec[] } | null> {
  return invoke<{ requestId: string; questions: AskUserQuestionSpec[] } | null>(
    "agent_pending_question",
    { path },
  );
}

export async function listPendingQuestions(): Promise<PendingQuestionEntry[]> {
  return invoke<PendingQuestionEntry[]>("list_pending_questions");
}

export async function listPendingPermissions(): Promise<PendingPermissionEntry[]> {
  return invoke<PendingPermissionEntry[]>("list_pending_permissions");
}

export async function agentPendingPlan(
  path: string,
): Promise<{ requestId: string; plan: string } | null> {
  return invoke<{ requestId: string; plan: string } | null>("agent_pending_plan", { path });
}

export async function listPendingPlans(): Promise<PendingPlanEntry[]> {
  return invoke<PendingPlanEntry[]>("list_pending_plans");
}

export async function listSkills(path: string): Promise<SkillEntry[]> {
  return invoke<SkillEntry[]>("list_skills", { path });
}

export function listExternalSessions(projectPath: string): Promise<ExternalSession[]> {
  return invoke("list_external_sessions", { projectPath });
}

export function readExternalSession(
  projectPath: string,
  tool: ExternalSessionTool,
  sessionId: string,
): Promise<ExternalSessionMessage[]> {
  return invoke("read_external_session", { projectPath, tool, sessionId });
}
