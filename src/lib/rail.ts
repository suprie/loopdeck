import type { ProjectEntry, RunQueueStatus } from "../types";

export const RAIL_DOOR_LIMIT = 5;

export function doorInitials(name: string): string {
  return name.slice(0, 2).toUpperCase();
}

export function sortByLastActive(projects: ProjectEntry[]): ProjectEntry[] {
  return [...projects].sort((a, b) => {
    const ta = a.last_opened ? Date.parse(a.last_opened) : -Infinity;
    const tb = b.last_opened ? Date.parse(b.last_opened) : -Infinity;
    return tb - ta;
  });
}

export function selectRailDoors(projects: ProjectEntry[]): {
  doors: ProjectEntry[];
  overflow: boolean;
} {
  const sorted = sortByLastActive(projects);
  if (sorted.length <= RAIL_DOOR_LIMIT) {
    return { doors: sorted, overflow: false };
  }
  const pinned = sorted.filter((p) => p.pinned);
  return {
    doors: pinned.length > 0 ? pinned : sorted.slice(0, RAIL_DOOR_LIMIT),
    overflow: true,
  };
}

export function hasActiveOrQueuedRun(status: RunQueueStatus | undefined): boolean {
  if (!status) return false;
  if (status.active) return true;
  return status.plan?.phases.some(({ status }) =>
    status === "queued" || status === "waiting" || status === "running",
  ) ?? false;
}

export function morningReportReady(status: RunQueueStatus | undefined): boolean {
  if (!status?.plan) return false;
  if (hasActiveOrQueuedRun(status)) return false;
  return status.plan.phases.some((p) => p.status !== "queued");
}
