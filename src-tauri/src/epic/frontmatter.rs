use super::prd_markdown::parse_prd_phases;
use super::{Epic, EpicFrontmatter, Prd, PrdFrontmatter};
use crate::error::AppError;
use crate::{limits, paths, persist};
use std::path::Path;

pub(super) fn split_frontmatter(content: &str) -> Option<(&str, &str)> {
    let after_open = content
        .strip_prefix("---\n")
        .or_else(|| content.strip_prefix("---\r\n"))?;

    let bytes = after_open.as_bytes();
    let mut search_from = 0;
    while search_from < after_open.len() {
        let rel = after_open[search_from..].find("\n---")?;
        let abs = search_from + rel;
        let after_fence = abs + 4;
        let is_line_end = after_fence == after_open.len()
            || after_open[after_fence..].starts_with('\n')
            || after_open[after_fence..].starts_with("\r\n");
        if is_line_end {
            let frontmatter = &after_open[..abs];
            let mut body_start = after_fence;
            if after_open[body_start..].starts_with("\r\n") {
                body_start += 2;
            } else if bytes.get(body_start) == Some(&b'\n') {
                body_start += 1;
            }
            return Some((frontmatter, &after_open[body_start..]));
        }
        search_from = abs + 4;
    }
    None
}

pub(super) fn parse_epic_readme(path: &Path) -> Result<Epic, AppError> {
    let content = limits::read_bounded_to_string(path, limits::SPEC_MAX_BYTES)?;
    let (fm_str, _body) = split_frontmatter(&content).ok_or_else(|| {
        AppError::Config(format!(
            "epic README missing YAML frontmatter: {}",
            path.display()
        ))
    })?;
    let fm: EpicFrontmatter = serde_yaml::from_str(fm_str)?;

    let dir = path
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    Ok(Epic {
        slug: fm.slug,
        title: fm.title,
        milestone: fm.milestone,
        status: fm.status,
        description: fm.description,
        started: fm.started,
        completed: fm.completed,
        owner: fm.owner,
        dir,
        prds: Vec::new(),
    })
}

pub(super) fn parse_prd(path: &Path) -> Result<Prd, AppError> {
    let content = limits::read_bounded_to_string(path, limits::SPEC_MAX_BYTES)?;
    let (fm_str, body) = split_frontmatter(&content).ok_or_else(|| {
        AppError::Config(format!("PRD missing YAML frontmatter: {}", path.display()))
    })?;
    let fm: PrdFrontmatter = serde_yaml::from_str(fm_str)?;

    let file = path
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();

    Ok(Prd {
        slug: fm.prd,
        epic: fm.epic,
        status: fm.status,
        description: fm.description,
        milestone: fm.milestone,
        file,
        order: fm.order,
        phases: parse_prd_phases(body),
    })
}

pub(super) fn read_prds(epic_dir: &Path) -> Vec<Prd> {
    let mut prds: Vec<Prd> = Vec::new();
    let entries = match std::fs::read_dir(epic_dir) {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|f| f.to_str()) else {
            continue;
        };
        if !name.starts_with("prd-") || !name.ends_with(".md") {
            continue;
        }
        match parse_prd(&path) {
            Ok(prd) => prds.push(prd),
            Err(e) => tracing::warn!("failed to parse PRD {}: {e}", path.display()),
        }
    }
    let readme_order = read_prd_index_order(&epic_dir.join("README.md"));
    sort_prds(&mut prds, &readme_order);
    prds
}

fn sort_prds(prds: &mut [Prd], readme_order: &[String]) {
    prds.sort_by(|a, b| {
        let key = |p: &Prd| {
            let readme_pos = readme_order
                .iter()
                .position(|f| f == &p.file)
                .unwrap_or(usize::MAX);
            (p.order.unwrap_or(u32::MAX), readme_pos, p.file.clone())
        };
        key(a).cmp(&key(b))
    });
}

fn read_prd_index_order(readme_path: &Path) -> Vec<String> {
    let Ok(content) = std::fs::read_to_string(readme_path) else {
        return Vec::new();
    };
    let mut order = Vec::new();
    let mut in_section = false;
    for line in content.lines() {
        if line.starts_with("## ") {
            in_section = line.trim().eq_ignore_ascii_case("## PRD Index");
            continue;
        }
        if !in_section {
            continue;
        }
        let mut rest = line;
        while let Some(start) = rest.find("](") {
            rest = &rest[start + 2..];
            let Some(end) = rest.find(')') else { break };
            let link = &rest[..end];
            let name = link.rsplit('/').next().unwrap_or(link);
            if name.starts_with("prd-") && name.ends_with(".md") {
                order.push(name.to_string());
            }
            rest = &rest[end + 1..];
        }
    }
    order
}

