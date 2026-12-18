import { useState } from "react";
import { Activity, AlertTriangle, Loader2, Play, RotateCcw, Square as StopIcon, Zap } from "lucide-react";
import { toast } from "sonner";
import type { AppError, AskUserQuestionAnswers, RunPhase, RunPlan, RunQueueStatus, RunsSection } from "../../types";
import * as api from "../../lib/tauri";
import { morningReportReady } from "../../lib/rail";
import {
  budgetGauges,
  formatDuration,
  formatTokens,
  gaugePercent,
  isRunnablePhase,
  STATUS_COLOR,
  STATUS_LABEL,
} from "../../lib/nightRun";
import { startQueuedRun } from "../../lib/runQueueActions";
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent,
  AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from "../ui/alert-dialog";
import { Button } from "../ui/button";
import { MorningReportTab } from "./MorningReportTab";
import { ParkedQuestionInbox } from "./ParkedQuestionInbox";
import { PhaseExecutionFeed } from "./PhaseExecutionFeed";
import { RunBudgetEditor } from "./RunBudgetEditor";

interface RunQueuePanelProps {
  projectPath: string;
  section: RunsSection;
  status?: RunQueueStatus | null;
  statusFailed: boolean;
  idToTitle: Record<string, string>;
  onRefresh: () => void;
  onOpenWorker: () => void;
  onReview: () => void;
  onSectionChange: (section: RunsSection) => void;
}

