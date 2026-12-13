import { useEffect, useState } from "react";
import * as api from "../lib/tauri";
import { hasActiveOrQueuedRun, morningReportReady } from "../lib/rail";
import type { RunQueueStatus } from "../types";

const POLL_MS = 5000;

interface DoorRunBadges {
  night: boolean;
  reportReady: boolean;
}

function badges(status: RunQueueStatus): DoorRunBadges {
  return {
    night: hasActiveOrQueuedRun(status),
    reportReady: morningReportReady(status),
  };
}

export function useNightRunStatuses(paths: string[]): Record<string, DoorRunBadges> {
  const key = paths.join("|");
  const [statuses, setStatuses] = useState<Record<string, DoorRunBadges>>({});

  useEffect(() => {
    if (!key) {
      setStatuses({});
      return;
    }
    let disposed = false;
    const load = async () => {
      const entries = await Promise.all(
        key.split("|").map(async (path) => {
          try {
            const status = await api.getRunStatus(path);
            return [path, badges(status)] as const;
          } catch {
            return [path, { night: false, reportReady: false }] as const;
          }
        }),
      );
      if (!disposed) setStatuses(Object.fromEntries(entries));
    };
    load();
    const id = setInterval(load, POLL_MS);
    return () => {
      disposed = true;
      clearInterval(id);
    };
  }, [key]);

  return statuses;
}
