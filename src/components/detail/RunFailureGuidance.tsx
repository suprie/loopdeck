import type { RunFailure } from "../../lib/runFailure";

const guidance = {
  overload: ["Provider overloaded", "Retry this phase when the provider is available."],
  rate_limit: ["Provider rate limit reached", "Wait for your provider’s limit to reset, then retry this phase."],
  auth: ["Sign-in required", "Sign in to the agent’s CLI or update its credentials in Agent Settings."],
  interrupted: ["Run interrupted", "Review the saved worktree and open the run queue to continue the unfinished phase."],
  dependency: ["Waiting on an earlier phase", "Resolve the earlier phase in the run queue, then continue this work."],
  question: ["The agent needs an answer", "Open the run queue to answer the agent’s question."],
  delivery: ["Delivery needs attention", "Review the worktree and delivery report for the next step."],
  unknown: ["Phase stopped", "Review the recorded error and the recovery options in the run queue."],
} satisfies Record<RunFailure["kind"], [string, string]>;

export function RunFailureGuidance({
  failure,
  reason,
  hasDeliveryRetry,
  retrying,
  disabled,
  onRetry,
  onOpenSettings,
  onReview,
}: {
  failure: RunFailure;
  reason?: string;
  hasDeliveryRetry: boolean;
  retrying: boolean;
  disabled: boolean;
  onRetry: () => void;
  onOpenSettings: () => void;
  onReview: (view: "runs-live" | "runs-report") => void;
}) {
  const [heading, detail] = guidance[hasDeliveryRetry ? "delivery" : failure.kind];
  const canRetryPhase = !hasDeliveryRetry
    && ["overload", "rate_limit", "auth"].includes(failure.kind);
  const reviewLabel = hasDeliveryRetry || canRetryPhase ? null
    : failure.kind === "question" ? "Answer in run queue"
      : failure.kind === "delivery" ? "Review delivery"
        : "Open run queue";
  return (
    <div className="space-y-2 rounded-md border border-border bg-background/50 p-3">
      <p className="font-semibold">{heading}</p>
      <p className="text-muted-foreground">
        {hasDeliveryRetry ? "Use the delivery action below to continue from the saved Git state." : detail}
      </p>
      {!hasDeliveryRetry && failure.kind === "auth" && failure.cliHint && (
        <p className="text-muted-foreground">{failure.cliHint}</p>
      )}
      {(canRetryPhase || reviewLabel) && (
        <div className="flex flex-wrap gap-2">
          {!hasDeliveryRetry && failure.kind === "auth" && (
            <button type="button" onClick={onOpenSettings} className="rounded-md border border-border px-2 py-1 hover:bg-accent">
              Open Agent Settings
            </button>
          )}
          {reviewLabel && (
            <button type="button" className="rounded-md border border-border px-2 py-1 hover:bg-accent" onClick={() => onReview(failure.kind === "delivery" ? "runs-report" : "runs-live")}>
              {reviewLabel}
            </button>
          )}
          {canRetryPhase && (
            <button type="button" onClick={onRetry} disabled={disabled} className="rounded-md border border-border px-2 py-1 hover:bg-accent disabled:opacity-50">
              {retrying ? "Retrying phase…" : failure.kind === "auth" ? "Retry after signing in" : "Retry phase"}
            </button>
          )}
        </div>
      )}
      {reason && failure.kind !== "question" && (
        <details>
          <summary className="cursor-pointer text-muted-foreground">Error details</summary>
          <p className="mt-1 max-h-24 overflow-auto whitespace-pre-wrap break-words">{reason}</p>
        </details>
      )}
    </div>
  );
}
