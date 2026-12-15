import { useCallback, useEffect, useRef, useState } from "react";
import { editProjectTask, listProjectTasks } from "../lib/tauri";
import type { AppError, ProjectTask, ProjectTaskEdit } from "../types";

export function useProjectTasks(path: string, revision: number) {
  const [tasks, setTasks] = useState<ProjectTask[]>();
  const [loadError, setLoadError] = useState<string>();
  const [editError, setEditError] = useState<string>();
  const [saving, setSaving] = useState(false);
  const pending = useRef(false);
  const version = useRef(0);

  useEffect(() => {
    let current = true;
    let timer: ReturnType<typeof setTimeout>;
    const load = async () => {
      const requested = version.current;
      if (!pending.current) {
        try {
          const next = await listProjectTasks(path);
          if (current && requested === version.current) {
            setTasks(next);
            setLoadError(undefined);
          }
        } catch (error) {
          if (current && requested === version.current) {
            setLoadError((error as AppError)?.message ?? String(error));
          }
        }
      }
      if (current) timer = setTimeout(load, 5000);
    };
    void load();
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [path, revision]);

  const edit = useCallback(async (change: ProjectTaskEdit) => {
    if (pending.current) return false;
    pending.current = true;
    version.current += 1;
    setSaving(true);
    setEditError(undefined);
    try {
      setTasks(await editProjectTask(path, change));
      setLoadError(undefined);
      return true;
    } catch (error) {
      setEditError((error as AppError)?.message ?? String(error));
      return false;
    } finally {
      pending.current = false;
      setSaving(false);
    }
  }, [path]);

  const clearEditError = useCallback(() => setEditError(undefined), []);
  return { tasks, loadError, editError, saving, edit, clearEditError };
}
