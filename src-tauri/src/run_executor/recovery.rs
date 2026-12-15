use super::{emit_phase_artifact, RunHandle};
use crate::commands::state::AppState;
use crate::error::AppError;
use crate::execution::{ExecutionState, LoopOrigin};
use crate::runplan::non_code::artifact_dir_survives;
use crate::runplan::{RunBudgets, RunPhaseStatus, RunPlan};
use crate::transition::{recover_verified_phase, retry_phase, transition_phase};
use crate::{delivery_retry, epic, git, handoff, operational_store, run_recovery};
use crate::{execution, runplan};
use chrono::Utc;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use tokio::sync::MutexGuard;

#[derive(Serialize)]
pub struct RunRecoveryReview {
    worktrees: Vec<run_recovery::WorktreeReview>,
    recovered: bool,
    reconciliation_error: Option<String>,
}

pub(crate) async fn inspect_run_recovery(
    root: &Path,
    plan_id: String,
    state: &AppState,
) -> Result<RunRecoveryReview, AppError> {
    let key = operational_store::project_root(root);
    let (plan, active) = {
        let handles = state.runs.run_handles.lock().await;
        let plan = runplan::load_async(root)
            .await?
            .filter(|plan| plan.id == plan_id)
            .ok_or_else(|| {
                AppError::Conflict("The run has changed. Refresh to review it.".into())
            })?;
        (plan, handles.contains_key(&key))
    };

    let drafts = if active {
        Vec::new()
    } else {
        run_recovery::find_verified_deliveries(root, &plan).await
    };
    let mut recovered = false;
    let mut reconciliation_error = None;
    if !drafts.is_empty() {
        let handles = state.runs.run_handles.lock().await;
        if !handles.contains_key(&key) && runplan::load_async(root).await?.as_ref() == Some(&plan) {
            for (index, draft) in drafts {
                match adopt_verified_delivery(root, &plan, index, draft) {
                    Ok(did_recover) => recovered |= did_recover,
                    Err(error) => reconciliation_error = Some(error.to_string()),
                }
            }
            if recovered {
                if let Some(latest) = runplan::load_async(root).await? {
                    if let Err(error) = reconcile_inactive_execution(root, &latest).await {
                        reconciliation_error = Some(error.to_string());
                    }
                }
            }
        }
    }
    Ok(RunRecoveryReview {
        worktrees: run_recovery::inspect_worktrees(root, &plan),
        recovered,
        reconciliation_error,
    })
}

pub(crate) fn adopt_verified_delivery(
    root: &Path,
    plan: &RunPlan,
    index: usize,
    draft: run_recovery::VerifiedDelivery,
) -> Result<bool, AppError> {
    let phase = &plan.phases[index];
    let quick_task = phase.quick_task_prompt.is_some();
    if quick_task && !plan.consent.draft_pr_authorized {
        return Ok(false);
    }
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
    let has_prd = !quick_task && epic::find_loop_by_id(root, &phase.execution_id).is_some();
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
            expected_prd.is_none()
        };
    if has_bookkeeping {
        if matching_retry.is_some() {
            delivery_retry::clear_branch(root, branch)?;
        }
        return Ok(matching_retry.is_some());
    }
    let mut latest = runplan::load(root)?
        .filter(|latest| {
            latest.id == plan.id
                && latest
                    .phases
                    .get(index)
                    .is_some_and(|latest_phase| latest_phase.execution_id == phase.execution_id)
        })
        .ok_or_else(|| AppError::Conflict("The run changed while recovering delivery.".into()))?;
    let current_status = latest.phases[index].status;
    let verified_status = match current_status {
        RunPhaseStatus::Delivered | RunPhaseStatus::Completed => current_status,
        _ => recover_verified_phase(current_status)?,
    };
    if !terminal {
        emit_phase_artifact(root, worktree, phase)?;
    }
    if !quick_task && !has_prd && expected_prd.is_none() {
        let phase = &mut latest.phases[index];
        phase.status = verified_status;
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
        quick_task,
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

pub(crate) async fn get_run_worktree_diff(
    root: &Path,
    plan_id: String,
    worktree: &Path,
) -> Result<git::WorktreeDiff, AppError> {
    let plan = runplan::load_async(root)
        .await?
        .filter(|plan| plan.id == plan_id)
        .ok_or_else(|| AppError::Conflict("The run has changed. Refresh to review it.".into()))?;
    run_recovery::review_diff(root, &plan, worktree)
}

pub(crate) async fn reconcile_inactive_execution(
    root: &Path,
    plan: &RunPlan,
) -> Result<(), AppError> {
    let loaded = execution::load_async(root).await?;
    if let Some(next) = reconcile_inactive_execution_state(&loaded.state, plan, Utc::now())? {
        execution::save_async(root, &next, loaded.state.revision).await?;
    }
    Ok(())
}

pub(crate) fn reconcile_inactive_execution_state(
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

pub(crate) async fn lock_inactive_run<'a>(
    state: &'a AppState,
    root: &Path,
    active_error: &str,
) -> Result<MutexGuard<'a, HashMap<PathBuf, RunHandle>>, AppError> {
    let key = operational_store::project_root(root);
    let handles = state.runs.run_handles.lock().await;
    if handles.contains_key(&key) {
        return Err(AppError::RunPlan(active_error.into()));
    }
    Ok(handles)
}

