import { useEffect, useId, useMemo, useRef, useState } from "react";
import { Loader2, Moon } from "lucide-react";
import { toast } from "sonner";
import * as api from "../../lib/tauri";
import { isRunnablePhase, phasePredecessor } from "../../lib/nightRun";
import { startQueuedRun } from "../../lib/runQueueActions";
import { buildIdToTitle } from "./EpicsPanel";
import { AskUserQuestionCard } from "./AskUserQuestionCard";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "../ui/select";
import { cn } from "../../lib/utils";
import type {
  AppError,
  AskUserQuestionAnswers,
  Epic,
  NamedAgentConfig,
  PendingQuestionEntry,
  PhaseAgentAssignment,
  PhasePipeline,
  PrdLoop,
  RunBudgets,
  RunPhaseKind,
  RunPlan,
  StallPolicy,
} from "../../types";

const STEPS = ["Phases", "Interviews", "Consent"] as const;

/** Radix Select can't carry an empty string as an item value, so the default
 *  agent (no per-phase assignment) travels as this sentinel. */
const DEFAULT_AGENT = "__default__";

const PHASE_KIND_LABEL: Record<RunPhaseKind, string> = {
  "code-branch": "Code branch",
  doc: "Document",
  content: "Content",
  "review-gate": "Review gate",
};

function isArtifactAuthor(kind?: RunPhaseKind): boolean {
  return kind === "doc" || kind === "content";
}

/** Queueable (id-bearing, unchecked, not-in-history) loops flattened with
 *  their epic/PRD/phase breadcrumbs, in authored order — the picker list. */
interface PickerEntry {
  loop: PrdLoop;
  group: string;
}

function pickerEntries(epics: Epic[]): PickerEntry[] {
  const entries: PickerEntry[] = [];
  for (const epic of epics) {
    for (const prd of epic.prds) {
      for (const phase of prd.phases) {
        for (const loop of phase.loops) {
          if (loop.id && !loop.checked && !loop.done_in_history) {
            entries.push({ loop, group: `${epic.title} · ${prd.slug} · ${phase.name}` });
          }
        }
      }
    }
  }
  return entries;
}

interface PlanTonightWizardProps {
  projectPath: string;
  epics: Epic[];
  selectedIds: string[];
  onSelectionChange: (ids: string[]) => void;
  hasQueuedPlan?: boolean;
  currentPlanId?: string;
  onPlanSaved: () => void;
  onOpenQueue: () => void;
}

