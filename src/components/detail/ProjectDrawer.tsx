import { useCallback, useEffect, useRef, useState } from "react";
import { Link, useNavigate } from "@tanstack/react-router";
import {
  Pencil,
  Sparkles,
  RefreshCw,
  FolderOpen,
  Terminal,
  Trash2,
  GitCommitHorizontal,
  Clock,
  LayoutDashboard,
  Lightbulb,
  Repeat,
  Layers,
  Bot,
  Network,
  ChevronDown,
  Moon,
  Maximize2,
  Minimize2,
  Columns3,
  ArrowLeft,
} from "lucide-react";
import { toast } from "sonner";
import { relativeTime } from "../../lib/time";
import { useAppStore, selectSelectedProject } from "../../store/appStore";
import { useProjects } from "../../hooks/useProjects";
import { useRunStatus } from "../../hooks/useRunStatus";
import { hasActiveOrQueuedRun } from "../../lib/rail";
import { shouldAutoSelectNightVariant, hasQueueablePhases } from "../../lib/nightRun";
import { usePendingInteractions } from "../../store/pendingInteractions";
import * as api from "../../lib/tauri";
import { LastRunCard } from "./LastRunCard";
import { LocalTasks } from "./LocalTasks";
import { EditDescription } from "./EditDescription";
import { DecisionsPanel } from "./DecisionsPanel";
import { LoopsPanel } from "./LoopsPanel";
import { ProjectBoard } from "./ProjectBoard";
import { EpicsPanel } from "./EpicsPanel";
import { KnowledgeGraphPanel } from "./KnowledgeGraphPanel";
import { AgentPanel, describeError } from "./AgentPanel";
import { NightRunTab } from "./NightRunTab";
import { DeliveryReportTab } from "./DeliveryReportTab";
import { PlanTonightWizard } from "./PlanTonightWizard";
import { QuickTaskLauncher } from "./QuickTaskLauncher";
import { AskUserQuestionCard } from "./AskUserQuestionCard";
import { PermissionApprovalCard, PlanApprovalCard, buildAllowRule } from "./Chat";
import { ConfirmDialog } from "../shared/ConfirmDialog";
import { StatusBadge } from "../shared/StatusBadge";
import { PermissionModeBadge } from "../shared/PermissionModeBadge";
import { Section, IconButton, ActionButton } from "./Section";
import { Sheet, SheetContent, SheetHeader, SheetTitle, SheetDescription } from "../ui/sheet";
import { Tabs, TabsList, TabsTrigger, TabsContent } from "../ui/tabs";
import { cn } from "../../lib/utils";
import type {
  AskUserQuestionAnswers,
  ApprovalDecision,
  DetailTab,
  Epic,
  PlanApprovalDecision,
  ProjectEntry,
} from "../../types";

type TopTab = Exclude<DetailTab, "epics" | "graph">;

const TABS: { id: TopTab; label: string; icon: React.ReactNode }[] = [
  { id: "board", label: "Board", icon: <Columns3 size={14} /> },
  { id: "overview", label: "Overview", icon: <LayoutDashboard size={14} /> },
  { id: "agent", label: "Worker activity", icon: <Bot size={14} /> },
  { id: "loops", label: "Loops", icon: <Repeat size={14} /> },
  { id: "decisions", label: "Decisions", icon: <Lightbulb size={14} /> },
];

function topLevelTab(tab: DetailTab): TopTab {
  if (tab === "epics") return "loops";
  if (tab === "graph") return "decisions";
  return tab;
}

export function ProjectDrawer() {
  const selectedPath = useAppStore(state => state.selectedProjectPath);
  return <ProjectDetailSurface key={selectedPath} />;
}

export function ProjectWorkspace({ projectPath }: { projectPath: string }) {
  return <ProjectDetailSurface key={projectPath} projectPath={projectPath} />;
}