pub fn set_prd_status(
    repo_path: &Path,
    epic_slug: &str,
    prd_filename: &str,
    status: &str,
) -> Result<(), AppError> {
    if !matches!(
        status,
        "proposed"
            | "accepted"
            | "backlog"
            | "shortlisted"
            | "in_progress"
            | "needs_attention"
            | "completed"
    ) {
        return Err(AppError::Config(format!("invalid PRD status: {status}")));
    }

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

    let content = super::read_prd_for_edit(&prd_path)?;
    let mut lines: Vec<String> = content.split('\n').map(String::from).collect();

    let mut fence_count = 0;
    let mut found = false;
    for line in lines.iter_mut() {
        if line.trim() == "---" {
            fence_count += 1;
            if fence_count >= 2 {
                break;
            }
            continue;
        }
        if fence_count == 1 && line.starts_with("status:") {
            let carriage_return = if line.ends_with('\r') { "\r" } else { "" };
            *line = format!("status: {status}{carriage_return}");
            found = true;
            break;
        }
    }

    if !found {
        return Err(AppError::Config(format!(
            "PRD frontmatter missing status field: {}",
            prd_path.display()
        )));
    }

    let updated = lines.join("\n");
    super::check_prd_size(&prd_path, updated.len())?;
    persist::atomic_write(&prd_path, &updated)?;
    Ok(())
}

pub fn migrate_prd_order(repo_path: &Path, epic_slug: &str) -> Result<usize, AppError> {
    let epics_root = repo_path
        .join("docs")
        .join("epics")
        .canonicalize()
        .map_err(|e| AppError::InvalidPath(format!("docs/epics not found: {e}")))?;
    let epic_dir = paths::resolve_within(&epics_root, epic_slug, true)?;
    if !epic_dir.is_dir() {
        return Err(AppError::ProjectNotFound(format!(
            "epic not found: {epic_slug}"
        )));
    }

    let mut prds = read_prds(&epic_dir);
    let mut next = prds.iter().filter_map(|p| p.order).max().unwrap_or(0);
    let mut updated = 0;
    for prd in prds.iter_mut() {
        if prd.order.is_some() {
            continue;
        }
        next += 10;
        write_prd_order(&epic_dir, &prd.file, next)?;
        prd.order = Some(next);
        updated += 1;
    }
    Ok(updated)
}

fn write_prd_order(epic_dir: &Path, filename: &str, order: u32) -> Result<(), AppError> {
    let path = epic_dir.join(filename);
    let content = limits::read_bounded_to_string(&path, limits::SPEC_MAX_BYTES)?;
    let mut lines: Vec<String> = content.split('\n').map(String::from).collect();

    let mut fence_count = 0;
    let mut existing_at = None;
    let mut close_at = None;
    for (i, line) in lines.iter().enumerate() {
        if line.trim() == "---" {
            fence_count += 1;
            if fence_count >= 2 {
                close_at = Some(i);
                break;
            }
            continue;
        }
        if fence_count == 1 && line.starts_with("order:") {
            existing_at = Some(i);
        }
    }

    let order_line = format!("order: {order}");
    if let Some(i) = existing_at {
        lines[i] = order_line;
    } else {
        let Some(i) = close_at else {
            return Err(AppError::Config(format!(
                "PRD frontmatter missing closing fence: {}",
                path.display()
            )));
        };
        lines.insert(i, order_line);
    }
    persist::atomic_write(&path, &lines.join("\n"))?;
    Ok(())
}

pub fn set_prd_order(
    repo_path: &Path,
    epic_slug: &str,
    ordered_files: &[String],
) -> Result<(), AppError> {
    let epics_root = repo_path
        .join("docs")
        .join("epics")
        .canonicalize()
        .map_err(|e| AppError::InvalidPath(format!("docs/epics not found: {e}")))?;
    let epic_dir = paths::resolve_within(&epics_root, epic_slug, true)?;
    if !epic_dir.is_dir() {
        return Err(AppError::ProjectNotFound(format!(
            "epic not found: {epic_slug}"
        )));
    }

    let current = read_prds(&epic_dir);
    let mut current_files: Vec<&str> = current.iter().map(|p| p.file.as_str()).collect();
    current_files.sort_unstable();
    let mut wanted_files: Vec<&str> = ordered_files.iter().map(|s| s.as_str()).collect();
    wanted_files.sort_unstable();
    if current_files != wanted_files {
        return Err(AppError::Config(format!(
            "ordered_files must be exactly the epic's current PRD set: {epic_slug}"
        )));
    }

    for (i, filename) in ordered_files.iter().enumerate() {
        write_prd_order(&epic_dir, filename, (i as u32 + 1) * 10)?;
    }
    Ok(())
}
