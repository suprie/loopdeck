import { invoke } from "@tauri-apps/api/core";
import type { Epic, ProgressSnapshot } from "../../types/epics";

/**
 * Derive loop/PRD/epic execution + delivery progress from stable IDs joined
 * against execution.yaml. Structured records are authoritative when present;
 * authored checkbox/history completion fills loops with no execution record.
 * `execution_file_present` is false in legacy/empty mode (no execution.yaml
 * yet), where the caller derives all progress from checkboxes.
 * Rust: get_progress_snapshot(path) -> Result<ProgressSnapshot, AppError>
 */
export async function getProgressSnapshot(path: string): Promise<ProgressSnapshot> {
  return invoke<ProgressSnapshot>("get_progress_snapshot", { path });
}

/**
 * Get all epics from docs/epics/, each with its PRDs and phase checklists.
 * Returns an empty list if docs/epics/ does not exist.
 * Rust: get_epics(path: String) -> Result<Vec<Epic>, AppError>
 */
export async function getEpics(path: string): Promise<Epic[]> {
  return invoke<Epic[]>("get_epics", { path });
}

/**
 * Get epics grouped by milestone (ordered), for the cross-project /epics view.
 * Epics with no milestone land in an "Unmilestoned" bucket.
 * Rust: get_epics_by_milestone(path: String) -> Result<BTreeMap<String, Vec<Epic>>, AppError>
 */
export async function getEpicsByMilestone(
  path: string,
): Promise<Record<string, Epic[]>> {
  return invoke<Record<string, Epic[]>>("get_epics_by_milestone", { path });
}

/**
 * Promote a PRD checklist item into .loopdeck/loops.md ## Current.
 * Refuses (AppError kind "conflict") if a loop is already in progress.
 * Rust: promote_epic_loop(path, epic_slug, prd_filename, loop_title) -> Result<(), AppError>
 */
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

/**
 * Toggle a - [ ] / - [x] next-step checklist item in .loopdeck/loops.md.
 * Returns the new checked state.
 * Rust: toggle_loop_step(path, step_text) -> Result<bool, AppError>
 */
export async function toggleLoopStep(
  path: string,
  stepText: string,
): Promise<boolean> {
  return invoke<boolean>("toggle_loop_step", { path, stepText });
}

/**
 * Toggle a - [ ] / - [x] checklist item in a PRD file under docs/epics/.
 * Returns the new checked state.
 * Rust: toggle_prd_loop(path, epic_slug, prd_filename, loop_title) -> Result<bool, AppError>
 */
export async function togglePrdLoop(
  path: string,
  epicSlug: string,
  prdFilename: string,
  loopTitle: string,
): Promise<boolean> {
  return invoke<boolean>("toggle_prd_loop", {
    path,
    epicSlug,
    prdFilename,
    loopTitle,
  });
}

/**
 * Generate a collision-free stable `epic-slug/title-slug` id for an id-less
 * loop and rewrite its checklist line in the PRD file in place. Returns the
 * newly assigned id. Rejects if the loop already has an id.
 * Rust: assign_loop_id(path, epic_slug, prd_filename, loop_title) -> Result<String, AppError>
 */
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

/**
 * Set a PRD's status frontmatter field ("proposed" / "accepted" / "completed").
 * Rust: set_prd_status(path, epic_slug, prd_filename, status) -> Result<(), AppError>
 */
export async function setPrdStatus(
  path: string,
  epicSlug: string,
  prdFilename: string,
  status: string,
): Promise<void> {
  return invoke<void>("set_prd_status", {
    path,
    epicSlug,
    prdFilename,
    status,
  });
}

/**
 * Backfill `order:` frontmatter onto any PRD in epicSlug missing one,
 * derived from the current README/filename-fallback order. Idempotent —
 * safe to call repeatedly. Returns the count of PRDs updated.
 * Rust: migrate_prd_order(path, epic_slug) -> Result<usize, AppError>
 */
export async function migratePrdOrder(
  path: string,
  epicSlug: string,
): Promise<number> {
  return invoke<number>("migrate_prd_order", { path, epicSlug });
}

/**
 * Explicitly reorder every PRD in an epic (drag-to-reorder). orderedFiles
 * must be exactly the epic's current PRD filenames, in the desired order.
 * Rust: set_prd_order(path, epic_slug, ordered_files) -> Result<(), AppError>
 */
export async function setPrdOrder(
  path: string,
  epicSlug: string,
  orderedFiles: string[],
): Promise<void> {
  return invoke<void>("set_prd_order", { path, epicSlug, orderedFiles });
}

/**
 * Read a spec file (epic README or PRD) under docs/epics/.
 * relPath is relative to docs/epics/ (e.g. "<slug>/prd-x.md").
 * Rust: read_spec_file(path, rel_path) -> Result<String, AppError>
 */
export async function readSpecFile(
  path: string,
  relPath: string,
): Promise<string> {
  return invoke<string>("read_spec_file", { path, relPath });
}

/**
 * Write (create or overwrite) a spec file under docs/epics/.
 * relPath is relative to docs/epics/. Raw write — does not validate frontmatter.
 * Rust: write_spec_file(path, rel_path, content) -> Result<(), AppError>
 */
export async function writeSpecFile(
  path: string,
  relPath: string,
  content: string,
): Promise<void> {
  return invoke<void>("write_spec_file", { path, relPath, content });
}
