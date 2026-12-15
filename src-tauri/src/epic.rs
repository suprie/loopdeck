//! Parser for the spec layer under `docs/epics/`.
//!
//! Sibling to `memory.rs`. Where `memory.rs` parses the runtime layer
//! (`.loopdeck/*.md`, lenient `**Field**` bullets), this module parses the
//! spec layer (`docs/epics/**/*.md`, strict YAML frontmatter + prose body).
//!
//! The layer difference is deliberate (ADR-3 in the support-project-management
//! epic): spec files are *indexed* — grouped by milestone, filtered by status
//! — so the index fields are structured frontmatter; the body is prose and is
//! only line-scanned where structure is needed (`### Phase` checklists in
//! PRDs). Aggregate calls (`parse_epics`) are lenient (missing
//! `docs/epics/` → empty); per-file parsing is strict (a missing required
//! frontmatter field is an error that is logged with the file path and the
//! epic skipped, never a panic).

use crate::error::AppError;
use crate::{limits, memory, paths, persist};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

fn read_prd_for_edit(path: &Path) -> Result<String, AppError> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(limits::SPEC_MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    check_prd_size(path, bytes.len())?;
    String::from_utf8(bytes)
        .map_err(|_| AppError::Conflict(format!("PRD is not valid UTF-8: {}", path.display())))
}

fn check_prd_size(path: &Path, size: usize) -> Result<(), AppError> {
    if size as u64 > limits::SPEC_MAX_BYTES {
        return Err(AppError::Conflict(format!(
            "PRD exceeds the {} byte editing limit: {}",
            limits::SPEC_MAX_BYTES,
            path.display()
        )));
    }

    Ok(())
}

mod checklist;
mod frontmatter;
mod prd_markdown;
mod validation;

pub(crate) use checklist::edit_prd_checkbox;
pub use checklist::{assign_loop_id, toggle_prd_loop};
pub use frontmatter::{migrate_prd_order, set_prd_order, set_prd_status};
pub use validation::validate_loop_ids;

use frontmatter::{parse_epic_readme, read_prds};

/// YAML frontmatter for an epic README.
///
/// Required: `title`, `slug`, `milestone`, `status`, `description`.
/// `milestone` is a string (quoted `"0.2.0"` in the file to avoid YAML
/// parsing it as a float).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EpicFrontmatter {
    pub title: String,
    pub slug: String,
    pub milestone: String,
    pub status: String,
    pub description: String,
    #[serde(default)]
    pub started: Option<String>,
    #[serde(default)]
    pub completed: Option<String>,
    #[serde(default)]
    pub owner: Option<String>,
}

/// YAML frontmatter for a PRD (`prd-*.md`).
///
/// Required: `prd`, `epic`, `status`, `description`. `milestone` is
/// denormalized from the epic so the `/epics` view can group PRDs without
/// joining back to the README.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PrdFrontmatter {
    pub prd: String,
    pub epic: String,
    pub status: String,
    pub description: String,
    #[serde(default)]
    pub milestone: Option<String>,
    /// Explicit delivery-order rank (lower first). Absent on PRDs authored
    /// before this field existed — `read_prds` backfills it once, derived
    /// from the epic README's `## PRD Index` table order.
    #[serde(default)]
    pub order: Option<u32>,
}

/// A parsed epic from `docs/epics/<slug>/README.md`, with its PRDs attached.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Epic {
    pub slug: String,
    pub title: String,
    pub milestone: String,
    pub status: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// Path to the epic directory (back-reference for the promote action).
    pub dir: String,
    #[serde(default)]
    pub prds: Vec<Prd>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Prd {
    /// PRD slug — the `prd:` frontmatter field (filename without `.md`).
    pub slug: String,
    /// Parent epic slug.
    pub epic: String,
    pub status: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    /// Filename of the PRD file (back-reference for the promote action).
    pub file: String,
    /// Explicit delivery-order rank (lower first). See [`PrdFrontmatter::order`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<u32>,
    #[serde(default)]
    pub phases: Vec<PrdPhase>,
}

/// A `### Phase N — Name` section within a PRD's `## Phases`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PrdPhase {
    /// Full heading text, e.g. `Phase 1 — Core structs and parser`.
    pub name: String,
    #[serde(default)]
    pub loops: Vec<PrdLoop>,
}

