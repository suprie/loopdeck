//! Inspect saved work and reconcile inactive run plans before retrying or continuing.

use super::executor::emit_phase_artifact;
use super::validate_budgets;
use crate::commands::state::{resolve_root, AppState};
use crate::error::AppError;
use crate::execution::{ExecutionState, LoopOrigin};
use crate::run_executor::RunHandle;
use crate::runplan::non_code::artifact_dir_survives;
use crate::runplan::{RunBudgets, RunPhaseStatus, RunPlan};
use crate::{delivery_retry, epic, git, handoff, operational_store, run_recovery};
use crate::{execution, runplan};
use chrono::Utc;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;
use tauri::State;

#[derive(Serialize)]
pub struct RunRecoveryReview {
    worktrees: Vec<run_recovery::WorktreeReview>,
    recovered: bool,
    reconciliation_error: Option<String>,
}

/// Inspect only the plan shown in the open project. Remote evidence is looked
/// up outside the run lock, then applied only if that exact plan is still idle.
#[tauri::command]
pub async fn inspect_run_recovery(
    path: String,
    plan_id: String,
    state: State<'_, AppState>,
) -> Result<RunRecoveryReview, AppError> {
    let root = resolve_root(&state, &path)?;
    let key = operational_store::project_root(&root);
    let (plan, active) = {
        let handles = state.run_handles.lock().map_err(|_| AppError::LockError)?;
        let plan = runplan::load(&root)?
            .filter(|plan| plan.id == plan_id)
            .ok_or_else(|| {
                AppError::Conflict("The run has changed. Refresh to review it.".into())
            })?;
        (plan, handles.contains_key(&key))
    };

    let drafts = if active {
        Vec::new()
    } else {
        run_recovery::find_verified_deliveries(&root, &plan).await
    };
    let mut recovered = false;
    let mut reconciliation_error = None;
    if !drafts.is_empty() {
        let handles = state.run_handles.lock().map_err(|_| AppError::LockError)?;
        if !handles.contains_key(&key) && runplan::load(&root)?.as_ref() == Some(&plan) {
            for (index, draft) in drafts {
                match adopt_verified_delivery(&root, &plan, index, draft) {
                    Ok(did_recover) => recovered |= did_recover,
                    Err(error) => reconciliation_error = Some(error.to_string()),
                }
            }
            if recovered {
                if let Some(latest) = runplan::load(&root)? {
                    if let Err(error) = reconcile_inactive_execution(&root, &latest) {
                        reconciliation_error = Some(error.to_string());
                    }
                }
            }
        }
    }
    Ok(RunRecoveryReview {
        worktrees: run_recovery::inspect_worktrees(&root, &plan),
        recovered,
        reconciliation_error,
    })
}

