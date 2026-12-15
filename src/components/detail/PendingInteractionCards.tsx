import type {
  ApprovalDecision,
  AskUserQuestionAnswers,
  AskUserQuestionSpec,
  PlanApprovalDecision,
} from "../../types";
import { PermissionApprovalCard, PlanApprovalCard } from "./ApprovalCards";
import { AskUserQuestionCard } from "./AskUserQuestionCard";

export interface PendingInteractionCardsProps {
  pendingQuestion?: AskUserQuestionSpec[] | null;
  onAnswerQuestion?: (answers: AskUserQuestionAnswers) => void;
  pendingPermission?: { toolName: string; input: string } | null;
  onAnswerPermission?: (decision: ApprovalDecision) => void;
  onAlwaysAllow?: (toolName: string, input: string) => void;
  pendingPlan?: { plan: string } | null;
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
