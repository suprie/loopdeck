use super::prd_markdown::split_loop_id;
use super::{generate_loop_id, parse_epics};
use crate::error::AppError;
use crate::{limits, paths, persist};
use std::path::Path;

pub fn toggle_prd_loop(
    repo_path: &Path,
    epic_slug: &str,
    prd_filename: &str,
    loop_title: &str,
) -> Result<bool, AppError> {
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

#[cfg(test)]
pub(super) fn complete_prd_loop(
    repo_path: &Path,
    epic_slug: &str,
    prd_filename: &str,
    loop_title: &str,
) -> Result<(), AppError> {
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
