import { useCallback } from "react";
import { useMatch, useNavigate } from "@tanstack/react-router";
import { useAppStore } from "../store/appStore";

export function useOpenProjectWorkspace() {
  const navigate = useNavigate();
  const workspacePath = useMatch({ from: "/project/$projectPath", shouldThrow: false })?.params.projectPath;

  return useCallback((projectPath: string) => {
    const { drawerOpen, enterProjectWorkspace, setDrawerOpen } = useAppStore.getState();
    if (workspacePath === projectPath) {
      enterProjectWorkspace(projectPath);
      return;
    }
    if (drawerOpen) setDrawerOpen(false);
    void navigate({ to: "/project/$projectPath", params: { projectPath } });
  }, [navigate, workspacePath]);
}