pub(super) fn adopt_verified_delivery(
    root: &Path,
    plan: &RunPlan,
    index: usize,
    draft: run_recovery::VerifiedDelivery,
) -> Result<bool, AppError> {
    let phase = &plan.phases[index];
    let (Some(worktree), Some(branch)) = run_recovery::phase_checkout(plan, phase) else {
        return Ok(false);
    };
    if git::linked_main_checkout(worktree).as_deref() != Some(root)
        || git::current_branch(worktree).as_deref() != Some(branch)
        || git::head_commit(worktree).as_deref() != Some(draft.commit.as_str())
    {
        return Ok(false);
    }
    let execution = execution::load(root)?.state;
    let history = execution
        .history
        .iter()
        .rev()
        .find(|record| record.id == phase.execution_id);
    let history_links = history.and_then(|record| record.delivery.as_ref());
    let current = execution
        .current
        .as_ref()
        .filter(|current| current.id == phase.execution_id);
    let current_links = current.and_then(|current| current.delivery.as_ref());
    if current.is_some_and(|current| current.started_at < plan.created)
        || current_links.or(history_links).is_some_and(|links| {
            links.branch.as_deref().is_some_and(|value| value != branch)
                || links
                    .pr_url
                    .as_deref()
                    .is_some_and(|value| value != draft.url)
                || links
                    .commit
                    .as_deref()
                    .is_some_and(|value| value != draft.commit)
        })
    {
        return Ok(false);
    }
    let terminal = matches!(
        phase.status,
        RunPhaseStatus::Completed | RunPhaseStatus::Delivered
    );
    let recorded_pr = phase
        .park_payload
        .as_deref()
        .and_then(|payload| payload.strip_prefix("draft PR: "))
        .and_then(|payload| payload.lines().next());
    if terminal && recorded_pr.is_some_and(|url| url != draft.url) {
        return Ok(false);
    }
    let retries = delivery_retry::load_all(root)?;
    let matching_retry = retries.iter().find(|record| {
        record.branch == branch && record.execution_ids.as_slice() == [phase.execution_id.as_str()]
    });
    if matching_retry
        .and_then(|record| record.checkpoint.as_ref())
        .is_some_and(|checkpoint| {
            checkpoint
                .commit
                .as_ref()
                .is_some_and(|commit| commit != &draft.commit)
                || checkpoint
                    .pr_url
                    .as_ref()
                    .is_some_and(|url| url != &draft.url)
        })
    {
        return Ok(false);
    }
    let expected_prd = matching_retry.and_then(|record| record.prd_file.clone());
    let has_prd = epic::find_loop_by_id(root, &phase.execution_id).is_some();
    let has_bookkeeping = terminal
        && recorded_pr == Some(draft.url.as_str())
        && current.is_none()
        && if has_prd {
            history.is_some_and(|record| {
                record.outcome == execution::Outcome::Completed
                    && history_links.is_some_and(|links| {
                        links.branch.as_deref() == Some(branch)
                            && links.commit.as_deref() == Some(draft.commit.as_str())
                            && links.pr_url.as_deref() == Some(draft.url.as_str())
                    })
            })
        } else {
            phase.status == RunPhaseStatus::Delivered && expected_prd.is_none()
        };
    if has_bookkeeping {
        if matching_retry.is_some() {
            delivery_retry::clear_branch(root, branch)?;
        }
        return Ok(matching_retry.is_some());
    }
    if !terminal {
        emit_phase_artifact(root, worktree, phase)?;
    }
    let mut latest = runplan::load(root)?
        .filter(|latest| latest.id == plan.id)
        .ok_or_else(|| AppError::Conflict("The run changed while recovering delivery.".into()))?;
    if !has_prd && expected_prd.is_none() {
        let phase = &mut latest.phases[index];
        phase.status = RunPhaseStatus::Delivered;
        phase.resume_session_id = None;
        phase.recovery_requested = false;
        phase.park_payload = Some(format!("draft PR: {}", draft.url));
        runplan::save(root, &latest)?;
        if handoff::load(root)?.is_none() {
            handoff::record_delivery(root, branch, worktree, &draft.url)?;
        }
        if matching_retry.is_some() {
            delivery_retry::clear_branch(root, branch)?;
        }
        return Ok(true);
    }
    let record = delivery_retry::DeliveryRetryRecord {
        execution_ids: vec![phase.execution_id.clone()],
        branch: branch.to_owned(),
        worktree: worktree.to_path_buf(),
        stage: delivery_retry::DeliveryStage::Finalizing,
        reason: "verified pull request is pending local bookkeeping".into(),
        rubric: Some(draft.rubric),
        pr_title: String::new(),
        recorded_at: Utc::now(),
        prd_file: expected_prd,
        budget_summary: None,
        checkpoint: Some(delivery_retry::DeliveryCheckpoint {
            run_id: latest.id.clone(),
            head: draft.commit.clone(),
            tree: String::new(),
            base: String::new(),
            commit: Some(draft.commit),
            pr_url: Some(draft.url.clone()),
        }),
    };
    delivery_retry::save(root, &record)?;
    delivery_retry::finish(root, &record, &draft.url, Some(&mut latest))?;
    Ok(true)
}

