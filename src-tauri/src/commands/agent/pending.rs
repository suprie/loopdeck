//! Read pending interactions so the frontend can restore cards after navigation.

use crate::commands::state::AppState;
use crate::error::AppError;
use std::collections::HashMap;
use std::path::PathBuf;
use tauri::State;

/// Serializable payload for a pending manual-approval request.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPermissionInfo {
    pub request_id: String,
    pub tool_name: String,
    pub input: String,
}

/// Serializable payload for a pending AskUserQuestion request.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingQuestionInfo {
    pub request_id: String,
    pub questions: Vec<crate::agents::AskUserQuestionSpec>,
}

/// Serializable payload for a pending `ExitPlanMode` request.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPlanInfo {
    pub request_id: String,
    pub plan: String,
}

/// One project's pending `AskUserQuestion`, surfaced across the whole registry
/// by `list_pending_questions`. Carries the project `path` (so the frontend can
/// route the answer) alongside the same payload as `PendingQuestionInfo`.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingQuestionEntry {
    /// Canonical registered project path — the key into `pending_answers` and
    /// the value the frontend echoes back to `agent_answer_question`.
    pub path: String,
    pub request_id: String,
    pub questions: Vec<crate::agents::AskUserQuestionSpec>,
}

/// One project's pending manual-approval request, surfaced across the whole
/// registry by `list_pending_permissions`. Carries the project `path` (so the
/// frontend can route the verdict) alongside the same payload as
/// `PendingPermissionInfo`.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPermissionEntry {
    /// Canonical registered project path — the key into `pending_permissions`
    /// and the value the frontend echoes back to `agent_answer_permission`.
    pub path: String,
    pub request_id: String,
    pub tool_name: String,
    pub input: String,
}

/// One project's pending `ExitPlanMode` request, surfaced across the whole
/// registry by `list_pending_plans`. Carries the project `path` (so the
/// frontend can route the verdict) alongside the same payload as
/// `PendingPlanInfo`.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPlanEntry {
    /// Canonical registered project path — the key into `pending_plans` and
    /// the value the frontend echoes back to `agent_answer_plan`.
    pub path: String,
    pub request_id: String,
    pub plan: String,
}