function ProjectDetailSurface({ projectPath }: { projectPath?: string }) {
  const navigate = useNavigate();
  const drawerOpen = useAppStore((s) => s.drawerOpen);
  const setDrawerOpen = useAppStore((s) => s.setDrawerOpen);
  const expanded = useAppStore((s) => s.drawerExpanded);
  const setExpanded = useAppStore((s) => s.setDrawerExpanded);
  const project = useAppStore((state) => projectPath === undefined
    ? selectSelectedProject(state)
    : state.projects.find((entry) => entry.path === projectPath) ?? null);
  const drawerTab = useAppStore((s) => s.detailTab);
  const setDrawerTab = useAppStore((s) => s.setDetailTab);
  const [workspaceTab, setWorkspaceTab] = useState<DetailTab>("board");
  const [workspaceDraft, setWorkspaceDraft] = useState("");
  const [runDraftIds, setRunDraftIds] = useState<string[]>([]);
  const activeTab = projectPath === undefined ? drawerTab : workspaceTab;
  const setActiveTab = useCallback((tab: DetailTab) => {
    if (projectPath !== undefined) setWorkspaceTab(tab);
    else setDrawerTab(tab);
  }, [projectPath, setDrawerTab]);
  const { openInFinder, openInTerminal, removeProject, rescanProject, regenerateDesc, setAutonomous } =
    useProjects();

  const [isEditing, setIsEditing] = useState(false);
  const [showRemoveConfirm, setShowRemoveConfirm] = useState(false);

  // A run in flight or queued adds a compact status companion to the Agent
  // tab. The conversation itself remains the primary agent surface.
  const [runRevision, refreshRun] = useState(0);
  const [chatRevision, setChatRevision] = useState(0);
  const refreshRunStatus = useCallback(() => refreshRun(revision => revision + 1), []);
  const showStartedRun = () => {
    setChatRevision(revision => revision + 1);
    refreshRunStatus();
    setActiveTab("agent");
  };
  const snapshot = useRunStatus((drawerOpen || projectPath !== undefined) && project ? project.path : null, runRevision);
  const runStatus = snapshot?.status;
  const nightPlan =
    runStatus && hasActiveOrQueuedRun(runStatus) && runStatus.plan ? runStatus.plan : null;
  const latestQuickTaskPlan = runStatus?.plan?.phases.some(phase => phase.quick_task_prompt)
    ? runStatus.plan
    : null;
  const workerPlan = nightPlan ?? latestQuickTaskPlan;

  const handleQuickTaskStarted = (path: string) => {
    const current = useAppStore.getState();
    if (projectPath === path || (current.drawerOpen && current.selectedProjectPath === path)) {
      refreshRunStatus();
      setActiveTab("agent");
    }
  };

  // While the project has an active/queued run, the drawer auto-selects the
  // Agent tab so opening a moon-badged rail door lands on its activity. Once per continuous
  // drawer-open span per project (`shouldAutoSelectNightVariant`'s latch): a
  // user who navigates away mid-run isn't yanked back, and closing the drawer
  // (or switching project) re-arms it.
  const switchedForPath = useRef<string | null>(null);
  useEffect(() => {
    if (projectPath !== undefined || !drawerOpen) {
      switchedForPath.current = null;
      return;
    }
    const activeProjectPath = project?.path ?? null;
    if (
      shouldAutoSelectNightVariant({
        drawerOpen,
        projectPath: activeProjectPath,
        nightPlan: runStatus?.active ? nightPlan : null,
        activeTopLevelTab: topLevelTab(drawerTab),
        switchedForPath: switchedForPath.current,
      })
    ) {
      setActiveTab("agent");
    }
    // Latch even when already on the Agent tab — "auto-switched" means "this
    // open already showed the night variant", which is also true if the user
    // landed there themselves.
    if (runStatus?.active && nightPlan && activeProjectPath) switchedForPath.current = activeProjectPath;
  }, [drawerOpen, projectPath, project, nightPlan, runStatus?.active, drawerTab, setActiveTab]);

  const handleRemove = () => {
    if (!project) return;
    void removeProject(project.path);
    setShowRemoveConfirm(false);
  };

  const handleRegenerate = async () => {
    if (!project) return;
    await regenerateDesc(project.path);
  };

  const handleRescan = async () => {
    if (!project) return;
    await rescanProject(project.path);
  };

  const handleRefreshSkills = async () => {
    if (!project) return;
    try {
      const skills = await api.refreshSkills(project.path);
      toast.success(`Refreshed ${skills.length} skill${skills.length === 1 ? "" : "s"}.`);
    } catch (e) {
      toast.error(`Failed to refresh skills: ${String(e)}`);
    }
  };

  const handleToggleAutonomous = (path: string, autonomous: boolean) => {
    setAutonomous(path, autonomous);
  };

  if (!project) {
    if (projectPath === undefined) return null;
    return (
      <div className="p-6">
        <Link to="/" className="text-sm font-medium text-primary hover:underline">Back to Dashboard</Link>
        <p className="mt-3 text-sm text-muted-foreground">This project is no longer in the registry.</p>
      </div>
    );
  }

  const panels = (
    <>
      <StuckQuestionCallout key={project.path} projectPath={project.path} />
      <StuckPermissionCallout projectPath={project.path} />
      <StuckPlanCallout projectPath={project.path} />

      <nav aria-label="Project sections" className="flex shrink-0 items-center gap-1 overflow-x-auto border-b border-border px-4">
        {TABS.map((tab) => {
          const active = topLevelTab(activeTab) === tab.id;
          return (
            <button
              key={tab.id}
              type="button"
              aria-current={active ? "page" : undefined}
              onClick={() => setActiveTab(tab.id)}
              className={cn(
                "flex shrink-0 items-center gap-1.5 border-b-2 px-3 py-2.5 text-sm transition-colors",
                active
                  ? "border-primary font-medium text-foreground"
                  : "border-transparent text-muted-foreground hover:text-foreground",
              )}
            >
              {tab.icon}
              {tab.label}
            </button>
          );
        })}
      </nav>

      {topLevelTab(activeTab) === "agent" ? (
        <div className="flex min-h-0 min-w-0 flex-1 flex-col p-6">
          {workerPlan && (
            <NightRunTab
              projectPath={project.path}
              plan={workerPlan}
              onReview={() => setActiveTab("overview")}
              active={runStatus?.active ?? false}
            />
          )}
          <AgentPanel
            key={JSON.stringify([project.path, chatRevision])}
            projectPath={project.path}
            composerDraft={{ text: workspaceDraft, setText: setWorkspaceDraft }}
          />
        </div>
      ) : (
        <div className="flex-1 min-h-0 min-w-0 overflow-y-auto p-6">
          {activeTab === "board" && (
            <ProjectBoard
              key={project.path}
              projectPath={project.path}
              run={runStatus}
              runFailed={snapshot?.failed ?? false}
              onRefreshRun={refreshRunStatus}
              onNavigate={setActiveTab}
              runDraftIds={runDraftIds}
              setRunDraftIds={setRunDraftIds}
              onAsk={(question) => {
                setWorkspaceDraft(draft => draft.trim() ? `${draft.trimEnd()}\n\n${question}` : question);
                setActiveTab("agent");
              }}
            />
          )}
          {topLevelTab(activeTab) === "overview" && (
            <OverviewTab
              onQuickTaskStarted={handleQuickTaskStarted}
              project={project}
              lastRun={
                <LastRunCard
                  key={JSON.stringify([project.path, runStatus?.plan?.id])}
                  projectPath={project.path}
                  status={runStatus}
                  failed={snapshot?.failed ?? false}
                  onNavigate={setActiveTab}
                  onReconciled={refreshRunStatus}
                  onOpenSettings={() => {
                    setDrawerOpen(false);
                    void navigate({ to: "/settings" });
                  }}
                />
              }
              isEditing={isEditing}
              onEdit={() => setIsEditing(true)}
              onCancelEdit={() => setIsEditing(false)}
              onRegenerate={handleRegenerate}
              onRescan={handleRescan}
              onRefreshSkills={handleRefreshSkills}
              onToggleAutonomous={handleToggleAutonomous}
              onFinder={() => openInFinder(project.path)}
              onTerminal={() => openInTerminal(project.path)}
              onRemove={() => setShowRemoveConfirm(true)}
            />
          )}

          {topLevelTab(activeTab) === "loops" && (
            <LoopsTabContent
              projectPath={project.path}
              focusEpics={activeTab === "epics"}
              workspace={projectPath !== undefined}
            />
          )}

          {topLevelTab(activeTab) === "decisions" && (
            <DecisionsTabContent
              projectPath={project.path}
              focusGraph={activeTab === "graph"}
            />
          )}
        </div>
      )}
    </>
  );

  const confirmRemoval = showRemoveConfirm && (
    <ConfirmDialog
      title="Remove Project"
      message={`Remove "${project.name}" from the registry? Your project files will stay on disk.`}
      confirmLabel="Remove"
      onConfirm={handleRemove}
      onCancel={() => setShowRemoveConfirm(false)}
      danger
    />
  );

  if (projectPath !== undefined) {
    return (
      <section aria-label={project.name} className="flex min-h-0 flex-1 flex-col">
        <header className="shrink-0 border-b border-border px-6 pb-4 pt-4">
          <Link to="/" className="inline-flex items-center gap-1.5 text-xs font-medium text-muted-foreground hover:text-foreground">
            <ArrowLeft size={13} /> Dashboard
          </Link>
          <div className="mt-2 flex flex-wrap items-start justify-between gap-x-6 gap-y-2">
            <div className="min-w-0">
              <h1 className="break-words font-display text-2xl">{project.name}</h1>
              <p className="mt-1 break-all font-mono text-xs text-muted-foreground">{project.path}</p>
            </div>
            <PlanTonightButton projectPath={project.path} onStarted={showStartedRun} />
          </div>
        </header>
        {panels}
        {confirmRemoval}
      </section>
    );
  }

  return (
    <Sheet open={drawerOpen} onOpenChange={(open) => !open && setDrawerOpen(false)}>
      <SheetContent
        side="right"
        className={cn(
          "flex h-full flex-col gap-0 overflow-hidden p-0",
          expanded ? "w-full max-w-none border-l-0 sm:max-w-none" : "w-[760px] max-w-[92vw] sm:max-w-[min(760px,92vw)]",
        )}
      >
        <SheetHeader className="shrink-0 border-b border-border px-6 py-5 pr-12 text-left">
          <div className="flex items-start justify-between gap-3">
            <div className="min-w-0">
              <SheetTitle className="font-display text-lg">{project.name}</SheetTitle>
              <SheetDescription className="mt-0.5 font-mono text-[11px]">
                {project.path}
              </SheetDescription>
              {project.description && (
                <p className="mt-2 text-xs leading-relaxed text-muted-foreground">
                  {project.description}
                </p>
              )}
            </div>
            <div className="flex shrink-0 items-center gap-2">
              <PlanTonightButton
                projectPath={project.path}
                onStarted={showStartedRun}
              />
              <StatusBadge status={project.status} />
              <IconButton
                label={expanded ? "Restore drawer width" : "Expand to full width"}
                onClick={() => setExpanded(!expanded)}
              >
                {expanded ? <Minimize2 className="size-4" /> : <Maximize2 className="size-4" />}
              </IconButton>
            </div>
          </div>
        </SheetHeader>

          {panels}
      </SheetContent>
      {confirmRemoval}
    </Sheet>
  );
}


