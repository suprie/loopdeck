use crate::commands::state::AppState;
use crate::error::AppError;
use std::collections::HashMap;
use std::path::PathBuf;
use tauri::State;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPermissionInfo {
    pub request_id: String,
    pub tool_name: String,
    pub input: String,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingQuestionInfo {
    pub request_id: String,
    pub questions: Vec<crate::agents::AskUserQuestionSpec>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPlanInfo {
    pub request_id: String,
    pub plan: String,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingQuestionEntry {
    pub path: String,
    pub request_id: String,
    pub questions: Vec<crate::agents::AskUserQuestionSpec>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPermissionEntry {
    pub path: String,
    pub request_id: String,
    pub tool_name: String,
    pub input: String,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPlanEntry {
    pub path: String,
    pub request_id: String,
    pub plan: String,
}

pub(crate) fn collect_pending_questions(
    pending: &std::sync::Mutex<HashMap<PathBuf, crate::claude_session::QuestionSlot>>,
) -> Result<Vec<PendingQuestionEntry>, AppError> {
    let guard = pending.lock().map_err(|_| AppError::LockError)?;
    let mut out = Vec::new();
    for (path, slot) in guard.iter() {
        let entry = slot.lock().ok().and_then(|g| {
            g.as_ref().map(|p| PendingQuestionEntry {
                path: path.to_string_lossy().into_owned(),
                request_id: p.request_id.clone(),
                questions: p.questions.clone(),
            })
        });
        if let Some(entry) = entry {
            out.push(entry);
        }
    }
    Ok(out)
}

pub(crate) fn collect_pending_permissions(
    pending: &std::sync::Mutex<HashMap<PathBuf, crate::claude_session::PermissionSlot>>,
) -> Result<Vec<PendingPermissionEntry>, AppError> {
    let guard = pending.lock().map_err(|_| AppError::LockError)?;
    let mut out = Vec::new();
    for (path, slot) in guard.iter() {
        let entry = slot.lock().ok().and_then(|g| {
            g.as_ref().map(|p| PendingPermissionEntry {
                path: path.to_string_lossy().into_owned(),
                request_id: p.request_id.clone(),
                tool_name: p.tool_name.clone(),
                input: p.input.clone(),
            })
        });
        if let Some(entry) = entry {
            out.push(entry);
        }
    }
    Ok(out)
}

pub(crate) fn collect_pending_plans(
    pending: &std::sync::Mutex<HashMap<PathBuf, crate::claude_session::PlanSlot>>,
) -> Result<Vec<PendingPlanEntry>, AppError> {
    let guard = pending.lock().map_err(|_| AppError::LockError)?;
    let mut out = Vec::new();
    for (path, slot) in guard.iter() {
        let entry = slot.lock().ok().and_then(|g| {
            g.as_ref().map(|p| PendingPlanEntry {
                path: path.to_string_lossy().into_owned(),
                request_id: p.request_id.clone(),
                plan: p.plan.clone(),
            })
        });
        if let Some(entry) = entry {
            out.push(entry);
        }
    }
    Ok(out)
}

#[tauri::command]
pub async fn agent_pending_permission(
    path: String,
    state: State<'_, AppState>,
) -> Result<Option<PendingPermissionInfo>, AppError> {
    let repo_path = PathBuf::from(&path);
    let guard = state
        .sessions
        .pending_permissions
        .lock()
        .map_err(|_| AppError::LockError)?;
    Ok(guard.get(&repo_path).and_then(|slot| {
        slot.lock().ok().and_then(|g| {
            g.as_ref().map(|p| PendingPermissionInfo {
                request_id: p.request_id.clone(),
                tool_name: p.tool_name.clone(),
                input: p.input.clone(),
            })
        })
    }))
}

#[tauri::command]
pub async fn agent_pending_question(
    path: String,
    state: State<'_, AppState>,
) -> Result<Option<PendingQuestionInfo>, AppError> {
    let repo_path = PathBuf::from(&path);
    let guard = state
        .sessions
        .pending_answers
        .lock()
        .map_err(|_| AppError::LockError)?;
    Ok(guard.get(&repo_path).and_then(|slot| {
        slot.lock().ok().and_then(|g| {
            g.as_ref().map(|p| PendingQuestionInfo {
                request_id: p.request_id.clone(),
                questions: p.questions.clone(),
            })
        })
    }))
}

#[tauri::command]
pub async fn list_pending_questions(
    state: State<'_, AppState>,
) -> Result<Vec<PendingQuestionEntry>, AppError> {
    collect_pending_questions(&state.sessions.pending_answers)
}

#[tauri::command]
pub async fn list_pending_permissions(
    state: State<'_, AppState>,
) -> Result<Vec<PendingPermissionEntry>, AppError> {
    collect_pending_permissions(&state.sessions.pending_permissions)
}

#[tauri::command]
pub async fn agent_pending_plan(
    path: String,
    state: State<'_, AppState>,
) -> Result<Option<PendingPlanInfo>, AppError> {
    let repo_path = PathBuf::from(&path);
    let guard = state
        .sessions
        .pending_plans
        .lock()
        .map_err(|_| AppError::LockError)?;
    Ok(guard.get(&repo_path).and_then(|slot| {
        slot.lock().ok().and_then(|g| {
            g.as_ref().map(|p| PendingPlanInfo {
                request_id: p.request_id.clone(),
                plan: p.plan.clone(),
            })
        })
    }))
}

#[tauri::command]
pub async fn list_pending_plans(
    state: State<'_, AppState>,
) -> Result<Vec<PendingPlanEntry>, AppError> {
    collect_pending_plans(&state.sessions.pending_plans)
}
