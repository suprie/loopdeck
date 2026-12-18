import { useEffect, useState } from "react";
import { ArrowRight, Play } from "lucide-react";
import { STATUS_LABEL } from "../../lib/nightRun";
import { canResumeRun, isRecoveredPhase, phaseLocation, matchesRunDelivery } from "../../lib/lastRun";
import { startQueuedRun } from "../../lib/runQueueActions";
import { getRunFailure } from "../../lib/runFailure";
import { useStreamingState } from "../../store/streamingState";
import { relativeTime } from "../../lib/time";
import * as api from "../../lib/tauri";
import type { DeliveryReportResponse, DetailTab, RunPhase, RunQueueStatus, RunRecoveryReview } from "../../types";

import { RunFailureGuidance } from "./RunFailureGuidance";
import { RunWorktreeChanges } from "./RunWorktreeChanges";

const buttonClass = "rounded-md border border-border px-3 py-1.5 text-xs font-medium hover:bg-accent disabled:opacity-50";

export function LastRunCard({ projectPath, status, failed, onNavigate, onReconciled, onOpenSettings }: {
  projectPath: string;
  status?: RunQueueStatus | null;
  failed: boolean;
  onNavigate: (tab: DetailTab) => void;
  onReconciled: () => void;
  onOpenSettings: () => void;
}) {
  const plan = status?.plan;
  const planId = plan?.id;
  const [review, setReview] = useState<RunRecoveryReview | null>(null);
  const [reviewFailed, setReviewFailed] = useState(false);
  const [recovered, setRecovered] = useState(false);
  const [reviewRevision, refreshReview] = useState(0);
  const [delivery, setDelivery] = useState<DeliveryReportResponse | null>(null);
  const [deliveryFailed, setDeliveryFailed] = useState(false);
  const [revision, setRevision] = useState(0);
  const [busy, setBusy] = useState(false);
  const [retryingPhase, setRetryingPhase] = useState<string | null>(null);
  const automaticRetry = useStreamingState(state => state.byPath[projectPath]?.retrying);
  const [resuming, setResuming] = useState(false);
  const [feedback, setFeedback] = useState("");
  const phases = plan?.phases ?? [];
  const phaseStates = phases.map(p => p.status).join(",");
  useEffect(() => {
    let disposed = false;
    setDelivery(null);
    setDeliveryFailed(false);
    if (plan && !status?.active) {
      api.getDeliveryReport(projectPath).then(report => {
        if (!disposed) setDelivery(report);
      }).catch(() => { if (!disposed) setDeliveryFailed(true); });
    }
    return () => { disposed = true; };
  }, [projectPath, plan?.id, status?.active, phaseStates, revision]);

  useEffect(() => {
    if (!planId || status?.active) return;
    let disposed = false;
    setReview(null);
    setReviewFailed(false);
    api.inspectRunRecovery(projectPath, planId).then(result => {
      if (disposed) return;
      setReview(result);
      if (result.recovered) {
        setRecovered(true);
        setRevision(value => value + 1);
        onReconciled();
      }
    }).catch(() => {
      if (!disposed) setReviewFailed(true);
    });
    return () => { disposed = true; };
  }, [projectPath, planId, status?.active, reviewRevision, onReconciled]);

  const retryDelivery = async (branch: string) => {
    setBusy(true);
    try {
      const outcome = await api.retryDelivery(projectPath, branch);
      if (outcome.kind === "still_blocked") setFeedback(outcome.reason);
      else if (outcome.kind === "delivery_completed") setFeedback(`Draft PR ready · ${outcome.pr_url}`);
      else setFeedback("Work requeued. Open the run queue to continue.");
      setRevision(value => value + 1);
      refreshReview(value => value + 1);
    } catch (err) {
      setFeedback(err instanceof Error ? err.message : (err as { message?: string })?.message ?? String(err));
    } finally {
      setBusy(false);
    }
  };

  const readyToResume = canResumeRun(status);
  const checkingDelivery = plan?.consent.draft_pr_authorized && !status?.active && !review && !reviewFailed;
  const resumeRun = async () => {
    setResuming(true);
    setFeedback("");
    try {
      const latest = await api.getRunStatus(projectPath);
      if (latest.plan?.id !== plan?.id || !canResumeRun(latest)) {
        setFeedback("This run is no longer ready to resume. Check the run queue for its current status.");
        return;
      }
      await startQueuedRun(projectPath);
      setFeedback("Run resumed.");
    } catch (error) {
      const message = (error as { message?: string })?.message ?? String(error);
      setFeedback(`Couldn’t resume run. ${message}`);
    } finally {
      setResuming(false);
    }
  };

  const retries = plan ? delivery?.retries.filter(({record}) => matchesRunDelivery(plan, record)) ?? [] : [];
  const actionsBusy = status?.active || busy || failed || resuming || checkingDelivery || retryingPhase !== null;
  const retryPhase = async (phase: RunPhase) => {
    setRetryingPhase(phase.execution_id);
    setFeedback("");
    let requeued = false;
    try {
      const latest = await api.getRunStatus(projectPath);
      const current = latest.plan?.phases.find(candidate => candidate.execution_id === phase.execution_id);
      if (!current || latest.active || latest.plan?.id !== planId
        || current.attempt !== phase.attempt || current.status !== phase.status
        || current.park_payload !== phase.park_payload) {
        setFeedback("The phase changed. Check the current run before retrying.");
        return;
      }
      await api.requeueRunPhase(projectPath, phase.execution_id);
      requeued = true;
      await startQueuedRun(projectPath);
      setFeedback("Phase retry started.");
    } catch (error) {
      const detail = (error as { message?: string })?.message ?? String(error);
      setFeedback(requeued
        ? `Phase queued. Open the run queue to continue. ${detail}`
        : `Couldn’t retry the phase. ${detail}`);
    } finally {
      onReconciled();
      setRetryingPhase(null);
    }
  };
  const stopped = phases.some(p => ["parked", "failed", "killed", "interrupted"].includes(p.status));
  const needsLink = phases.some(p => p.status === "delivered");
  const completed = phases.filter(p => p.status === "completed").length;
  let outcome = "Queued";
  if (status?.active) outcome = "In progress";
  else if (readyToResume) outcome = "Ready to resume";
  else if (stopped) outcome = "Needs attention";
  else if (needsLink) outcome = "Ready to link";
  else if (phases.length && completed === phases.length) outcome = "Completed";
  else if (phases.some(p => p.status === "waiting")) outcome = "Waiting on a dependency";

  return (
    <section aria-label="Last run" className="mb-4 space-y-3 rounded-xl border border-border bg-card p-5 text-sm">
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <h3 className="font-semibold">Last run</h3>
        {plan && <time dateTime={plan.created} title={plan.created} className="text-xs text-muted-foreground">Created {relativeTime(plan.created)}</time>}
      </div>
      {failed && <p role="status">Couldn’t refresh run status. Retrying…</p>}
      {!plan && !failed && <p className="text-muted-foreground">{status ? "No run recorded yet." : "Loading last run…"}</p>}
      {plan && <>
        <p>{outcome} · {completed} of {phases.length} phases completed</p>
        {status?.active && automaticRetry && (
          <p role="status">The provider is busy. Retrying automatically ({automaticRetry.attempt} of {automaticRetry.maxAttempts}).</p>
        )}
        {recovered && <p role="status">Finished delivery found. Run records updated.</p>}
        {readyToResume && <p className="text-xs text-muted-foreground">The app stopped during this run. Resume to continue in the saved session and worktree.</p>}
        <ul className="divide-y divide-border">
          {phases.map(phase => {
            const location = phaseLocation(plan, phase);
            const loop = delivery?.loops.find(row => row.loop_id === phase.execution_id);
            const links = loop?.links?.branch && loop.links.branch === location.worktree_branch ? loop.links : null;
            const draftUrl = phase.status === "completed" || phase.status === "delivered"
              ? phase.park_payload?.match(/^draft PR: (https:\/\/[^\s]+)/)?.[1]
              : undefined;
            const prUrl = links?.pr_url ?? draftUrl;
            const failure = getRunFailure(phase);
            const hasDeliveryRetry = retries.some(({ record }) => record.execution_ids.includes(phase.execution_id));
            const title = phase.quick_task_prompt ? "Quick task" : loop?.title || phase.execution_id;
            return <li key={phase.execution_id} className="space-y-1 py-2 text-xs">
              <p className="break-words font-medium">{title} · {!status?.active && isRecoveredPhase(phase) ? "interrupted" : STATUS_LABEL[phase.status]}</p>
              {phase.quick_task_prompt && (
                <p className="line-clamp-2 whitespace-pre-line text-muted-foreground [overflow-wrap:anywhere]">
                  {phase.quick_task_prompt}
                </p>
              )}
              {failure && (
                <RunFailureGuidance
                  failure={failure}
                  reason={phase.park_payload}
                  hasDeliveryRetry={hasDeliveryRetry}
                  retrying={retryingPhase === phase.execution_id}
                  disabled={actionsBusy || Boolean(plan.consent.draft_pr_authorized && !delivery)}
                  onRetry={() => void retryPhase(phase)}
                  onOpenSettings={onOpenSettings}
                  onReview={onNavigate}
                />
              )}
              {links?.commit && <p>Recorded commit · <code className="select-all">{links.commit.slice(0, 12)}</code></p>}
              {prUrl && /^https?:\/\//i.test(prUrl) && <a href={prUrl} target="_blank" rel="noopener noreferrer" className="text-primary underline">Open pull request</a>}
              {location.worktree_branch && <p>Recorded branch · <code className="select-all break-all">{location.worktree_branch}</code></p>}
              {location.worktree_path && <p>Recorded worktree · <code className="select-all break-all">{location.worktree_path}</code></p>}
              {!location.worktree_branch && !location.worktree_path && <p className="text-muted-foreground">No work location recorded.</p>}
            </li>;
          })}
        </ul>
        {!status?.active && planId && (
          <div className="space-y-2 border-t border-border pt-3 text-xs">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h4 className="font-semibold">Worktree changes</h4>
              {(review || reviewFailed) && (
                <button type="button" className={buttonClass} onClick={() => refreshReview(value => value + 1)}>Refresh changes</button>
              )}
            </div>
            {reviewFailed && <p role="status">Couldn’t check the recorded worktrees.</p>}
            {!review && !reviewFailed && <p role="status" className="text-muted-foreground">Checking the recorded worktrees…</p>}
            {review?.reconciliation_error && <p role="status">Couldn’t finish updating run records. {review.reconciliation_error}</p>}
            {review?.worktrees.length === 0 && <p>No worktree recorded for this run.</p>}
            {review?.worktrees.map(worktree => (
              <div key={worktree.path} className="space-y-2 rounded-md border border-border p-3">
                <p className="break-all font-medium">{worktree.state === "available" && worktree.branch ? worktree.branch : worktree.path}</p>
                {worktree.state === "available" && <code className="block select-all break-all text-muted-foreground">{worktree.path}</code>}
                <RunWorktreeChanges projectPath={projectPath} planId={planId} review={worktree} />
              </div>
            ))}
          </div>
        )}
        {!status?.active && retries.map(({record, next_action}) => <div key={record.branch} className="space-y-2 text-xs">
          <p className="break-words">{record.branch} · {record.reason}</p>
          <p>{next_action}</p>
          <button type="button" className={buttonClass} disabled={actionsBusy} onClick={() => void retryDelivery(record.branch)}>
            {record.stage === "pushed" ? "Retry opening PR" : "Retry delivery"}
          </button>
        </div>)}
        {deliveryFailed && <p className="text-xs text-muted-foreground">Delivery details are unavailable. Open the delivery report to check again.</p>}
        {feedback && <p role="status" className="break-words text-xs">{feedback}</p>}
        <div className="flex flex-wrap gap-2">
          {readyToResume && (
            <button
              type="button"
              className="inline-flex items-center gap-1.5 rounded-md bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50"
              disabled={actionsBusy}
              onClick={() => void resumeRun()}
            >
              <Play aria-hidden className="size-3" />
              {resuming ? "Resuming…" : "Resume"}
            </button>
          )}
          <button type="button" className={buttonClass} onClick={() => onNavigate(status?.active ? "agent" : "epics")}>
            {status?.active ? "View worker activity" : needsLink ? "Link delivered work in run queue" : stopped ? "Review recovery options in run queue" : "View run queue"}
            <ArrowRight aria-hidden className="ml-1 inline size-3" />
          </button>
          {!status?.active && <button type="button" className={buttonClass} onClick={() => onNavigate("loops")}>View delivery report</button>}
        </div>
      </>}
    </section>
  );
}