#[tauri::command]
pub async fn get_run_worktree_diff(
    path: String,
    plan_id: String,
    worktree: PathBuf,
    state: State<'_, AppState>,
) -> Result<git::WorktreeDiff, AppError> {
    let root = resolve_root(&state, &path)?;
    let plan = runplan::load(&root)?
        .filter(|plan| plan.id == plan_id)
        .ok_or_else(|| AppError::Conflict("The run has changed. Refresh to review it.".into()))?;
    run_recovery::review_diff(&root, &plan, &worktree)
}
pub(super) fn reconcile_inactive_execution(root: &Path, plan: &RunPlan) -> Result<(), AppError> {
    let loaded = execution::load(root)?;
    if let Some(next) = reconcile_inactive_execution_state(&loaded.state, plan, Utc::now())? {
        execution::save(root, &next, loaded.state.revision)?;
    }
    Ok(())
}

pub(super) fn reconcile_inactive_execution_state(
    state: &ExecutionState,
    plan: &RunPlan,
    now: chrono::DateTime<Utc>,
) -> Result<Option<ExecutionState>, AppError> {
    let Some(current) = state.current.as_ref() else {
        return Ok(None);
    };
    let Some(phase) = plan
        .phases
        .iter()
        .find(|phase| phase.execution_id == current.id)
    else {
        return Ok(None);
    };

    let next = match phase.status {
        RunPhaseStatus::Completed => state.complete_current(now, None, false)?,
        RunPhaseStatus::Delivered => {
            state.abandon_current("verified PR is awaiting its PRD checklist link", now, false)?
        }
        RunPhaseStatus::Parked
        | RunPhaseStatus::Failed
        | RunPhaseStatus::Interrupted
        | RunPhaseStatus::Killed => state.abandon_current(
            format!(
                "reconciled inactive run phase \"{}\" in {:?} state",
                phase.execution_id, phase.status
            ),
            now,
            false,
        )?,
        // A `Queued` phase that restart reconciliation auto-resumed is
        // restart residue: release the stale focus pointer so the next queue
        // attempt is not blocked by a loop nothing is driving. A plain queued
        // phase that merely matches a manually promoted current loop keeps
        // it — the user is still working that loop.
        RunPhaseStatus::Queued if phase.resume_session_id.is_some() => state.abandon_current(
            format!(
                "reconciled auto-resumed run phase \"{}\" left queued after restart",
                phase.execution_id
            ),
            now,
            false,
        )?,
        RunPhaseStatus::Queued | RunPhaseStatus::Waiting | RunPhaseStatus::Running => {
            return Ok(None)
        }
    };
    Ok(Some(next))
}

/// Keep inactive plan edits and the executor's start check serialized.
pub(super) fn lock_inactive_run<'a>(
    state: &'a AppState,
    root: &Path,
    active_error: &str,
) -> Result<MutexGuard<'a, HashMap<PathBuf, RunHandle>>, AppError> {
    let key = operational_store::project_root(root);
    let handles = state.run_handles.lock().map_err(|_| AppError::LockError)?;
    if handles.contains_key(&key) {
        return Err(AppError::RunPlan(active_error.into()));
    }
    Ok(handles)
}

pub(super) fn edit_inactive_run_plan(
    state: &AppState,
    root: &Path,
    active_error: &str,
    edit: impl FnOnce(&mut RunPlan) -> Result<(), AppError>,
) -> Result<RunPlan, AppError> {
    let _handles = lock_inactive_run(state, root, active_error)?;
    let mut plan = runplan::load(root)?
        .ok_or_else(|| AppError::RunPlan("no run plan exists for this project".into()))?;
    edit(&mut plan)?;
    runplan::save(root, &plan)?;
    Ok(plan)
}

/// Change limits on the existing plan without discarding saved progress.
#[tauri::command]
pub async fn update_run_budgets(
    path: String,
    budgets: RunBudgets,
    state: State<'_, AppState>,
) -> Result<RunPlan, AppError> {
    validate_budgets(&budgets)?;
    let root = resolve_root(&state, &path)?;
    edit_inactive_run_plan(
        &state,
        &root,
        "cannot change budgets while the run is still active",
        |plan| {
            plan.budgets = budgets;
            Ok(())
        },
    )
}

