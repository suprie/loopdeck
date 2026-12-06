//! Parse epic frontmatter, PRD phase checklists, and stable loop IDs.

use super::{PrdLoop, PrdPhase};

/// Split a `---\n…\n---` YAML frontmatter block from the prose body.
///
/// Returns `(frontmatter, body)`. The opening fence must be the first line;
/// the closing fence must be a line equal to `---`. Returns `None` when there
/// is no frontmatter (e.g. a runtime-style file). Tolerates CRLF line endings.
pub(super) fn split_frontmatter(content: &str) -> Option<(&str, &str)> {
    let after_open = content
        .strip_prefix("---\n")
        .or_else(|| content.strip_prefix("---\r\n"))?;

    // Find the closing fence: a line equal to "---".
    let bytes = after_open.as_bytes();
    let mut search_from = 0;
    while search_from < after_open.len() {
        let rel = after_open[search_from..].find("\n---")?;
        let abs = search_from + rel;
        // Byte index just past the `\n---`.
        let after_fence = abs + 4;
        let is_line_end = after_fence == after_open.len()
            || after_open[after_fence..].starts_with('\n')
            || after_open[after_fence..].starts_with("\r\n");
        if is_line_end {
            let frontmatter = &after_open[..abs];
            let mut body_start = after_fence;
            // Consume the trailing line terminator so the body starts clean.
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

/// Parse the `## Phases` section of a PRD body into ordered phases.
///
/// Mirrors `memory.rs`'s section splitting: prepend a newline, split on
/// `\n## `, locate the `Phases` block, then split that on `\n### ` for each
/// phase. Missing `## Phases` → empty Vec (lenient, no panic).
///
/// **Fence-aware:** fenced blocks are blanked ([`blank_fenced_lines`]) before
/// the heading search, so a PRD that documents the format with a fenced
/// ```markdown `## Phases` example (prd-spec-layer does) does not shadow the
/// real `## Phases` section. Real phase/loop bodies are checklists (never
/// fenced), so blanking fences loses no phase content.
pub(super) fn parse_prd_phases(body: &str) -> Vec<PrdPhase> {
    let defenced = blank_fenced_lines(body);
    let normalized = format!("\n{defenced}");
    for section in normalized.split("\n## ") {
        if let Some(rest) = section.strip_prefix("Phases") {
            return parse_phases_section(rest);
        }
    }
    Vec::new()
}

/// Replace each line inside a ``` / ~~~ fenced block with blank (preserving the
/// newline so line structure is intact). Lets fenced format-examples be skipped
/// during `## ` heading detection without disturbing the prose they document.
fn blank_fenced_lines(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut fence: Option<&'static str> = None;
    for line in body.lines() {
        let trimmed = line.trim_start();
        let (next_fence, inside) = match fence {
            Some(f) => {
                // Inside a fence; a line starting with the same fence closes it.
                let still_open = !trimmed.starts_with(f);
                (if still_open { Some(f) } else { None }, true)
            }
            None if trimmed.starts_with("```") => (Some("```"), true),
            None if trimmed.starts_with("~~~") => (Some("~~~"), true),
            None => (None, false),
        };
        if !inside {
            out.push_str(line);
        }
        out.push('\n');
        fence = next_fence;
    }
    out
}

fn parse_phases_section(section: &str) -> Vec<PrdPhase> {
    let mut phases: Vec<PrdPhase> = Vec::new();
    let mut segments = section.split("\n### ");
    segments.next(); // preamble before the first `### Phase` heading

    for segment in segments {
        let mut lines = segment.lines();
        let name = lines.next().unwrap_or("").trim().to_string();
        if name.is_empty() {
            continue;
        }
        let loops = parse_phase_loops(lines);
        phases.push(PrdPhase { name, loops });
    }
    phases
}

/// Collect `- [ ]` / `- [x]` checklist items from a phase body, preserving
/// the checked state and a stable loop ID when present.
///
/// A leading `` `<prd-short-slug>/<loop-slug>` `` backtick token is the loop's
/// stable ID; the trimmed remainder is the display title. A token that is not a
/// well-formed ID (see [`is_valid_loop_id_shape`]) is left in the title and the
/// item parses as ID-less — [`validate_loop_ids`] flags it separately. Legacy
/// items without any backtick token parse unchanged (`id: None`).
pub(super) fn parse_phase_loops<'a, I: Iterator<Item = &'a str>>(lines: I) -> Vec<PrdLoop> {
    let mut loops: Vec<PrdLoop> = Vec::new();
    for line in lines {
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
        let (id, title) = split_loop_id(rest);
        loops.push(PrdLoop {
            title,
            checked,
            done_in_history: false,
            id,
        });
    }
    loops
}

/// If `rest` begins with a backtick-quoted token, return `(token, text_after)`,
/// where `text_after` is everything past the closing backtick (untrimmed).
/// Returns `None` when `rest` does not start with a complete `` `...` `` pair.
pub(super) fn split_leading_backtick(rest: &str) -> Option<(&str, &str)> {
    let after = rest.strip_prefix('`')?;
    let end = after.find('`')?;
    Some((&after[..end], &after[end + 1..]))
}

/// Split a leading `` `<kebab>/<kebab>` `` stable-ID token from a checklist
/// item body. Returns `(Some(id), title)` when a well-formed ID leads;
/// otherwise `(None, rest)` (legacy item, or a malformed token left in place).
pub(super) fn split_loop_id(rest: &str) -> (Option<String>, String) {
    match split_leading_backtick(rest) {
        Some((id, after)) if is_valid_loop_id_shape(id) => {
            (Some(id.to_string()), after.trim().to_string())
        }
        _ => (None, rest.to_string()),
    }
}

/// A stable loop ID is `<lowercase-kebab>/<lowercase-kebab>` — exactly one `/`,
/// non-empty segments, ASCII lowercase letters / digits / hyphens only.
pub(super) fn is_valid_loop_id_shape(id: &str) -> bool {
    let Some((namespace, slug)) = id.split_once('/') else {
        return false;
    };
    !namespace.is_empty()
        && !slug.is_empty()
        && !slug.contains('/')
        && namespace.bytes().all(is_id_byte)
        && slug.bytes().all(is_id_byte)
}

fn is_id_byte(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'
}
