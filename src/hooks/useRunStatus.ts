import { getRunStatus } from "../lib/tauri";
import { useRunSnapshot } from "./useRunSnapshot";

export function useRunStatus(projectPath: string | null, revision?: number) {
  const snapshot = useRunSnapshot(projectPath, getRunStatus, revision);
  return snapshot && { path: snapshot.path, status: snapshot.value, failed: snapshot.failed };
}
