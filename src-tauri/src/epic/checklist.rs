use super::prd_markdown::split_loop_id;
use super::{generate_loop_id, parse_epics};
use crate::error::AppError;
use crate::{limits, paths, persist};
use std::path::Path;

/// Toggle a `- [ ]` / `- [x]` checklist item inside a PRD's `## Phases` body.
///
/// The manual-sync action from `prd-epics-view.md` (Phase 4, P2): lets the human
/// mark a planned loop done (or un-mark it) without waiting for a History match.
/// Matches by the item text (trimmed comparison) and toggles the first match.
///
/// Returns `Ok(true)` if toggled to checked, `Ok(false)` if toggled to unchecked.
pub fn toggle_prd_loop(
    repo_path: &Path,
    epic_slug: &str,
    prd_filename: &str,
    loop_title: &str,
) -> Result<bool, AppError> {
    // Containment: `epic_slug` and `prd_filename` are joined into a filesystem
    // path, so route them through the shared boundary helper under the
    // canonical `docs/epics/` root. This rejects `../` in either field (which
    // would otherwise escape `docs/epics/` and read/write an arbitrary file)
    // and symlink-redirected prefixes. `must_exist = false` lets the resolver
    // canonicalize the parent without failing on the not-yet-checked target;
    // the explicit `exists()` below then gives the friendly not-found error.
    let epics_root = repo_path
        .join("docs")
        .join("epics")
        .canonicalize()
        .map_err(|e| AppError::InvalidPath(format!("docs/epics not found: {e}")))?;
    let prd_path =
        paths::resolve_within(&epics_root, &format!("{epic_slug}/{prd_filename}"), false)?;

    if !prd_path.exists() {
        return Err(AppError::ProjectNotFound(format!(
            "PRD file not found: {epic_slug}/{prd_filename}"
        )));
    }

    let content = limits::read_bounded_to_string(&prd_path, limits::SPEC_MAX_BYTES)?;
    let needle = loop_title.trim();
    let mut found: Option<(usize, bool)> = None;

    for (i, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        let (rest, checked) = if let Some(r) = trimmed.strip_prefix("- [ ] ") {
            (r, false)
        } else if let Some(r) = trimmed
            .strip_prefix("- [x] ")
            .or_else(|| trimmed.strip_prefix("- [X] "))
        {
            (r, true)
        } else {
            continue;
        };
        // Titles parsed off a checklist line drop a leading `` `id` `` token
        // (`split_loop_id`), so callers address items by id-less title. Strip
        // the token here too or every ID-bearing line stops matching.
        if split_loop_id(rest).1 == needle {
            found = Some((i, checked));
            break;
        }
    }

    let (line_idx, currently_checked) = found.ok_or_else(|| {
        AppError::ProjectNotFound(format!(
            "checklist item not found in {}: {loop_title}",
            prd_path.display()
        ))
    })?;

    let mut lines: Vec<String> = content.split('\n').map(String::from).collect();
    let old_line = &lines[line_idx];
    let indent = old_line.len() - old_line.trim_start().len();
    let new_box = if currently_checked { "- [ ]" } else { "- [x]" };
    let item_text = old_line.trim()[6..].trim_start();
    lines[line_idx] = format!("{}{} {}", " ".repeat(indent), new_box, item_text);

    let new_content = lines.join("\n");
    persist::atomic_write(&prd_path, &new_content)?;
    Ok(!currently_checked)
}

/// Mark a checklist item complete without ever reopening one that is already
/// checked. Delivery automation uses this idempotent form after a PR URL has
/// been recorded; the interactive UI keeps `toggle_prd_loop` for deliberate
/// manual corrections.
#[cfg(test)]
pub(super) fn complete_prd_loop(
    repo_path: &Path,
    epic_slug: &str,
    prd_filename: &str,
    loop_title: &str,
) -> Result<(), AppError> {
    // Callers address the PRD either by frontmatter slug (`find_loop_by_id`
    // returns `prd.slug`, no `.md`) or by filename (the interactive UI passes
    // `prd.file`). Accept both so delivery automation can resolve the file.
    let prd = parse_epics(repo_path)
        .into_iter()
        .find(|epic| epic.slug == epic_slug)
        .and_then(|epic| {
            epic.prds
                .into_iter()
                .find(|prd| prd.slug == prd_filename || prd.file == prd_filename)
        })
        .ok_or_else(|| {
            AppError::ProjectNotFound(format!("PRD file not found: {epic_slug}/{prd_filename}"))
        })?;

    let already_complete = prd
        .phases
        .into_iter()
        .flat_map(|phase| phase.loops)
        .find(|item| item.title == loop_title)
        .map(|item| item.checked)
        .ok_or_else(|| {
            AppError::ProjectNotFound(format!(
                "checklist item not found in {epic_slug}/{}: {loop_title}",
                prd.file
            ))
        })?;

    if !already_complete {
        toggle_prd_loop(repo_path, epic_slug, &prd.file, loop_title)?;
    }
    Ok(())
}

