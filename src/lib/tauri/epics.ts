import { invoke } from "@tauri-apps/api/core";
import type { Epic, PrdStatus, ProgressSnapshot, ProjectTask, ProjectTaskEdit } from "../../types/epics";

export async function getProgressSnapshot(path: string, refresh = false): Promise<ProgressSnapshot> {
  return invoke<ProgressSnapshot>("get_progress_snapshot", { path, refresh });
}

export async function getEpics(path: string): Promise<Epic[]> {
  return invoke<Epic[]>("get_epics", { path });
}

export async function getEpicsByMilestone(
  path: string,
): Promise<Record<string, Epic[]>> {
  return invoke<Record<string, Epic[]>>("get_epics_by_milestone", { path });
}

export async function promoteEpicLoop(
  path: string,
  epicSlug: string,
  prdFilename: string,
  loopTitle: string,
): Promise<void> {
  return invoke<void>("promote_epic_loop", {
    path,
    epicSlug,
    prdFilename,
    loopTitle,
  });
}

export async function toggleLoopStep(
  path: string,
  stepText: string,
): Promise<boolean> {
  return invoke<boolean>("toggle_loop_step", { path, stepText });
}

export async function togglePrdLoop(
  path: string,
  epicSlug: string,
  prdFilename: string,
  loopTitle: string,
  options?: { loopId?: string; checked: boolean },
): Promise<boolean> {
  return invoke<boolean>("toggle_prd_loop", {
    path,
    epicSlug,
    prdFilename,
    loopTitle,
    ...options,
  });
}

export async function assignLoopId(
  path: string,
  epicSlug: string,
  prdFilename: string,
  loopTitle: string,
): Promise<string> {
  return invoke<string>("assign_loop_id", {
    path,
    epicSlug,
    prdFilename,
    loopTitle,
  });
}

export async function setPrdStatus(
  path: string,
  epicSlug: string,
  prdFilename: string,
  status: PrdStatus,
): Promise<void> {
  return invoke<void>("set_prd_status", {
    path,
    epicSlug,
    prdFilename,
    status,
  });
}

export async function migratePrdOrder(
  path: string,
  epicSlug: string,
): Promise<number> {
  return invoke<number>("migrate_prd_order", { path, epicSlug });
}

export async function setPrdOrder(
  path: string,
  epicSlug: string,
  orderedFiles: string[],
): Promise<void> {
  return invoke<void>("set_prd_order", { path, epicSlug, orderedFiles });
}

export async function readSpecFile(
  path: string,
  relPath: string,
): Promise<string> {
  return invoke<string>("read_spec_file", { path, relPath });
}

export async function writeSpecFile(
  path: string,
  relPath: string,
  content: string,
): Promise<void> {
  return invoke<void>("write_spec_file", { path, relPath, content });
}

export function listProjectTasks(path: string): Promise<ProjectTask[]> {
  return invoke("list_project_tasks", { path });
}

export function editProjectTask(path: string, edit: ProjectTaskEdit): Promise<ProjectTask[]> {
  return invoke("edit_project_task", { path, edit });
}