export function RunQueuePanel({
  projectPath,
  section,
  status,
  statusFailed,
  idToTitle: epicTitles,
  onRefresh,
  onOpenWorker,
  onReview,
  onSectionChange,
}: RunQueuePanelProps) {
  const plan = status?.plan;
  const quickTask = plan?.phases.find(phase => phase.quick_task_prompt);
  const idToTitle = quickTask ? { ...epicTitles, [quickTask.execution_id]: "Quick task" } : epicTitles;
  const [starting, setStarting] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [interviewingId, setInterviewingId] = useState<string | null>(null);
  const [batchInterviewing, setBatchInterviewing] = useState(false);
  const [skippingId, setSkippingId] = useState<string | null>(null);
  const [retryingId, setRetryingId] = useState<string | null>(null);
  const [retryingAll, setRetryingAll] = useState(false);
  const [answeringId, setAnsweringId] = useState<string | null>(null);
  const [relinkingId, setRelinkingId] = useState<string | null>(null);
  const [replacementIds, setReplacementIds] = useState<Record<string, string>>({});
  const [feedSelection, setFeedSelection] = useState<{ runId: string; executionId: string } | null>(null);
  const [recoveryPrompt, setRecoveryPrompt] = useState<{
    runId: string;
    executionId: string;
    attempt: number;
    availability: "savedFiles" | "missing" | "wrongBranch";
    isArtifact: boolean;
  } | null>(null);

  const handleStartRun = async () => {
    setStarting(true);
    try {
      await startQueuedRun(projectPath, plan?.id);
      toast.success("Overnight run started");
      onRefresh();
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Failed to start run", { description: appErr.message ?? String(err) });
    } finally {
      setStarting(false);
    }
  };

  const queuePhaseRetry = async (runId: string, executionId: string, freshRecoveryAttempt?: number) => {
    setRetryingId(executionId);
    try {
      await api.requeueRunPhase(projectPath, executionId, runId, freshRecoveryAttempt);
      await startQueuedRun(projectPath, runId);
      toast.success("Phase retry queued");
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Failed to retry phase", { description: appErr.message ?? String(err) });
    } finally {
      onRefresh();
      setRetryingId(null);
    }
  };

  const handleRetry = async (executionId: string) => {
    const phase = plan?.phases.find((item) => item.execution_id === executionId);
    if (!plan || !phase) return;
    const runId = plan.id;
    setFeedSelection({ runId, executionId });
    setRetryingId(executionId);
    try {
      const availability = await api.getPhaseRecovery(projectPath, runId, executionId);
      if (availability === "resume" || availability === "start") {
        await queuePhaseRetry(runId, executionId);
      } else {
        setRecoveryPrompt({
          runId,
          executionId,
          attempt: phase.attempt,
          availability,
          isArtifact: (phase.phase_kind ?? "code-branch") !== "code-branch",
        });
      }
    } catch (err) {
      toast.error("Couldn’t check phase recovery", { description: (err as AppError).message ?? String(err) });
    } finally {
      setRetryingId(null);
    }
  };

  const handleRetryFailed = async () => {
    setRetryingAll(true);
    try {
      await api.requeueFailedRunPhases(projectPath);
      await startQueuedRun(projectPath, plan?.id);
      toast.success("Unfinished phases queued");
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Failed to retry phases", { description: appErr.message ?? String(err) });
    } finally {
      onRefresh();
      setRetryingAll(false);
    }
  };

  const handleRelink = async (executionId: string) => {
    const replacementId = replacementIds[executionId];
    if (!replacementId) {
      toast.error("Choose the PRD item that this delivered work belongs to");
      return;
    }
    setRelinkingId(executionId);
    try {
      await api.relinkDeliveredPhase(projectPath, executionId, replacementId);
      setReplacementIds((previous) => {
        const next = { ...previous };
        delete next[executionId];
        return next;
      });
      toast.success("Delivered work linked to the PRD");
      onRefresh();
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Failed to relink delivered work", {
        description: appErr.message ?? String(err),
      });
    } finally {
      setRelinkingId(null);
    }
  };

  const handleAnswerParked = async (executionId: string, answers: AskUserQuestionAnswers) => {
    setAnsweringId(executionId);
    let saved = false;
    try {
      await api.answerParkedQuestion(projectPath, executionId, answers);
      saved = true;
      if (!isRunning) await startQueuedRun(projectPath, plan?.id);
      toast.success("Answers saved. Phase requeued.");
    } catch (err) {
      const appErr = err as AppError;
      toast.error(saved ? "Answers saved. Open the queue to start the phase." : "Failed to answer parked question", {
        description: appErr.message ?? String(err),
      });
    } finally {
      onRefresh();
      setAnsweringId(null);
    }
  };

  const handleCancel = async () => {
    setCancelling(true);
    try {
      await api.cancelRun(projectPath);
      toast.success("Cancel requested");
      onRefresh();
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Failed to cancel run", { description: appErr.message ?? String(err) });
    } finally {
      setCancelling(false);
    }
  };

  const handleAnswer = async (executionId: string) => {
    setInterviewingId(executionId);
    try {
      await api.runPhaseInterview(projectPath, executionId);
      onRefresh();
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Interview turn failed", { description: appErr.message ?? String(err) });
    } finally {
      setInterviewingId(null);
    }
  };

  const handleAnswerAll = async () => {
    const pendingIds = plan?.phases
      .filter((phase) => isRunnablePhase(phase) && phase.interview_status === "pending")
      .map((phase) => phase.execution_id) ?? [];
    if (pendingIds.length < 2) return;

    setBatchInterviewing(true);
    toast.info("Combined interview started", {
      description: "Answer every question together in the shared card.",
    });
    try {
      await api.runBatchPhaseInterviews(projectPath, pendingIds);
      onRefresh();
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Combined interview failed", { description: appErr.message ?? String(err) });
    } finally {
      setBatchInterviewing(false);
    }
  };

  const handleSkip = async (executionId: string) => {
    setSkippingId(executionId);
    try {
      await api.skipPhaseInterview(projectPath, executionId);
      onRefresh();
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Failed to skip interview", { description: appErr.message ?? String(err) });
    } finally {
      setSkippingId(null);
    }
  };

  const isRunning = status?.active ?? false;
  const mutationDisabled = statusFailed || starting || cancelling || interviewingId !== null ||
    batchInterviewing || skippingId !== null || retryingId !== null || retryingAll || answeringId !== null ||
    relinkingId !== null || recoveryPrompt !== null;
  const reportReady = morningReportReady(status ?? undefined);
  const feedPhase = plan?.phases.find((phase) => (
    feedSelection?.runId === plan.id && feedSelection.executionId === phase.execution_id
  )) ?? plan?.phases.find((phase) => phase.status === "running")
    ?? plan?.phases.find((phase) => phase.attempt > 0 && ["failed", "parked", "interrupted", "killed"].includes(phase.status));
  const retryableCount =
    plan?.phases.filter((p) =>
      ["parked", "failed", "interrupted", "killed"].includes(p.status),
    ).length ?? 0;
  const hasQueuedPhase = plan?.phases.some(isRunnablePhase) ?? false;
  const pendingInterviewCount =
    plan?.phases.filter((p) => isRunnablePhase(p) && p.interview_status === "pending").length ?? 0;
  const hasPendingInterview = pendingInterviewCount > 0;
  const runState = isRunning
    ? "Running"
    : hasPendingInterview ? "Pre-flight answers needed"
      : hasQueuedPhase ? "Ready to start"
        : retryableCount > 0 ? "Needs attention"
          : "Finished";
  const canStart = !isRunning && hasQueuedPhase && !hasPendingInterview;
  const startDisabledReason = hasPendingInterview
    ? "Answer or skip each pre-flight interview before starting"
    : hasQueuedPhase ? undefined : "No queued phases to start";

  if (section === "plan") return null;

  const parkedQuestions = plan && (
    <ParkedQuestionInbox
      key={plan.id}
      plan={plan}
      idToTitle={idToTitle}
      retryingId={retryingId}
      answeringId={answeringId}
      busy={mutationDisabled}
      running={isRunning}
      onRetry={handleRetry}
      onAnswer={handleAnswerParked}
    />
  );

  return (
    <>
      {statusFailed && (
        <div role="alert" className="mb-3 flex flex-wrap items-center gap-2 text-xs">
          <p>Could not refresh run status.</p>
          <Button type="button" size="sm" variant="outline" onClick={onRefresh}>Retry</Button>
        </div>
      )}
      {!status && !statusFailed && <p role="status" className="text-sm text-muted-foreground">Loading run status…</p>}
      {status && !plan && (
        <div className="flex flex-wrap items-center gap-2 text-sm">
          <p>{section === "live" ? "No run is queued." : "No morning report is available."}</p>
          <Button type="button" size="sm" variant="outline" onClick={() => onSectionChange("plan")}>
            Plan a run
          </Button>
        </div>
      )}
      {section === "live" && plan && (
        <div className="mb-4 rounded-lg border border-border bg-card p-3">
          <div className="mb-3 flex flex-wrap items-center justify-between gap-3">
            <div>
              <h2 className="text-sm font-semibold text-foreground">{quickTask ? "Quick task" : "Run queue"}</h2>
              {quickTask && (
                <p className="mt-2 line-clamp-2 whitespace-pre-line text-xs [overflow-wrap:anywhere]">
                  {quickTask.quick_task_prompt}
                </p>
              )}
              <span className="text-[10px] text-muted-foreground">
                {plan.phases.length} phase{plan.phases.length !== 1 ? "s" : ""} ·{" "}
                {plan.stall_policy === "halt" ? "halt on stall" : "continue independent"}
                {plan.environment.worktree_kept && (plan.environment.worktree_path || plan.phases.some((phase) => phase.worktree_path))
                  ? " · worktree kept for review" : ""}
              </span>
            </div>
            {isRunning ? (
              <button
                onClick={handleCancel}
                disabled={statusFailed || cancelling}
                className="flex items-center gap-1.5 rounded-md px-2 py-1 text-[11px] font-medium text-[var(--destructive)] transition-colors hover:bg-accent disabled:opacity-50"
              >
                {cancelling ? (
                  <Loader2 size={11} className="animate-spin" />
                ) : (
                  <StopIcon size={11} />
                )}
                Cancel run
              </button>
            ) : (
              <div className="flex flex-wrap items-center gap-1.5">
                {retryableCount > 0 && (
                  <button
                    onClick={handleRetryFailed}
                    disabled={mutationDisabled}
                    title={`Continue ${retryableCount} unfinished phase(s) from saved progress`}
                    className="flex items-center gap-1.5 rounded-md border border-border px-2.5 py-1 text-[11px] font-medium text-foreground transition-colors hover:bg-accent disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    {retryingAll ? (
                      <Loader2 size={11} className="animate-spin" />
                    ) : (
                      <RotateCcw size={11} />
                    )}
                    Continue unfinished ({retryableCount})
                  </button>
                )}
                {pendingInterviewCount > 1 && (
                  <button
                    onClick={handleAnswerAll}
                    disabled={mutationDisabled}
                    title="Ask one agent interview about every pending phase, then answer all questions together"
                    className="flex items-center gap-1.5 rounded-md border border-primary/40 px-2.5 py-1 text-[11px] font-medium text-primary transition-colors hover:bg-primary/10 disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    {batchInterviewing ? <Loader2 size={11} className="animate-spin" /> : <Zap size={11} />}
                    Answer all ({pendingInterviewCount})
                  </button>
                )}
                <button
                  onClick={handleStartRun}
                  disabled={!canStart || mutationDisabled}
                  title={startDisabledReason}
                  className="flex items-center gap-1.5 rounded-md bg-[var(--primary)] px-2.5 py-1 text-[11px] font-medium text-[var(--primary-foreground)] transition-opacity hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-40"
                >
                  {starting ? (
                    <Loader2 size={11} className="animate-spin" />
                  ) : (
                    <Play size={11} />
                  )}
                  Start run
                </button>
              </div>
            )}
          </div>

          <div className="mb-3 flex flex-wrap items-center gap-2">
            <span role="status" className="text-xs font-medium text-muted-foreground">{quickTask && !isRunning ? STATUS_LABEL[quickTask.status] : runState}</span>
            <Button type="button" size="sm" variant="ghost" onClick={onOpenWorker}>
              View worker activity
            </Button>
            {quickTask && !isRunning && (
              <Button type="button" size="sm" variant="outline" onClick={onReview}>View run result</Button>
            )}
            {reportReady && (
              <Button type="button" size="sm" variant="ghost" onClick={() => onSectionChange("report")}>
                View morning report
              </Button>
            )}
          </div>
          <RunBudgetGauges plan={plan} />
          {!isRunning && !statusFailed && (
            <RunBudgetEditor key={plan.id} projectPath={projectPath} budgets={plan.budgets} onSaved={onRefresh} />
          )}
          {!isRunning && retryableCount > 0 && (
            <p className="mb-2 text-xs text-muted-foreground">
              Retry uses the saved session when available. Confirm before starting a new agent from saved files.
            </p>
          )}
          <ul className="space-y-1">
            {plan.phases.map((phase) => (
              <RunPhaseRow
                key={phase.execution_id}
                phase={phase}
                mutationDisabled={mutationDisabled}
                running={isRunning}
                title={idToTitle[phase.execution_id] ?? phase.execution_id}
                interviewing={interviewingId === phase.execution_id}
                skipping={skippingId === phase.execution_id}
                retrying={retryingId === phase.execution_id}
                relinking={relinkingId === phase.execution_id}
                replacementId={replacementIds[phase.execution_id] ?? ""}
                replacementOptions={Object.entries(idToTitle).filter(([id]) => id !== phase.execution_id)}
                onAnswer={() => handleAnswer(phase.execution_id)}
                onSkip={() => handleSkip(phase.execution_id)}
                onRetry={() => handleRetry(phase.execution_id)}
                viewingActivity={feedPhase?.execution_id === phase.execution_id}
                onViewActivity={() => setFeedSelection({ runId: plan.id, executionId: phase.execution_id })}
                onReplacementChange={(replacementId) =>
                  setReplacementIds((previous) => ({ ...previous, [phase.execution_id]: replacementId }))
                }
                onRelink={() => handleRelink(phase.execution_id)}
              />
            ))}
          </ul>

          {parkedQuestions}

          {feedPhase && (
            <PhaseExecutionFeed
              key={JSON.stringify([projectPath, plan.id, feedPhase.execution_id])}
              projectPath={projectPath}
              runId={plan.id}
              phase={feedPhase}
              title={idToTitle[feedPhase.execution_id] ?? feedPhase.execution_id}
            />
          )}
        </div>
      )}

      {section === "report" && plan && (
        <MorningReportTab
          key={plan.id}
          projectPath={projectPath}
          plan={plan}
          ready={reportReady}
          active={isRunning}
          idToTitle={idToTitle}
          parkedQuestions={parkedQuestions}
          onOpenLive={() => onSectionChange("live")}
          onRefresh={onRefresh}
        />
      )}
      <AlertDialog open={recoveryPrompt !== null} onOpenChange={(open) => { if (!open) setRecoveryPrompt(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {recoveryPrompt?.availability === "missing"
                ? recoveryPrompt.isArtifact ? "The phase’s artifact folder is missing" : "The phase’s saved worktree is missing"
                : recoveryPrompt?.availability === "wrongBranch" ? "The saved worktree is on a different branch"
                : "The previous agent session can’t be resumed"}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {recoveryPrompt?.availability === "savedFiles"
                ? "Continuing starts a new agent with the phase’s saved files and failure details. It may repeat steps in this phase. Completed phases stay completed."
                : recoveryPrompt?.isArtifact
                  ? "Restore the phase’s artifact folder before retrying. You can inspect the previous attempt in the execution feed."
                  : "Restore the phase’s worktree and branch before retrying. You can inspect the previous attempt in the execution feed."}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Stay on this attempt</AlertDialogCancel>
            {recoveryPrompt?.availability === "savedFiles" && (
              <AlertDialogAction
                disabled={statusFailed || isRunning || plan?.id !== recoveryPrompt.runId}
                onClick={() => {
                  void queuePhaseRetry(recoveryPrompt.runId, recoveryPrompt.executionId, recoveryPrompt.attempt);
                }}
              >
                Continue from saved files
              </AlertDialogAction>
            )}
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}

function RunBudgetGauges({ plan }: { plan: RunPlan }) {
  return (
    <details className="mb-3 border-y border-border py-2 text-xs">
      <summary className="cursor-pointer font-medium text-muted-foreground hover:text-foreground">
        Budget usage
      </summary>
      <div className="space-y-3 pt-3">
        {budgetGauges(plan).map(({ id, label, used, cap, unit }) => {
          const percent = gaugePercent(used, cap);
          const format = unit === "tokens" ? formatTokens : formatDuration;
          const value = `${format(used)} / ${format(cap)}${unit === "tokens" ? " tokens" : ""}`;
          const color = percent >= 90 ? "--destructive" : percent >= 75 ? "--warning" : "--primary";
          return (
            <div key={id}>
              <div className="mb-1 flex flex-wrap items-baseline justify-between gap-x-2">
                <span className="font-medium">{label}</span>
                <span className="tabular-nums text-muted-foreground">{value}</span>
              </div>
              <div
                className="h-1.5 overflow-hidden rounded-full bg-muted"
                role="progressbar"
                aria-label={label}
                aria-valuenow={Math.min(used, cap)}
                aria-valuemin={0}
                aria-valuemax={cap}
                aria-valuetext={value}
              >
                <div className="h-full rounded-full" style={{ width: `${percent}%`, backgroundColor: `var(${color})` }} />
              </div>
            </div>
          );
        })}
      </div>
    </details>
  );
}

function RunPhaseRow({
  phase,
  mutationDisabled,
  running,
  title,
  interviewing,
  skipping,
  retrying,
  relinking,
  replacementId,
  replacementOptions,
  onAnswer,
  onSkip,
  onRetry,
  onViewActivity,
  viewingActivity,
  onReplacementChange,
  onRelink,
}: {
  phase: RunPhase;
  mutationDisabled: boolean;
  running: boolean;
  title: string;
  interviewing: boolean;
  skipping: boolean;
  retrying: boolean;
  relinking: boolean;
  replacementId: string;
  replacementOptions: Array<[string, string]>;
  onAnswer: () => void;
  onSkip: () => void;
  onRetry: () => void;
  onViewActivity: () => void;
  viewingActivity: boolean;
  onReplacementChange: (replacementId: string) => void;
  onRelink: () => void;
}) {
  const needsInterview = !running && isRunnablePhase(phase) && phase.interview_status === "pending";
  const inParkedInbox = phase.status === "parked";

  return (
    <li className="rounded px-1.5 py-1 text-xs">
      <div className="flex flex-wrap items-center gap-2">
      <span
        className="w-20 shrink-0 rounded px-1.5 py-0.5 text-center text-[10px] font-medium uppercase tracking-wider"
        style={{ color: STATUS_COLOR[phase.status] }}
      >
        {STATUS_LABEL[phase.status]}
      </span>
      <span className="min-w-0 flex-1 break-words text-foreground" title={phase.execution_id}>
        {title}
      </span>
      {phase.token_usage > 0 && (
        <span className="shrink-0 text-[10px] text-muted-foreground">
          {phase.token_usage.toLocaleString()} tok · {phase.wall_clock_secs}s
        </span>
      )}
      {phase.attempt > 0 && (
        <button type="button" onClick={onViewActivity} aria-pressed={viewingActivity}
          className="inline-flex items-center gap-1 rounded px-1.5 py-1 text-xs text-muted-foreground hover:bg-accent aria-pressed:text-foreground"
        >
          <Activity size={12} /> Activity
        </button>
      )}
      {needsInterview ? (
        <span className="flex shrink-0 items-center gap-1">
          <button
            onClick={onAnswer}
            disabled={mutationDisabled}
            className="rounded px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:opacity-50"
          >
            {interviewing ? <Loader2 size={10} className="animate-spin" /> : "Answer"}
          </button>
          <button
            onClick={onSkip}
            disabled={mutationDisabled}
            className="rounded px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:opacity-50"
          >
            {skipping ? <Loader2 size={10} className="animate-spin" /> : "Skip"}
          </button>
        </span>
      ) : !running && ["failed", "interrupted", "killed"].includes(phase.status) ? (
        <button
          onClick={onRetry}
          disabled={mutationDisabled}
          className="flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-[10px] font-medium text-[var(--warning)] transition-colors hover:bg-accent disabled:opacity-50"
        >
          {retrying ? <Loader2 size={10} className="animate-spin" /> : <RotateCcw size={10} />}
          {phase.park_payload?.startsWith("The previous agent session cannot be resumed") ? "Review recovery" : "Retry phase"}
        </button>
      ) : (
        phase.status === "queued" && (
          <span className="shrink-0 text-[10px] text-muted-foreground">
            {phase.interview_status}
          </span>
        )
      )}
      </div>
      {phase.status === "delivered" && !running && (
        <div className="mt-1.5 rounded border border-amber-500/30 bg-amber-500/5 p-2 text-[11px] text-muted-foreground">
          <p className="mb-1.5 text-foreground">
            Verification passed and the agent opened a draft PR. Select the matching PRD item to link it.
          </p>
          <div className="flex gap-1.5">
            <select
              value={replacementId}
              onChange={(event) => onReplacementChange(event.target.value)}
              aria-label="PRD item to link"
              disabled={mutationDisabled}
              className="min-w-0 flex-1 rounded border border-border bg-background px-1.5 py-1 text-[11px]"
            >
              <option value="">Choose PRD item…</option>
              {replacementOptions.map(([id, candidateTitle]) => (
                <option key={id} value={id}>{candidateTitle} ({id})</option>
              ))}
            </select>
            <button
              onClick={onRelink}
              disabled={mutationDisabled || !replacementId}
              className="rounded bg-[var(--primary)] px-2 py-1 text-[11px] font-medium text-[var(--primary-foreground)] disabled:opacity-50"
            >
              {relinking ? <Loader2 size={11} className="animate-spin" /> : "Link"}
            </button>
          </div>
        </div>
      )}
      {phase.park_payload && !inParkedInbox && (
        <div className="mt-1 flex items-start gap-1.5 rounded bg-amber-500/5 px-2 py-1.5 text-[11px] leading-relaxed text-[var(--warning)]">
          <AlertTriangle size={11} className="mt-0.5 shrink-0" />
          <span className="break-words">{phase.park_payload}</span>
        </div>
      )}
    </li>
  );
}
