import { canResumeRun, isRecoveredPhase, isStoppedPhase } from "./lastRun.ts";
import { sortEpics } from "./utils.ts";
import type { Epic, LocalTaskPlacement, LocalTaskView, Prd, PrdLoop, PrdPhase, PrdStatus, ProgressSnapshot, RunPhase, RunQueueStatus } from "../types";

export const boardColumns = [
  { id: "backlog", label: "Backlog", status: "backlog" },
  { id: "shortlist", label: "Shortlist", status: "shortlisted" },
  { id: "active", label: "In progress", status: "in_progress" },
  { id: "review", label: "In review", status: null },
  { id: "attention", label: "Needs attention", status: "needs_attention" },
  { id: "done", label: "Done", status: "completed" },
] as const satisfies readonly { id: string; label: string; status: PrdStatus | null }[];

export type BoardColumn = typeof boardColumns[number]["id"];

export function canMoveBoardCard(card: ProjectBoardCard, column: BoardColumn) {
  if (column === card.column || column === "review" || card.activity) return false;
  if (card.total > 0 && card.completed === card.total) return false;
  if (card.column === "review" && (column === "backlog" || !card.nextPhase)) return false;
  if (card.review && card.review.kind !== "checklist") return false;
  return column !== "done" || card.canComplete;
}

const placementColumns: Record<LocalTaskPlacement, BoardColumn> = {
  backlog: "backlog",
  shortlist: "shortlist",
  in_progress: "active",
  done: "done",
};

function attemptColumn({ task, question }: Pick<LocalTaskView, "task" | "question">): BoardColumn | undefined {
  const status = task.attempts[task.attempts.length - 1]?.status;
  if (!status) return;
  if (status === "running" && !question) return "active";
  return status === "ready" ? "review" : "attention";
}

export function taskColumn(view: Pick<LocalTaskView, "task" | "question">): BoardColumn {
  const { placement, attempts } = view.task;
  const running = attempts[attempts.length - 1]?.status === "running";
  if (placement === "done" && !running) return "done";
  return attemptColumn(view) ?? placementColumns[placement];
}

export function taskPlacementFor(view: Pick<LocalTaskView, "task" | "question">, column: BoardColumn): LocalTaskPlacement | undefined {
  const { attempts } = view.task;
  if (column === taskColumn(view) || attempts[attempts.length - 1]?.status === "running") return;
  if (attempts.length > 0 && column !== "done") return column === attemptColumn(view) ? "backlog" : undefined;
  return (Object.keys(placementColumns) as LocalTaskPlacement[]).find(placement => placementColumns[placement] === column);
}

type PlanningReview = {
  kind: "link" | "recovery" | "resume" | "active-loop" | "closed" | "checklist";
  reason: string;
  phase?: PrdPhase;
};

export interface ProjectBoardCard {
  id: string;
  epic: Epic;
  prd: Prd;
  nextPhase?: PrdPhase;
  completed: number;
  inReview: number;
  total: number;
  complete: (loop: PrdLoop) => boolean;
  queueable: (loop: PrdLoop) => boolean;
  /** Ready to run once it gets the stable ID that run plans join on. */
  needsId: (loop: PrdLoop) => boolean;
  canComplete: boolean;
  column: BoardColumn;
  shortlisted: boolean;
  review?: PlanningReview;
  activity?: string;
}

type Recommendation =
  | { kind: "next"; card: ProjectBoardCard }
  | { kind: "review"; review: PlanningReview; card?: ProjectBoardCard }
  | { kind: "priority" };

const reviewPriority: Record<PlanningReview["kind"], number> = {
  link: 0, "active-loop": 1, resume: 2, recovery: 3, closed: 4, checklist: 5,
};

function reviewRunPhase(phase: RunPhase, run: RunQueueStatus, progress: ProgressSnapshot, hasActiveLoop: boolean): PlanningReview | undefined {
  const { execution, delivery } = progress.loops[phase.execution_id] ?? {};
  if (phase.status === "delivered") return { kind: "link", reason: "Link delivered work in the run queue" };
  if (isStoppedPhase(phase)) {
    if (delivery === "in_review" || delivery === "shipped") return;
    if (!run.active && (execution === "in_progress" || execution === "queued" || execution === "completed")) return;
    return { kind: "recovery", reason: "Review the stopped loop in the run queue" };
  }
  if (!run.active && isRecoveredPhase(phase) &&
    (execution !== "completed" || progress.active_loop_id === phase.execution_id)) {
    if (hasActiveLoop) return { kind: "active-loop", reason: "Complete or abandon the active loop before resuming the saved run" };
    return canResumeRun(run)
      ? { kind: "resume", reason: "Resume the saved run from Overview" }
      : { kind: "recovery", reason: "Review the saved run in the run queue" };
  }
}