/// A single checklist item inside a phase — the atomic unit the
/// promote-to-loop action acts on.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PrdLoop {
    pub title: String,
    pub checked: bool,
    /// Read-only sync from `loops.md ## History`: true when a history entry's
    /// goal matches this loop's title. Title-drift is accepted (no fuzzy match).
    #[serde(default)]
    pub done_in_history: bool,
    /// Stable, project-scoped loop ID of the form `<prd-short-slug>/<loop-slug>`,
    /// parsed from a leading backtick token on the checklist item (e.g.
    /// `structured-state/parse-loop-id`). `None` for legacy ID-less items and
    /// for items whose leading token is not a well-formed ID — both stay
    /// readable but cannot be promoted (Phase 1). Titles are presentation; the
    /// ID is the identity the spec→execution bridge joins on (Phase 3).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub id: Option<String>,
}

/// Parse every epic under `<repo>/docs/epics/`, attaching each epic's PRDs.
///
/// Lenient at the aggregate level: a missing `docs/epics/` directory returns
/// an empty Vec (the UI degrades to "no epics yet"). A single malformed epic
/// or PRD is logged with its path and skipped — it never aborts the whole
/// collection.
pub fn parse_epics(repo_path: &Path) -> Vec<Epic> {
    let epics_dir = repo_path.join("docs").join("epics");
    let entries = match std::fs::read_dir(&epics_dir) {
        Ok(e) => e,
        Err(_) => {
            tracing::debug!("docs/epics not readable at {}", epics_dir.display());
            return Vec::new();
        }
    };

    let mut epics: Vec<Epic> = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let readme = dir.join("README.md");
        if !readme.exists() {
            continue;
        }
        match parse_epic_readme(&readme) {
            Ok(mut epic) => {
                epic.prds = read_prds(&dir);
                epics.push(epic);
            }
            Err(e) => {
                tracing::warn!("failed to parse epic README {}: {e}", readme.display());
            }
        }
    }

    // Deterministic order for the UI.
    epics.sort_by(|a, b| a.slug.cmp(&b.slug));

    // Enrich each PRD loop with done_in_history: a loop is "done" when a
    // `## History` entry's goal matches its title. Scanned once here so the
    // cost is one `parse_loops` per aggregate call, not per PRD.
    let history = memory::parse_loops(repo_path).history;
    let done_titles: HashSet<&str> = history.iter().map(|h| h.goal.as_str()).collect();
    if !done_titles.is_empty() {
        for epic in &mut epics {
            for prd in &mut epic.prds {
                for phase in &mut prd.phases {
                    for l in &mut phase.loops {
                        if done_titles.contains(l.title.as_str()) {
                            l.done_in_history = true;
                        }
                    }
                }
            }
        }
    }

    // Surface stable-loop-ID problems (malformed / duplicate) as warnings. Non-
    // fatal — the lenient aggregate ethos is preserved; a future reconciliation
    // UI (Phase 5) renders these diagnostics. See `validate_loop_ids`.
    for diag in validate_loop_ids(repo_path) {
        match diag.kind {
            LoopIdDiagKind::Malformed => tracing::warn!(
                "malformed loop ID `{}` at docs/epics/{}:{} \
                 (expected `<lowercase-kebab>/<lowercase-kebab>`)",
                diag.id,
                diag.file,
                diag.line
            ),
            LoopIdDiagKind::Duplicate => tracing::warn!(
                "duplicate loop ID `{}` at docs/epics/{}:{} \
                 (an item with this ID is already defined)",
                diag.id,
                diag.file,
                diag.line
            ),
        }
    }

    epics
}

/// Group epics by milestone, ordered by milestone label.
///
/// Epics whose frontmatter has an empty/missing milestone fall into the
/// `"Unmilestoned"` bucket.
pub fn epics_by_milestone(repo_path: &Path) -> BTreeMap<String, Vec<Epic>> {
    let mut map: BTreeMap<String, Vec<Epic>> = BTreeMap::new();
    for epic in parse_epics(repo_path) {
        let key = if epic.milestone.trim().is_empty() {
            "Unmilestoned".to_string()
        } else {
            epic.milestone.clone()
        };
        map.entry(key).or_default().push(epic);
    }
    map
}

