use super::prd_markdown::{is_valid_loop_id_shape, split_leading_backtick};
use super::{LoopIdDiagKind, LoopIdDiagnostic};
use crate::limits;
use std::collections::HashMap;
use std::path::Path;

/// Validate stable loop IDs across every `prd-*.md` under `<repo>/docs/epics/`.
///
/// Considers **only checklist items inside a `## Phases` section and outside
/// fenced blocks**, so prose and ```markdown``` examples that document the ID
/// format are never flagged. Reports:
/// - [`LoopIdDiagKind::Malformed`] — a leading backtick token that is not a
///   well-formed `<kebab>/<kebab>` ID.
/// - [`LoopIdDiagKind::Duplicate`] — a well-formed ID reused on 2+ items
///   project-wide; one diagnostic per occurrence so every site is listed.
///
/// Legacy ID-less items are valid (not reported). Pure: reads files, returns
/// diagnostics, never writes. Lenient: an unreadable `docs/epics/` returns `[]`.
pub fn validate_loop_ids(repo_path: &Path) -> Vec<LoopIdDiagnostic> {
    let mut diags: Vec<LoopIdDiagnostic> = Vec::new();
    let mut occurrences: Vec<(String, usize, String)> = Vec::new(); // (file, line, id)

    let epics_dir = repo_path.join("docs").join("epics");
    let epic_entries = match std::fs::read_dir(&epics_dir) {
        Ok(e) => e,
        Err(_) => return diags,
    };
    for epic_entry in epic_entries.flatten() {
        let epic_dir = epic_entry.path();
        if !epic_dir.is_dir() {
            continue;
        }
        let Some(epic_slug) = epic_dir.file_name().and_then(|f| f.to_str()) else {
            continue;
        };
        let prd_entries = match std::fs::read_dir(&epic_dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for prd_entry in prd_entries.flatten() {
            let path = prd_entry.path();
            let Some(name) = path.file_name().and_then(|f| f.to_str()) else {
                continue;
            };
            if !name.starts_with("prd-") || !name.ends_with(".md") {
                continue;
            }
            let Ok(content) = limits::read_bounded_to_string(&path, limits::SPEC_MAX_BYTES) else {
                continue;
            };
            let rel_file = format!("{epic_slug}/{name}");
            scan_prd_loop_ids(&content, &rel_file, &mut diags, &mut occurrences);
        }
    }

    // Duplicate pass: emit one Duplicate diagnostic per occurrence of any
    // well-formed ID used on 2+ items project-wide.
    let mut count_by_id: HashMap<&str, usize> = HashMap::new();
    for (_, _, id) in &occurrences {
        *count_by_id.entry(id.as_str()).or_default() += 1;
    }
    for (file, line, id) in &occurrences {
        if count_by_id[id.as_str()] >= 2 {
            diags.push(LoopIdDiagnostic {
                file: file.clone(),
                line: *line,
                id: id.clone(),
                kind: LoopIdDiagKind::Duplicate,
            });
        }
    }

    diags
}

/// Scan one PRD body's `## Phases` checklist items for loop-ID findings.
///
/// State machine over lines: skip the YAML frontmatter, skip fenced blocks,
/// and only consider checklist items while inside the `## Phases` section.
/// Appends malformed findings to `diags` and well-formed `(file, line, id)`
/// occurrences to `occurrences` (the caller resolves duplicates).
fn scan_prd_loop_ids(
    content: &str,
    rel_file: &str,
    diags: &mut Vec<LoopIdDiagnostic>,
    occurrences: &mut Vec<(String, usize, String)>,
) {
    let starts_with_fence = content
        .lines()
        .next()
        .map(|l| l.trim() == "---")
        .unwrap_or(false);
    let mut after_frontmatter = !starts_with_fence;
    let mut fence: Option<&'static str> = None;
    let mut in_phases = false;

    for (i, raw) in content.lines().enumerate() {
        let line_no = i + 1;
        let trimmed = raw.trim();
        if !after_frontmatter {
            if i > 0 && trimmed == "---" {
                after_frontmatter = true;
            }
            continue;
        }
        // Fenced-block tracking (toggle on ``` / ~~~ openers; close on a line
        // starting with the same fence).
        if fence.is_none() && (trimmed.starts_with("```") || trimmed.starts_with("~~~")) {
            fence = Some(if trimmed.starts_with("```") {
                "```"
            } else {
                "~~~"
            });
            continue;
        }
        if let Some(f) = fence {
            if trimmed.starts_with(f) {
                fence = None;
            }
            continue;
        }
        // `## ` heading — track whether we are inside the Phases section.
        if let Some(heading) = trimmed.strip_prefix("## ") {
            in_phases = heading.starts_with("Phases");
            continue;
        }
        if !in_phases {
            continue;
        }
        let Some(rest) = trimmed
            .strip_prefix("- [ ]")
            .or_else(|| trimmed.strip_prefix("- [x]"))
            .or_else(|| trimmed.strip_prefix("- [X]"))
        else {
            continue;
        };
        let rest = rest.trim_start();
        let Some((token, _after)) = split_leading_backtick(rest) else {
            continue; // no backtick token — legacy ID-less item, valid.
        };
        if is_valid_loop_id_shape(token) {
            occurrences.push((rel_file.to_string(), line_no, token.to_string()));
        } else if token.contains('/') {
            // A `/`-bearing token is an ID attempt with the wrong shape
            // (uppercase, underscore, dot, extra slashes). Flag it. A token
            // with no `/` is an ordinary code identifier in prose
            // (`get_epics`, `Bash`, `EpicsView.tsx`), not an ID attempt.
            diags.push(LoopIdDiagnostic {
                file: rel_file.to_string(),
                line: line_no,
                id: token.to_string(),
                kind: LoopIdDiagKind::Malformed,
            });
        }
    }
}
