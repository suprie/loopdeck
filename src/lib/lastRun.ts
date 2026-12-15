import { isRunnablePhase } from "./nightRun.ts";
import type { DeliveryRetryRecord, RunPhase, RunPhaseStatus, RunPlan, RunQueueStatus } from "../types";

const stoppedStatuses = new Set<RunPhaseStatus>(["parked", "failed", "interrupted", "killed"]);

export function isStoppedPhase(phase: Pick<RunPhase, "status">): boolean {
  return stoppedStatuses.has(phase.status);
}

export function isRecoveredPhase(phase: RunPhase): boolean {
  return phase.status === "queued" && Boolean(phase.resume_session_id);
}

export function canResumeRun(status: RunQueueStatus | null | undefined): boolean {
  return Boolean(status?.plan && !status.active
    && status.plan.phases.some(isRecoveredPhase)
    && !status.plan.phases.some(phase => isRunnablePhase(phase) && phase.interview_status === "pending"));
}

export function phaseLocation(plan: RunPlan, phase: RunPhase) {
  // Parallel phases have their own checkout. Older runs shared the plan checkout.
  return phase.worktree_path || phase.worktree_branch ? phase : plan.environment;
}

export function matchesRunDelivery(plan: RunPlan, record: DeliveryRetryRecord) {
  return plan.phases.some(phase => {
    const location = phaseLocation(plan, phase);
    return record.execution_ids.includes(phase.execution_id)
      && (location.worktree_branch ? location.worktree_branch === record.branch
        : Boolean(location.worktree_path && location.worktree_path === record.worktree));
  });
}
