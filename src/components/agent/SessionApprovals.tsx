import { create } from "zustand";
import { describeError } from "../../lib/describeError";
import * as api from "../../lib/tauri";
import { usePendingInteractions } from "../../store/pendingInteractions";
import type {
  ApprovalDecision,
  AskUserQuestionAnswers,
  PlanApprovalDecision,
} from "../../types";
import { PermissionApprovalCard, PlanApprovalCard } from "../detail/ApprovalCards";
import { AskUserQuestionCard } from "../detail/AskUserQuestionCard";
import { buildAllowRule } from "../detail/chatUtils";

type RequestKind = "questions" | "permissions" | "plans";
type RequestIdentity = { requestId: string; controlPath?: string };

const clearAction = {
  questions: "clearQuestion",
  permissions: "clearPermission",
  plans: "clearPlan",
} as const;

const useSubmitting = create<ReadonlySet<string>>(() => new Set());

export function useSessionApprovals(projectPath: string, onError: (message: string) => void) {
  const question = usePendingInteractions((state) => state.questions[projectPath] ?? null);
  const permission = usePendingInteractions((state) => state.permissions[projectPath] ?? null);
  const plan = usePendingInteractions((state) => state.plans[projectPath] ?? null);

  function requestKey(kind: RequestKind, request: RequestIdentity | null) {
    if (!request) return null;
    return JSON.stringify([kind, request.controlPath ?? projectPath, request.requestId]);
  }

  const questionKey = requestKey("questions", question);
  const permissionKey = requestKey("permissions", permission);
  const planKey = requestKey("plans", plan);
  const questionSubmitting = useSubmitting((keys) => questionKey !== null && keys.has(questionKey));
  const permissionSubmitting = useSubmitting((keys) => permissionKey !== null && keys.has(permissionKey));
  const planSubmitting = useSubmitting((keys) => planKey !== null && keys.has(planKey));

  async function resolve(
    kind: RequestKind,
    request: RequestIdentity,
    reply: (path: string, requestId: string) => Promise<void>,
  ) {
    const key = requestKey(kind, request);
    const state = usePendingInteractions.getState();
    if (!key || key !== requestKey(kind, state[kind][projectPath] ?? null)) return false;

    // Two session surfaces can be mounted for the same backend request.
    const submitting = useSubmitting.getState();
    if (submitting.has(key)) return false;
    useSubmitting.setState(new Set([...submitting, key]), true);
    try {
      await reply(request.controlPath ?? projectPath, request.requestId);
      const latest = usePendingInteractions.getState();
      if (requestKey(kind, latest[kind][projectPath] ?? null) === key) {
        latest[clearAction[kind]](projectPath);
      }
      return true;
    } catch (error) {
      onError(describeError(error));
      return false;
    } finally {
      const next = new Set(useSubmitting.getState());
      next.delete(key);
      useSubmitting.setState(next, true);
    }
  }

  async function answerQuestion(answers: AskUserQuestionAnswers) {
    if (question) {
      await resolve("questions", question, (path, id) => api.agentAnswerQuestion(path, id, answers));
    }
  }

  async function answerPermission(decision: ApprovalDecision) {
    if (permission) {
      await resolve("permissions", permission, (path, id) => api.agentAnswerPermission(path, id, decision));
    }
  }

  async function alwaysAllow() {
    if (!permission) return;
    const allowed = await resolve("permissions", permission, (path, id) =>
      api.agentAnswerPermission(path, id, { allow: true }),
    );
    if (!allowed) return;
    try {
      await api.agentAddAllowRule(projectPath, buildAllowRule(permission.toolName, permission.input));
    } catch (error) {
      onError(`Allowed this call, but couldn't save the "always allow" rule: ${describeError(error)}`);
    }
  }

  async function answerPlan(decision: PlanApprovalDecision) {
    if (plan) {
      await resolve("plans", plan, (path, id) => api.agentAnswerPlan(path, id, decision));
    }
  }

  return {
    question,
    permission,
    plan,
    hasPending: !!(question || permission || plan),
    questionKey,
    permissionKey,
    planKey,
    questionSubmitting,
    permissionSubmitting,
    planSubmitting,
    answerQuestion,
    answerPermission,
    alwaysAllow,
    answerPlan,
  };
}

export type SessionApprovalState = ReturnType<typeof useSessionApprovals>;

export function SessionApprovals({
  approvals,
  collapseQuestion = false,
  disabled = false,
}: {
  approvals: SessionApprovalState;
  collapseQuestion?: boolean;
  disabled?: boolean;
}) {
  if (!approvals.hasPending) return null;
  const { question, permission, plan } = approvals;
  const questionCard = question && (
    <AskUserQuestionCard
      key={approvals.questionKey}
      questions={question.questions}
      disabled={disabled || approvals.questionSubmitting}
      onSubmit={approvals.answerQuestion}
    />
  );

  return (
    <section aria-label="Agent requests" className="max-h-[45dvh] shrink-0 overflow-y-auto overscroll-contain">
      {question && collapseQuestion ? (
        <details key={approvals.questionKey} className="my-2 rounded-md border border-border px-3 py-2">
          <summary className="cursor-pointer truncate text-xs text-foreground">
            Answer agent {question.questions.length > 1 ? `questions (${question.questions.length})` : "question"}
            {question.questions[0]?.question && (
              <span className="text-muted-foreground"> — {question.questions[0].question}</span>
            )}
          </summary>
          {questionCard}
        </details>
      ) : questionCard}
      {permission && (
        <PermissionApprovalCard
          key={approvals.permissionKey}
          toolName={permission.toolName}
          input={permission.input}
          disabled={disabled || approvals.permissionSubmitting}
          onDecide={approvals.answerPermission}
          onAlwaysAllow={approvals.alwaysAllow}
        />
      )}
      {plan && (
        <PlanApprovalCard
          key={approvals.planKey}
          plan={plan.plan}
          disabled={disabled || approvals.planSubmitting}
          onDecide={approvals.answerPlan}
        />
      )}
    </section>
  );
}
