import { invoke } from "@tauri-apps/api/core";
import type {
  DirEntry,
  DiscoveredRepo,
  ProjectEntry,
  ProjectMeta,
  GraphifyStats,
  Decision,
  LoopStatus,
} from "../../types/projects";

/**
 * Scan a directory for project repositories.
 * Rust: scan_directory(path: String) -> Result<Vec<DiscoveredRepo>, AppError>
 */
export async function scanDirectory(path: string): Promise<DiscoveredRepo[]> {
  return invoke<DiscoveredRepo[]>("scan_directory", { path });
}

/**
 * Import a repository: bootstrap .loopdeck/ and register in global config.
 * Rust: import_project(path: String) -> Result<ProjectEntry, AppError>
 */
export async function importProject(path: string): Promise<ProjectEntry> {
  return invoke<ProjectEntry>("import_project", { path });
}

/**
 * Create a brand-new project from scratch under `parent`: fresh directory,
 * git init, .loopdeck/ bootstrap, register in global config.
 * Rust: create_project(parent: String, name: String) -> Result<ProjectEntry, AppError>
 */
export async function createProject(parent: string, name: string): Promise<ProjectEntry> {
  return invoke<ProjectEntry>("create_project", { parent, name });
}

/**
 * List all registered projects.
 * Rust: list_projects() -> Result<Vec<ProjectEntry>, AppError>
 */
export async function listProjects(): Promise<ProjectEntry[]> {
  return invoke<ProjectEntry[]>("list_projects");
}

/**
 * Get a single project by path.
 * Rust: get_project(path: String) -> Result<ProjectEntry, AppError>
 */
export async function getProject(path: string): Promise<ProjectEntry> {
  return invoke<ProjectEntry>("get_project", { path });
}

/**
 * Update the project description.
 * Rust: update_description(path: String, description: String) -> Result<ProjectMeta, AppError>
 */
export async function updateDescription(
  path: string,
  description: string,
): Promise<ProjectMeta> {
  return invoke<ProjectMeta>("update_description", { path, description });
}

/**
 * Toggle per-project autonomous mode. When enabled, the project's agent
 * self-approves floor-clearing tool calls so loops run unattended. The
 * destructive floor still applies. Takes effect on the next spawned session.
 * Rust: set_project_autonomous(path: String, autonomous: bool) -> Result<(), AppError>
 */
export async function setProjectAutonomous(
  path: string,
  autonomous: boolean,
): Promise<void> {
  return invoke<void>("set_project_autonomous", { path, autonomous });
}

/**
 * Toggle a project's rail pin. Past 5 registered projects, only pinned
 * projects show as rail doors.
 * Rust: set_project_pinned(path: String, pinned: bool) -> Result<(), AppError>
 */
export async function setProjectPinned(path: string, pinned: boolean): Promise<void> {
  return invoke<void>("set_project_pinned", { path, pinned });
}

/**
 * Remove a project from the registry (does NOT delete files).
 * Rust: remove_project(path: String) -> Result<(), AppError>
 */
export async function removeProject(path: string): Promise<void> {
  return invoke<void>("remove_project", { path });
}

/**
 * Open the repository path in the system file manager.
 * Rust: open_in_finder(path: String) -> Result<(), AppError>
 */
export async function openInFinder(path: string): Promise<void> {
  return invoke<void>("open_in_finder", { path });
}

/**
 * Open the repository path in the system terminal.
 * Rust: open_in_terminal(path: String) -> Result<(), AppError>
 */
export async function openInTerminal(path: string): Promise<void> {
  return invoke<void>("open_in_terminal", { path });
}

/**
 * Rescan a project to refresh git info (last commit, last modified).
 * Rust: rescan_project(path: String) -> Result<ProjectEntry, AppError>
 */
export async function rescanProject(path: string): Promise<ProjectEntry> {
  return invoke<ProjectEntry>("rescan_project", { path });
}

/**
 * Refresh a project's managed skills to the current app version, re-deriving
 * stack markers so newly-added skills install too.
 * Rust: refresh_skills(path: String) -> Result<Vec<String>, AppError>
 */
export async function refreshSkills(path: string): Promise<string[]> {
  return invoke<string[]>("refresh_skills", { path });
}

/**
 * Regenerate the project description by re-scanning README and structure.
 * Rust: regenerate_description(path: String) -> Result<String, AppError>
 */
export async function regenerateDescription(path: string): Promise<string> {
  return invoke<string>("regenerate_description", { path });
}

/**
 * Summarize the Graphify knowledge graph for a project, if present.
 * Returns `present: false` when no readable `graphify-out/graph.json` exists.
 * Rust: get_graphify_stats(path: String) -> Result<GraphifyStats, AppError>
 */
export async function getGraphifyStats(path: string): Promise<GraphifyStats> {
  return invoke<GraphifyStats>("get_graphify_stats", { path });
}

/**
 * Get all decisions from .loopdeck/decisions.md.
 * Rust: get_decisions(path: String) -> Result<Vec<Decision>, AppError>
 */
export async function getDecisions(path: string): Promise<Decision[]> {
  return invoke<Decision[]>("get_decisions", { path });
}

/**
 * Get loop status from .loopdeck/loops.md.
 * Rust: get_loops(path: String) -> Result<LoopStatus, AppError>
 */
export async function getLoops(path: string): Promise<LoopStatus> {
  return invoke<LoopStatus>("get_loops", { path });
}

/**
 * List the direct children of a directory inside a project, for the chat
 * composer's `@`-mention autocomplete.
 *
 * `subdir` is project-relative (`""` = project root); the user navigates into
 * subfolders by selecting folders, which the frontend turns into successive
 * calls with deeper `subdir` values. Hidden entries and build/dependency
 * directories are filtered out server-side; the result is sorted
 * directories-first then alphabetical.
 *
 * Rust: list_dir_entries(path: String, subdir: String) -> Result<Vec<DirEntry>, AppError>
 */
export async function listDirEntries(
  path: string,
  subdir: string,
): Promise<DirEntry[]> {
  return invoke<DirEntry[]>("list_dir_entries", { path, subdir });
}

/**
 * Recursively search the project tree for files/folders matching `query`
 * (substring, case-insensitive), ranked by match quality (exact basename >
 * basename prefix > basename contains > path contains) then by path depth.
 *
 * Used by the `@`-mention autocomplete once the user types a filter after the
 * `@` — it searches the whole project at once instead of listing one folder.
 * `node_modules`, `target`, dotfiles etc. are pruned server-side. Capped at
 * `maxResults` (default 50).
 *
 * Rust: search_project_files(
 *   path: String, query: String, max_results: Option<usize>
 * ) -> Result<Vec<DirEntry>, AppError>
 */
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
