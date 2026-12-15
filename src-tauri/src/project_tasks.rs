use crate::{error::AppError, limits::SPEC_MAX_BYTES, paths, persist};
use serde::de::value::{Error as ValueError, StrDeserializer};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::File,
    io::{self, Read},
    path::Path,
    sync::Mutex,
};
use uuid::Uuid;

const TASK_FILE: &str = "docs/tasks.md";
const ID_PREFIX: &str = "- **ID**: ";
const STATUS_PREFIX: &str = "- **Status**: ";
static WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Backlog,
    InProgress,
    Done,
}

#[derive(Serialize)]
pub struct TaskCheck {
    title: String,
    checked: bool,
}

#[derive(Serialize)]
pub struct ProjectTask {
    id: String,
    title: String,
    status: TaskStatus,
    checklist: Vec<TaskCheck>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskEdit {
    Create {
        title: String,
    },
    SetStatus {
        id: String,
        status: TaskStatus,
    },
    AddCheck {
        id: String,
        title: String,
    },
    SetCheck {
        id: String,
        index: usize,
        title: String,
        checked: bool,
    },
}

struct TaskSection {
    task: ProjectTask,
    status_line: usize,
    check_lines: Vec<usize>,
    end: usize,
}

fn invalid(reason: &str) -> AppError {
    AppError::Conflict(format!("{TASK_FILE}: {reason}"))
}

fn read(path: &Path) -> Result<String, AppError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(error.into()),
    };
    let mut content = String::new();
    file.take(SPEC_MAX_BYTES + 1).read_to_string(&mut content)?;
    if content.len() as u64 > SPEC_MAX_BYTES {
        return Err(invalid("task document is too large"));
    }
    Ok(content)
}

fn parse(lines: &[&str]) -> Result<Vec<TaskSection>, AppError> {
    let mut sections = Vec::new();
    let mut ids = HashSet::new();
    let mut current: Option<TaskSection> = None;
    let mut fence: Option<(&str, usize)> = None;
    for (index, raw) in lines.iter().enumerate() {
        let line = raw.trim_end_matches(['\r', '\n']);
        if matches!(line.split_whitespace().next(), Some("<<<<<<<" | ">>>>>>>")) {
            return Err(invalid("resolve the merge conflict before editing tasks"));
        }
        let trimmed = line.trim_start();
        if let Some(marker) = ["```", "~~~"]
            .into_iter()
            .find(|marker| trimmed.starts_with(marker))
        {
            let width = trimmed
                .bytes()
                .take_while(|&byte| byte == marker.as_bytes()[0])
                .count();
            if let Some((open, minimum)) = fence {
                if marker == open && width >= minimum && trimmed[width..].trim().is_empty() {
                    fence = None;
                }
            } else {
                fence = Some((marker, width));
            }
            continue;
        }
        if fence.is_some() {
            continue;
        }
        if let Some(title) = line.strip_prefix("## ") {
            if let Some(mut previous) = current.take() {
                previous.end = index;
                sections.push(previous);
            }
            let Some(id) = lines
                .get(index + 1)
                .and_then(|line| line.strip_prefix(ID_PREFIX))
            else {
                continue;
            };
            let id = Uuid::parse_str(id.trim()).map_err(|_| invalid("task ID must be a UUID"))?;
            if !ids.insert(id) {
                return Err(invalid("task IDs must be unique"));
            }
            let status = lines
                .get(index + 2)
                .and_then(|line| line.strip_prefix(STATUS_PREFIX))
                .and_then(|value| {
                    TaskStatus::deserialize(StrDeserializer::<ValueError>::new(value.trim())).ok()
                })
                .ok_or_else(|| invalid("task status must be backlog, in_progress, or done"))?;
            current = Some(TaskSection {
                task: ProjectTask {
                    id: id.to_string(),
                    title: title.trim().into(),
                    status,
                    checklist: Vec::new(),
                },
                status_line: index + 2,
                check_lines: Vec::new(),
                end: lines.len(),
            });
        } else if let Some(section) = current.as_mut() {
            let check = line
                .strip_prefix("- [ ] ")
                .map(|title| (title, false))
                .or_else(|| {
                    line.strip_prefix("- [x] ")
                        .or_else(|| line.strip_prefix("- [X] "))
                        .map(|title| (title, true))
                });
            if let Some((title, checked)) = check {
                section.task.checklist.push(TaskCheck {
                    title: title.trim().into(),
                    checked,
                });
                section.check_lines.push(index);
            }
        }
    }
    if let Some(section) = current {
        sections.push(section);
    }
    if fence.is_some() {
        return Err(invalid(
            "close the Markdown code fence before editing tasks",
        ));
    }
    Ok(sections)
}

pub fn list(root: &Path) -> Result<Vec<ProjectTask>, AppError> {
    let path = paths::resolve_within(root, TASK_FILE, false)?;
    tasks_from(&read(&path)?)
}

fn tasks_from(content: &str) -> Result<Vec<ProjectTask>, AppError> {
    Ok(parse(&content.split_inclusive('\n').collect::<Vec<_>>())?
        .into_iter()
        .map(|section| section.task)
        .collect())
}

