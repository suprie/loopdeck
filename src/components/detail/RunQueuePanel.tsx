import { RunBudgetEditor } from "./RunBudgetEditor";
import { useCallback, useEffect, useState } from "react";
import { Activity, AlertTriangle, CheckCircle2, ExternalLink, Loader2, Play, RotateCcw, Shield, Square as StopIcon, XCircle, Zap } from "lucide-react";
import { AskUserQuestionCard } from "./AskUserQuestionCard";
import { AdjudicationRecords } from "./AdjudicationRecords";
import { toast } from "sonner";
import type { AppError, RunBudgets, RunPhase, RunPlan, RunReport, StallPolicy } from "../../types";
import { PhaseExecutionFeed } from "./PhaseExecutionFeed";
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent,
  AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from "../ui/alert-dialog";
import * as api from "../../lib/tauri";
import {
  isRunnablePhase,
  parseParkedQuestions,
  STATUS_COLOR,
  STATUS_LABEL,
  VERDICT_COLOR,
  VERDICT_LABEL,
} from "../../lib/nightRun";
import { startQueuedRun } from "../../lib/runQueueActions";
import { useStreamingState } from "../../store/streamingState";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "../ui/select";

// Poll interval for the live run-queue view. Cheap local IPC (reads
// run-plan.yaml), so polling unconditionally — even before a plan exists —
// is simpler than gating the interval on plan presence.
const POLL_MS = 5000;

interface RunQueuePanelProps {
  projectPath: string;
  /** Execution IDs currently checked in the phase picker, in selection order. */
  selectedIds: string[];
  /** Stable execution ID -> loop title, for human-readable phase rows. */
  idToTitle: Record<string, string>;
  /** Called after a run plan is successfully queued, so the caller can clear
   * its picker selection. */
  onQueued: () => void;
}

