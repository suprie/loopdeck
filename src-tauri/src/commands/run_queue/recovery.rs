use crate::commands::state::{resolve_root, AppState};
use crate::error::AppError;
use crate::git;
use crate::run_executor::budget::validate_budgets;
use crate::run_executor::recovery::{self, PhaseRecovery, RunRecoveryReview};
use crate::runplan::{RunBudgets, RunPlan};
use std::path::PathBuf;
use tauri::State;

#[tauri::command]
pub async fn inspect_run_recovery(
    path: String,
    plan_id: String,
    state: State<'_, AppState>,
) -> Result<RunRecoveryReview, AppError> {
    let root = resolve_root(&state, &path)?;
    recovery::inspect_run_recovery(&root, plan_id, &state).await
}

#[tauri::command]
pub async fn get_run_worktree_diff(
    path: String,
    plan_id: String,
    worktree: PathBuf,
    state: State<'_, AppState>,
) -> Result<git::WorktreeDiff, AppError> {
    let root = resolve_root(&state, &path)?;
    recovery::get_run_worktree_diff(&root, plan_id, &worktree).await
}

#[tauri::command]
pub async fn update_run_budgets(
    path: String,
    budgets: RunBudgets,
    state: State<'_, AppState>,
) -> Result<RunPlan, AppError> {
    validate_budgets(&budgets)?;
    let root = resolve_root(&state, &path)?;
    recovery::update_run_budgets(&root, budgets, &state).await
}

#[tauri::command]
pub async fn requeue_run_phase(
    path: String,
    execution_id: String,
    fresh_recovery_attempt: Option<u32>,
    expected_run_id: Option<String>,
    state: State<'_, AppState>,
) -> Result<RunPlan, AppError> {
    let root = resolve_root(&state, &path)?;
    recovery::requeue_run_phase(
        &root,
        execution_id,
        fresh_recovery_attempt,
        expected_run_id,
        &state,
    )
    .await
}

#[tauri::command]
pub async fn get_phase_recovery(
    path: String,
    run_id: String,
    execution_id: String,
    state: State<'_, AppState>,
) -> Result<PhaseRecovery, AppError> {
    let root = resolve_root(&state, &path)?;
    recovery::get_phase_recovery(&root, run_id, execution_id).await
}

#[tauri::command]
pub async fn get_phase_activity(
    path: String,
    run_id: String,
    execution_id: String,
    attempt: u32,
    offset: u64,
    state: State<'_, AppState>,
) -> Result<crate::phase_activity::Page, AppError> {
    let root = resolve_root(&state, &path)?;
    recovery::get_phase_activity(&root, run_id, execution_id, attempt, offset).await
}

#[tauri::command]
pub async fn relink_delivered_phase(
    path: String,
    execution_id: String,
    replacement_id: String,
    state: State<'_, AppState>,
) -> Result<RunPlan, AppError> {
    let root = resolve_root(&state, &path)?;
    recovery::relink_delivered_phase(&root, execution_id, replacement_id, &state).await
}

#[tauri::command]
pub async fn requeue_failed_run_phases(
    path: String,
    state: State<'_, AppState>,
) -> Result<RunPlan, AppError> {
    let root = resolve_root(&state, &path)?;
    recovery::requeue_failed_run_phases(&root, &state).await
}