/// Collect every project that currently has a pending `AskUserQuestion`, across
/// the whole registry.
///
/// The read loop parks one oneshot per pending question in
/// `AppState.pending_answers`; this walks that map and snapshots every
/// non-empty slot. Used by the frontend's global "stuck prompt" reconciliation
/// (app launch + window focus + manual refresh) so a prompt parked while the
/// user was on another view — or with the Mac locked — is never silently
/// missed. `agent_pending_question` covers the single-project case; this is the
/// cross-project aggregate.
///
/// Fully synchronous and lock-bounded like `agent_pending_question`: each
/// inner slot is locked only long enough to clone the payload, and the outer
/// map guard is dropped before returning.
pub(crate) fn collect_pending_questions(
    pending: &std::sync::Mutex<HashMap<PathBuf, crate::claude_session::QuestionSlot>>,
) -> Result<Vec<PendingQuestionEntry>, AppError> {
    let guard = pending.lock().map_err(|_| AppError::LockError)?;
    let mut out = Vec::new();
    for (path, slot) in guard.iter() {
        // Snapshot the payload inside the slot guard's scope — cloning outside
        // would borrow the temporary guard (cf. `agent_pending_question`).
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

/// Collect every project that currently has a pending manual-approval request,
/// across the whole registry. The permission-side mirror of
/// [`collect_pending_questions`].
///
/// The read loop parks one oneshot per pending approval in
/// `AppState.pending_permissions`; this walks that map and snapshots every
/// non-empty slot. Used by the frontend's global "stuck prompt" reconciliation
/// (app launch + window focus + manual refresh) so an approval parked while the
/// user was on another view — or with the Mac locked — is surfaced rather than
/// missed (parked approvals now wait indefinitely until answered or Stopped,
/// so this is no longer racing a timeout).
/// `agent_pending_permission` covers the single-project case; this is the
/// cross-project aggregate.
///
/// Fully synchronous and lock-bounded like `agent_pending_permission`: each
/// inner slot is locked only long enough to clone the payload, and the outer
/// map guard is dropped before returning.
pub(crate) fn collect_pending_permissions(
    pending: &std::sync::Mutex<HashMap<PathBuf, crate::claude_session::PermissionSlot>>,
) -> Result<Vec<PendingPermissionEntry>, AppError> {
    let guard = pending.lock().map_err(|_| AppError::LockError)?;
    let mut out = Vec::new();
    for (path, slot) in guard.iter() {
        // Snapshot the payload inside the slot guard's scope — cloning outside
        // would borrow the temporary guard (cf. `agent_pending_permission`).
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

/// Collect every project that currently has a pending `ExitPlanMode` request,
/// across the whole registry. The plan-side mirror of
/// [`collect_pending_permissions`].
///
/// Fully synchronous and lock-bounded like `agent_pending_plan`: each inner
/// slot is locked only long enough to clone the payload, and the outer map
/// guard is dropped before returning.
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

/// Read the pending manual-approval payload for a project, if any.
///
/// Does NOT consume the sender — only the payload. The frontend uses this to
/// re-render the Allow/Deny card after navigating away and back. Returns `None`
/// when no approval is pending.
#[tauri::command]
pub async fn agent_pending_permission(
    path: String,
    state: State<'_, AppState>,
) -> Result<Option<PendingPermissionInfo>, AppError> {
    let repo_path = PathBuf::from(&path);
    let guard = state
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

/// Read the pending AskUserQuestion payload for a project, if any.
///
/// Does NOT consume the sender — only the payload. The frontend uses this to
/// re-render the question card after navigating away and back. Returns `None`
/// when no question is pending.
#[tauri::command]
pub async fn agent_pending_question(
    path: String,
    state: State<'_, AppState>,
) -> Result<Option<PendingQuestionInfo>, AppError> {
    let repo_path = PathBuf::from(&path);
    let guard = state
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

/// List every project with a pending `AskUserQuestion`, across the whole
/// registry. The cross-project aggregate of `agent_pending_question`.
///
/// Returns one `PendingQuestionEntry` per parked prompt (path + request_id +
/// the structured questions). Empty when nothing is waiting anywhere. The
/// frontend calls this on app launch, on window focus, and on manual refresh
/// to surface "stuck" prompts the user would otherwise miss (e.g. the question
/// card never rendered because the Mac was locked).
#[tauri::command]
pub async fn list_pending_questions(
    state: State<'_, AppState>,
) -> Result<Vec<PendingQuestionEntry>, AppError> {
    collect_pending_questions(&state.pending_answers)
}

/// List every project with a pending manual-approval request, across the whole
/// registry. The cross-project aggregate of `agent_pending_permission`, and the
/// permission-side mirror of `list_pending_questions`.
///
/// Returns one `PendingPermissionEntry` per parked approval (path + request_id
/// + tool_name + input). Empty when nothing is waiting anywhere. The frontend
/// calls this on app launch, on window focus, and on manual refresh to surface
/// "stuck" approvals the user would otherwise miss — parked while on another
/// view or with the Mac locked, silently auto-denied 10 minutes later.
#[tauri::command]
pub async fn list_pending_permissions(
    state: State<'_, AppState>,
) -> Result<Vec<PendingPermissionEntry>, AppError> {
    collect_pending_permissions(&state.pending_permissions)
}

/// Read the pending `ExitPlanMode` payload for a project, if any.
///
/// Does NOT consume the sender — only the payload. The frontend uses this to
/// re-render the plan-approval card after navigating away and back. Returns
/// `None` when no plan approval is pending.
#[tauri::command]
pub async fn agent_pending_plan(
    path: String,
    state: State<'_, AppState>,
) -> Result<Option<PendingPlanInfo>, AppError> {
    let repo_path = PathBuf::from(&path);
    let guard = state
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

/// List every project with a pending `ExitPlanMode` request, across the whole
/// registry. The cross-project aggregate of `agent_pending_plan`, and the
/// plan-side mirror of `list_pending_permissions`.
#[tauri::command]
pub async fn list_pending_plans(
    state: State<'_, AppState>,
) -> Result<Vec<PendingPlanEntry>, AppError> {
    collect_pending_plans(&state.pending_plans)
}
