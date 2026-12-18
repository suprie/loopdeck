import { useEffect, useMemo, useState } from "react";
import * as api from "../../lib/tauri";
import { hasQueueablePhases } from "../../lib/nightRun";
import type { Epic, RunQueueStatus, RunsSection } from "../../types";
import { LoadingSpinner } from "../shared/LoadingSpinner";
import { Button } from "../ui/button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "../ui/tabs";
import { DeliveryReportTab } from "./DeliveryReportTab";
import { buildIdToTitle } from "./EpicsPanel";
import { PlanTonightWizard } from "./PlanTonightWizard";
import { RunQueuePanel } from "./RunQueuePanel";

interface ProjectRunsViewProps {
  projectPath: string;
  section: RunsSection;
  status?: RunQueueStatus | null;
  statusFailed: boolean;
  onSectionChange: (section: RunsSection) => void;
  onRefresh: () => void;
  selectedIds: string[];
  onSelectionChange: (ids: string[]) => void;
  onOpenWorker: () => void;
  onReview: () => void;
}

export function ProjectRunsView({
  projectPath,
  section,
  status,
  statusFailed,
  onSectionChange,
  onRefresh,
  selectedIds,
  onSelectionChange,
  onOpenWorker,
  onReview,
}: ProjectRunsViewProps) {
  const [open, setOpen] = useState(true);
  const [epics, setEpics] = useState<Epic[] | null>(null);
  const [epicsFailed, setEpicsFailed] = useState(false);
  const [epicsRevision, setEpicsRevision] = useState(0);
  const idToTitle = useMemo(() => buildIdToTitle(epics ?? []), [epics]);

  useEffect(() => {
    let disposed = false;
    api.getEpics(projectPath).then(
      (loaded) => {
        if (!disposed) setEpics(loaded);
      },
      () => {
        if (!disposed) setEpicsFailed(true);
      },
    );
    return () => { disposed = true; };
  }, [projectPath, epicsRevision]);

  const openLive = () => onSectionChange("live");
  let planning;
  if (section === "plan") {
    if (!status && statusFailed) {
      planning = (
        <div className="flex flex-wrap items-center gap-3">
          <p role="status" className="text-sm text-muted-foreground">Run status is unavailable.</p>
          <Button size="sm" variant="outline" onClick={onRefresh}>Retry</Button>
        </div>
      );
    } else if (status?.active) {
      planning = (
        <div className="flex flex-wrap items-center gap-3">
          <p className="text-sm text-muted-foreground">A run is active. Wait for it to finish before you plan another run.</p>
          <Button size="sm" variant="outline" onClick={openLive}>View live run</Button>
        </div>
      );
    } else if (epicsFailed) {
      planning = (
        <div className="flex flex-wrap items-center gap-3">
          <p role="status" className="text-sm text-muted-foreground">Loop phases could not load.</p>
          <Button size="sm" variant="outline" onClick={() => {
            setEpicsFailed(false);
            setEpicsRevision((revision) => revision + 1);
          }}>Retry</Button>
        </div>
      );
    } else if (!epics || !status) {
      planning = <LoadingSpinner label="Loading run planning…" />;
    } else {
      planning = !hasQueueablePhases(epics) ? (
        <p className="text-sm text-muted-foreground">No phases are available to queue.</p>
      ) : open ? (
        <PlanTonightWizard
          projectPath={projectPath}
          epics={epics}
          open
          onOpenChange={setOpen}
          defaultSelection={selectedIds}
          savedPlan={status.plan}
          onPlanCreated={() => { onSelectionChange([]); onRefresh(); }}
          onSaved={openLive}
          onStarted={() => { onRefresh(); openLive(); }}
        />
      ) : (
        <Button onClick={() => setOpen(true)}>Plan tonight</Button>
      );
    }
  }

  return (
    <Tabs value={section} onValueChange={(value) => onSectionChange(value as RunsSection)}>
      <TabsList aria-label="Project runs">
        <TabsTrigger value="plan">Plan</TabsTrigger>
        <TabsTrigger value="live">Live</TabsTrigger>
        <TabsTrigger value="report">Reports</TabsTrigger>
      </TabsList>
      <TabsContent value={section} className="mt-4 min-w-0 space-y-4">
        {planning}
        <RunQueuePanel
          projectPath={projectPath}
          section={section}
          status={status}
          statusFailed={statusFailed}
          idToTitle={idToTitle}
          onRefresh={onRefresh}
          onOpenWorker={onOpenWorker}
          onReview={onReview}
          onSectionChange={onSectionChange}
        />
        {section === "report" && <DeliveryReportTab projectPath={projectPath} />}
      </TabsContent>
    </Tabs>
  );
}