/** Phase picker action bar + live run-queue status view (prd-run-queue Phase 5). */
export function RunQueuePanel({
  projectPath,
  selectedIds,
  idToTitle,
  onQueued,
}: RunQueuePanelProps) {
  const [plan, setPlan] = useState<RunPlan | null>(null);
  const [stallPolicy, setStallPolicy] = useState<StallPolicy>("continue_independent");
  const [draftPrAuthorized, setDraftPrAuthorized] = useState(true);
  const [phaseTokenCap, setPhaseTokenCap] = useState("500000");
  const [phaseMinutes, setPhaseMinutes] = useState("90");
  const [runHours, setRunHours] = useState("8");
  const [queuing, setQueuing] = useState(false);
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
  const [runActive, setRunActive] = useState(false);
  const [report, setReport] = useState<RunReport | null>(null);
  const [feedSelection, setFeedSelection] = useState<{ runId: string; executionId: string } | null>(null);
  const [recoveryPrompt, setRecoveryPrompt] = useState<{
    runId: string;
    executionId: string;
    attempt: number;
    availability: "savedFiles" | "missing" | "wrongBranch";
    isArtifact: boolean;
  } | null>(null);

  const loadPlan = useCallback(async () => {
    try {
      const loaded = await api.getRunStatus(projectPath);
      setPlan(loaded.plan);
      setRunActive(loaded.active);
      if (!loaded.active && useStreamingState.getState().get(projectPath).busy) {
        useStreamingState.getState().patch(projectPath, { busy: false, retrying: null });
      }
    } catch (err) {
      console.warn("getRunStatus failed", err);
    }
  }, [projectPath]);

  // Load the morning report when the run is finished (not active, plan exists).
  const loadReport = useCallback(async () => {
    if (!plan || runActive) return;
    try {
      const r = await api.getRunReport(projectPath);
      setReport(r);
    } catch (err) {
      console.warn("getRunReport failed", err);
    }
  }, [projectPath, plan, runActive]);

  useEffect(() => {
    loadPlan();
    const id = setInterval(loadPlan, POLL_MS);
    return () => clearInterval(id);
  }, [loadPlan]);

  useEffect(() => {
    loadReport();
  }, [loadReport]);

  const handleQueue = async () => {
    setQueuing(true);
    try {
      const budgets: RunBudgets = {
        per_phase_token_cap: Number(phaseTokenCap),
        per_phase_wall_clock_secs: Number(phaseMinutes) * 60,
        total_run_wall_clock_secs: Number(runHours) * 60 * 60,
      };
      if (Object.values(budgets).some((value) => !Number.isSafeInteger(value) || value! <= 0)) {
        throw new Error("Budget values must be positive whole numbers");
      }
      const created = await api.createRunPlan(
        projectPath,
        selectedIds,
        stallPolicy,
        draftPrAuthorized,
        budgets,
        // No per-phase assignment surface here — the Plan-tonight wizard owns
        // the agent picker (prd-role-foundations Phase 4).
        [],
      );
      setPlan(created);
      onQueued();
      toast.success("Run plan queued", {
        description: `${created.phases.length} phase${created.phases.length !== 1 ? "s" : ""} — answer each phase's pre-flight interview to unlock Start run.`,
      });
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Failed to queue run", { description: appErr.message ?? String(err) });
    } finally {
      setQueuing(false);
    }
  };

  const handleStartRun = async () => {
    setStarting(true);
    try {
      await startQueuedRun(projectPath);
      toast.success("Overnight run started");
      await loadPlan();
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
      const updated = await api.requeueRunPhase(projectPath, executionId, runId, freshRecoveryAttempt);
      setPlan(updated);
      useStreamingState.getState().beginTurn(projectPath);
      await api.queueRun(projectPath);
      toast.success("Phase retry queued");
      await loadPlan();
    } catch (err) {
      useStreamingState.getState().clear(projectPath);
      const appErr = err as AppError;
      toast.error("Failed to retry phase", { description: appErr.message ?? String(err) });
    } finally {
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
      const updated = await api.requeueFailedRunPhases(projectPath);
      setPlan(updated);
      useStreamingState.getState().beginTurn(projectPath);
      await api.queueRun(projectPath);
      toast.success("Unfinished phases queued");
      await loadPlan();
    } catch (err) {
      useStreamingState.getState().clear(projectPath);
      const appErr = err as AppError;
      toast.error("Failed to retry phases", { description: appErr.message ?? String(err) });
    } finally {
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
      const updated = await api.relinkDeliveredPhase(projectPath, executionId, replacementId);
      setPlan(updated);
      setReplacementIds((previous) => {
        const next = { ...previous };
        delete next[executionId];
        return next;
      });
      toast.success("Delivered work linked to the PRD", {
        description: "The agent will not be run again.",
      });
      await loadReport();
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Failed to relink delivered work", {
        description: appErr.message ?? String(err),
      });
    } finally {
      setRelinkingId(null);
    }
  };

  const handleAnswerParked = async (
    executionId: string,
    answers: Parameters<typeof api.agentAnswerQuestion>[2],
  ) => {
    setAnsweringId(executionId);
    try {
      const updated = await api.answerParkedQuestion(projectPath, executionId, answers);
      setPlan(updated);
      toast.success("Answers pinned — phase requeued");
      await loadReport();
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Failed to answer parked question", {
        description: appErr.message ?? String(err),
      });
    } finally {
      setAnsweringId(null);
    }
  };

  const handleCancel = async () => {
    setCancelling(true);
    try {
      await api.cancelRun(projectPath);
      toast.success("Cancel requested");
      await loadPlan();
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
      const updated = await api.runPhaseInterview(projectPath, executionId);
      setPlan(updated);
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Interview turn failed", { description: appErr.message ?? String(err) });
    } finally {
      setInterviewingId(null);
    }
  };

  const handleAnswerAll = async () => {
    const pendingIds = plan?.phases
      .filter((phase) => phase.status === "queued" && phase.interview_status === "pending")
      .map((phase) => phase.execution_id) ?? [];
    if (pendingIds.length < 2) return;

    setBatchInterviewing(true);
    toast.info("Combined interview started", {
      description: "Answer every question together in the shared card.",
    });
    try {
      const updated = await api.runBatchPhaseInterviews(projectPath, pendingIds);
      setPlan(updated);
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
      const updated = await api.skipPhaseInterview(projectPath, executionId);
      setPlan(updated);
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Failed to skip interview", { description: appErr.message ?? String(err) });
    } finally {
      setSkippingId(null);
    }
  };

  const isRunning = runActive;
  const feedPhase = plan?.phases.find((phase) => (
    feedSelection?.runId === plan.id && feedSelection.executionId === phase.execution_id
  )) ?? plan?.phases.find((phase) => phase.status === "running")
    ?? plan?.phases.find((phase) => phase.attempt > 0 && ["failed", "parked", "interrupted", "killed"].includes(phase.status));
  const retryableCount =
    plan?.phases.filter((p) =>
      ["parked", "failed", "interrupted", "killed"].includes(p.status),
    ).length ?? 0;
  const hasQueuedPhase = plan?.phases.some(isRunnablePhase) ?? false;
  const hasPendingInterview =
    plan?.phases.some((p) => isRunnablePhase(p) && p.interview_status === "pending") ?? false;
  const pendingInterviewCount =
    plan?.phases.filter((p) => isRunnablePhase(p) && p.interview_status === "pending").length ?? 0;
  const canStart = !isRunning && hasQueuedPhase && !hasPendingInterview;
  const startDisabledReason = isRunning
    ? "A run is already in progress"
    : hasPendingInterview
      ? "Answer or skip every queued phase's pre-flight interview first"
      : !hasQueuedPhase
        ? "No queued phases to run"
        : undefined;

  return (
    <>
      {selectedIds.length > 0 && (
        <div className="mb-4 flex flex-wrap items-center gap-2 rounded-lg border border-border bg-card p-3">
          <span className="text-xs font-medium text-foreground">
            {selectedIds.length} phase{selectedIds.length !== 1 ? "s" : ""} selected
          </span>
          <Select value={stallPolicy} onValueChange={(v) => setStallPolicy(v as StallPolicy)}>
            <SelectTrigger className="h-7 w-48 text-xs">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="continue_independent">Continue independent phases</SelectItem>
              <SelectItem value="halt">Halt on stall</SelectItem>
            </SelectContent>
          </Select>
          <label className="flex items-center gap-1.5 text-xs text-muted-foreground">
            <input
              type="checkbox"
              checked={draftPrAuthorized}
              onChange={(e) => setDraftPrAuthorized(e.target.checked)}
              className="size-3.5"
            />
            Open draft PR automatically
          </label>
          <label className="flex items-center gap-1 text-xs text-muted-foreground">
            Tokens/phase
            <input
              type="number"
              min="1"
              value={phaseTokenCap}
              onChange={(event) => setPhaseTokenCap(event.target.value)}
              className="h-7 w-24 rounded border border-border bg-background px-1.5 text-xs text-foreground"
            />
          </label>
          <label className="flex items-center gap-1 text-xs text-muted-foreground">
            Minutes/phase
            <input
              type="number"
              min="1"
              value={phaseMinutes}
              onChange={(event) => setPhaseMinutes(event.target.value)}
              className="h-7 w-14 rounded border border-border bg-background px-1.5 text-xs text-foreground"
            />
          </label>
          <label className="flex items-center gap-1 text-xs text-muted-foreground">
            Hours/run
            <input
              type="number"
              min="1"
              value={runHours}
              onChange={(event) => setRunHours(event.target.value)}
              className="h-7 w-12 rounded border border-border bg-background px-1.5 text-xs text-foreground"
            />
          </label>
          <button
            onClick={handleQueue}
            disabled={queuing}
            className="ml-auto flex items-center gap-1.5 rounded-md bg-[var(--primary)] px-2.5 py-1 text-[11px] font-medium text-[var(--primary-foreground)] transition-opacity hover:opacity-90 disabled:opacity-50"
          >
            {queuing ? <Loader2 size={12} className="animate-spin" /> : <Zap size={12} />}
            Queue overnight run
          </button>
          <p className="basis-full text-[11px] leading-relaxed text-muted-foreground">
            Unattended mode automatically allows safe project-scoped actions and plan execution.
            Destructive actions remain denied by the safety floor.
          </p>
        </div>
      )}

      {plan && (
        <div className="mb-4 rounded-lg border border-border bg-card p-3">
          <div className="mb-2 flex items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <span className="text-xs font-semibold text-foreground">Run queue</span>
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
                disabled={cancelling}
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
              <div className="flex items-center gap-1.5">
                {retryableCount > 0 && (
                  <button
                    onClick={handleRetryFailed}
                    disabled={retryingAll}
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
                    disabled={batchInterviewing || interviewingId !== null || skippingId !== null}
                    title="Ask one agent interview about every pending phase, then answer all questions together"
                    className="flex items-center gap-1.5 rounded-md border border-primary/40 px-2.5 py-1 text-[11px] font-medium text-primary transition-colors hover:bg-primary/10 disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    {batchInterviewing ? <Loader2 size={11} className="animate-spin" /> : <Zap size={11} />}
                    Answer all ({pendingInterviewCount})
                  </button>
                )}
                <button
                  onClick={handleStartRun}
                  disabled={!canStart || starting}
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

          {!isRunning && (
            <RunBudgetEditor key={projectPath} projectPath={projectPath} budgets={plan.budgets} onSaved={setPlan} />
          )}
          {!isRunning && retryableCount > 0 && (
            <p className="mb-2 text-[11px] text-muted-foreground">
              Retry uses the saved session when available. Starting a new agent from saved files requires your confirmation.
            </p>
          )}
          <ul className="space-y-1">
            {plan.phases.map((phase) => (
              <RunPhaseRow
                key={phase.execution_id}
                phase={phase}
                title={idToTitle[phase.execution_id] ?? phase.execution_id}
                interviewing={interviewingId === phase.execution_id}
                batchInterviewing={batchInterviewing}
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

      {/* Morning report — rendered when the run is finished and report data is loaded */}
      {report && !runActive && (
        <MorningReport
          report={report}
          idToTitle={idToTitle}
          onRetry={handleRetry}
          retryingId={retryingId}
          onAnswerParked={handleAnswerParked}
          answeringId={answeringId}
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
              <AlertDialogAction onClick={() => {
                void queuePhaseRetry(recoveryPrompt.runId, recoveryPrompt.executionId, recoveryPrompt.attempt);
              }}>Continue from saved files</AlertDialogAction>
            )}
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}

// ── Morning Report (prd-wake-up Phase 2) ────────────────────────────────────
// Verdict label/color maps relocated to lib/nightRun.ts, shared with the
// drawer's MorningReportTab (prd-night-run-surfaces Phase 3).

function MorningReport({
  report,
  idToTitle,
  onRetry,
  retryingId,
  onAnswerParked,
  answeringId,
}: {
  report: RunReport;
  idToTitle: Record<string, string>;
  onRetry: (executionId: string) => void;
  retryingId: string | null;
  onAnswerParked: (
    executionId: string,
    answers: import("../../types").AskUserQuestionAnswers,
  ) => void;
  answeringId: string | null;
}) {
  const parked = report.phases.filter((p) => p.status === "parked" && p.verdict === "parked");
  const killed = report.phases.filter((p) => p.verdict === "killed");
  const passed = report.phases.filter((p) => p.verdict === "pass");

  return (
    <div className="mb-4 rounded-lg border border-border bg-card p-3">
      {/* Summary bar */}
      <div className="mb-3 flex items-center gap-2 text-xs">
        <span className="font-semibold text-foreground">Morning Report</span>
        <span className="text-[10px] text-muted-foreground">
          {report.plan.phases.length} phase{report.plan.phases.length !== 1 ? "s" : ""}
        </span>
        <span className="ml-auto flex items-center gap-3 text-[10px] text-muted-foreground">
          <span className="flex items-center gap-1">
            <CheckCircle2 size={11} className="text-[var(--success)]" />
            {passed.length} passed
          </span>
          <span className="flex items-center gap-1">
            <AlertTriangle size={11} className="text-[var(--warning)]" />
            {parked.length} parked
          </span>
          <span className="flex items-center gap-1">
            <XCircle size={11} className="text-[var(--destructive)]" />
            {killed.length} killed
          </span>
          {report.audit.auto_allow_count > 0 && (
            <span className="flex items-center gap-1">
              <Shield size={11} />
              {report.audit.auto_allow_count} auto-allowed
            </span>
          )}
        </span>
      </div>

      {/* Per-phase verdict table */}
      <div className="overflow-x-auto">
        <table className="w-full text-xs">
          <thead>
            <tr className="border-b border-border text-[10px] uppercase tracking-wider text-muted-foreground">
              <th className="px-1.5 py-1 text-left font-medium">Phase</th>
              <th className="px-1.5 py-1 text-left font-medium">Verdict</th>
              <th className="px-1.5 py-1 text-right font-medium">Tokens</th>
              <th className="px-1.5 py-1 text-right font-medium">Wall Time</th>
              <th className="px-1.5 py-1 text-left font-medium">Details</th>
            </tr>
          </thead>
          <tbody>
            {report.phases.map((phase) => (
              <tr key={phase.execution_id} className="border-b border-border/50">
                <td className="max-w-48 truncate px-1.5 py-1.5 text-foreground" title={phase.execution_id}>
                  {idToTitle[phase.execution_id] ?? phase.execution_id}
                </td>
                <td className="px-1.5 py-1.5">
                  <span
                    className="rounded px-1.5 py-0.5 text-[10px] font-semibold"
                    style={{ color: VERDICT_COLOR[phase.verdict] }}
                  >
                    {VERDICT_LABEL[phase.verdict]}
                  </span>
                </td>
                <td className="px-1.5 py-1.5 text-right tabular-nums text-muted-foreground">
                  {phase.token_usage > 0 ? phase.token_usage.toLocaleString() : "—"}
                </td>
                <td className="px-1.5 py-1.5 text-right tabular-nums text-muted-foreground">
                  {phase.wall_clock_secs > 0 ? `${Math.floor(phase.wall_clock_secs / 60)}m ${phase.wall_clock_secs % 60}s` : "—"}
                </td>
                <td className="max-w-64 px-1.5 py-1.5 text-muted-foreground">
                  {phase.draft_pr_url ? (
                    <a
                      href={phase.draft_pr_url}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="inline-flex items-center gap-1 text-[var(--primary)] hover:underline"
                    >
                      <ExternalLink size={10} />
                      Draft PR
                    </a>
                  ) : phase.artifact_path ? (
                    <code className="block break-all text-[10px]">{phase.artifact_path}</code>
                  ) : phase.reason ? (
                    <span className="truncate block" title={phase.reason}>
                      {phase.reason.length > 80 ? `${phase.reason.slice(0, 80)}…` : phase.reason}
                    </span>
                  ) : (
                    "—"
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>

      <AdjudicationRecords records={report.adjudications} idToTitle={idToTitle} />

      {/* Parked-question inbox */}
      {parked.length > 0 && (
        <div className="mt-3 border-t border-border pt-3">
          <div className="mb-2 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground">
            Parked questions ({parked.length})
          </div>
          <ul className="space-y-2">
            {parked.map((phase) => {
              const parsed = parseParkedQuestions(phase.reason);
              return (
                <li key={phase.execution_id} className="rounded bg-amber-500/5 px-2 py-1.5">
                  <div className="mb-1 flex items-center justify-between">
                    <span className="text-[11px] font-medium text-foreground">
                      {idToTitle[phase.execution_id] ?? phase.execution_id}
                    </span>
                    <button
                      onClick={() => onRetry(phase.execution_id)}
                      disabled={retryingId === phase.execution_id}
                      className="flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-[10px] font-medium text-[var(--warning)] transition-colors hover:bg-accent disabled:opacity-50"
                    >
                      {retryingId === phase.execution_id ? <Loader2 size={10} className="animate-spin" /> : <RotateCcw size={10} />}
                      Retry
                    </button>
                  </div>
                  {parsed.questions ? (
                    <AskUserQuestionCard
                      questions={parsed.questions}
                      disabled={answeringId === phase.execution_id}
                      onSubmit={(answers) =>
                        onAnswerParked(phase.execution_id, answers)
                      }
                    />
                  ) : phase.reason ? (
                    <p className="break-words text-[11px] text-muted-foreground">{phase.reason}</p>
                  ) : null}
                </li>
              );
            })}
          </ul>
        </div>
      )}

      {/* Audit slice summary */}
      {report.audit.floor_denials.length > 0 && (
        <div className="mt-3 border-t border-border pt-3">
          <div className="mb-2 text-[10px] font-semibold uppercase tracking-wider text-[var(--destructive)]">
            Floor denials ({report.audit.floor_denials.length})
          </div>
          <ul className="space-y-1">
            {report.audit.floor_denials.map((denial, i) => (
              <li key={i} className="rounded bg-red-500/5 px-2 py-1 font-mono text-[10px] text-muted-foreground">
                {denial}
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}

function RunPhaseRow({
  phase,
  title,
  interviewing,
  batchInterviewing,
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
  title: string;
  interviewing: boolean;
  batchInterviewing: boolean;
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
  const needsInterview = phase.status === "queued" && phase.interview_status === "pending";
  const busy = interviewing || skipping || batchInterviewing;

  return (
    <li className="rounded px-1.5 py-1 text-xs">
      <div className="flex flex-wrap items-center gap-2">
      <span
        className="w-20 shrink-0 rounded px-1.5 py-0.5 text-center text-[10px] font-medium uppercase tracking-wider"
        style={{ color: STATUS_COLOR[phase.status] }}
      >
        {STATUS_LABEL[phase.status]}
      </span>
      <span className="flex-1 truncate text-foreground" title={phase.execution_id}>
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
            disabled={busy}
            className="rounded px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:opacity-50"
          >
            {interviewing ? <Loader2 size={10} className="animate-spin" /> : "Answer"}
          </button>
          <button
            onClick={onSkip}
            disabled={busy}
            className="rounded px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:opacity-50"
          >
            {skipping ? <Loader2 size={10} className="animate-spin" /> : "Skip"}
          </button>
        </span>
      ) : ["parked", "failed", "interrupted", "killed"].includes(phase.status) ? (
        <button
          onClick={onRetry}
          disabled={retrying}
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
      {phase.status === "delivered" && (
        <div className="mt-1.5 rounded border border-amber-500/30 bg-amber-500/5 p-2 text-[11px] text-muted-foreground">
          <p className="mb-1.5 text-foreground">
            Draft PR was created and verification passed. Link it to the matching PRD item; this will not rerun the agent.
          </p>
          <div className="flex gap-1.5">
            <select
              value={replacementId}
              onChange={(event) => onReplacementChange(event.target.value)}
              disabled={relinking}
              className="min-w-0 flex-1 rounded border border-border bg-background px-1.5 py-1 text-[11px]"
            >
              <option value="">Choose PRD item…</option>
              {replacementOptions.map(([id, candidateTitle]) => (
                <option key={id} value={id}>{candidateTitle} ({id})</option>
              ))}
            </select>
            <button
              onClick={onRelink}
              disabled={relinking || !replacementId}
              className="rounded bg-[var(--primary)] px-2 py-1 text-[11px] font-medium text-[var(--primary-foreground)] disabled:opacity-50"
            >
              {relinking ? <Loader2 size={11} className="animate-spin" /> : "Link"}
            </button>
          </div>
        </div>
      )}
      {phase.park_payload && (
        <div className="mt-1 flex items-start gap-1.5 rounded bg-amber-500/5 px-2 py-1.5 text-[11px] leading-relaxed text-[var(--warning)]">
          <AlertTriangle size={11} className="mt-0.5 shrink-0" />
          <span className="break-words">{phase.park_payload}</span>
        </div>
      )}
    </li>
  );
}