export function PlanTonightWizard({
  projectPath,
  epics,
  selectedIds,
  onSelectionChange,
  hasQueuedPlan,
  currentPlanId,
  onPlanSaved,
  onOpenQueue,
}: PlanTonightWizardProps) {
  const [step, setStep] = useState<1 | 2 | 3>(1);
  const [predecessorByPhase, setPredecessorByPhase] = useState<Record<string, string>>({});
  const [kindByPhase, setKindByPhase] = useState<Record<string, RunPhaseKind>>({});
  /** Per-phase agent assignment (prd-role-foundations Phase 4):
   *  executionId → roster id. Absent = the default agent. */
  const [agentByPhase, setAgentByPhase] = useState<Record<string, string>>({});
  const [stallPolicy, setStallPolicy] = useState<StallPolicy>("continue_independent");
  const [draftPrAuthorized, setDraftPrAuthorized] = useState(true);
  const [phaseTokenCap, setPhaseTokenCap] = useState("500000");
  const [phaseMinutes, setPhaseMinutes] = useState("90");
  const [runHours, setRunHours] = useState("8");
  const [maxConcurrency, setMaxConcurrency] = useState("4");
  const [creating, setCreating] = useState<"queue" | "interviews" | null>(null);
  const [starting, setStarting] = useState(false);
  const [plan, setPlan] = useState<RunPlan | null>(null);
  const [interviewingId, setInterviewingId] = useState<string | null>(null);
  const [batchInterviewing, setBatchInterviewing] = useState(false);
  const [skippingId, setSkippingId] = useState<string | null>(null);
  const [pendingQuestion, setPendingQuestion] = useState<PendingQuestionEntry | null>(null);
  const [consentConfirmed, setConsentConfirmed] = useState(false);
  const [roster, setRoster] = useState<NamedAgentConfig[]>([]);
  const isMounted = useRef(false);
  const headingId = useId();
  const heading = useRef<HTMLHeadingElement>(null);
  const previousStep = useRef(step);

  const idToTitle = useMemo(() => buildIdToTitle(epics), [epics]);
  const entries = useMemo(() => pickerEntries(epics), [epics]);
  const queueableIds = useMemo(() => new Set(entries.map(({ loop }) => loop.id)), [entries]);
  const selected = selectedIds.filter((id) => queueableIds.has(id));
  const includesCode = selected.some((id) => (kindByPhase[id] ?? "code-branch") === "code-branch");

  useEffect(() => {
    let disposed = false;
    isMounted.current = true;
    api
      .listAgentConfigs()
      .then((agents) => {
        if (!disposed) setRoster(agents);
      })
      .catch((err) => console.warn("listAgentConfigs failed", err));
    return () => {
      disposed = true;
      isMounted.current = false;
    };
  }, []);

  useEffect(() => {
    if (previousStep.current === step) return;
    previousStep.current = step;
    heading.current?.focus();
  }, [step]);

  const setPhaseAgent = (executionId: string, agentId: string) => {
    setAgentByPhase((prev) => {
      const next = { ...prev };
      if (agentId === DEFAULT_AGENT) delete next[executionId];
      else next[executionId] = agentId;
      return next;
    });
  };

  // While a live interview turn runs, poll the shared pending-question slot
  // so a parked AskUserQuestion renders inline below the running phase row.
  // (The interview's agent turn runs behind a no-op server channel, so the
  // question surfaces through the backend slot, not a streaming event.)
  useEffect(() => {
    if (interviewingId === null && !batchInterviewing) {
      setPendingQuestion(null);
      return;
    }
    let stopped = false;
    const tick = async () => {
      try {
        const list = await api.listPendingQuestions();
        if (!stopped) setPendingQuestion(list.find((e) => e.path === projectPath) ?? null);
      } catch (err) {
        console.warn("listPendingQuestions failed", err);
      }
    };
    tick();
    const interval = setInterval(tick, 1000);
    return () => {
      stopped = true;
      clearInterval(interval);
    };
  }, [interviewingId, batchInterviewing, projectPath]);

  const toggleSelected = (id: string) => {
    onSelectionChange(selected.includes(id) ? selected.filter((phaseId) => phaseId !== id) : [...selected, id]);
  };

  // Sparse staffing payload: only explicitly-assigned phases cross the IPC
  // boundary; unlisted phases stay on the default agent.
  const assignmentsFromSelection = (): PhaseAgentAssignment[] =>
    selected
      .filter((id) => agentByPhase[id])
      .map((id) => ({ execution_id: id, agent_id: agentByPhase[id] }));

  const budgetsFromInputs = (): RunBudgets => {
    const budgets: RunBudgets = {
      per_phase_token_cap: Number(phaseTokenCap),
      per_phase_wall_clock_secs: Number(phaseMinutes) * 60,
      total_run_wall_clock_secs: Number(runHours) * 60 * 60,
    };
    if (Object.values(budgets).some((v) => !Number.isSafeInteger(v) || v <= 0)) {
      throw new Error("Budget values must be positive whole numbers");
    }
    return budgets;
  };

  const handOffToQueue = () => {
    onSelectionChange([]);
    onOpenQueue();
  };

  const checkCurrentPlan = async (expectedId: string | undefined) => {
    const status = await api.getRunStatus(projectPath);
    if (status.active) throw new Error("A run is already in progress.");
    if (status.plan?.id !== expectedId) {
      if (isMounted.current) onPlanSaved();
      throw new Error("The run plan changed. Open the run queue to review it.");
    }
  };

  const handleQueue = async (destination: "queue" | "interviews") => {
    setCreating(destination);
    try {
      const concurrency = Number(maxConcurrency);
      if (!Number.isSafeInteger(concurrency) || concurrency < 1 || concurrency > 16) {
        throw new Error("Concurrent phases must be a whole number from 1 to 16");
      }
      const pipelines: PhasePipeline[] = [];
      const dependencies: Record<string, string[]> = {};
      for (const [index, id] of selected.entries()) {
        const kind = kindByPhase[id] ?? "code-branch";
        const earlier = selected.slice(0, index);
        const eligible = kind === "review-gate"
          ? earlier.filter((phaseId) => isArtifactAuthor(kindByPhase[phaseId]))
          : earlier;
        const predecessor = phasePredecessor(eligible, predecessorByPhase[id]);
        dependencies[id] = predecessor ? [predecessor] : [];
        if (kind === "review-gate" && !predecessor) {
          throw new Error("Select a document or content phase before its review gate.");
        }
        if (kind !== "code-branch") {
          pipelines.push({
            execution_id: id,
            phase_kind: kind,
            review_phase_id: kind === "review-gate" ? predecessor : undefined,
          });
        }
      }
      const budgets = budgetsFromInputs();
      await checkCurrentPlan(plan?.id ?? currentPlanId);
      if (!isMounted.current) return;
      const created = await api.createRunPlan(
        projectPath,
        selected,
        stallPolicy,
        includesCode && draftPrAuthorized,
        budgets,
        assignmentsFromSelection(),
        [],
        concurrency,
        dependencies,
        pipelines,
      );
      if (!isMounted.current) return;
      setPlan(created);
      onPlanSaved();
      if (destination === "queue") {
        toast.success("Run plan queued");
        handOffToQueue();
      } else {
        setConsentConfirmed(false);
        setStep(2);
      }
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Failed to queue run plan", { description: appErr.message ?? String(err) });
    } finally {
      setCreating(null);
    }
  };

  const handleInterview = async (executionId: string) => {
    setInterviewingId(executionId);
    try {
      await checkCurrentPlan(plan?.id);
      if (!isMounted.current) return;
      const updated = await api.runPhaseInterview(projectPath, executionId);
      setPlan(updated);
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Interview turn failed", { description: appErr.message ?? String(err) });
    } finally {
      setInterviewingId(null);
    }
  };

  const handleInterviewAll = async () => {
    const pendingIds = plan?.phases
      .filter((phase) => isRunnablePhase(phase) && phase.interview_status === "pending")
      .map((phase) => phase.execution_id) ?? [];
    if (pendingIds.length === 0) return;

    setBatchInterviewing(true);
    try {
      await checkCurrentPlan(plan?.id);
      if (!isMounted.current) return;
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
      await checkCurrentPlan(plan?.id);
      if (!isMounted.current) return;
      const updated = await api.skipPhaseInterview(projectPath, executionId);
      setPlan(updated);
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Failed to skip interview", { description: appErr.message ?? String(err) });
    } finally {
      setSkippingId(null);
    }
  };

  // Inline parked-card submit: answer the shared pending-question slot, which
  // unblocks the in-flight interview turn — `runPhaseInterview` then resolves
  // with the answers pinned into the phase.
  const handleAnswerPending = async (answers: AskUserQuestionAnswers) => {
    if (!pendingQuestion) return;
    const { requestId } = pendingQuestion;
    try {
      await api.agentAnswerQuestion(projectPath, requestId, answers);
    } catch (err) {
      // The turn may have ended while the user deliberated — either way the
      // entry is stale for this interview. Same stance as the drawer's
      // StuckQuestionCallout.
      console.warn("agentAnswerQuestion failed", err);
    }
    setPendingQuestion(null);
  };

  const hasPendingInterview =
    plan?.phases.some((phase) => isRunnablePhase(phase) && phase.interview_status === "pending") ?? false;
  const interviewBusy = interviewingId !== null || batchInterviewing || skippingId !== null;

  const handleStartRun = async () => {
    if (!plan || !consentConfirmed || hasPendingInterview) return;
    setStarting(true);
    try {
      await checkCurrentPlan(plan.id);
      if (!isMounted.current) return;
      await startQueuedRun(projectPath);
      if (!isMounted.current) return;
      toast.success("Overnight run started");
      onPlanSaved();
      handOffToQueue();
    } catch (err) {
      const appErr = err as AppError;
      toast.error("Failed to start run", { description: appErr.message ?? String(err) });
    } finally {
      setStarting(false);
    }
  };

  if (entries.length === 0 && step === 1) {
    return <p className="text-sm text-muted-foreground">No phases are available to queue.</p>;
  }

  const replacing = hasQueuedPlan || plan !== null;

  return (
    <section aria-labelledby={headingId}>
      <header className="mb-4 border-b border-border pb-3">
        <h2 id={headingId} ref={heading} tabIndex={-1} className="flex items-center gap-2 text-sm font-semibold">
          <Moon size={14} aria-hidden="true" className="text-primary" />
          {step === 1 ? "Plan tonight" : step === 2 ? "Pre-flight interviews" : "Confirm unattended run"}
        </h2>
        <ol aria-label="Planning steps" className="mt-2 flex flex-wrap gap-2 text-xs text-muted-foreground">
          {STEPS.map((label, index) => (
            <li
              key={label}
              aria-current={step === index + 1 ? "step" : undefined}
              className={cn("rounded px-2 py-1", step === index + 1 && "bg-accent font-medium text-foreground")}
            >
              {label}
            </li>
          ))}
        </ol>
      </header>

      <fieldset disabled={creating !== null || starting} className="min-w-0">
        {step === 1 && (
          <StepPhases
            entries={entries}
            selected={selected}
            kindByPhase={kindByPhase}
            onSetKind={(id, kind) => {
              setKindByPhase((previous) => ({ ...previous, [id]: kind }));
              setPredecessorByPhase((previous) => {
                const next = { ...previous };
                delete next[id];
                return next;
              });
            }}
            predecessorByPhase={predecessorByPhase}
            onSetPredecessor={(id, predecessor) =>
              setPredecessorByPhase((previous) => ({ ...previous, [id]: predecessor }))
            }
            idToTitle={idToTitle}
            roster={roster}
            agentByPhase={agentByPhase}
            onSetAgent={setPhaseAgent}
            stallPolicy={stallPolicy}
            setStallPolicy={setStallPolicy}
            draftPrAuthorized={draftPrAuthorized}
            includesCode={includesCode}
            setDraftPrAuthorized={setDraftPrAuthorized}
            phaseTokenCap={phaseTokenCap}
            setPhaseTokenCap={setPhaseTokenCap}
            phaseMinutes={phaseMinutes}
            setPhaseMinutes={setPhaseMinutes}
            runHours={runHours}
            setRunHours={setRunHours}
            maxConcurrency={maxConcurrency}
            setMaxConcurrency={setMaxConcurrency}
            onToggle={toggleSelected}
          />
        )}

        {step === 2 && plan && (
          <StepInterviews
            plan={plan}
            idToTitle={idToTitle}
            interviewingId={interviewingId}
            batchInterviewing={batchInterviewing}
            skippingId={skippingId}
            pendingQuestion={pendingQuestion}
            onInterview={handleInterview}
            onInterviewAll={handleInterviewAll}
            onSkip={handleSkip}
            onAnswerPending={handleAnswerPending}
          />
        )}

        {step === 3 && plan && (
          <StepConsent
            plan={plan}
            idToTitle={idToTitle}
            agents={roster}
            consentConfirmed={consentConfirmed}
            setConsentConfirmed={setConsentConfirmed}
            hasPendingInterview={hasPendingInterview}
          />
        )}
      </fieldset>

      <div className="mt-4 flex flex-wrap items-center justify-end gap-2 border-t border-border pt-3">
        {step > 1 && (
          <>
            <button
              type="button"
              disabled={interviewBusy || starting}
              onClick={() => setStep(step === 2 ? 1 : 2)}
              className="rounded-md px-3 py-1.5 text-xs text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-50"
            >
              Back
            </button>
            <button
              type="button"
              disabled={interviewBusy || starting}
              onClick={handOffToQueue}
              className="mr-auto rounded-md px-3 py-1.5 text-xs text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-50"
            >
              Open run queue
            </button>
          </>
        )}

        {step === 1 && (
          <>
            <button
              type="button"
              onClick={() => void handleQueue("queue")}
              disabled={selected.length === 0 || creating !== null}
              className="flex items-center gap-1.5 rounded-md border border-border px-3 py-1.5 text-xs font-medium hover:bg-accent disabled:opacity-50"
            >
              {creating === "queue" && <Loader2 size={12} className="animate-spin" />}
              {replacing ? "Replace and open queue" : "Queue for later"}
            </button>
            <button
              type="button"
              onClick={() => void handleQueue("interviews")}
              disabled={selected.length === 0 || creating !== null}
              className="flex items-center gap-1.5 rounded-md bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50"
            >
              {creating === "interviews" && <Loader2 size={12} className="animate-spin" />}
              {replacing ? "Replace and review interviews" : "Queue and review interviews"}
            </button>
          </>
        )}

        {step === 2 && (
          <button
            type="button"
            disabled={interviewBusy}
            onClick={() => setStep(3)}
            className="rounded-md bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50"
          >
            Review consent
          </button>
        )}

        {step === 3 && (
          <button
            type="button"
            onClick={handleStartRun}
            disabled={!consentConfirmed || hasPendingInterview || starting}
            title={
              hasPendingInterview
                ? "Answer or skip every queued phase's pre-flight interview first"
                : !consentConfirmed
                  ? "Confirm consent to start the run"
                  : undefined
            }
            className="flex items-center gap-1.5 rounded-md bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90 disabled:opacity-50"
          >
            {starting && <Loader2 size={12} className="animate-spin" />}
            Start overnight run
          </button>
        )}
      </div>
    </section>
  );
}


