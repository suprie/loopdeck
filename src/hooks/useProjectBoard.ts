import { useCallback, useEffect, useRef, useState } from "react";
import type { ProjectBoardCard } from "../lib/projectPlanning";
import { assignLoopId, getEpics, getProgressSnapshot, setPrdStatus, togglePrdLoop } from "../lib/tauri";
import type { AppError, Epic, Prd, PrdLoop, ProgressSnapshot, RunQueueStatus } from "../types";

const BOARD_REFRESH_MS = 5000;

interface BoardLoad {
  projectPath: string;
  revision: number;
  runVersion: string;
  data?: { epics: Epic[]; progress: ProgressSnapshot };
  error?: string;
}

export function useProjectBoard(projectPath: string, run: RunQueueStatus | null | undefined, runFailed: boolean, runRefreshing: boolean) {
  const [load, setLoad] = useState<BoardLoad>();
  const [revision, setRevision] = useState(0);
  const refresh = useCallback(() => setRevision(value => value + 1), []);
  const runVersion = run === undefined ? undefined : JSON.stringify([
    runFailed,
    run?.active,
    run?.plan?.id,
    run?.plan?.phases.map(phase => [phase.execution_id, phase.status, phase.resume_session_id, phase.interview_status]),
  ]);

  useEffect(() => {
    if (runVersion === undefined || runRefreshing) return;
    let current = true;
    let timer: ReturnType<typeof setTimeout>;
    let requested = revision > 0;
    const poll = async () => {
      const [epics, progress] = await Promise.allSettled([getEpics(projectPath), getProgressSnapshot(projectPath, requested)]);
      requested = false;
      if (!current) return;
      const request = { projectPath, revision, runVersion };
      if (epics.status === "fulfilled" && progress.status === "fulfilled") {
        setLoad({ ...request, data: { epics: epics.value, progress: progress.value } });
      } else {
        const error = epics.status === "rejected" ? "Couldn’t load project epics." : "Couldn’t load project progress.";
        setLoad(previous => ({ ...request, data: previous?.projectPath === projectPath ? previous.data : undefined, error }));
      }
      timer = setTimeout(poll, BOARD_REFRESH_MS);
    };
    void poll();
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [projectPath, revision, runVersion, runRefreshing]);

  const projectLoad = load?.projectPath === projectPath ? load : undefined;
  const loadedCurrent = projectLoad?.revision === revision && projectLoad.runVersion === runVersion;
  const error = loadedCurrent ? projectLoad.error : undefined;
  const recommendationsReady = loadedCurrent && !error && run !== undefined && !runFailed && !runRefreshing;
  return { data: projectLoad?.data, error, recommendationsReady, refresh, revision };
}

export function useProjectBoardMutations(projectPath: string, refresh: () => void) {
  const pending = useRef(false);
  const [moving, setMoving] = useState(false);
  const [moveError, setMoveError] = useState<string>();
  const [moveNotice, setMoveNotice] = useState<string>();
  const clearMoveError = useCallback(() => setMoveError(undefined), []);

  const mutate = useCallback(async (operation: () => Promise<unknown>, failure: (error: unknown) => string, onSuccess?: () => void) => {
    if (pending.current) return;
    pending.current = true;
    setMoving(true);
    clearMoveError();
    try {
      await operation();
      onSuccess?.();
      refresh();
    } catch (error) {
      setMoveError(failure(error));
    } finally {
      pending.current = false;
      setMoving(false);
    }
  }, [clearMoveError, refresh]);

  const movePrd = useCallback((card: ProjectBoardCard, status: Prd["status"], title: string, label: string, onMoved: () => void) =>
    mutate(
      () => {
        setMoveNotice(undefined);
        return setPrdStatus(projectPath, card.epic.slug, card.prd.file, status);
      },
      error => (error as AppError)?.message ?? `Couldn’t move ${title} to ${label}. Try again.`,
      () => {
        onMoved();
        setMoveNotice(`${title} moved to ${label}.`);
      },
    ), [mutate, projectPath]);

  const editPrdCheck = useCallback((card: ProjectBoardCard, loop: PrdLoop, checked: boolean) =>
    mutate(
      () => togglePrdLoop(projectPath, card.epic.slug, card.prd.file, loop.title, { loopId: loop.id, checked }),
      error => (error as AppError)?.message ?? String(error),
    ), [mutate, projectPath]);

  const assignLoopIds = useCallback((card: ProjectBoardCard, loops: PrdLoop[], onAssigned: (id: string) => void) =>
    mutate(
      async () => {
        try {
          for (const loop of loops) onAssigned(await assignLoopId(projectPath, card.epic.slug, card.prd.file, loop.title));
        } catch (error) {
          // Earlier items may already have IDs on disk.
          refresh();
          throw error;
        }
      },
      error => `Couldn’t add this work to the run. ${(error as AppError)?.message ?? String(error)}`,
    ), [mutate, projectPath, refresh]);

  return { assignLoopIds, clearMoveError, editPrdCheck, moveError, moveNotice, movePrd, moving };
}