function LoopsTabContent({
  projectPath,
  focusEpics,
  workspace,
}: {
  projectPath: string;
  focusEpics: boolean;
  workspace: boolean;
}) {
  return (
    <Tabs defaultValue={focusEpics ? "epics" : "loops"}>
      <TabsList>
        <TabsTrigger value="loops">
          <Repeat size={13} className="mr-1.5" />
          Loops
        </TabsTrigger>
        <TabsTrigger value="epics">
          <Layers size={13} className="mr-1.5" />
          Epics
        </TabsTrigger>
      </TabsList>
      <TabsContent value="loops">
        {/* Delivery reconciliation report sits above the loop list: it is the
            pre-mutation "compare before completing" surface for whatever loop
            is in flight (prd-verified-delivery-reconciliation Phase 1). */}
        <DeliveryReportTab projectPath={projectPath} />
        <LoopsPanel projectPath={projectPath} />
      </TabsContent>
      <TabsContent value="epics">
        <EpicsPanel projectPath={projectPath} workspace={workspace} />
      </TabsContent>
    </Tabs>
  );
}


/**
 * Graph tab content (`KnowledgeGraphPanel.tsx`) relocates here as a nested
 * sub-tab per the Phase 1 spike ADR — reused unchanged, not redesigned.
 */