function StepPhases({
  entries,
  selected,
  kindByPhase,
  onSetKind,
  predecessorByPhase,
  onSetPredecessor,
  idToTitle,
  roster,
  agentByPhase,
  onSetAgent,
  stallPolicy,
  setStallPolicy,
  draftPrAuthorized,
  includesCode,
  setDraftPrAuthorized,
  phaseTokenCap,
  setPhaseTokenCap,
  phaseMinutes,
  setPhaseMinutes,
  runHours,
  setRunHours,
  maxConcurrency,
  setMaxConcurrency,
  onToggle,
}: {
  entries: PickerEntry[];
  selected: string[];
  kindByPhase: Record<string, RunPhaseKind>;
  onSetKind: (id: string, kind: RunPhaseKind) => void;
  predecessorByPhase: Record<string, string>;
  onSetPredecessor: (id: string, predecessor: string) => void;
  idToTitle: Record<string, string>;
  roster: NamedAgentConfig[];
  agentByPhase: Record<string, string>;
  onSetAgent: (id: string, agentId: string) => void;
  stallPolicy: StallPolicy;
  setStallPolicy: (v: StallPolicy) => void;
  draftPrAuthorized: boolean;
  includesCode: boolean;
  setDraftPrAuthorized: (v: boolean) => void;
  phaseTokenCap: string;
  setPhaseTokenCap: (v: string) => void;
  phaseMinutes: string;
  setPhaseMinutes: (v: string) => void;
  runHours: string;
  setRunHours: (v: string) => void;
  maxConcurrency: string;
  setMaxConcurrency: (v: string) => void;
  onToggle: (id: string) => void;
}) {
  let lastGroup = "";
  return (
    <div className="space-y-4">
      <div>
        <div className="mb-2 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground">
          Phases
        </div>
        <ul className="space-y-0.5">
          {entries.map(({ loop, group }) => {
            const id = loop.id!;
            const index = selected.indexOf(id);
            const earlier = selected.slice(0, Math.max(index, 0));
            const kind = kindByPhase[id] ?? "code-branch";
            const isReview = kind === "review-gate";
            const eligible = isReview
              ? earlier.filter((phaseId) => isArtifactAuthor(kindByPhase[phaseId]))
              : earlier;
            const predecessor = phasePredecessor(eligible, predecessorByPhase[id]);
            const showGroup = group !== lastGroup;
            lastGroup = group;
            return (
              <li key={loop.id}>
                {showGroup && (
                  <div className="mt-3 px-1 text-[10px] font-medium uppercase tracking-wider text-muted-foreground first:mt-0">
                    {group}
                  </div>
                )}
                <label className="flex cursor-pointer items-start gap-2 rounded px-1 py-1 text-xs hover:bg-accent">
                  <input
                    type="checkbox"
                    checked={index !== -1}
                    onChange={() => onToggle(loop.id!)}
                    className="mt-0.5 size-3.5"
                  />
                  <span className="min-w-0 flex-1 break-words text-foreground">{loop.title}</span>
                </label>
                {index !== -1 && (
                  <div className="mb-1 ml-6 flex flex-wrap items-center gap-1.5 text-[10px] text-muted-foreground">
                    <span className="shrink-0">Phase type</span>
                    <Select value={kind} onValueChange={(value) => onSetKind(id, value as RunPhaseKind)}>
                      <SelectTrigger aria-label={`Phase type for ${loop.title}`} className="h-5 w-40 max-w-full gap-1 rounded px-1.5 text-[10px]">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {Object.entries(PHASE_KIND_LABEL).map(([value, label]) => (
                          <SelectItem key={value} value={value}>{label}</SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                )}
                {index !== -1 && isReview && eligible.length === 0 && (
                  <p className="mb-1 ml-6 text-[11px] text-muted-foreground">
                    Select a document or content phase before this review gate.
                  </p>
                )}
                {eligible.length > 0 && (
                  <div className="mb-1 ml-6 flex flex-wrap items-center gap-1.5 text-[10px] text-muted-foreground">
                    <span className="shrink-0">{isReview ? "Reviews" : "Starts after"}</span>
                    <Select
                      value={predecessor ?? "independent"}
                      onValueChange={(value) => onSetPredecessor(id, value === "independent" ? "" : value)}
                    >
                      <SelectTrigger aria-label={`${isReview ? "Artifact phase" : "Dependency"} for ${loop.title}`} className="h-5 w-40 max-w-full gap-1 rounded px-1.5 text-[10px]">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {!isReview && <SelectItem value="independent">No dependency</SelectItem>}
                        {eligible.map((phaseId) => (
                          <SelectItem key={phaseId} value={phaseId}>
                            {idToTitle[phaseId] ?? phaseId}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                )}
                {/* Per-phase staffing (prd-role-foundations Phase 4): which
                    roster agent runs this phase. Kept outside the label so
                    picker clicks never toggle the checkbox. */}
                {index !== -1 && roster.length > 0 && (
                  <div className="mb-1 ml-6 flex flex-wrap items-center gap-1.5 text-[10px] text-muted-foreground">
                    <span className="shrink-0">runs with</span>
                    <Select
                      value={agentByPhase[id] ?? DEFAULT_AGENT}
                      onValueChange={(value) => onSetAgent(id, value)}
                    >
                      <SelectTrigger aria-label={`Agent for ${loop.title}`} className="h-5 max-w-full gap-1 rounded px-1.5 text-[10px]">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value={DEFAULT_AGENT}>Default agent</SelectItem>
                        {roster.map((agent) => (
                          <SelectItem key={agent.id} value={agent.id}>
                            {agent.name}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      </div>

      <div className="space-y-2.5 rounded-lg border border-border bg-card p-3">
        <div className="text-[10px] font-semibold uppercase tracking-wider text-muted-foreground">
          Run settings
        </div>
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          <Select value={stallPolicy} onValueChange={(v) => setStallPolicy(v as StallPolicy)}>
            <SelectTrigger aria-label="Stall policy" className="h-7 w-52 max-w-full text-xs">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="continue_independent">Continue independent phases</SelectItem>
              <SelectItem value="halt">Halt on stall</SelectItem>
            </SelectContent>
          </Select>
          {includesCode && (
            <label className="flex items-center gap-1.5 text-xs text-muted-foreground">
              <input
                type="checkbox"
                checked={draftPrAuthorized}
                onChange={(e) => setDraftPrAuthorized(e.target.checked)}
                className="size-3.5"
              />
              Open draft PR automatically
            </label>
          )}
        </div>
        <div className="flex flex-wrap items-center gap-3 text-xs text-muted-foreground">
          <label className="flex items-center gap-1">
            Tokens/phase
            <input
              type="number"
              min="1"
              value={phaseTokenCap}
              onChange={(e) => setPhaseTokenCap(e.target.value)}
              className="h-7 w-24 rounded border border-border bg-background px-1.5 text-xs text-foreground"
            />
          </label>
          <label className="flex items-center gap-1">
            Minutes/phase
            <input
              type="number"
              min="1"
              value={phaseMinutes}
              onChange={(e) => setPhaseMinutes(e.target.value)}
              className="h-7 w-14 rounded border border-border bg-background px-1.5 text-xs text-foreground"
            />
          </label>
          <label className="flex items-center gap-1">
            Hours/run
            <input
              type="number"
              min="1"
              value={runHours}
              onChange={(e) => setRunHours(e.target.value)}
              className="h-7 w-12 rounded border border-border bg-background px-1.5 text-xs text-foreground"
            />
          </label>
          <label
            className="flex items-center gap-1"
            title="Phases with satisfied dependencies can run at the same time. Use 1 to run phases in sequence."
          >
            Concurrent phases
            <input
              type="number"
              min="1"
              max="16"
              value={maxConcurrency}
              onChange={(e) => setMaxConcurrency(e.target.value)}
              className="h-7 w-12 rounded border border-border bg-background px-1.5 text-xs text-foreground"
            />
          </label>
        </div>
        <p className="text-[11px] leading-relaxed text-muted-foreground">
          Unattended mode automatically allows safe project-scoped actions and plan execution.
          Destructive actions remain denied by the safety floor.
        </p>
      </div>
    </div>
  );
}


const INTERVIEW_STATUS_LABEL: Record<string, string> = {
  pending: "interview pending",
  answered: "interview answered",
  skipped: "interview skipped",
};

function StepInterviews({
  plan,
  idToTitle,
  interviewingId,
  batchInterviewing,
  skippingId,
  pendingQuestion,
  onInterview,
  onInterviewAll,
  onSkip,
  onAnswerPending,
}: {
  plan: RunPlan;
  idToTitle: Record<string, string>;
  interviewingId: string | null;
  batchInterviewing: boolean;
  skippingId: string | null;
  pendingQuestion: PendingQuestionEntry | null;
  onInterview: (executionId: string) => void;
  onInterviewAll: () => void;
  onSkip: (executionId: string) => void;
  onAnswerPending: (answers: AskUserQuestionAnswers) => void;
}) {
  const pendingCount = plan.phases.filter(
    (phase) => isRunnablePhase(phase) && phase.interview_status === "pending",
  ).length;
  return (
    <div>
      <div className="mb-2 flex items-center justify-between gap-2">
        <div className="text-[10px] font-semibold uppercase tracking-wider text-muted-foreground">
          Pending interviews
        </div>
        {pendingCount > 1 && (
          <button
            type="button"
            onClick={onInterviewAll}
            disabled={batchInterviewing || interviewingId !== null || skippingId !== null}
            className="flex items-center gap-1.5 rounded-md bg-[var(--primary)] px-2 py-1 text-[10px] font-medium text-[var(--primary-foreground)] transition-opacity hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-50"
          >
            {batchInterviewing && <Loader2 size={10} className="animate-spin" />}
            Answer all ({pendingCount})
          </button>
        )}
      </div>
      <p className="mb-3 text-[11px] leading-relaxed text-muted-foreground">
        Answer all runs one shared interview with the context for every selected phase, then pins
        its answers to the relevant loops. You can still run or skip individual interviews.
      </p>
      {batchInterviewing && (
        <div className="mb-3 rounded bg-accent/40 px-2.5 py-2">
          <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
            <Loader2 size={11} className="animate-spin" />
            Combined interview running — all questions will appear in one card.
          </div>
          {pendingQuestion && (
            <div className="mt-2">
              <AskUserQuestionCard questions={pendingQuestion.questions} onSubmit={onAnswerPending} />
            </div>
          )}
        </div>
      )}
      <ul className="space-y-1">
        {plan.phases.map((phase) => {
          const title = idToTitle[phase.execution_id] ?? phase.execution_id;
          const needsInterview = isRunnablePhase(phase) && phase.interview_status === "pending";
          const interviewing = interviewingId === phase.execution_id;
          const skipping = skippingId === phase.execution_id;
          return (
            <li key={phase.execution_id} className="rounded px-1.5 py-1 text-xs">
              <div className="flex items-center gap-2">
                <span className="flex-1 truncate text-foreground" title={phase.execution_id}>
                  {title}
                </span>
                {needsInterview ? (
                  <span className="flex shrink-0 items-center gap-1">
                    <button
                      onClick={() => onInterview(phase.execution_id)}
                      disabled={skippingId !== null || interviewingId !== null || batchInterviewing}
                      className="rounded px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:opacity-50"
                    >
                      {interviewing ? <Loader2 size={10} className="animate-spin" /> : "Run interview"}
                    </button>
                    <button
                      onClick={() => onSkip(phase.execution_id)}
                      disabled={skippingId !== null || interviewingId !== null || batchInterviewing}
                      className="rounded px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:opacity-50"
                    >
                      {skipping ? <Loader2 size={10} className="animate-spin" /> : "Skip"}
                    </button>
                  </span>
                ) : (
                  <span className="shrink-0 text-[10px] text-muted-foreground">
                    {INTERVIEW_STATUS_LABEL[phase.interview_status] ?? phase.interview_status}
                  </span>
                )}
              </div>
              {/* Running turn: live status + the parked question card, inline. */}
              {interviewing && (
                <div className="mt-1.5 rounded bg-accent/40 px-2.5 py-2">
                  <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                    <Loader2 size={11} className="animate-spin" />
                    Interview turn running — a parked question will appear here.
                  </div>
                  {pendingQuestion && (
                    <div className="mt-2">
                      <AskUserQuestionCard
                        questions={pendingQuestion.questions}
                        onSubmit={onAnswerPending}
                      />
                    </div>
                  )}
                </div>
              )}
              {/* Pinned answers from a resolved interview. */}
              {!interviewing &&
                phase.interview.map((pinned) => (
                  <div
                    key={pinned.question}
                    className="mt-1 rounded bg-[var(--success)]/5 px-2 py-1 text-[11px] leading-relaxed"
                  >
                    <span className="text-muted-foreground">{pinned.question}</span>{" "}
                    <span className="font-medium text-foreground">{pinned.answer}</span>
                  </div>
                ))}
            </li>
          );
        })}
      </ul>
    </div>
  );
}


function StepConsent({
  plan,
  idToTitle,
  agents,
  consentConfirmed,
  setConsentConfirmed,
  hasPendingInterview,
}: {
  plan: RunPlan;
  idToTitle: Record<string, string>;
  agents: NamedAgentConfig[];
  consentConfirmed: boolean;
  setConsentConfirmed: (v: boolean) => void;
  hasPendingInterview: boolean;
}) {
  const idToAgentName = Object.fromEntries(agents.map((a) => [a.id, a.name]));
  const includesCode = plan.phases.some((phase) => (phase.phase_kind ?? "code-branch") === "code-branch");
  return (
    <div className="space-y-4">
      <div>
        <div className="mb-2 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground">
          Tonight&apos;s run
        </div>
        <ul className="space-y-0.5 text-xs">
          {plan.phases.map((phase, i) => (
            <li key={phase.execution_id} className="flex items-baseline gap-2">
              <span className="font-mono text-[10px] text-muted-foreground">{i + 1}.</span>
              <span className="min-w-0 flex-1 truncate text-foreground" title={phase.execution_id}>
                {idToTitle[phase.execution_id] ?? phase.execution_id}
              </span>
              {phase.phase_kind && phase.phase_kind !== "code-branch" && (
                <span className="shrink-0 text-[10px] text-muted-foreground">
                  {PHASE_KIND_LABEL[phase.phase_kind]}
                </span>
              )}
              {phase.assigned_agent && (
                <span
                  className="shrink-0 rounded bg-accent px-1.5 py-0.5 text-[10px] text-muted-foreground"
                  title={phase.assigned_agent}
                >
                  {idToAgentName[phase.assigned_agent] ?? phase.assigned_agent}
                </span>
              )}
              <span className="shrink-0 text-[10px] text-muted-foreground">
                {phase.assigned_agent_name ?? "default agent"}
              </span>
              <span className="shrink-0 text-[10px] text-muted-foreground">
                {INTERVIEW_STATUS_LABEL[phase.interview_status] ?? phase.interview_status}
              </span>
            </li>
          ))}
        </ul>
      </div>

      <div className="grid grid-cols-2 gap-x-4 gap-y-1.5 rounded-lg border border-border bg-card p-3 text-xs">
        <SummaryRow label="Stall policy">
          {plan.stall_policy === "halt" ? "Halt on stall" : "Continue independent phases"}
        </SummaryRow>
        {includesCode && (
          <SummaryRow label="Draft PRs">
            {plan.consent.draft_pr_authorized ? "Authorized" : "Not authorized"}
          </SummaryRow>
        )}
        <SummaryRow label="Tokens / phase">
          {(plan.budgets.per_phase_token_cap ?? 0).toLocaleString()}
        </SummaryRow>
        <SummaryRow label="Wall clock / phase">
          {Math.floor((plan.budgets.per_phase_wall_clock_secs ?? 0) / 60)} min
        </SummaryRow>
        <SummaryRow label="Total run">
          {Math.floor((plan.budgets.total_run_wall_clock_secs ?? 0) / 3600)} h
        </SummaryRow>
        <SummaryRow label="Phases">{plan.phases.length}</SummaryRow>
        <SummaryRow label="Concurrent phases">{plan.max_concurrency}</SummaryRow>
      </div>

      {hasPendingInterview && (
        <p className="rounded bg-amber-500/5 px-2.5 py-2 text-[11px] leading-relaxed text-[var(--warning)]">
          Run or skip each pending interview before you start the run.
        </p>
      )}

      <label className="flex cursor-pointer items-start gap-2 text-xs leading-relaxed">
        <input
          type="checkbox"
          checked={consentConfirmed}
          onChange={(e) => setConsentConfirmed(e.target.checked)}
          className="mt-0.5 size-3.5"
        />
        <span>
          I authorize this unattended run to allow safe project actions and stop phases that exceed their budgets.
          {plan.consent.draft_pr_authorized && " I authorize LoopDeck to open draft PRs."}
        </span>
      </label>
    </div>
  );
}

function SummaryRow({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="flex items-baseline justify-between gap-2">
      <span className="text-muted-foreground">{label}</span>
      <span className="font-medium text-foreground">{children}</span>
    </div>
  );
}
