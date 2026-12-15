import { invoke } from "@tauri-apps/api/core";
import type {
  ProjectGitActivity,
  DirEntry,
  DiscoveredRepo,
  ProjectEntry,
  ProjectMeta,
  GraphifyStats,
  Decision,
  LoopStatus,
} from "../../types/projects";

export async function scanDirectory(path: string): Promise<DiscoveredRepo[]> {
  return invoke<DiscoveredRepo[]>("scan_directory", { path });
}

export async function importProject(path: string): Promise<ProjectEntry> {
  return invoke<ProjectEntry>("import_project", { path });
}

export async function createProject(parent: string, name: string): Promise<ProjectEntry> {
  return invoke<ProjectEntry>("create_project", { parent, name });
}

export async function listProjects(): Promise<ProjectEntry[]> {
  return invoke<ProjectEntry[]>("list_projects");
}

export async function getProject(path: string): Promise<ProjectEntry> {
  return invoke<ProjectEntry>("get_project", { path });
}

export async function updateDescription(
  path: string,
  description: string,
): Promise<ProjectMeta> {
  return invoke<ProjectMeta>("update_description", { path, description });
}

export async function setProjectAutonomous(
  path: string,
  autonomous: boolean,
): Promise<void> {
  return invoke<void>("set_project_autonomous", { path, autonomous });
}

export async function setProjectPinned(path: string, pinned: boolean): Promise<void> {
  return invoke<void>("set_project_pinned", { path, pinned });
}

export async function removeProject(path: string): Promise<void> {
  return invoke<void>("remove_project", { path });
}

export async function openInFinder(path: string): Promise<void> {
  return invoke<void>("open_in_finder", { path });
}

export async function openInTerminal(path: string): Promise<void> {
  return invoke<void>("open_in_terminal", { path });
}

export async function rescanProject(path: string): Promise<ProjectEntry> {
  return invoke<ProjectEntry>("rescan_project", { path });
}

export async function refreshSkills(path: string): Promise<string[]> {
  return invoke<string[]>("refresh_skills", { path });
}

export async function regenerateDescription(path: string): Promise<string> {
  return invoke<string>("regenerate_description", { path });
}

export async function getGraphifyStats(path: string): Promise<GraphifyStats> {
  return invoke<GraphifyStats>("get_graphify_stats", { path });
}

export async function getDecisions(path: string): Promise<Decision[]> {
  return invoke<Decision[]>("get_decisions", { path });
}

export async function getLoops(path: string): Promise<LoopStatus> {
  return invoke<LoopStatus>("get_loops", { path });
}

export async function listDirEntries(
  path: string,
  subdir: string,
): Promise<DirEntry[]> {
  return invoke<DirEntry[]>("list_dir_entries", { path, subdir });
}

export async function searchProjectFiles(
  path: string,
  query: string,
  maxResults?: number,
): Promise<DirEntry[]> {
  return invoke<DirEntry[]>("search_project_files", {
    path,
    query,
    maxResults,
  });
}

export async function getProjectGitActivity(path: string): Promise<ProjectGitActivity> {
  return invoke<ProjectGitActivity>("get_project_git_activity", { path });
}