/// Requeue one retryable terminal phase and any phases parked only because
/// they depend on it. The next `queue_run` starts a fresh unattended turn.
#[tauri::command]
pub async fn requeue_run_phase(
    path: String,
    execution_id: String,
    fresh_recovery_attempt: Option<u32>,
    expected_run_id: Option<String>,
    state: State<'_, AppState>,
) -> Result<RunPlan, AppError> {
    let root = resolve_root(&state, &path)?;
    edit_inactive_run_plan(
        &state,
        &root,
        "cannot retry a phase while the run is still active",
        |plan| {
            if expected_run_id.as_ref().is_some_and(|id| id != &plan.id) {
                return Err(AppError::Conflict(
                    "Run has changed. Review the latest attempt.".into(),
                ));
            }
            if let Some(attempt) = fresh_recovery_attempt {
                let index = phase_index(plan, &execution_id)?;
                let phase = &plan.phases[index];
                if expected_run_id.is_none()
                    || phase.attempt != attempt
                    || saved_recovery(&root, plan, index)? != PhaseRecovery::SavedFiles
                {
                    return Err(AppError::Conflict(
                        "Phase recovery changed. Review the latest attempt.".into(),
                    ));
                }
                requeue_terminal_phase(plan, &execution_id)?;
                plan.phases[index].allow_fresh_recovery = true;
                Ok(())
            } else {
                requeue_terminal_phase(plan, &execution_id)
            }
        },
    )
}