function DecisionsTabContent({
  projectPath,
  focusGraph,
}: {
  projectPath: string;
  focusGraph: boolean;
}) {
  return (
    <Tabs defaultValue={focusGraph ? "graph" : "decisions"}>
      <TabsList>
        <TabsTrigger value="decisions">
          <Lightbulb size={13} className="mr-1.5" />
          Decisions
        </TabsTrigger>
        <TabsTrigger value="graph">
          <Network size={13} className="mr-1.5" />
          Graph
        </TabsTrigger>
      </TabsList>
      <TabsContent value="decisions">
        <DecisionsPanel projectPath={projectPath} />
      </TabsContent>
      <TabsContent value="graph">
        <KnowledgeGraphPanel projectPath={projectPath} />
      </TabsContent>
    </Tabs>
  );
}


/**
 * Tab-agnostic banner that surfaces a pending `AskUserQuestion` for this
 * project, with the same interactive card the Agent tab's Chat renders.
 *
 * The per-project question payload is reconciled into `usePendingInteractions`
 * globally (launch + focus) by `useStuckSessions`; the Agent tab ALSO renders
 * the card when mounted. Both read the same store entry, so answering here
 * clears it everywhere. On submit, the answer is delivered to the parked
 * backend slot via `agentAnswerQuestion` (the same path the Agent tab uses),
 * the local entry is cleared, and a re-reconcile drops it store-wide.
 *
 * Returns null when nothing is pending for this project.
 */
