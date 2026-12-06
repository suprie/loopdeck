import { useEffect, useState } from "react";
import * as api from "../lib/tauri";
import type { RunQueueStatus } from "../types";

const POLL_MS = 5000;

export function useRunStatus(projectPath: string | null, revision: number) {
  const [snapshot, setSnapshot] = useState<{
    path: string;
    status: RunQueueStatus | null;
    failed: boolean;
  } | null>(null);

  useEffect(() => {
    if (!projectPath) return;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout>;
    const load = async () => {
      try {
        const status = await api.getRunStatus(projectPath);
        if (!disposed) setSnapshot({ path: projectPath, status, failed: false });
      } catch {
        if (!disposed) setSnapshot(previous => ({
          path: projectPath,
          status: previous?.path === projectPath ? previous.status : null,
          failed: true,
        }));
      } finally {
        if (!disposed) timer = setTimeout(load, POLL_MS);
      }
    };
    void load();
    return () => {
      disposed = true;
      clearTimeout(timer);
    };
  }, [projectPath, revision]);

  return snapshot?.path === projectPath ? snapshot : null;
}
