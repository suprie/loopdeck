import type {
  ApprovalDecision,
  AskUserQuestionAnswers,
  AskUserQuestionSpec,
  PlanApprovalDecision,
} from "../../types";
import { PermissionApprovalCard, PlanApprovalCard } from "./ApprovalCards";
import { AskUserQuestionCard } from "./AskUserQuestionCard";

export interface PendingInteractionCardsProps {
  /**
   * A pending `AskUserQuestion` from the agent — when non-null, the question
   * card is rendered above the composer and the composer is disabled (the
   * agent is parked waiting for the answer, not for free-form input).
   */
  pendingQuestion?: AskUserQuestionSpec[] | null;
  /**
   * Called when the user submits the question card. The parent forwards the
   * answers to the backend, which un-parks the agent turn.
   */
  onAnswerQuestion?: (answers: AskUserQuestionAnswers) => void;
  /**
   * A pending manual-approval request from the agent — when non-null, the
   * approval card is rendered above the composer and the composer is
   * disabled. The agent turn is parked until the user picks Allow or Deny.
   */
  pendingPermission?: { toolName: string; input: string } | null;
  /**
   * Called when the user clicks Allow / Deny on the approval card. The parent
   * forwards the verdict to the backend, which writes the control_response
   * and resumes (or recovers from) the turn.
   */
  onAnswerPermission?: (decision: ApprovalDecision) => void;
  /**
   * "Always allow" callback — fires when the user clicks the Always-allow
   * button. The parent resolves the current approval (same as a plain Allow)
   * AND persists a permission rule (built from `toolName`/`input` via
   * `buildAllowRule`) so future calls of the same tool/command don't prompt
   * again. Optional — when omitted, the button is hidden.
   */
  onAlwaysAllow?: (toolName: string, input: string) => void;
  /**
   * A pending `ExitPlanMode` request from the agent — when non-null, the
   * plan-approval card is rendered above the composer (same pinned strip as
   * the question/permission cards) and the composer is disabled. The agent
   * turn is parked until the user Approves or Rejects the plan.
   */
  pendingPlan?: { plan: string } | null;
  /**
   * Called when the user clicks Approve / Reject on the plan card. The parent
   * forwards the verdict to the backend, which writes the control_response —
   * approve lets the agent start executing, reject (with optional feedback)
   * keeps it in plan mode to revise.
   */
  onAnswerPlan?: (decision: PlanApprovalDecision) => void;
}

export function PendingInteractionCards({
  pendingQuestion,
  onAnswerQuestion,
  pendingPermission,
  onAnswerPermission,
  onAlwaysAllow,
  pendingPlan,
  onAnswerPlan,
  disabled,
}: PendingInteractionCardsProps & { disabled: boolean }) {
  // Keep parked decisions outside the transcript scroller and above the composer.
  return (
    <div className="shrink-0 pt-2">
      {!!pendingQuestion?.length && onAnswerQuestion && (
        <div className="max-h-[45vh] overflow-y-auto">
          <AskUserQuestionCard
            questions={pendingQuestion}
            disabled={disabled}
            onSubmit={onAnswerQuestion}
          />
        </div>
      )}
      {pendingPermission && onAnswerPermission && (
        <PermissionApprovalCard
          toolName={pendingPermission.toolName}
          input={pendingPermission.input}
          disabled={disabled}
          onDecide={onAnswerPermission}
          onAlwaysAllow={
            onAlwaysAllow
              ? () =>
                  onAlwaysAllow(
                    pendingPermission.toolName,
                    pendingPermission.input,
                  )
              : undefined
          }
        />
      )}
      {pendingPlan && onAnswerPlan && (
        <PlanApprovalCard
          plan={pendingPlan.plan}
          disabled={disabled}
          onDecide={onAnswerPlan}
        />
      )}
    </div>
  );
}