/// Assign a fresh stable ID to an id-less PRD checklist item, rewriting only
/// that line in place. The write-side counterpart of [`super::find_loop_by_id`].
///
/// Locates the target line the same way [`toggle_prd_loop`] does — by its
/// current display title, first match wins — then:
/// - Rejects (`AppError::Conflict`) if that item already carries a stable ID.
///   Assignment only; an existing ID is never overwritten (PRD Non-Goals).
/// - Otherwise generates a collision-free `<epic_slug>/<title-slug>` ID via
///   [`generate_loop_id`], scoped against every ID already parsed under this
///   epic (matches the PRD's own Design section: same-epic scope, not
///   repo-wide — ids are namespaced by epic already, so a repo-wide scan
///   would just re-check IDs that already can't collide).
/// - Rewrites only the checkbox line: inserts `` `id` `` immediately after
///   the `- [ ]` / `- [x]` token and leaves the rest of that line — and every
///   other line in the file — untouched byte-for-byte.
///
/// Returns the assigned ID.
pub fn assign_loop_id(
    repo_path: &Path,
    epic_slug: &str,
    prd_filename: &str,
    loop_title: &str,
) -> Result<String, AppError> {
    let epics_root = repo_path
        .join("docs")
        .join("epics")
        .canonicalize()
        .map_err(|e| AppError::InvalidPath(format!("docs/epics not found: {e}")))?;
    let prd_path =
        paths::resolve_within(&epics_root, &format!("{epic_slug}/{prd_filename}"), false)?;

    if !prd_path.exists() {
        return Err(AppError::ProjectNotFound(format!(
            "PRD file not found: {epic_slug}/{prd_filename}"
        )));
    }

    let content = limits::read_bounded_to_string(&prd_path, limits::SPEC_MAX_BYTES)?;
    let needle = loop_title.trim();

    // Locate the target line: same checkbox-prefix detection as
    // `parse_phase_loops`, keeping the exact matched prefix text (so
    // "- [X] " casing round-trips) and the untouched remainder.
    let mut found: Option<(usize, &'static str, Option<String>)> = None;
    for (i, line) in content.lines().enumerate() {
        let trimmed = line.trim_start();
        let prefix = if trimmed.starts_with("- [ ] ") {
            "- [ ] "
        } else if trimmed.starts_with("- [x] ") {
            "- [x] "
        } else if trimmed.starts_with("- [X] ") {
            "- [X] "
        } else {
            continue;
        };
        let rest = &trimmed[prefix.len()..];
        let (id, title) = split_loop_id(rest);
        if title.trim() == needle {
            found = Some((i, prefix, id));
            break;
        }
    }

    let (line_idx, prefix, existing_id) = found.ok_or_else(|| {
        AppError::ProjectNotFound(format!(
            "checklist item not found in {}: {loop_title}",
            prd_path.display()
        ))
    })?;

    if let Some(id) = existing_id {
        return Err(AppError::Conflict(format!(
            "loop already has an id (`{id}`) — assign-loop-id never overwrites an existing id"
        )));
    }

    // Collision scope: every ID already parsed under this loop's own epic.
    let existing_ids: Vec<String> = parse_epics(repo_path)
        .into_iter()
        .find(|e| e.slug == epic_slug)
        .map(|epic| {
            epic.prds
                .iter()
                .flat_map(|prd| prd.phases.iter())
                .flat_map(|phase| phase.loops.iter())
                .filter_map(|l| l.id.clone())
                .collect()
        })
        .unwrap_or_default();
    let new_id = generate_loop_id(epic_slug, loop_title, &existing_ids);

    let lines: Vec<&str> = content.split('\n').collect();
    let old_line = lines[line_idx];
    let indent_len = old_line.len() - old_line.trim_start().len();
    let indent = &old_line[..indent_len];
    let rest = &old_line[indent_len + prefix.len()..];
    let new_line = format!("{indent}{prefix}`{new_id}` {rest}");

    let mut new_lines = lines;
    let owned_new_line = new_line;
    new_lines[line_idx] = &owned_new_line;
    let new_content = new_lines.join("\n");

    persist::atomic_write(&prd_path, &new_content)?;
    Ok(new_id)
}