/// A PRD loop located in the spec layer — the spec→execution bridge's lookup
/// result. Spec-native (no dependency on the `execution` runtime layer): the
/// caller builds the runtime `LoopOrigin` from these fields, keeping the layer
/// direction one-way (runtime knows about spec, not vice-versa).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopLocation {
    pub epic: String,
    pub prd: String,
    pub phase: String,
    /// Display title (presentation, not identity) — re-read fresh on each
    /// call, so a rename in the PRD after promotion does not break the join.
    pub title: String,
}

/// Find a PRD checklist loop by its stable ID across every PRD under
/// `docs/epics/`. Returns its spec location and display title, or `None` if no
/// checklist item carries that ID. The ID is the join key the execution layer
/// (`execution.rs`) and the `loopdeck state` CLI both key off; this is the one
/// place that lookup lives, so the IPC command and the CLI never duplicate it.
pub fn find_loop_by_id(repo_path: &Path, loop_id: &str) -> Option<LoopLocation> {
    for epic in parse_epics(repo_path) {
        for prd in &epic.prds {
            for phase in &prd.phases {
                for item in &phase.loops {
                    if item.id.as_deref() == Some(loop_id) {
                        return Some(LoopLocation {
                            epic: epic.slug.clone(),
                            prd: prd.slug.clone(),
                            phase: phase.name.clone(),
                            title: item.title.clone(),
                        });
                    }
                }
            }
        }
    }
    None
}

/// Checklist state for a loop ID: `Some(true)` checked, `Some(false)` still
/// pending, `None` when no checklist item carries that ID. The delivery
/// reconciliation (`delivery.rs`) reads this as the authoritative
/// completed/not-completed record — never the delivery links themselves.
pub fn loop_checked(repo_path: &Path, loop_id: &str) -> Option<bool> {
    parse_epics(repo_path).into_iter().find_map(|epic| {
        epic.prds.into_iter().find_map(|prd| {
            prd.phases
                .into_iter()
                .flat_map(|phase| phase.loops)
                .find(|item| item.id.as_deref() == Some(loop_id))
                .map(|item| item.checked)
        })
    })
}

pub fn find_replacement_loop_id(repo_path: &Path, prior: &LoopLocation) -> Option<String> {
    let matches: Vec<String> = parse_epics(repo_path)
        .into_iter()
        .filter(|epic| epic.slug == prior.epic)
        .flat_map(|epic| epic.prds.into_iter())
        .filter(|prd| prd.slug == prior.prd)
        .flat_map(|prd| prd.phases.into_iter())
        .filter(|phase| phase.name == prior.phase)
        .flat_map(|phase| phase.loops.into_iter())
        .filter(|item| item.title == prior.title)
        .filter_map(|item| item.id)
        .collect();
    (matches.len() == 1).then(|| matches.into_iter().next().expect("one match"))
}

pub(crate) fn unique_loop_location(
    repo_path: &Path,
    loop_id: &str,
) -> Result<(String, LoopLocation), AppError> {
    let mut matches = Vec::new();
    for epic in parse_epics(repo_path) {
        for prd in epic.prds {
            for phase in prd.phases {
                for item in phase.loops {
                    if item.id.as_deref() == Some(loop_id) {
                        matches.push((
                            format!("{}/{}", epic.slug, prd.file),
                            LoopLocation {
                                epic: epic.slug.clone(),
                                prd: prd.slug.clone(),
                                phase: phase.name.clone(),
                                title: item.title,
                            },
                        ));
                    }
                }
            }
        }
    }
    let [(file, location)] = matches.as_slice() else {
        return Err(AppError::Conflict(format!(
            "expected one PRD checklist item for {loop_id}"
        )));
    };
    Ok((file.clone(), location.clone()))
}