function StuckQuestionCallout({ projectPath }: { projectPath: string }) {
  const pending = usePendingInteractions((s) => s.questions[projectPath] ?? null);
  const clearQuestion = usePendingInteractions((s) => s.clearQuestion);

  const [expandedRequestId, setExpandedRequestId] = useState<string | null>(null);

  if (!pending) return null;

  async function onSubmit(answers: AskUserQuestionAnswers) {
    try {
      await api.agentAnswerQuestion(pending.controlPath ?? projectPath, pending.requestId, answers);
    } catch (err) {
      toast.error(describeError(err));
      return;
    }
    const current = usePendingInteractions.getState().questions[projectPath];
    if (current?.requestId === pending.requestId && current.controlPath === pending.controlPath) {
      clearQuestion(projectPath);
    }
  }

  if (expandedRequestId !== pending.requestId) {
    const first = pending.questions[0]?.question ?? "";
    return (
      <div className="flex shrink-0 items-center gap-2 border-b border-amber-500/30 bg-amber-500/5 px-6 py-2">
        <span className="size-1.5 shrink-0 animate-pulse rounded-full bg-amber-500" />
        <span className="min-w-0 flex-1 truncate text-xs text-foreground/90">
          Agent question waiting
          {pending.questions.length > 1 && ` · ${pending.questions.length} questions`}
          {first && <span className="text-muted-foreground"> — {first}</span>}
        </span>
        <button
          type="button"
          onClick={() => setExpandedRequestId(pending.requestId)}
          className="h-7 shrink-0 rounded-md border border-amber-500/40 bg-amber-500/10 px-2.5 text-xs font-medium text-amber-600 transition hover:bg-amber-500/20 dark:text-amber-400"
        >
          Answer
        </button>
      </div>
    );
  }

  return (
    <div className="shrink-0 border-b border-amber-500/30 bg-amber-500/5 px-6 py-3">
      <div className="mb-1 flex items-center justify-between gap-2">
        <span className="text-xs font-medium text-primary">
          The agent has a question for you
        </span>
        <IconButton
          label="Collapse to a one-line banner"
          onClick={() => setExpandedRequestId(null)}
        >
          <ChevronDown className="size-3.5" />
        </IconButton>
      </div>
      <div className="max-h-[45vh] overflow-y-auto">
        <AskUserQuestionCard questions={pending.questions} onSubmit={onSubmit} />
      </div>
    </div>
  );
}

