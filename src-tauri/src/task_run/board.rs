use super::{get, task_error, update, LocalTask, Status};
use crate::commands::state::{resolve_root, AppState};
use crate::error::AppError;
use serde::{Deserialize, Serialize};
use std::path::Path;
use tauri::State;

pub(super) const PROMPT_LIMIT: usize = 16_000;
const CHECK_LIMIT: usize = 500;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Placement {
    #[default]
    Backlog,
    Shortlist,
    InProgress,
    Done,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Check {
    pub(super) title: String,
    pub(super) checked: bool,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum TaskEdit {
    SetPrompt {
        prompt: String,
    },
    Move {
        placement: Placement,
    },
    AddCheck {
        title: String,
    },
    SetCheck {
        index: usize,
        title: String,
        checked: bool,
    },
}

pub(super) fn valid_prompt(prompt: &str) -> Result<String, AppError> {
    let prompt = prompt.trim();
    if prompt.is_empty() || prompt.chars().count() > PROMPT_LIMIT {
        return Err(task_error("Enter a task between 1 and 16,000 characters."));
    }
    Ok(prompt.into())
}

impl TaskEdit {
    fn apply(self, task: &mut LocalTask) -> Result<(), AppError> {
        match self {
            Self::SetPrompt { prompt } => {
                if !task.attempts.is_empty() {
                    return Err(task_error(
                        "A started task keeps the text its agent received.",
                    ));
                }
                task.prompt = valid_prompt(&prompt)?;
            }
            Self::Move { placement } => {
                if let Some(attempt) = task.latest() {
                    if attempt.status == Status::Running {
                        return Err(task_error("Stop the agent before moving this task."));
                    }
                    if !matches!(placement, Placement::Done | Placement::Backlog) {
                        return Err(task_error(
                            "This task follows its agent's progress. You can only mark it done or reopen it.",
                        ));
                    }
                }
                task.placement = placement;
            }
            Self::AddCheck { title } => {
                let title = title.trim();
                if title.is_empty()
                    || title.chars().count() > CHECK_LIMIT
                    || title.chars().any(char::is_control)
                {
                    return Err(task_error(
                        "Enter a single-line checklist item of up to 500 characters.",
                    ));
                }
                task.checklist.push(Check {
                    title: title.into(),
                    checked: false,
                });
            }
            Self::SetCheck {
                index,
                title,
                checked,
            } => {
                task.checklist
                    .get_mut(index)
                    .filter(|check| check.title == title)
                    .ok_or_else(|| task_error("The checklist changed. Refresh and try again."))?
                    .checked = checked;
            }
        }
        Ok(())
    }
}

pub(super) async fn edit(root: &Path, id: String, edit: TaskEdit) -> Result<(), AppError> {
    update(root, move |store| edit.apply(store.find(&id)?)).await
}

pub(super) async fn delete(root: &Path, id: String) -> Result<(), AppError> {
    update(root, move |store| {
        if !store.find(&id)?.attempts.is_empty() {
            return Err(task_error(
                "A started task keeps its history and saved work, so it cannot be deleted.",
            ));
        }
        store.tasks.retain(|task| task.id != id);
        Ok(())
    })
    .await
}

#[tauri::command]
pub(crate) async fn edit_local_task(
    path: String,
    id: String,
    edit: TaskEdit,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    self::edit(&resolve_root(&state, &path)?, id, edit).await
}

#[tauri::command]
pub(crate) async fn delete_local_task(
    path: String,
    id: String,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    delete(&resolve_root(&state, &path)?, id).await
}

pub(super) async fn agent_request(root: &Path, id: &str) -> Result<String, AppError> {
    let task = get(root, id).await?;
    if task.checklist.is_empty() {
        return Ok(task.prompt);
    }
    let checks: String = task
        .checklist
        .iter()
        .map(|check| {
            let mark = if check.checked { 'x' } else { ' ' };
            format!("\n- [{mark}] {}", check.title)
        })
        .collect();
    Ok(format!("{}\n\nChecklist:{checks}", task.prompt))
}