/// Generate a collision-free stable loop ID for a new checklist item.
///
/// Kebab-cases `title` (lowercase, non-alphanumeric runs collapsed to a
/// single hyphen, leading/trailing hyphens trimmed) and scopes it under
/// `epic_slug` as `<epic_slug>/<title-slug>`. If that ID is already present
/// in `existing_ids`, appends `-2`, `-3`, ... until unique.
///
/// Pure: no I/O — the caller supplies `existing_ids` (e.g. every ID already
/// found across `docs/epics/` by `validate_loop_ids`/`parse_epics`). Used by
/// [`assign_loop_id`] to mint the ID it writes into the checklist line.
pub fn generate_loop_id(epic_slug: &str, title: &str, existing_ids: &[String]) -> String {
    let slug = kebab_case(title);
    let base = format!("{epic_slug}/{slug}");
    if !existing_ids.iter().any(|id| id == &base) {
        return base;
    }
    let mut n = 2;
    loop {
        let candidate = format!("{epic_slug}/{slug}-{n}");
        if !existing_ids.iter().any(|id| id == &candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// Lowercase `title`, collapsing any run of non-alphanumeric characters into
/// a single hyphen, and trim a leading/trailing hyphen left by punctuation at
/// either end.
fn kebab_case(title: &str) -> String {
    let mut result = String::with_capacity(title.len());
    let mut prev_hyphen = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            result.push(ch.to_ascii_lowercase());
            prev_hyphen = false;
        } else if !prev_hyphen && !result.is_empty() {
            result.push('-');
            prev_hyphen = true;
        }
    }
    if result.ends_with('-') {
        result.pop();
    }
    result
}

/// Promote a PRD checklist item into `.loopdeck/loops.md ## Current`.
///
/// The bridge between the spec layer (intention) and the runtime layer
/// (execution). Writes the loop with `**Epic**` / `**PRD**` back-reference
/// bullets so the runner skill can follow them to the origin PRD. The agent's
/// `build_next_loop_prompt` is unchanged — it reads `**Goal**` as today and
/// ignores the unknown back-reference fields.
///
/// **Clobber guard:** refuses to overwrite a non-empty `## Current`. The
/// caller must complete or abandon the current loop first. Never clobbers
/// in-progress work.
///
/// **Postcondition:** the PRD checklist item is NOT auto-checked. The human
/// marks it done after the loop completes and lands in History.
pub fn promote_epic_loop(
    repo_path: &Path,
    epic_slug: &str,
    prd_filename: &str,
    loop_title: &str,
) -> Result<(), AppError> {
    let loopdeck_dir = repo_path.join(".loopdeck");
    let loops_file = loopdeck_dir.join("loops.md");

    // Ensure the runtime dir + seed file exist before we read/rewrite.
    // `ensure_memory_files` only seeds files when `.loopdeck/` already exists,
    // so create the dir first (idempotent).
    std::fs::create_dir_all(&loopdeck_dir)?;
    if !loops_file.exists() {
        memory::ensure_memory_files(repo_path)?;
    }

    let content = limits::read_bounded_to_string(&loops_file, limits::SPEC_MAX_BYTES)?;

    // Clobber guard: refuse if a loop is already in progress.
    let status = memory::parse_loops(repo_path);
    if let Some(current) = status.current {
        return Err(AppError::Conflict(format!(
            "A loop is already in progress (\"{}\"). Complete or abandon it before promoting another.",
            current.goal
        )));
    }

    // PRD back-reference is the filename without the `.md` extension.
    let prd_ref = prd_filename
        .strip_suffix(".md")
        .unwrap_or(prd_filename)
        .to_string();
    let today = Utc::now().format("%Y-%m-%d").to_string();

    let new_current = format!(
        "## Current\n\
         \n\
         - **Started**: {today}\n\
         - **Goal**: {title}\n\
         - **Status**: in_progress\n\
         - **Epic**: {epic}\n\
         - **PRD**: {prd}\n",
        today = today,
        title = loop_title,
        epic = epic_slug,
        prd = prd_ref,
    );

    let rewritten = replace_current_section(&content, &new_current);
    persist::atomic_write(&loops_file, &rewritten)?;
    Ok(())
}

/// Replace the `## Current` section of `loops.md` with `new_current`,
/// preserving everything else (Next Steps, History, preamble).
///
/// If no `## Current` section exists, inserts one at the top (after the `# Loops`
/// H1) — mirroring the seed shape from `ensure_memory_files`.
fn replace_current_section(content: &str, new_current: &str) -> String {
    // Split into lines and walk section by section, mirroring memory.rs's
    // `\n## ` approach. We rebuild line-by-line so trailing whitespace and
    // section order are preserved exactly.
    let mut out = String::new();
    let mut in_current = false;
    let mut wrote_current = false;
    let mut first_section_seen = false;

    for line in content.lines() {
        if line.starts_with("## ") {
            // Leaving whatever section we were in.
            if in_current {
                // We just finished replacing Current; emit nothing for the
                // original Current lines (they were already skipped).
                in_current = false;
            }
            if line == "## Current" {
                // Emit the replacement block once, skip the original lines.
                if !wrote_current {
                    out.push_str(new_current);
                    wrote_current = true;
                }
                in_current = true;
                first_section_seen = true;
                continue;
            }
            first_section_seen = true;
        } else if in_current {
            // Still inside the original ## Current block — skip its lines.
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }

    // If the file had no ## Current section at all, insert one after the H1.
    if !wrote_current {
        let mut with_current = String::new();
        let mut inserted = false;
        for line in content.lines() {
            with_current.push_str(line);
            with_current.push('\n');
            // Insert after the `# Loops` H1 (or at the top if there's no H1).
            if !inserted && (line.starts_with("# ") || (!first_section_seen && line.is_empty())) {
                with_current.push('\n');
                with_current.push_str(new_current);
                inserted = true;
            }
        }
        if !inserted {
            // File was empty or had no H1 — just prepend.
            return format!("{new_current}\n{out}");
        }
        return with_current;
    }

    out
}

/// Resolve a relative path under `docs/epics/` to an absolute, sandbox-safe
/// path. The traversal / absolute / symlink-escape checks are delegated to the
/// shared [`crate::paths::resolve_within`] helper (PRD FR3); this wrapper only
/// adds the spec-specific `.md` extension requirement and canonicalizes the
/// `docs/epics/` root.
///
/// - `must_exist: true` (reads): the target is canonicalized — symlinks
///   pointing outside the root resolve out and are rejected.
/// - `must_exist: false` (writes): the target may not exist yet, so the
///   longest existing ancestor is canonicalized and the rest re-appended.
fn resolve_spec_path(
    repo_path: &Path,
    rel_path: &str,
    must_exist: bool,
) -> Result<PathBuf, AppError> {
    if !rel_path.ends_with(".md") {
        return Err(AppError::InvalidPath(format!(
            "spec file must be a .md file: {rel_path}"
        )));
    }

    let epics_root = repo_path
        .join("docs")
        .join("epics")
        .canonicalize()
        .map_err(|e| AppError::InvalidPath(format!("docs/epics not found: {e}")))?;

    paths::resolve_within(&epics_root, rel_path, must_exist)
}

/// Read a spec file under `docs/epics/`. The relative path is sandboxed —
/// `../` escapes and symlinks pointing outside the root are rejected.
pub fn read_spec_file(repo_path: &Path, rel_path: &str) -> Result<String, AppError> {
    let path = resolve_spec_path(repo_path, rel_path, true)?;
    // Bounded read (PRD FR4): spec Markdown is untrusted content under the
    // project; cap so a planted oversized file isn't loaded wholly into memory.
    let content = limits::read_bounded_to_string(&path, limits::SPEC_MAX_BYTES)?;
    Ok(content)
}

/// Write (create or overwrite) a spec file under `docs/epics/`. The relative
/// path is sandboxed. Does not re-parse the frontmatter — it's a raw write; a
/// broken file will be logged and skipped by the next `parse_epics` call.
pub fn write_spec_file(repo_path: &Path, rel_path: &str, content: &str) -> Result<(), AppError> {
    let path = resolve_spec_path(repo_path, rel_path, false)?;
    // atomic_write creates parent dirs itself, but keep the explicit
    // create_dir_all so a missing-parent failure surfaces with the resolver's
    // path semantics rather than the atomic_write temp path.
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    persist::atomic_write(&path, content)?;
    Ok(())
}

/// One stable-loop-ID validation finding, with the source file + 1-based line
/// for remediation. Produced by [`validate_loop_ids`]; surfaced as `warn!`
/// from [`parse_epics`] and reserved for a future reconciliation UI (Phase 5).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LoopIdDiagnostic {
    /// PRD path relative to `docs/epics/`, e.g.
    /// `support-project-management/prd-structured-execution-state.md`.
    pub file: String,
    /// 1-based line number of the offending checklist item.
    pub line: usize,
    /// The ID token as authored.
    pub id: String,
    pub kind: LoopIdDiagKind,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum LoopIdDiagKind {
    /// A backtick token is present but is not a well-formed `<kebab>/<kebab>` ID.
    Malformed,
    /// This well-formed ID is also defined on another checklist item.
    Duplicate,
}

#[cfg(test)]
mod tests;