pub(crate) async fn edit_inactive_run_plan(
    state: &AppState,
    root: &Path,
    active_error: &str,
    edit: impl FnOnce(&mut RunPlan) -> Result<(), AppError>,
) -> Result<RunPlan, AppError> {
    let _handles = lock_inactive_run(state, root, active_error).await?;
    let mut plan = runplan::load_async(root)
        .await?
        .ok_or_else(|| AppError::RunPlan("no run plan exists for this project".into()))?;
    edit(&mut plan)?;
    runplan::save_async(root, &plan).await?;
    Ok(plan)
}

pub(crate) async fn update_run_budgets(
    root: &Path,
    budgets: RunBudgets,
    state: &AppState,
) -> Result<RunPlan, AppError> {
    edit_inactive_run_plan(
        state,
        root,
        "cannot change budgets while the run is still active",
        |plan| {
            plan.budgets = budgets;
            Ok(())
        },
    )
    .await
}

pub(crate) async fn requeue_run_phase(
    root: &Path,
    execution_id: String,
    fresh_recovery_attempt: Option<u32>,
    expected_run_id: Option<String>,
    state: &AppState,
) -> Result<RunPlan, AppError> {
    edit_inactive_run_plan(
        state,
        root,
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
                    || saved_recovery(root, plan, index)? != PhaseRecovery::SavedFiles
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
    .await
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

pub(crate) fn saved_recovery(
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

pub(crate) async fn get_phase_recovery(
    root: &Path,
    run_id: String,
    execution_id: String,
) -> Result<PhaseRecovery, AppError> {
    let plan = runplan::load_async(root)
        .await?
        .filter(|plan| plan.id == run_id)
        .ok_or_else(|| AppError::RunPlan("Run has changed".into()))?;
    saved_recovery(root, &plan, phase_index(&plan, &execution_id)?)
}

pub(crate) async fn get_phase_activity(
    root: &Path,
    run_id: String,
    execution_id: String,
    attempt: u32,
    offset: u64,
) -> Result<crate::phase_activity::Page, AppError> {
    let plan = runplan::load_async(root)
        .await?
        .filter(|plan| plan.id == run_id)
        .ok_or_else(|| AppError::RunPlan("Run has changed".into()))?;
    let index = phase_index(&plan, &execution_id)?;
    let path = crate::phase_activity::log_path(root, &run_id, index, attempt)?;
    crate::phase_activity::read(path, offset)
}

pub(crate) async fn relink_delivered_phase(
    root: &Path,
    execution_id: String,
    replacement_id: String,
    state: &AppState,
) -> Result<RunPlan, AppError> {
    let _handles = lock_inactive_run(
        state,
        root,
        "cannot relink a phase while the run is still active",
    )
    .await?;
    if execution_id == replacement_id {
        return Err(AppError::RunPlan(
            "choose a different PRD item to relink".into(),
        ));
    }
    let replacement = epic::find_loop_by_id(root, &replacement_id).ok_or_else(|| {
        AppError::RunPlan(format!(
            "no PRD checklist loop with id \"{replacement_id}\" found under docs/epics/"
        ))
    })?;

    let mut plan = runplan::load_async(root)
        .await?
        .ok_or_else(|| AppError::RunPlan("no run plan exists for this project".into()))?;
    let phase_index = plan
        .phases
        .iter()
        .position(|phase| phase.execution_id == execution_id)
        .ok_or_else(|| {
            AppError::RunPlan(format!("phase \"{execution_id}\" is not part of this run"))
        })?;
    let current_status = plan.phases[phase_index].status;
    let completed = transition_phase(current_status, RunPhaseStatus::Completed)?;
    if current_status != RunPhaseStatus::Delivered {
        return Err(AppError::InvalidTransition {
            entity: "run".into(),
            from: format!("{current_status:?}"),
            to: format!("{completed:?}"),
            reason: format!("phase \"{execution_id}\" is not awaiting PRD relinking"),
        });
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

    let loaded = execution::load_async(root).await?;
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
    plan.phases[phase_index].status = completed;
    for phase in &mut plan.phases {
        for dependency in &mut phase.depends_on {
            if *dependency == execution_id {
                *dependency = replacement_id.clone();
            }
        }
    }
    if relinked_execution {
        execution::save_async(root, &execution_state, revision).await?;
    }
    runplan::save_async(root, &plan).await?;
    Ok(plan)
}

pub(crate) async fn requeue_failed_run_phases(
    root: &Path,
    state: &AppState,
) -> Result<RunPlan, AppError> {
    edit_inactive_run_plan(
        state,
        root,
        "cannot retry phases while the run is still active",
        |plan| {
            if requeue_all_terminal_phases(plan)? == 0 {
                return Err(AppError::RunPlan(
                    "no retryable phases — nothing is parked, failed, interrupted, or killed"
                        .into(),
                ));
            }
            Ok(())
        },
    )
    .await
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
    phase.status = retry_phase(phase.status)?;
    phase.recovery_requested = true;
    phase.allow_fresh_recovery = false;

    requeue_blocked_dependents(plan, execution_id)
}

pub(crate) fn requeue_blocked_dependents(
    plan: &mut RunPlan,
    execution_id: &str,
) -> Result<(), AppError> {
    let mut requeued = HashSet::from([execution_id.to_string()]);
    loop {
        let mut changed = false;
        for phase in &mut plan.phases {
            let blocked_by_requeued_phase =
                matches!(
                    phase.status,
                    RunPhaseStatus::Parked | RunPhaseStatus::Failed
                ) && phase.park_payload.as_deref().is_some_and(|payload| {
                    payload.starts_with("blocked: depends on parked phase")
                        || payload.starts_with("failed: upstream phase")
                }) && phase.depends_on.iter().any(|id| requeued.contains(id));
            if blocked_by_requeued_phase {
                phase.status = retry_phase(phase.status)?;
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

pub(crate) fn requeue_all_terminal_phases(plan: &mut RunPlan) -> Result<usize, AppError> {
    let mut requeued = 0;
    for phase in &mut plan.phases {
        if matches!(
            phase.status,
            RunPhaseStatus::Parked
                | RunPhaseStatus::Failed
                | RunPhaseStatus::Interrupted
                | RunPhaseStatus::Killed
        ) {
            phase.status = retry_phase(phase.status)?;
            phase.recovery_requested = true;
            phase.allow_fresh_recovery = false;
            requeued += 1;
        }
    }
    Ok(requeued)
}

pub fn reconcile_running_phases(repo_path: &Path) -> Result<bool, AppError> {
    let Some(mut plan) = runplan::load(repo_path)? else {
        return Ok(false);
    };
    let changed = reconcile_running_plan(repo_path, &mut plan)?;
    if changed {
        runplan::save(repo_path, &plan)?;
    }
    Ok(changed)
}

pub async fn reconcile_running_phases_async(repo_path: &Path) -> Result<(), AppError> {
    if let Some(mut plan) = runplan::load_async(repo_path).await? {
        if reconcile_running_plan(repo_path, &mut plan)? {
            runplan::save_async(repo_path, &plan).await?;
        }
    }
    Ok(())
}

fn reconcile_running_plan(repo_path: &Path, plan: &mut RunPlan) -> Result<bool, AppError> {
    if !plan.phases.iter().any(|phase| {
        matches!(
            phase.status,
            RunPhaseStatus::Running | RunPhaseStatus::Waiting
        )
    }) {
        return Ok(false);
    }

    let worktrees = if plan
        .phases
        .iter()
        .any(|phase| phase.status == RunPhaseStatus::Running && phase.phase_kind.is_code())
    {
        crate::git::worktree_list(repo_path).unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut changed = false;
    for (index, phase) in plan.phases.iter_mut().enumerate() {
        if phase.status == RunPhaseStatus::Waiting {
            phase.status =
                crate::transition::transition_phase(phase.status, RunPhaseStatus::Queued)?;
            changed = true;
        }
        if phase.status != RunPhaseStatus::Running {
            continue;
        }
        let (workspace, workspace_survives) = if phase.phase_kind.is_code() {
            let worktree = phase
                .worktree_path
                .as_ref()
                .or(plan.environment.worktree_path.as_ref());
            let survives = worktree.is_some_and(|path| {
                path.is_dir() && (worktrees.is_empty() || worktrees.contains(path))
            });
            ("worktree", survives)
        } else {
            (
                "artifact directory",
                runplan::non_code::artifact_dir_survives(repo_path, &plan.id, index, phase),
            )
        };
        let session_survives = phase.session_id.as_ref().is_some_and(|id| !id.is_empty());
        match crate::scheduler::classify_interrupted_phase(workspace_survives, session_survives) {
            crate::scheduler::ResumeDecision::AutoResume => {
                phase.status =
                    crate::transition::transition_phase(phase.status, RunPhaseStatus::Queued)?;
                phase.resume_session_id = phase.session_id.clone();
                phase.park_payload.get_or_insert_with(|| {
                    format!(
                        "resumed after app restart: {workspace} and provider session both survived"
                    )
                });
                changed = true;
            }
            crate::scheduler::ResumeDecision::Park => {
                let missing = match (workspace_survives, session_survives) {
                    (false, false) => format!("{workspace} and provider session"),
                    (false, true) => workspace.to_owned(),
                    (true, false) => "saved provider session".into(),
                    (true, true) => unreachable!(),
                };
                phase.status =
                    crate::transition::transition_phase(phase.status, RunPhaseStatus::Parked)?;
                phase.park_payload = Some(format!(
                    "interrupted by app restart: {missing} did not survive; requeue to retry"
                ));
                changed = true;
            }
        }
    }
    Ok(changed)
}
