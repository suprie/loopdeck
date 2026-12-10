import { useEffect, useState } from "react";
import { getRunProjectPath, listenRunStatusChanges } from "../lib/tauri";

interface RunSnapshot<T> {
  path: string;
  value: T | null;
  failed: boolean;
}

export function useRunSnapshot<T>(
  projectPath: string | null,
  read: (path: string) => Promise<T>,
  revision?: number | string,
): RunSnapshot<T> | null {
  const [snapshot, setSnapshot] = useState<RunSnapshot<T> | null>(null);

  useEffect(() => {
    if (!projectPath) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    let reading = false;
    let dirty = false;

    const refresh = async () => {
      dirty = true;
      if (reading) return;
      reading = true;
      do {
        dirty = false;
        try {
          const value = await read(projectPath);
          if (!disposed) setSnapshot({ path: projectPath, value, failed: false });
        } catch (error) {
          if (disposed) return;
          console.warn("Could not refresh run data", error);
          setSnapshot(previous => ({
            path: projectPath,
            value: previous?.path === projectPath ? previous.value : null,
            failed: true,
          }));
        }
      } while (dirty && !disposed);
      reading = false;
    };

    const subscribe = async () => {
      try {
        const canonicalPath = await getRunProjectPath(projectPath);
        if (disposed) return;
        const stop = await listenRunStatusChanges(({ project_path }) => {
          if (!disposed && unlisten && project_path === canonicalPath) void refresh();
        });
        if (disposed) {
          stop();
          return;
        }
        unlisten = stop;
      } catch (error) {
        if (!disposed) console.warn("Could not subscribe to run changes", error);
      }
      // Read after registration to cover writes during subscription setup.
      if (!disposed) void refresh();
    };

    void subscribe();
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [projectPath, read, revision]);

  return snapshot?.path === projectPath ? snapshot : null;
}