fn title(text: &str) -> Result<&str, AppError> {
    let text = text.trim();
    if text.is_empty() || text.chars().any(char::is_control) {
        return Err(invalid("enter a non-empty, single-line title"));
    }
    Ok(text)
}

pub fn edit(root: &Path, edit: TaskEdit) -> Result<Vec<ProjectTask>, AppError> {
    let _lock = WRITE_LOCK.lock().map_err(|_| AppError::LockError)?;
    let path = paths::resolve_within(root, TASK_FILE, false)?;
    let content = read(&path)?;
    let lines: Vec<_> = content.split_inclusive('\n').collect();
    let sections = parse(&lines)?;
    let newline = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let section = |id: &str| {
        sections
            .iter()
            .find(|section| section.task.id == id)
            .ok_or_else(|| invalid("task no longer exists"))
    };
    let mut lines: Vec<String> = lines.into_iter().map(str::to_owned).collect();
    match edit {
        TaskEdit::Create { title: text } => {
            let text = title(&text)?;
            if lines.is_empty() {
                lines.push(format!("# Tasks{newline}"));
            }
            if let Some(last) = lines.last_mut() {
                if !last.ends_with('\n') {
                    last.push_str(newline);
                }
            }
            let status = serde_yaml::to_string(&TaskStatus::Backlog)?;
            lines.push(format!(
                "{newline}## {text}{newline}{ID_PREFIX}{}{newline}{STATUS_PREFIX}{}{newline}",
                Uuid::new_v4(),
                status.trim_end(),
            ));
        }
        TaskEdit::SetStatus { id, status } => {
            let index = section(&id)?.status_line;
            let ending = line_ending(&lines[index]);
            let status = serde_yaml::to_string(&status)?;
            lines[index] = format!("{STATUS_PREFIX}{}{ending}", status.trim_end());
        }
        TaskEdit::AddCheck { id, title: text } => {
            let section = section(&id)?;
            let index = section
                .check_lines
                .last()
                .map_or(section.end, |line| line + 1);
            let check = format!("- [ ] {}{newline}", title(&text)?);
            if !lines[index - 1].ends_with('\n') {
                lines[index - 1].push_str(newline);
            }
            lines.insert(index, check);
        }
        TaskEdit::SetCheck {
            id,
            index,
            title,
            checked,
        } => {
            let section = section(&id)?;
            let check = section
                .task
                .checklist
                .get(index)
                .filter(|item| item.title == title)
                .ok_or_else(|| invalid("checklist changed on disk; refresh and try again"))?;
            if check.checked != checked {
                let marker = if checked { "x" } else { " " };
                lines[section.check_lines[index]].replace_range(3..4, marker);
            }
        }
    }
    let updated = lines.concat();
    if updated.len() as u64 > SPEC_MAX_BYTES {
        return Err(invalid("task document is too large"));
    }
    let tasks = tasks_from(&updated)?;
    if updated != content {
        if read(&path)? != content {
            return Err(invalid("file changed on disk; refresh and try again"));
        }
        persist::atomic_write(&path, &updated)?;
    }
    Ok(tasks)
}

fn line_ending(line: &str) -> &'static str {
    if line.ends_with("\r\n") {
        "\r\n"
    } else if line.ends_with('\n') {
        "\n"
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn task_edits_preserve_markdown_and_require_explicit_completion() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir_all(root.join("docs")).unwrap();
        let root = root.canonicalize().unwrap();
        let path = root.join(TASK_FILE);
        assert!(list(&root).unwrap().is_empty());
        let original = "# Tasks\r\n\r\nPlanning notes.";
        fs::write(&path, original).unwrap();
        let tasks = edit(
            &root,
            TaskEdit::Create {
                title: "Test onboarding".into(),
            },
        )
        .unwrap();
        let id = tasks[0].id.clone();
        edit(
            &root,
            TaskEdit::AddCheck {
                id: id.clone(),
                title: "Use a device".into(),
            },
        )
        .unwrap();
        let check = |checked| TaskEdit::SetCheck {
            id: id.clone(),
            index: 0,
            title: "Use a device".into(),
            checked,
        };
        let tasks = edit(&root, check(true)).unwrap();
        assert!(tasks[0].checklist[0].checked);
        assert!(matches!(tasks[0].status, TaskStatus::Backlog));
        let checked = fs::read_to_string(&path).unwrap();
        assert!(checked.starts_with(original));
        assert!(checked.ends_with("- [x] Use a device\r\n"));
        edit(&root, check(true)).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), checked);
        edit(&root, check(false)).unwrap();
        edit(
            &root,
            TaskEdit::SetStatus {
                id: id.clone(),
                status: TaskStatus::Done,
            },
        )
        .unwrap();
        let tasks = list(&root).unwrap();
        assert_eq!(tasks[0].id, id);
        assert!(matches!(tasks[0].status, TaskStatus::Done));
        assert!(!tasks[0].checklist[0].checked);
        fs::remove_dir_all(root).unwrap();
    }
}