fn phase_index(plan: &RunPlan, execution_id: &str) -> Result<usize, AppError> {
    plan.phases
        .iter()
        .position(|phase| phase.execution_id == execution_id)
        .ok_or_else(|| AppError::RunPlan("Phase is no longer in this run".into()))
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PhaseRecovery {
    Start,
    Resume,
    SavedFiles,
    Missing,
    WrongBranch,
}

pub(super) fn saved_recovery(
    root: &Path,
    plan: &RunPlan,
    index: usize,
) -> Result<PhaseRecovery, AppError> {
    let phase = &plan.phases[index];
    if !phase.phase_kind.is_code() {
        if artifact_dir_survives(root, &plan.id, index, phase) {
            return Ok(
                if phase.session_id.is_some() || phase.resume_session_id.is_some() {
                    PhaseRecovery::Resume
                } else {
                    PhaseRecovery::SavedFiles
                },
            );
        }
        return Ok(if phase.attempt == 0 {
            PhaseRecovery::Start
        } else {
            PhaseRecovery::Missing
        });
    }
    if phase.attempt == 0
        && phase.worktree_path.is_none()
        && plan.environment.worktree_path.is_none()
        && phase.session_id.is_none()
        && phase.resume_session_id.is_none()
    {
        return Ok(PhaseRecovery::Start);
    }
    let (path, branch) = if phase.worktree_path.is_some() {
        (phase.worktree_path.as_ref(), phase.worktree_branch.as_ref())
    } else {
        (
            plan.environment.worktree_path.as_ref(),
            plan.environment.worktree_branch.as_ref(),
        )
    };
    let Some(path) = path.filter(|path| path.is_dir()) else {
        return Ok(PhaseRecovery::Missing);
    };
    let worktrees = git::worktree_list(root).map_err(AppError::RunPlan)?;
    if !worktrees.contains(path) {
        return Ok(PhaseRecovery::Missing);
    }
    if branch.is_none() || git::current_branch(path).as_ref() != branch {
        return Ok(PhaseRecovery::WrongBranch);
    }
    if phase.session_id.is_some() || phase.resume_session_id.is_some() {
        return Ok(PhaseRecovery::Resume);
    }
    Ok(PhaseRecovery::SavedFiles)
}

#[tauri::command]
pub async fn get_phase_recovery(
    path: String,
    run_id: String,
    execution_id: String,
    state: State<'_, AppState>,
) -> Result<PhaseRecovery, AppError> {
    let root = resolve_root(&state, &path)?;
    let plan = runplan::load(&root)?
        .filter(|plan| plan.id == run_id)
        .ok_or_else(|| AppError::RunPlan("Run has changed".into()))?;
    saved_recovery(&root, &plan, phase_index(&plan, &execution_id)?)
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
    let plan = runplan::load(&root)?
        .filter(|plan| plan.id == run_id)
        .ok_or_else(|| AppError::RunPlan("Run has changed".into()))?;
    let index = phase_index(&plan, &execution_id)?;
    let path = crate::phase_activity::log_path(&root, &run_id, index, attempt)?;
    crate::phase_activity::read(path, offset)
}

#[tauri::command]
pub async fn relink_delivered_phase(
    path: String,
    execution_id: String,
    replacement_id: String,
    state: State<'_, AppState>,
) -> Result<RunPlan, AppError> {
    let root = resolve_root(&state, &path)?;
    let _handles = lock_inactive_run(
        &state,
        &root,
        "cannot relink a phase while the run is still active",
    )?;
    if execution_id == replacement_id {
        return Err(AppError::RunPlan(
            "choose a different PRD item to relink".into(),
        ));
    }
    let replacement = epic::find_loop_by_id(&root, &replacement_id).ok_or_else(|| {
        AppError::RunPlan(format!(
            "no PRD checklist loop with id \"{replacement_id}\" found under docs/epics/"
        ))
    })?;

    let mut plan = runplan::load(&root)?
        .ok_or_else(|| AppError::RunPlan("no run plan exists for this project".into()))?;
    let phase_index = plan
        .phases
        .iter()
        .position(|phase| phase.execution_id == execution_id)
        .ok_or_else(|| {
            AppError::RunPlan(format!("phase \"{execution_id}\" is not part of this run"))
        })?;
    if plan.phases[phase_index].status != RunPhaseStatus::Delivered {
        return Err(AppError::RunPlan(format!(
            "phase \"{execution_id}\" is not awaiting PRD relinking"
        )));
    }
    if plan
        .phases
        .iter()
        .any(|phase| phase.execution_id == replacement_id)
    {
        return Err(AppError::RunPlan(format!(
            "PRD item \"{replacement_id}\" already belongs to this run"
        )));
    }

    let loaded = execution::load(&root)?;
    let revision = loaded.state.revision;
    let mut execution_state = loaded.state;
    if execution_state
        .current
        .as_ref()
        .is_some_and(|current| current.id == replacement_id)
        || execution_state
            .queue
            .iter()
            .any(|queued| queued.id == replacement_id)
        || execution_state
            .history
            .iter()
            .any(|history| history.id == replacement_id)
    {
        return Err(AppError::RunPlan(format!(
            "PRD item \"{replacement_id}\" already has execution history"
        )));
    }
    let mut relinked_execution = false;
    if let Some(current) = execution_state
        .current
        .as_mut()
        .filter(|current| current.id == execution_id)
    {
        current.id = replacement_id.clone();
        current.title = replacement.title.clone();
        current.origin = LoopOrigin {
            epic: replacement.epic.clone(),
            prd: replacement.prd.clone(),
            phase: replacement.phase.clone(),
        };
        relinked_execution = true;
    }
    for queued in execution_state
        .queue
        .iter_mut()
        .filter(|queued| queued.id == execution_id)
    {
        queued.id = replacement_id.clone();
        queued.title = replacement.title.clone();
        queued.origin = LoopOrigin {
            epic: replacement.epic.clone(),
            prd: replacement.prd.clone(),
            phase: replacement.phase.clone(),
        };
        relinked_execution = true;
    }
    for history in execution_state
        .history
        .iter_mut()
        .filter(|history| history.id == execution_id)
    {
        history.id = replacement_id.clone();
        history.title = replacement.title.clone();
        history.origin = LoopOrigin {
            epic: replacement.epic.clone(),
            prd: replacement.prd.clone(),
            phase: replacement.phase.clone(),
        };
        relinked_execution = true;
    }
    if relinked_execution {
        execution_state.validate()?;
    }

    plan.phases[phase_index].execution_id = replacement_id.clone();
    plan.phases[phase_index].status = RunPhaseStatus::Completed;
    for phase in &mut plan.phases {
        for dependency in &mut phase.depends_on {
            if *dependency == execution_id {
                *dependency = replacement_id.clone();
            }
        }
    }
    if relinked_execution {
        execution::save(&root, &execution_state, revision)?;
    }
    runplan::save(&root, &plan)?;
    Ok(plan)
}

/// Requeue every retryable terminal phase at once — the mass-retry path for
/// a run that died wholesale (e.g. a bootstrap failure that killed the whole
/// batch). Unlike [`requeue_run_phase`], no dependents cascade is needed:
/// every retryable terminal phase is requeued regardless of why it stopped.
#[tauri::command]
pub async fn requeue_failed_run_phases(
    path: String,
    state: State<'_, AppState>,
) -> Result<RunPlan, AppError> {
    let root = resolve_root(&state, &path)?;
    edit_inactive_run_plan(
        &state,
        &root,
        "cannot retry phases while the run is still active",
        |plan| {
            if requeue_all_terminal_phases(plan) == 0 {
                return Err(AppError::RunPlan(
                    "no retryable phases — nothing is parked, failed, interrupted, or killed"
                        .into(),
                ));
            }
            Ok(())
        },
    )
}

pub(crate) fn requeue_terminal_phase(
    plan: &mut RunPlan,
    execution_id: &str,
) -> Result<(), AppError> {
    let Some(phase) = plan
        .phases
        .iter_mut()
        .find(|phase| phase.execution_id == execution_id)
    else {
        return Err(AppError::RunPlan(format!(
            "phase \"{execution_id}\" is not part of this run"
        )));
    };
    if !matches!(
        phase.status,
        RunPhaseStatus::Parked
            | RunPhaseStatus::Failed
            | RunPhaseStatus::Interrupted
            | RunPhaseStatus::Killed
    ) {
        return Err(AppError::RunPlan(format!(
            "phase \"{execution_id}\" is not retryable"
        )));
    }
    phase.status = RunPhaseStatus::Queued;
    phase.recovery_requested = true;
    phase.allow_fresh_recovery = false;

    let mut requeued = HashSet::from([execution_id.to_string()]);
    loop {
        let mut changed = false;
        for phase in &mut plan.phases {
            // Dependents fail (not park) under the parallel scheduler; accept
            // both markers so a retry of the upstream clears the cascade.
            let blocked_by_requeued_phase =
                matches!(
                    phase.status,
                    RunPhaseStatus::Parked | RunPhaseStatus::Failed
                ) && phase.park_payload.as_deref().is_some_and(|payload| {
                    payload.starts_with("blocked: depends on parked phase")
                        || payload.starts_with("failed: upstream phase")
                }) && phase.depends_on.iter().any(|id| requeued.contains(id));
            if blocked_by_requeued_phase {
                phase.status = RunPhaseStatus::Queued;
                phase.park_payload = None;
                phase.recovery_requested = phase.attempt > 0;
                requeued.insert(phase.execution_id.clone());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    Ok(())
}

/// Requeue every retryable terminal phase (`Parked`/`Failed`/`Interrupted`/
/// `Killed`), retaining diagnostics for recovery. Returns how many phases were
/// requeued — 0 means the plan had nothing to retry. `Completed`/`Queued`/
/// `Running` phases are left untouched.
pub(super) fn requeue_all_terminal_phases(plan: &mut RunPlan) -> usize {
    let mut requeued = 0;
    for phase in &mut plan.phases {
        if matches!(
            phase.status,
            RunPhaseStatus::Parked
                | RunPhaseStatus::Failed
                | RunPhaseStatus::Interrupted
                | RunPhaseStatus::Killed
        ) {
            phase.status = RunPhaseStatus::Queued;
            phase.recovery_requested = true;
            phase.allow_fresh_recovery = false;
            requeued += 1;
        }
    }
    requeued
}
