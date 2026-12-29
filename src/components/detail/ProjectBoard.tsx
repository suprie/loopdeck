import { memo, useId, useMemo, useRef, useState, type Dispatch, type SetStateAction } from "react";
import { Link } from "@tanstack/react-router";
import { ArrowRight, Plus, RefreshCw, Search } from "lucide-react";
import { useProjectBoard, useProjectBoardMutations } from "../../hooks/useProjectBoard";
import { useProjectTasks } from "../../hooks/useProjectTasks";
import { boardColumns, canMoveBoardCard, projectPlanning, taskColumn, taskPlacementFor, type BoardColumn, type ProjectBoardCard } from "../../lib/projectPlanning";
import type { Epic, Prd, PrdLoop, PrdPhase, LocalTaskView, ProgressSnapshot, RunQueueStatus } from "../../types";
import { editLocalTask } from "../../lib/tauri";
import { formatLoopCounts, hasConfirmedPullRequest } from "../../lib/utils";
import { ExternalLink } from "../shared/ExternalLink";
import { Button } from "../ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "../ui/dialog";
import { PlanTonightWizard } from "./PlanTonightWizard";
import { NewTaskDialog, ProjectTaskDialog, ProjectTaskRow, taskTitle } from "./ProjectTaskCards";

type BoardDestination = "runs-live" | "loops" | "overview" | "agent";

interface RunDraft {
  ids: string[];
  usable: boolean;
  canReview: boolean;
  toggle: (card: ProjectBoardCard, loops: PrdLoop[]) => void;
  review: () => void;
}

function reviewDestination(kind: NonNullable<ProjectBoardCard["review"]>["kind"]): BoardDestination | undefined {
  if (kind === "resume") return "overview";
  if (kind === "active-loop") return "loops";
  if (kind === "recovery" || kind === "link") return "runs-live";
}