export function projectPlanning({ epics, progress, shortlist, run, recommendationsReady }: {
  epics: Epic[];
  progress: ProgressSnapshot;
  shortlist: string[];
  run?: RunQueueStatus | null;
  recommendationsReady: boolean;
}): {
  lanes: { epic: Epic; cards: ProjectBoardCard[] }[];
  recommendation: Recommendation | null;
} {
  const planPhases = run?.plan?.phases ?? [];
  const phasesById = new Map(planPhases.map(phase => [phase.execution_id, phase]));
  const runReviews = new Map<string, PlanningReview>();
  if (run && planPhases.length > 0) {
    const hasActiveLoop = Boolean(progress.active_loop_id)
      || Object.values(progress.loops).some(loop => loop.execution === "in_progress")
      || progress.unmatched.some(loop => loop.execution === "in_progress");
    for (const phase of planPhases) {
      const review = reviewRunPhase(phase, run, progress, hasActiveLoop);
      if (review) runReviews.set(phase.execution_id, review);
    }
  }

  const matchedIds = new Set<string>();
  const lanes = sortEpics(epics).filter(epic => epic.status !== "abandoned").map(epic => ({
    epic,
    cards: [...epic.prds].sort((a, b) => (a.order ?? Infinity) - (b.order ?? Infinity) || a.slug.localeCompare(b.slug))
      .map((prd): ProjectBoardCard => {
        const id = `${epic.slug}/${prd.slug}`;
        const shortlisted = prd.status === "shortlisted" ||
          ((prd.status === "accepted" || prd.status === "proposed") && shortlist.includes(id));
        const execution = (loop: PrdLoop) => loop.id ? progress.loops[loop.id] : undefined;
        const complete = (loop: PrdLoop) => execution(loop)?.complete ?? loop.checked;
        const reviewing = (loop: PrdLoop) => !complete(loop) && execution(loop)?.delivery === "in_review";
        const closed = (loop: PrdLoop) => !complete(loop) && execution(loop)?.delivery === "closed";
        const queueable = (loop: PrdLoop) => Boolean(
          loop.id && !complete(loop) && !reviewing(loop) && !loop.done_in_history
          && epic.status !== "completed" && prd.status !== "completed"
          && progress.active_loop_id !== loop.id
          && (!phasesById.has(loop.id) || (closed(loop) && phasesById.get(loop.id)?.status === "completed"))
          && !execution(loop)?.discrepancy
          && (execution(loop)?.execution !== "completed" || closed(loop))
          && execution(loop)?.execution !== "in_progress"
          && execution(loop)?.execution !== "queued",
        );
        const needsId = (loop: PrdLoop) => !loop.id && !complete(loop) && !loop.done_in_history
          && epic.status !== "completed" && prd.status !== "completed";
        const nextPhase = prd.phases.find(phase => phase.loops.some(loop => !complete(loop) && !reviewing(loop)));
        const tasks = prd.phases.flatMap(phase => phase.loops);
        const completed = tasks.filter(complete).length;
        const inReview = tasks.filter(reviewing).length;
        const allDone = tasks.length > 0 && completed === tasks.length;
        const statuses = new Set<RunPhase["status"]>();
        let review: PlanningReview | undefined;

        for (const phase of prd.phases) {
          for (const loop of phase.loops) {
            if (!loop.id) continue;
            matchedIds.add(loop.id);
            const status = phasesById.get(loop.id)?.status;
            if (status) statuses.add(status);

            const evidence = execution(loop);
            const missingCompletion = status === "completed" && !complete(loop) && !reviewing(loop) && !run?.active &&
              evidence?.execution !== "in_progress" && evidence?.execution !== "queued";
            let itemReview = runReviews.get(loop.id);
            if (!itemReview && closed(loop) && (!status || status === "completed")) {
              itemReview = { kind: "closed", reason: "Pull request closed without merging" };
            }
            if (!itemReview && (evidence?.discrepancy || missingCompletion)) {
              itemReview = { kind: "checklist", reason: "Checklist and execution disagree" };
            }
            if (itemReview && (!review || reviewPriority[itemReview.kind] < reviewPriority[review.kind])) {
              review = { ...itemReview, phase };
            }
          }
        }

        const active = statuses.has("running") || tasks.some(loop =>
          (loop.id && loop.id === progress.active_loop_id) || execution(loop)?.execution === "in_progress",
        );
        const waiting = statuses.has("waiting");
        const queued = statuses.has("queued") || tasks.some(loop => execution(loop)?.execution === "queued");
        if (!review) {
          if (prd.status === "completed" && nextPhase) review = { kind: "checklist", reason: "Marked complete with open loops", phase: nextPhase };
          else if (epic.status === "completed" && prd.status !== "completed" && !allDone) review = { kind: "checklist", reason: "Epic is complete, but PRD status is still open", phase: nextPhase };
        }

        const activity = active ? "Loop running" : waiting ? "Waiting on a dependency" : queued ? "Loop queued" : undefined;
        const manualColumn = boardColumns.find(column => column.status === prd.status)?.id;
        let column: BoardColumn = shortlisted ? "shortlist" : "backlog";
        if (active) column = "active";
        else if (review && review.kind !== "checklist") column = "attention";
        else if (activity) column = "active";
        else if (allDone) column = "done";
        else if (review && (!manualColumn || manualColumn === "done")) column = "attention";
        else if (manualColumn) column = manualColumn;
        if (inReview > 0 && !active && !activity && !review && (!nextPhase || column === "backlog")) column = "review";
        const canComplete = !nextPhase && inReview === 0 && !tasks.some(loop => execution(loop)?.discrepancy);
        return { id, epic, prd, nextPhase, completed, inReview, total: tasks.length, complete, queueable, needsId, canComplete, column, shortlisted, review, activity };
      }),
  }));

  if (!recommendationsReady) return { lanes, recommendation: null };

  const cards = lanes.flatMap(lane => lane.cards);
  const eligible = cards.filter(card => card.column === "shortlist" && card.nextPhase && !card.review);
  const next = shortlist.map(id => eligible.find(card => card.id === id)).find(card => card !== undefined) ?? eligible[0];
  if (next) return { lanes, recommendation: { kind: "next", card: next } };

  const reviews = cards.flatMap(card => card.review ? [{ card, review: card.review }] : []);
  const unmatchedReviews = [...runReviews].flatMap(([id, review]) => matchedIds.has(id) ? [] : [{ review }]);
  const [action] = [...reviews, ...unmatchedReviews].sort((a, b) => reviewPriority[a.review.kind] - reviewPriority[b.review.kind]);
  return { lanes, recommendation: action ? { kind: "review", ...action } : { kind: "priority" } };
}
