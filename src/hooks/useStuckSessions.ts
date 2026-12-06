import { useCallback, useRef } from "react";
import * as api from "../lib/tauri";
import { usePendingInteractions } from "../store/pendingInteractions";

async function reconcile<T extends { path: string; requestId: string }>(
  load: () => Promise<T[]>,
  getCurrent: () => Record<string, { requestId: string; controlPath?: string }>,
  apply: (entries: T[]) => void,
) {
  const previous = getCurrent();
  try {
    const entries = await load();
    // A stream event can arrive after the backend took this snapshot.
    if (getCurrent() !== previous) return;
    const current = Object.entries(previous);
    if (entries.length === current.length && current.every(([path, pending]) =>
      entries.some((entry) =>
        entry.path === (pending.controlPath ?? path) && entry.requestId === pending.requestId
      )
    )) return;
    apply(entries);
  } catch (err) {
    console.warn("Could not refresh pending agent requests", err);
  }
}

export function useStuckSessions() {
  const refreshing = useRef(false);
  const reconcileStuckSessions = useCallback(async () => {
    if (refreshing.current) return;
    refreshing.current = true;
    const state = usePendingInteractions.getState();
    try {
      await Promise.all([
        reconcile(api.listPendingQuestions, () => usePendingInteractions.getState().questions, state.reconcileQuestions),
        reconcile(api.listPendingPermissions, () => usePendingInteractions.getState().permissions, state.reconcilePermissions),
        reconcile(api.listPendingPlans, () => usePendingInteractions.getState().plans, state.reconcilePlans),
      ]);
    } finally {
      refreshing.current = false;
    }
  }, []);

  return { reconcileStuckSessions };
}
