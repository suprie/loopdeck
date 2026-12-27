import { useCallback, useEffect, useRef, useState } from "react";
import { listLocalTasks } from "../lib/tauri";
import type { LocalTaskList } from "../types";

const RUNNING_REFRESH_MS = 2500;

export function taskErrorMessage(error: unknown, fallback: string): string {
  if (typeof error === "string") return error;
  if (error && typeof error === "object" && "message" in error && typeof error.message === "string") {
    return error.message;
  }
  return fallback;
}

export function useProjectTasks(path: string, revision = 0) {
  const [list, setList] = useState<LocalTaskList>();
  const [loadError, setLoadError] = useState<string>();
  const [editError, setEditError] = useState<string>();
  const [saving, setSaving] = useState(false);
  const pending = useRef(false);
  const sequence = useRef(0);

  const refresh = useCallback(async () => {
    const request = ++sequence.current;
    try {
      const next = await listLocalTasks(path);
      if (request !== sequence.current) return;
      setList(next);
      setLoadError(undefined);
    } catch (error) {
      if (request === sequence.current) setLoadError(taskErrorMessage(error, "Could not read saved tasks."));
    }
  }, [path]);

  useEffect(() => {
    void refresh();
    return () => { sequence.current++; };
  }, [refresh, revision]);

  const running = list?.tasks.some(({ task }) => task.attempts[task.attempts.length - 1]?.status === "running");
  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(() => void refresh(), RUNNING_REFRESH_MS);
    return () => window.clearInterval(timer);
  }, [refresh, running]);

  const mutate = useCallback(async (action: () => Promise<unknown>) => {
    if (pending.current) return false;
    pending.current = true;
    setSaving(true);
    setEditError(undefined);
    try {
      await action();
      return true;
    } catch (error) {
      setEditError(taskErrorMessage(error, "Could not update this task."));
      return false;
    } finally {
      await refresh();
      pending.current = false;
      setSaving(false);
    }
  }, [refresh]);

  const clearEditError = useCallback(() => setEditError(undefined), []);
  return { list, loadError, editError, clearEditError, saving, refresh, mutate };
}
