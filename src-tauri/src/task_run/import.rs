use super::board::{Check, Placement};
use super::{directory, LocalTask, TaskStore};
use crate::{error::AppError, limits::SPEC_MAX_BYTES, paths};
use std::{
    collections::HashSet,
    fs::File,
    io::{self, Read},
    path::Path,
};
use uuid::Uuid;

const TASK_FILE: &str = "docs/tasks.md";
const ID_PREFIX: &str = "- **ID**: ";
const STATUS_PREFIX: &str = "- **Status**: ";

#[derive(Debug)]
pub(super) struct BoardTask {
    id: String,
    title: String,
    placement: Placement,
    checklist: Vec<Check>,
    notes: Vec<String>,
}

impl BoardTask {
    fn prompt(&self) -> String {
        format!("{}\n\n{}", self.title, self.notes.join("\n").trim())
            .trim()
            .to_owned()
    }
}

fn invalid(reason: &str) -> AppError {
    AppError::Conflict(format!("{TASK_FILE}: {reason}"))
}

pub(super) fn read(root: &Path) -> Result<Vec<BoardTask>, AppError> {
    let file = match File::open(paths::resolve_within(root, TASK_FILE, false)?) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut content = String::new();
    file.take(SPEC_MAX_BYTES + 1).read_to_string(&mut content)?;
    if content.len() as u64 > SPEC_MAX_BYTES {
        return Err(invalid("task document is too large"));
    }
    parse(&content)
}

fn placement(line: &str) -> Option<Placement> {
    match line.strip_prefix(STATUS_PREFIX)?.trim() {
        "backlog" => Some(Placement::Backlog),
        "in_progress" => Some(Placement::InProgress),
        "done" => Some(Placement::Done),
        _ => None,
    }
}

fn check(line: &str) -> Option<Check> {
    let (title, checked) = line
        .strip_prefix("- [ ] ")
        .map(|title| (title, false))
        .or_else(|| {
            line.strip_prefix("- [x] ")
                .or_else(|| line.strip_prefix("- [X] "))
                .map(|title| (title, true))
        })?;
    Some(Check {
        title: title.trim().into(),
        checked,
    })
}

fn parse(content: &str) -> Result<Vec<BoardTask>, AppError> {
    let mut tasks = Vec::new();
    let mut ids = HashSet::new();
    let mut current: Option<BoardTask> = None;
    let mut fence: Option<(char, usize)> = None;
    let mut lines = content.lines().peekable();
    while let Some(line) = lines.next() {
        if matches!(line.split_whitespace().next(), Some("<<<<<<<" | ">>>>>>>")) {
            return Err(invalid("resolve the merge conflict before importing tasks"));
        }
        let trimmed = line.trim_start();
        let marker = trimmed.chars().next().unwrap_or_default();
        let width = trimmed.chars().take_while(|&item| item == marker).count();
        let is_fence = matches!(marker, '`' | '~') && width >= 3;
        if is_fence || fence.is_some() {
            match fence {
                None => fence = Some((marker, width)),
                Some((open, minimum))
                    if is_fence
                        && marker == open
                        && width >= minimum
                        && trimmed[width..].trim().is_empty() =>
                {
                    fence = None
                }
                _ => {}
            }
            if let Some(task) = current.as_mut() {
                task.notes.push(line.into());
            }
            continue;
        }
        if let Some(title) = line.strip_prefix("## ") {
            let id = lines.peek().and_then(|next| next.strip_prefix(ID_PREFIX));
            let Some(id) = id else {
                if let Some(task) = current.as_mut() {
                    task.notes.push(line.into());
                }
                continue;
            };
            let id = Uuid::parse_str(id.trim()).map_err(|_| invalid("task ID must be a UUID"))?;
            if !ids.insert(id) {
                return Err(invalid("task IDs must be unique"));
            }
            lines.next();
            let placement = lines
                .next()
                .and_then(placement)
                .ok_or_else(|| invalid("task status must be backlog, in_progress, or done"))?;
            tasks.extend(current.replace(BoardTask {
                id: id.to_string(),
                title: title.trim().into(),
                placement,
                checklist: Vec::new(),
                notes: Vec::new(),
            }));
        } else if let Some(task) = current.as_mut() {
            match check(line) {
                Some(check) => task.checklist.push(check),
                None => task.notes.push(line.into()),
            }
        }
    }
    if fence.is_some() {
        return Err(invalid(
            "close the Markdown code fence before importing tasks",
        ));
    }
    tasks.extend(current);
    Ok(tasks)
}

pub(super) fn merge(
    root: &Path,
    store: &mut TaskStore,
    imported: Vec<BoardTask>,
) -> Result<(), AppError> {
    if store.imported_board_tasks.is_some() || imported.is_empty() {
        return Ok(());
    }
    store.imported_board_tasks = Some(imported.len());
    let mut tasks = Vec::with_capacity(imported.len() + store.tasks.len());
    for item in imported.into_iter().rev() {
        let mut task = LocalTask::saved(
            item.id.clone(),
            item.prompt(),
            None,
            &directory(root, &item.id)?,
        );
        task.placement = item.placement;
        task.checklist = item.checklist;
        tasks.push(task);
    }
    tasks.append(&mut store.tasks);
    store.tasks = tasks;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "6f1c8f0a-54a7-4a43-9f1e-0d4a4c1b2a10";
    const SECOND: &str = "6f1c8f0a-54a7-4a43-9f1e-0d4a4c1b2a11";

    fn fixture() -> String {
        format!(
            "# Tasks\r\n\r\nPlanning notes.\r\n\r\n## Test onboarding\r\n{ID_PREFIX}{FIRST}\r\n{STATUS_PREFIX}in_progress\r\n\r\nUse a clean profile.\r\n\r\n- [x] Use a device\r\n- [ ] Record it\r\n\r\n```sh\r\n- [ ] not a check\r\n## not a task\r\n```\r\n\r\n## Background\r\nSeen twice.\r\n\r\n## Fix typo\r\n{ID_PREFIX}{SECOND}\r\n{STATUS_PREFIX}done\r\n"
        )
    }

    #[test]
    fn imports_every_part_of_a_task_section() {
        let tasks = parse(&fixture()).unwrap();
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].id, FIRST);
        assert_eq!(tasks[0].placement, Placement::InProgress);
        let checks: Vec<_> = tasks[0]
            .checklist
            .iter()
            .map(|check| (check.title.as_str(), check.checked))
            .collect();
        assert_eq!(checks, [("Use a device", true), ("Record it", false)]);
        let prompt = tasks[0].prompt();
        assert!(prompt.starts_with("Test onboarding\n\nUse a clean profile."));
        for text in [
            "- [ ] not a check",
            "## not a task",
            "## Background",
            "Seen twice.",
        ] {
            assert!(prompt.contains(text), "{text} was dropped");
        }
        assert!(!prompt.contains("Planning notes"));
        assert_eq!(tasks[1].prompt(), "Fix typo");
        assert_eq!(tasks[1].placement, Placement::Done);
    }

    #[test]
    fn rejects_documents_it_cannot_read_completely() {
        let valid = fixture();
        for broken in [
            valid.replace(SECOND, FIRST),
            valid.replace(SECOND, "not-an-id"),
            valid.replace("done", "someday"),
            format!("{valid}```\nunclosed"),
            format!("{valid}<<<<<<< HEAD\n"),
        ] {
            assert!(parse(&broken).is_err());
        }
    }
}