export function ProjectBoard({ projectPath, run, runFailed = false, runRefreshing = false, onRefreshRun, onNavigate, onAsk, runDraftIds, setRunDraftIds }: {
  projectPath: string;
  run?: RunQueueStatus | null;
  runFailed?: boolean;
  runRefreshing?: boolean;
  onRefreshRun?: () => void;
  onNavigate?: (tab: BoardDestination) => void;
  onAsk: (question: string) => void;
  runDraftIds: string[];
  setRunDraftIds: Dispatch<SetStateAction<string[]>>;
}) {
  const { data, error, recommendationsReady, refresh, revision } = useProjectBoard(projectPath, run, runFailed, runRefreshing);
  const { assignLoopIds, clearMoveError, editPrdCheck, moveError, moveNotice, movePrd, moving } = useProjectBoardMutations(projectPath, refresh);
  const taskBoard = useProjectTasks(projectPath, revision);
  const [taskDialog, setTaskDialog] = useState<string | null>(null);
  const taskTrigger = useRef<HTMLButtonElement>(null);
  const [taskNotice, setTaskNotice] = useState<string>();
  const importNoticeKey = `loopdeck:task-import-seen:${projectPath}`;
  const [importSeen, setImportSeen] = useState(() => {
    try { return localStorage.getItem(importNoticeKey) === "true"; } catch { return false; }
  });
  const importedTasks = taskBoard.list?.imported_board_tasks;
  const [query, setQuery] = useState("");
  const [showDone, setShowDone] = useState(false);
  const [selection, setSelection] = useState<string | null>(null);
  const [plannerSelection, setPlannerSelection] = useState<string[] | null>(null);
  const [draggedId, setDraggedId] = useState<string>();
  const [hoveredColumn, setHoveredColumn] = useState<BoardColumn>();
  const lastSelection = useRef<string | null>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const inspectCard = (id: string) => {
    lastSelection.current = id;
    clearMoveError();
    setSelection(id);
  };
  const storageKey = `loopdeck:board-shortlist:${projectPath}`;
  const [shortlist, setShortlist] = useState<string[]>(() => {
    try {
      const saved: unknown = JSON.parse(localStorage.getItem(storageKey) ?? "[]");
      return Array.isArray(saved) ? saved.filter((id): id is string => typeof id === "string") : [];
    } catch {
      return [];
    }
  });

  const { lanes, recommendation } = useMemo(() => data
    ? projectPlanning({ ...data, shortlist, run, recommendationsReady })
    : { lanes: [], recommendation: null }, [data, shortlist, run, recommendationsReady]);

  const projectCards = useMemo(() => lanes.flatMap(lane => lane.cards), [lanes]);
  const queueableLoops = useMemo(() => new Map(projectCards.flatMap(card => card.prd.phases.flatMap(phase =>
    phase.loops.filter(card.queueable).map(loop => [loop.id!, loop.title] as const),
  ))), [projectCards]);
  const eligibleDraftIds = useMemo(() => runDraftIds.filter(id => queueableLoops.has(id)), [queueableLoops, runDraftIds]);
  const canReviewRun = recommendationsReady && !run?.active && eligibleDraftIds.length > 0;
  const runDraft = useMemo<RunDraft>(() => ({
    ids: eligibleDraftIds,
    usable: recommendationsReady && !moving,
    canReview: canReviewRun,
    toggle: (card, loops) => {
      const ids = loops.flatMap(loop => loop.id ?? []);
      const missing = loops.filter(card.needsId);
      if (missing.length > 0) {
        setRunDraftIds(previous => [...new Set([...previous, ...ids])]);
        void assignLoopIds(card, missing, id => setRunDraftIds(previous => [...new Set([...previous, id])]));
        return;
      }
      setRunDraftIds(previous => {
        const eligible = previous.filter(id => queueableLoops.has(id));
        return ids.every(id => eligible.includes(id))
          ? eligible.filter(id => !ids.includes(id))
          : [...new Set([...eligible, ...ids])];
      });
    },
    review: () => {
      if (!canReviewRun) return;
      setSelection(null);
      setPlannerSelection(eligibleDraftIds);
    },
  }), [assignLoopIds, eligibleDraftIds, moving, recommendationsReady, canReviewRun, setRunDraftIds, queueableLoops]);
  const detailsProps: BoardDetailsProps = {
    progress: data?.progress,
    projectPath,
    evidenceCurrent: recommendationsReady,
    onAsk,
    runDraft,
    moving,
    moveError,
    onCheck: editPrdCheck,
  };
  const selected = projectCards.find((card) => card.id === selection);
  const dragged = projectCards.find((card) => card.id === draggedId);
  const selectedEpic = lanes.find(({ epic }) => `epic:${epic.slug}` === selection);
  const upNext = recommendation?.kind === "next" ? recommendation.card : undefined;
  const review = recommendation?.kind === "review" ? recommendation : undefined;
  const highlighted = upNext ?? review?.card;
  const unmatchedDestination = review && !highlighted ? reviewDestination(review.review.kind) : undefined;
  const search = query.trim().toLowerCase();
  const tasks = taskBoard.list?.tasks ?? [];
  const visibleTasks = tasks.filter(view => (showDone || taskColumn(view) !== "done") && view.task.prompt.toLowerCase().includes(search));
  const selectedTask = tasks.find(({ task }) => task.id === taskDialog);
  const taskDialogProps = {
    projectPath,
    disabled: taskBoard.saving || !!taskBoard.loadError,
    error: taskBoard.editError ?? taskBoard.loadError,
    mutate: taskBoard.mutate,
    onClose: () => setTaskDialog(null),
    onRestoreFocus: () => {
      (document.getElementById(`project-task-${taskDialog}`) ?? taskTrigger.current ?? searchInput.current)?.focus();
    },
  };
  const doneCount = projectCards.filter((card) => card.column === "done").length + tasks.filter(view => taskColumn(view) === "done").length;
  const visibleLanes = lanes.map((lane) => ({
    ...lane,
    cards: lane.cards.filter((card) => (showDone || card.column !== "done") &&
      `${lane.epic.title} ${prdTitle(card.prd)} ${card.prd.slug} ${card.prd.description} ${card.prd.phases.map((phase) => phase.name).join(" ")}`.toLowerCase().includes(search)),
  })).filter((lane) => lane.cards.length > 0);
  const hasSavedWork = run?.plan?.phases.some(phase => phase.status === "queued" || phase.status === "waiting");

  function clearDrag() {
    setDraggedId(undefined);
    setHoveredColumn(undefined);
  }

  function moveCard(card: ProjectBoardCard, column: BoardColumn) {
    const target = boardColumns.find(candidate => candidate.id === column);
    if (!target?.status || !recommendationsReady || !canMoveBoardCard(card, column)) return;
    return movePrd(card, target.status, prdTitle(card.prd), target.label, () => {
      const next = shortlist.filter(id => id !== card.id);
      if (column === "shortlist") next.push(card.id);
      setShortlist(next);
      try { localStorage.setItem(storageKey, JSON.stringify(next)); } catch {}
      if (column === "done") setShowDone(true);
    });
  }

  async function moveTask(view: LocalTaskView, column: BoardColumn) {
    const placement = taskPlacementFor(view, column);
    if (!placement) return;
    const moved = await taskBoard.mutate(() => editLocalTask(projectPath, view.task.id, { kind: "move", placement }));
    if (!moved) return;
    setTaskNotice(`${taskTitle(view)} moved to ${boardColumns.find(({ id }) => id === column)?.label}.`);
    if (column === "done") setShowDone(true);
  }

  return (
    <section aria-labelledby="project-board-title" className="mx-auto w-full max-w-[1500px]">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h2 id="project-board-title" className="font-display text-2xl">Planning board</h2>
        <div className="flex flex-wrap gap-2">
          <Button ref={taskTrigger} type="button" size="sm" disabled={taskBoard.saving || !!taskBoard.loadError || !taskBoard.list}
            onClick={() => { taskBoard.clearEditError(); setTaskDialog("new"); }}>
            <Plus size={14} aria-hidden /> New task
          </Button>
          {hasSavedWork && onNavigate && (
            <Button type="button" size="sm" variant="outline" onClick={() => onNavigate("runs-live")}>Open saved plan</Button>
          )}
          <button type="button" onClick={() => {
          refresh();
          onRefreshRun?.();
        }}
          className="inline-flex min-h-8 items-center gap-1.5 rounded-md border border-border px-2.5 text-xs text-muted-foreground hover:bg-accent hover:text-foreground">
          <RefreshCw size={13} /> Refresh
          </button>
        </div>
      </div>
      {error && <p role="alert" className="mt-3 text-sm text-destructive">
        {error} {data ? "Showing the last loaded board. Refresh to try again." : "Refresh to try again."}
      </p>}
      {runFailed && <p role="alert" className="mt-3 text-sm text-destructive">
        Couldn’t refresh run status. Refresh the board to check for recommendations again.
      </p>}
      {moveError && !selected && !selectedEpic && <p role="alert" className="mt-3 text-sm text-destructive">{moveError}</p>}
      {taskBoard.loadError && <p role="alert" className="mt-3 text-sm text-destructive">Couldn’t load tasks. {taskBoard.loadError}</p>}
      {taskBoard.editError && !taskDialog && <p role="alert" className="mt-3 text-sm text-destructive">{taskBoard.editError}</p>}
      {taskBoard.list?.import_error && <p role="alert" className="mt-3 break-words text-sm text-destructive">
        Couldn’t import your earlier tasks. {taskBoard.list.import_error}
      </p>}
      {!!importedTasks && !importSeen && (
        <div role="status" className="mt-3 flex flex-wrap items-center justify-between gap-3 rounded-md border border-border bg-card px-3 py-2 text-sm">
          <p>Imported {importedTasks} {importedTasks === 1 ? "task" : "tasks"} from <code>docs/tasks.md</code>. You can delete that file once your other computers have imported it too.</p>
          <Button type="button" variant="ghost" size="sm" onClick={() => {
            setImportSeen(true);
            try { localStorage.setItem(importNoticeKey, "true"); } catch {}
          }}>Dismiss</Button>
        </div>
      )}
      <p role="status" className="sr-only">{moveNotice}</p>
      <p role="status" className="sr-only">{taskNotice}</p>
      {!error && !data && <p role="status" className="mt-4 text-sm text-muted-foreground">Loading project planning…</p>}
      {data && !error && !runFailed && !recommendationsReady && <p role="status" className="mt-4 text-sm text-muted-foreground">
        Checking progress and run status…
      </p>}
      {(data || taskBoard.list) && <>
        {highlighted && (
          <button type="button" onClick={() => inspectCard(highlighted.id)}
            className="mt-4 flex w-full items-center justify-between gap-3 rounded-lg border border-primary/25 bg-accent px-4 py-3 text-left hover:border-primary">
            <span className="min-w-0">
              <span className="block text-xs font-semibold text-primary">
                {upNext ? "Up next · Shortlist priority" : "Needs review"}
              </span>
              <span className="mt-1 block text-sm font-semibold capitalize">{prdTitle(highlighted.prd)}</span>
              <span className="block text-xs text-muted-foreground">
                {upNext ? upNext.nextPhase?.name : review?.review.reason}
              </span>
            </span>
            <ArrowRight aria-hidden size={16} className="shrink-0" />
          </button>
        )}
        {review && !highlighted && (
          <div className="mt-4 rounded-lg border border-primary/25 bg-accent px-4 py-3">
            <p className="text-xs font-semibold text-primary">Needs review</p>
            {unmatchedDestination && onNavigate ? (
              <button type="button" className="mt-1 min-h-8 text-left text-sm font-medium underline"
                onClick={() => onNavigate(unmatchedDestination)}>{review.review.reason}</button>
            ) : <p className="mt-1 text-sm">{review.review.reason}</p>}
          </div>
        )}
        {recommendation?.kind === "priority" && projectCards.some(card => card.column === "backlog" && card.nextPhase) && (
          <p className="mt-4 text-sm text-muted-foreground">Open a backlog card and add it to your shortlist to set a priority.</p>
        )}
        {eligibleDraftIds.length > 0 && (
          <div className="mt-4 flex flex-wrap items-start justify-between gap-3 rounded-md border border-border bg-card px-3 py-2">
            <div className="min-w-0">
              <p className="text-sm font-semibold">Run draft · {eligibleDraftIds.length} selected</p>
              <p className="break-words text-xs text-muted-foreground">{eligibleDraftIds.map(id => queueableLoops.get(id)).join(" · ")}</p>
              {run?.active && <p className="text-xs text-muted-foreground">Review this draft after the current run stops.</p>}
            </div>
            <div className="flex shrink-0 flex-wrap gap-2">
              <Button type="button" variant="ghost" size="sm" onClick={() => setRunDraftIds([])}>Clear</Button>
              <Button type="button" size="sm" disabled={!canReviewRun} onClick={runDraft.review}>Review run</Button>
            </div>
          </div>
        )}
        <div className="my-4 flex flex-wrap items-center gap-3">
          <label className="flex w-full max-w-72 items-center gap-2 rounded-md border border-border bg-card px-3 focus-within:ring-2 focus-within:ring-ring">
            <Search size={15} className="shrink-0 text-muted-foreground" />
            <input ref={searchInput} type="search" value={query} onChange={(event) => setQuery(event.target.value)}
              placeholder="Find a task, PRD, or phase" aria-label="Find a task, PRD, or phase"
              className="min-h-9 min-w-0 flex-1 bg-transparent text-sm outline-none" />
          </label>
          <label className="flex min-h-9 cursor-pointer items-center gap-2 text-xs text-muted-foreground">
            <input type="checkbox" checked={showDone} onChange={(event) => setShowDone(event.target.checked)} className="accent-primary" />
            Show completed ({doneCount})
          </label>
        </div>
        {visibleLanes.length === 0 && visibleTasks.length === 0 ? (
          <p className="rounded-lg border border-border p-5 text-sm text-muted-foreground">
            {search ? "No work matches your search." : doneCount ? "There’s no open work on this board. Show completed to see finished work." : "Add a task to get an idea out of your head."}
          </p>
        ) : (
          <div tabIndex={0} role="region" aria-label="Board swimlanes" className="overflow-x-auto rounded-lg border border-border focus-visible:outline-2 focus-visible:outline-ring">
            <table className="w-full min-w-[1080px] table-fixed border-collapse text-left">
              <thead className="bg-surface text-xs font-semibold">
                <tr>
                  <th scope="col" className="w-[15%] p-3">Work</th>
                  {boardColumns.map((column) => <th key={column.id} scope="col" className="border-l border-border p-3">{column.label}</th>)}
                </tr>
              </thead>
              <tbody>
                {visibleTasks.length > 0 && (
                  <ProjectTaskRow tasks={visibleTasks} disabled={taskBoard.saving || !!taskBoard.loadError}
                    onMove={(view, column) => void moveTask(view, column)}
                    onSelect={id => { taskBoard.clearEditError(); setTaskDialog(id); }} />
                )}
                {visibleLanes.map(({ epic, cards }) => (
                  <tr key={epic.slug} className="border-t border-border">
                    <th scope="row" className="break-words bg-surface/50 p-3 align-top text-sm font-semibold">
                      <button id={`board-card-epic:${epic.slug}`} type="button"
                        onClick={() => inspectCard(`epic:${epic.slug}`)}
                        className="break-words rounded text-left hover:text-primary hover:underline focus-visible:outline-2 focus-visible:outline-ring">
                        {epic.title}
                      </button>
                      <span className="mt-1 block text-xs font-normal text-muted-foreground">{epic.milestone === "unassigned" ? "No milestone" : epic.milestone}</span>
                    </th>
                    {boardColumns.map((column) => {
                      const acceptsDrop = Boolean(dragged && dragged.epic.slug === epic.slug && recommendationsReady && !moving && canMoveBoardCard(dragged, column.id));
                      return (
                      <td key={column.id} data-column={column.id}
                        className={`border-l border-border p-2 align-top ${acceptsDrop ? hoveredColumn === column.id ? "bg-accent ring-1 ring-inset ring-primary" : "bg-accent/40" : ""}`}
                        onDragOver={(event) => {
                          if (hoveredColumn !== (acceptsDrop ? column.id : undefined)) setHoveredColumn(acceptsDrop ? column.id : undefined);
                          if (!acceptsDrop) return;
                          event.preventDefault();
                          event.dataTransfer.dropEffect = "move";
                        }}
                        onDragLeave={(event) => {
                          if (event.relatedTarget instanceof Node && event.currentTarget.contains(event.relatedTarget)) return;
                          setHoveredColumn(undefined);
                        }}
                        onDrop={(event) => {
                          if (!acceptsDrop || !dragged) return;
                          event.preventDefault();
                          clearDrag();
                          void moveCard(dragged, column.id);
                        }}>
                        <div className="flex flex-col gap-2">
                          {cards.filter((card) => card.column === column.id).map((card) => (
                            <button key={card.id} id={`board-card-${card.id}`} type="button" onClick={() => inspectCard(card.id)}
                              draggable={recommendationsReady && !moving && boardColumns.some(target => canMoveBoardCard(card, target.id))}
                              onDragStart={(event) => {
                                event.dataTransfer.effectAllowed = "move";
                                event.dataTransfer.setData("text/plain", prdTitle(card.prd));
                                setDraggedId(card.id);
                              }}
                              onDragEnd={clearDrag}
                              className="block w-full break-words rounded-md border border-border bg-card p-2.5 text-left hover:border-primary focus-visible:outline-2 focus-visible:outline-ring data-[dragging=true]:opacity-50"
                              data-dragging={draggedId === card.id}>
                              <span className="block text-sm font-medium capitalize">{prdTitle(card.prd)}</span>
                              <span className="mt-1 block text-xs leading-relaxed text-muted-foreground">
                                {card.column === "active" && card.activity ? card.activity : card.review?.reason ?? card.nextPhase?.name ?? (card.inReview > 0 ? "Waiting for your review" : card.column === "done" ? "All work done" : "No checklist items")}
                              </span>
                              {card.total > 0 && <span className="mt-1.5 block text-[11px] text-muted-foreground">{formatLoopCounts({ completed: card.completed, in_review: card.inReview, total: card.total })}</span>}
                            </button>
                          ))}
                        </div>
                      </td>
                    ); })}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </>}
      {taskDialog === "new" && <NewTaskDialog {...taskDialogProps} onSaved={setTaskDialog} />}
      {selectedTask && <ProjectTaskDialog key={taskDialog} {...taskDialogProps} view={selectedTask} refresh={taskBoard.refresh} />}
      <Dialog open={!!(selected || selectedEpic)} onOpenChange={(open) => { if (!open) setSelection(null); }}>
        {(selected || selectedEpic) && (
          <DialogContent key={selection} className="max-h-[85vh] grid-rows-[auto_minmax(0,1fr)_auto] overflow-hidden"
            onCloseAutoFocus={(event) => {
              event.preventDefault();
              (document.getElementById(`board-card-${lastSelection.current}`) ?? searchInput.current)?.focus();
            }}>
            {selected ? (
              <BoardDetails {...detailsProps} card={selected}
                onMove={(column) => void moveCard(selected, column)}
                onNavigate={recommendationsReady ? onNavigate : undefined} />
            ) : selectedEpic && (
              <EpicDetails {...detailsProps} {...selectedEpic} />
            )}
          </DialogContent>
        )}
      </Dialog>
      {plannerSelection && data && (
        <PlanTonightWizard
          projectPath={projectPath}
          epics={data.epics}
          open
          onOpenChange={(open) => { if (!open) setPlannerSelection(null); }}
          initialSelection={plannerSelection}
          permittedIds={new Set(queueableLoops.keys())}
          savedPlan={run?.plan}
          canPlan={recommendationsReady && !run?.active}
          activeLoop={Boolean(data.progress.active_loop_id)}
          onPlanCreated={() => setRunDraftIds([])}
          onSaved={() => {
            setPlannerSelection(null);
            onRefreshRun?.();
            onNavigate?.("runs-live");
          }}
          onStarted={() => {
            setPlannerSelection(null);
            onRefreshRun?.();
            onNavigate?.("runs-live");
          }}
        />
      )}
    </section>
  );
}

function prdTitle(prd: Prd) {
  return prd.slug.replace(/^prd-/, "").replaceAll("-", " ");
}

interface BoardDetailsProps {
  progress?: ProgressSnapshot;
  projectPath: string;
  evidenceCurrent: boolean;
  onAsk: (question: string) => void;
  runDraft: RunDraft;
  moving: boolean;
  moveError?: string;
  onCheck: (card: ProjectBoardCard, loop: PrdLoop, checked: boolean) => void;
}

function BoardDetails({ card, progress, projectPath, onMove, moving, moveError, onNavigate, evidenceCurrent, onAsk, runDraft, onCheck }: BoardDetailsProps & {
  card: ProjectBoardCard;
  onMove: (column: BoardColumn) => void;
  onNavigate?: (tab: BoardDestination) => void;
}) {
  const [selectingRun, setSelectingRun] = useState(false);
  const destination = card.review && reviewDestination(card.review.kind);
  const phase = card.review?.phase ?? card.nextPhase;
  const moveTargets = boardColumns.filter(column => canMoveBoardCard(card, column.id));
  const currentColumn = boardColumns.find(column => column.id === card.column);
  return (
    <>
      <DialogHeader>
        <DialogTitle className="capitalize">{prdTitle(card.prd)}</DialogTitle>
        <DialogDescription>{card.epic.title} · {currentColumn?.label}{card.prd.order !== undefined ? ` · PRD order ${card.prd.order}` : ""}</DialogDescription>
      </DialogHeader>
      <div className="min-h-0 space-y-3 overflow-y-auto text-sm">
        {card.prd.description && <p className="text-muted-foreground">{card.prd.description}</p>}
        {moveError && <p role="alert" className="text-destructive">{moveError}</p>}
        {card.review && <p className="text-warning">{card.review.reason}</p>}
        {card.activity && <p className="text-muted-foreground">{card.activity}</p>}
        <PhaseList card={card} openPhase={phase} runDraft={selectingRun ? runDraft : undefined}
          progress={progress} editable={evidenceCurrent && !moving} onCheck={onCheck} />
        <PlanningQuestionForm kind="PRD" context={[
          `Epic: ${card.epic.title}`,
          `PRD: ${card.prd.slug} (docs/epics/${card.epic.slug}/${card.prd.file})`,
          `PRD status: ${card.prd.status}`,
          phase && `Relevant phase: ${phase.name}`,
          card.review && `Needs attention: ${card.review.reason}`,
          card.activity && `Run activity: ${card.activity}`,
        ]} evidenceCurrent={evidenceCurrent} onAsk={onAsk} />
      </div>
      <div className="flex flex-wrap items-center gap-3">
        <RunWithAiActions cards={[card]} runDraft={runDraft} selecting={selectingRun}
          onToggle={() => setSelectingRun(value => !value)} />
        {destination && onNavigate && <Button type="button" size="sm" onClick={() => onNavigate(destination)}>
          {destination === "overview" ? "Open Overview" : destination === "loops" ? "Open Loops" : "Open run queue"}
        </Button>}
        {(card.column === "shortlist" || card.column === "backlog") && (
          <Button type="button" size="sm" disabled={!evidenceCurrent || moving}
            onClick={() => onMove(card.column === "shortlist" ? "backlog" : "shortlist")}>
            {card.column === "shortlist" ? "Remove from shortlist" : "Add to shortlist"}
          </Button>
        )}
        {moveTargets.length > 0 && (
          <label className="flex items-center gap-2 text-xs text-muted-foreground">
            Move to
            <select className="min-h-8 rounded-md border border-border bg-card px-2 text-foreground"
              value={card.column} disabled={!evidenceCurrent || moving} onChange={(event) => {
                const target = moveTargets.find(column => column.id === event.target.value);
                if (target) onMove(target.id);
              }}>
              <option value={card.column}>{currentColumn?.label}</option>
              {moveTargets.map(column => <option key={column.id} value={column.id}>{column.label}</option>)}
            </select>
          </label>
        )}
        <Button asChild size="sm" variant="outline">
          <Link to="/spec/$relPath" params={{ relPath: encodeURIComponent(`${card.epic.slug}/${card.prd.file}`) }}
            search={{ projectPath }}>
            Open PRD
          </Link>
        </Button>
      </div>
    </>
  );
}

function EpicDetails({ epic, progress, cards, projectPath, evidenceCurrent, onAsk, runDraft, moving, moveError, onCheck }: BoardDetailsProps & {
  epic: Epic;
  cards: ProjectBoardCard[];
}) {
  const [selectingRun, setSelectingRun] = useState(false);
  const attention = cards.filter(card => card.review);
  return (
    <>
      <DialogHeader>
        <DialogTitle>{epic.title}</DialogTitle>
        <DialogDescription>Expand a PRD to update its checklist.</DialogDescription>
      </DialogHeader>
      <div className="min-h-0 space-y-3 overflow-y-auto text-sm">
        {epic.description && <p className="text-muted-foreground">{epic.description}</p>}
        {moveError && <p role="alert" className="text-destructive">{moveError}</p>}
        {attention.length > 0 && (
          <ul aria-label="PRDs that need attention" className="space-y-1 text-warning">
            {attention.map(card => <li key={card.id}><span className="capitalize">{prdTitle(card.prd)}</span> · {card.review?.reason}</li>)}
          </ul>
        )}
        {cards.filter(card => card.prd.phases.length > 0).map(card => (
          <details key={card.id} className="border-t border-border pt-2">
            <summary className="cursor-pointer font-medium capitalize">{prdTitle(card.prd)}</summary>
            <div className="mt-2 space-y-2 pl-3">
              <PhaseList card={card} openPhase={card.nextPhase} runDraft={selectingRun ? runDraft : undefined}
                progress={progress} editable={evidenceCurrent && !moving} onCheck={onCheck} />
            </div>
          </details>
        ))}
        <PlanningQuestionForm kind="epic" evidenceCurrent={evidenceCurrent} context={[
          `Epic: ${epic.title} (docs/epics/${epic.slug}/README.md)`,
          `Epic status: ${epic.status}`,
          ...attention.slice(0, 5).map(card => `Needs attention in ${card.prd.slug}: ${card.review?.reason}`),
          attention.length > 5 && `${attention.length - 5} additional PRDs need attention. Check the epic for details.`,
        ]} onAsk={onAsk} />
      </div>
      <div className="flex flex-wrap gap-2">
        <RunWithAiActions cards={cards} runDraft={runDraft} selecting={selectingRun}
          onToggle={() => setSelectingRun(value => !value)} />
        <Button asChild size="sm" variant="outline">
          <Link to="/spec/$relPath" params={{ relPath: encodeURIComponent(`${epic.slug}/README.md`) }}
            search={{ projectPath }}>Open epic</Link>
        </Button>
      </div>
    </>
  );
}

interface PhaseListProps {
  card: ProjectBoardCard;
  progress?: ProgressSnapshot;
  runDraft?: RunDraft;
  editable: boolean;
  onCheck: BoardDetailsProps["onCheck"];
}

function PhaseList({ openPhase, ...props }: PhaseListProps & { openPhase?: PrdPhase }) {
  return props.card.prd.phases.map((phase, index) => (
    <PhaseChecklist key={index} phase={phase} open={phase === openPhase} {...props} />
  ));
}

const PhaseChecklist = memo(function PhaseChecklist({ card, phase, open, progress, runDraft, editable, onCheck }: PhaseListProps & {
  phase: PrdPhase;
  open: boolean;
}) {
  const [initiallyOpen] = useState(open);
  const runnable = runDraft ? phase.loops.filter(loop => canAddToRun(card, loop)) : [];
  const inRun = (loop: PrdLoop) => Boolean(loop.id && runDraft?.ids.includes(loop.id));
  return (
    <details open={initiallyOpen} className="border-t border-border pt-2">
      <summary className="cursor-pointer font-medium">{phase.name} · {phase.loops.filter(card.complete).length}/{phase.loops.length}</summary>
      {runDraft && runnable.length > 0 && (
        <Button type="button" variant="outline" size="sm" className="mt-2" disabled={!runDraft.usable}
          onClick={() => runDraft.toggle(card, runnable)}>{runnable.every(inRun) ? "Remove phase from run" : "Add phase to run"}</Button>
      )}
      <ul className="mt-2 space-y-2">
        {phase.loops.map((loop, i) => {
          const evidence = loop.id ? progress?.loops[loop.id] : undefined;
          return (
          <li key={loop.id ?? i} className="flex flex-wrap items-start justify-between gap-2 leading-relaxed text-muted-foreground">
            <label className="flex cursor-pointer items-start gap-2">
              <input type="checkbox" checked={card.complete(loop)} disabled={!editable || hasConfirmedPullRequest(evidence)}
                onChange={event => onCheck(card, loop, event.target.checked)} className="mt-1 accent-primary" />
              <span>{loop.title}</span>
            </label>
            {evidence?.pr_url && (
              <ExternalLink href={evidence.pr_url} className="text-xs underline hover:text-foreground"
                title={evidence.pr_checked_at ? `Checked ${new Date(evidence.pr_checked_at).toLocaleString()}` : "Not checked on GitHub yet"}>
                {evidence.delivery === "shipped" ? "Merged" : evidence.delivery === "closed" ? "Closed" : "In review"}
                <span className="sr-only"> pull request for {loop.title}</span>
              </ExternalLink>
            )}
            {runDraft && canAddToRun(card, loop) && (
              <Button type="button" size="sm" variant="ghost" aria-pressed={inRun(loop)}
                aria-label={`Include ${loop.title} in run`} disabled={!runDraft.usable} onClick={() => runDraft.toggle(card, [loop])}>
                {inRun(loop) ? "Remove from run" : "Add to run"}
              </Button>
            )}
          </li>
          );
        })}
      </ul>
    </details>
  );
});

function canAddToRun(card: ProjectBoardCard, loop: PrdLoop) {
  return card.queueable(loop) || card.needsId(loop);
}

function RunWithAiActions({ cards, runDraft, selecting, onToggle }: {
  cards: ProjectBoardCard[];
  runDraft: RunDraft;
  selecting: boolean;
  onToggle: () => void;
}) {
  const hasWork = cards.some(card => card.prd.phases.some(phase => phase.loops.some(loop => canAddToRun(card, loop))));
  return (
    <>
      <p role="status" className={selecting && runDraft.ids.length === 0 ? "basis-full text-xs text-muted-foreground" : "sr-only"}>
        {selecting && runDraft.ids.length === 0 && (hasWork
          ? "Expand a phase, then add the phase or individual items to the run."
          : "There’s nothing to run here. Items that are done, in review, or already in a run can’t be added.")}
      </p>
      <Button type="button" size="sm" variant="outline" aria-pressed={selecting} onClick={onToggle}>
        Run with AI
      </Button>
      {selecting && runDraft.ids.length > 0 && (
        <Button type="button" size="sm" disabled={!runDraft.canReview} onClick={runDraft.review}>
          Review run ({runDraft.ids.length})
        </Button>
      )}
    </>
  );
}

function PlanningQuestionForm({ kind, context, evidenceCurrent, onAsk }: {
  kind: "epic" | "PRD";
  context: (string | false | undefined)[];
  evidenceCurrent: boolean;
  onAsk: (question: string) => void;
}) {
  const id = useId();
  const [question, setQuestion] = useState("");
  return (
    <form className="space-y-2 rounded-md border border-border bg-card p-3" onSubmit={(event) => {
      event.preventDefault();
      if (!question.trim()) return;
      const facts = context.filter(Boolean).join("\n");
      const evidence = evidenceCurrent ? "" : "\nThe board may be showing stale evidence. Recheck current status.";
      onAsk(`${question.trim()}\n\nPlanning board context:\n${facts}${evidence}\n\nAnswer using the current project evidence. Explain the next action and any uncertainty. Do not edit files or start a run.`);
    }}>
      <label htmlFor={id} className="block font-medium">Ask about this {kind}</label>
      <textarea id={id} value={question} onChange={(event) => setQuestion(event.target.value)}
        placeholder="What needs my attention here?" rows={2}
        className="block w-full resize-y rounded-md border border-border bg-input px-3 py-2 text-sm focus-visible:outline-2 focus-visible:outline-ring" />
      <Button size="sm" type="submit" disabled={!question.trim()}>Continue in Worker activity</Button>
    </form>
  );
}