/**
 * Tab-agnostic banner that surfaces a pending manual tool-approval for this
 * project — the permission-side mirror of `StuckQuestionCallout`. Renders the
 * same `PermissionApprovalCard` the Agent tab's Chat uses, so the look is
 * identical and answering here clears it everywhere (both read the same store
 * entry).
 *
 * This closes the recurrence where an approval parked while the user was on
 * another view (or with the Mac locked) was invisible until it silently
 * auto-denied on the 10-min `PARKED_SLOT_TIMEOUT` and surfaced as a generic
 * "Interrupted" bubble. `useStuckSessions` now reconciles permissions
 * cross-project (launch + focus); this callout makes them actionable from any
 * tab, not just Agent.
 *
 * Returns null when nothing is pending for this project.
 */
function StuckPermissionCallout({ projectPath }: { projectPath: string }) {
  const pending = usePendingInteractions((s) => s.permissions[projectPath] ?? null);
  if (!pending) return null;

  async function onDecide(decision: ApprovalDecision) {
    try {
      await api.agentAnswerPermission(pending.controlPath ?? projectPath, pending.requestId, decision);
    } catch (err) {
      toast.error(describeError(err));
    }
  }

  async function onAlwaysAllow() {
    try {
      await api.agentAnswerPermission(pending.controlPath ?? projectPath, pending.requestId, {
        allow: true,
      });
      const rule = buildAllowRule(pending.toolName, pending.input);
      await api.agentAddAllowRule(projectPath, rule);
    } catch (err) {
      toast.error(describeError(err));
    }
  }

  return (
    <div className="shrink-0 border-b border-rose-500/30 bg-rose-500/5 px-6 py-3">
      <PermissionApprovalCard
        toolName={pending.toolName}
        input={pending.input}
        onDecide={onDecide}
        onAlwaysAllow={onAlwaysAllow}
      />
    </div>
  );
}

function StuckPlanCallout({ projectPath }: { projectPath: string }) {
  const pending = usePendingInteractions((s) => s.plans[projectPath] ?? null);
  if (!pending) return null;

  async function onDecide(decision: PlanApprovalDecision) {
    try {
      await api.agentAnswerPlan(pending.controlPath ?? projectPath, pending.requestId, decision);
    } catch (err) {
      toast.error(describeError(err));
    }
  }

  return (
    <div className="shrink-0 border-b border-sky-500/30 bg-sky-500/5 px-6 py-3">
      <PlanApprovalCard plan={pending.plan} onDecide={onDecide} />
    </div>
  );
}


/**
 * "Plan tonight" button in the drawer header (prd-night-run-surfaces Phase 2
 * item 3). Gated on the project having queueable PRD phases — the same
 * `!done && !noId` gate EpicsPanel's overnight-run picker checkboxes use, via
 * the shared `hasQueueablePhases`. Opens the 3-step wizard (this phase's
 * items 1-2). Renders null when nothing is queueable.
 */
function PlanTonightButton({
  projectPath,
  onStarted,
}: {
  projectPath: string;
  /** Wizard's final-action callback: close it and land on the night variant. */
  onStarted: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [epics, setEpics] = useState<Epic[] | null>(null);

  useEffect(() => {
    let cancelled = false;
    api.getEpics(projectPath)
      .then((loaded) => {
        if (!cancelled) setEpics(loaded);
      })
      .catch(() => {
        // Gate closed on fetch failure — the entry point simply doesn't show.
        if (!cancelled) setEpics(null);
      });
    return () => {
      cancelled = true;
    };
  }, [projectPath]);

  if (!epics || !hasQueueablePhases(epics)) return null;

  return (
    <>
      <button
        type="button"
        onClick={() => setOpen(true)}
        aria-expanded={open}
        title="Plan an overnight run"
        className={cn(
          "flex items-center gap-1.5 rounded-md border px-2.5 py-1 text-[11px] font-medium transition-colors",
          open
            ? "border-[var(--primary)] text-[var(--primary)]"
            : "border-border text-foreground hover:bg-accent",
        )}
      >
        <Moon size={12} />
        Plan tonight
      </button>
      <PlanTonightWizard
        projectPath={projectPath}
        epics={epics}
        open={open}
        onOpenChange={setOpen}
        onStarted={() => {
          setOpen(false);
          onStarted();
        }}
      />
    </>
  );
}


function OverviewTab({
  project,
  onQuickTaskStarted,
  lastRun,
  isEditing,
  onEdit,
  onCancelEdit,
  onRegenerate,
  onRescan,
  onRefreshSkills,
  onToggleAutonomous,
  onFinder,
  onTerminal,
  onRemove,
}: {
  project: ProjectEntry | null;
  onQuickTaskStarted: (projectPath: string) => void;
  lastRun: React.ReactNode;
  isEditing: boolean;
  onEdit: () => void;
  onCancelEdit: () => void;
  onRegenerate: () => void;
  onRescan: () => void;
  /** Re-install managed skills to the current app version. */
  onRefreshSkills: () => void;
  /** Enable autonomous mode. The confirm dialog lives inside OverviewTab —
   *  this fires only after the user confirms. Disabling (back to confirm) is
   *  unconditional and doesn't need confirmation. */
  onToggleAutonomous: (path: string, autonomous: boolean) => void;
  onFinder: () => void;
  onTerminal: () => void;
  onRemove: () => void;
}) {
  const [showAutonomousConfirm, setShowAutonomousConfirm] = useState(false);
  if (!project) return null;
  const hasChanges = project.uncommitted.files > 0;
  const autonomous = project.autonomous ?? false;

  return (
    <div className="mx-auto max-w-2xl">
      <div className="mb-5 flex items-center justify-between gap-3">
        <h2 className="text-sm font-semibold tracking-tight">Overview</h2>
        <QuickTaskLauncher key={project.path} projectPath={project.path} onStarted={onQuickTaskStarted} />
      </div>
      {lastRun}
      <LocalTasks key={project.path} path={project.path} />

      <div className="rounded-xl border border-border bg-card p-6 shadow-[var(--shadow-sm)]">
        <Section label="Path">
          <p className="font-mono text-xs text-muted-foreground break-all">{project.path}</p>
        </Section>

        <Section
          label="Description"
          actions={
            <>
              <IconButton label="Edit description" onClick={onEdit}>
                <Pencil className="size-3.5" />
              </IconButton>
              <IconButton label="Regenerate from README" onClick={onRegenerate}>
                <RefreshCw className="size-3.5" />
              </IconButton>
            </>
          }
        >
          {isEditing ? (
            <EditDescription
              path={project.path}
              initialDescription={project.description}
              onSaved={onCancelEdit}
              onCancel={onCancelEdit}
            />
          ) : (
            <p className="text-sm leading-relaxed">
              {project.description || (
                <span className="italic text-muted-foreground">No description set.</span>
              )}
            </p>
          )}
        </Section>

        <Section label="Details">
          <dl className="grid grid-cols-3 gap-4 text-xs">
            <div>
              <dt className="text-muted-foreground">Status</dt>
              <dd className="mt-1">
                <StatusBadge status={project.status} />
              </dd>
            </div>
            <div>
              <dt className="text-muted-foreground">Created</dt>
              <dd className="mt-1 font-medium">
                {new Date(project.created_at).toLocaleDateString()}
              </dd>
            </div>
            <div>
              <dt className="text-muted-foreground">Opened</dt>
              <dd className="mt-1 font-medium">
                {project.last_opened ? relativeTime(project.last_opened) : "—"}
              </dd>
            </div>
          </dl>
        </Section>

        <Section label="Repository Activity">
          <div className="space-y-2 text-xs">
            <div className="flex items-start gap-2">
              <GitCommitHorizontal className="mt-0.5 size-3.5 text-muted-foreground" />
              <div>
                <span className="text-muted-foreground">Last commit · </span>
                <span>
                  {project.last_commit_date ? relativeTime(project.last_commit_date) : "none"}
                </span>
                {project.last_commit_message && (
                  <div className="font-mono text-[11px] text-muted-foreground">
                    {project.last_commit_message}
                  </div>
                )}
              </div>
            </div>
            {project.last_modified && (
              <div className="flex items-center gap-2">
                <Clock className="size-3.5 text-muted-foreground" />
                <span className="text-muted-foreground">Last modified · </span>
                <span>{relativeTime(project.last_modified)}</span>
              </div>
            )}
            <div className="flex items-center gap-2">
              <Clock className="size-3.5 text-muted-foreground" />
              <span className="text-muted-foreground">Uncommitted · </span>
              <span>
                {hasChanges
                  ? `${project.uncommitted.files} ${project.uncommitted.files === 1 ? "file" : "files"} · +${project.uncommitted.added} −${project.uncommitted.deleted}`
                  : "clean"}
              </span>
            </div>
          </div>
        </Section>

        <Section label="Agent mode">
          <div className="flex items-center justify-between gap-3">
            <div className="min-w-0">
              <div className="flex items-center gap-2">
                {autonomous ? (
                  <PermissionModeBadge mode="autonomous" />
                ) : (
                  <PermissionModeBadge mode="confirm" />
                )}
              </div>
              <p className="mt-1.5 text-xs leading-relaxed text-muted-foreground">
                {autonomous
                  ? "The agent self-approves tool calls so loops run unattended. The destructive floor still applies. Review the resulting pull requests before merging."
                  : "File edits, commands, and network calls require your approval. Read-only tools run automatically."}
              </p>
            </div>
            {/* Disabling is unconditional; enabling shows the confirm dialog. */}
            <button
              type="button"
              onClick={() => {
                if (autonomous) {
                  onToggleAutonomous(project.path, false);
                } else {
                  setShowAutonomousConfirm(true);
                }
              }}
              role="switch"
              aria-checked={autonomous}
              aria-label="Toggle autonomous mode"
              className={`relative inline-flex h-5 w-9 shrink-0 items-center rounded-full transition-colors ${
                autonomous ? "bg-amber-500" : "bg-muted"
              }`}
            >
              <span
                className={`inline-block size-4 transform rounded-full bg-white shadow transition-transform ${
                  autonomous ? "translate-x-4" : "translate-x-0.5"
                }`}
              />
            </button>
          </div>
        </Section>
      </div>

      <div className="mt-6 flex flex-wrap items-center gap-2">
        <ActionButton icon={RefreshCw} label="Rescan" onClick={onRescan} />
        <ActionButton icon={Sparkles} label="Skills" onClick={onRefreshSkills} />
        <ActionButton icon={FolderOpen} label="Finder" onClick={onFinder} />
        <ActionButton icon={Terminal} label="Terminal" onClick={onTerminal} />
        <ActionButton icon={Trash2} label="Remove" onClick={onRemove} destructive />
      </div>

      {showAutonomousConfirm && (
        <ConfirmDialog
          title="Enable autonomous mode?"
          message={`The agent for "${project.name}" will self-approve tool calls — including file edits, commands, and MCP calls — so loops can run unattended. The destructive floor still applies (rm -rf, force-push, curl|sh, sudo, etc. are still denied). Review the resulting pull requests before merging.`}
          confirmLabel="Enable"
          onConfirm={() => {
            onToggleAutonomous(project.path, true);
            setShowAutonomousConfirm(false);
          }}
          onCancel={() => setShowAutonomousConfirm(false)}
        />
      )}
    </div>
  );
}
