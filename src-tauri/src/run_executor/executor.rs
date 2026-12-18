use super::budget::{resolved_run_timeout, RunClock};
use super::phase_dispatch::{
    apply_phase_outcome, end_phase_execution, prepare_phase, record_phase_failure, run_phase_turn,
    PhasePrepareError, PhaseTurnOutcome,
};
use super::worktree::{finalize_worktree, ignore_managed_runs_dir};
use super::{events, park_waiting_at_run_end};
use crate::commands::state::{fire_interrupt, AppState};
use crate::error::AppError;
use crate::runplan::{RunPhaseStatus, RunPlan};
use crate::transition::transition_phase;
use crate::{runplan, scheduler};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Child;
#[cfg(target_os = "macos")]
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tracing::info;

pub(crate) async fn execute_run(
    app: &AppHandle,
    state: &AppState,
    root: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<(), AppError> {
    let Some(mut plan) = runplan::load_async(root).await? else {
        return Ok(());
    };
    let _keep_awake = KeepAwake::acquire();
    let clock = RunClock::new(Duration::from_secs(plan.wall_clock_secs));
    if plan
        .phases
        .iter()
        .any(|phase| phase.phase_kind.is_code() && phase.quick_task_prompt.is_none())
    {
        ignore_managed_runs_dir(root);
    }
    scheduler::validate_dependency_graph(&plan.phases)?;
    scheduler::mark_waiting(&mut plan)?;
    scheduler::reconcile_gates(&mut plan)?;
    runplan::save_async(root, &plan).await?;

    let mut tasks: tokio::task::JoinSet<PhaseTurnOutcome> = tokio::task::JoinSet::new();
    let mut running: HashMap<tokio::task::Id, (usize, PathBuf)> = HashMap::new();
    let (session_started, mut session_updates) = tokio::sync::mpsc::unbounded_channel();

    loop {
        plan.wall_clock_secs = clock.elapsed().as_secs();

        if cancel.load(Ordering::SeqCst) {
            stop_unfinished_phases(&mut plan, "run cancelled")?;
            for (_, worktree) in running.values() {
                let _ = terminate_session(state, worktree);
                let _ = fire_interrupt(state, worktree);
            }
            plan.environment.worktree_kept = true;
            runplan::save_async(root, &plan).await?;
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
            for (_, worktree) in running.values() {
                let _ = terminate_session(state, worktree);
            }
            events::notify_run_terminal(app, root, "Selasar run killed", "Run was cancelled");
            return Ok(());
        }

        if clock.remaining(resolved_run_timeout(&plan)).is_zero() {
            stop_unfinished_phases(&mut plan, "total run wall-clock budget exceeded")?;
            for (_, worktree) in running.values() {
                let _ = terminate_session(state, worktree);
            }
            plan.environment.worktree_kept = true;
            runplan::save_async(root, &plan).await?;
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
            for (_, worktree) in running.values() {
                let _ = terminate_session(state, worktree);
            }
            events::notify_run_terminal(
                app,
                root,
                "Selasar run killed",
                "Total run wall-clock budget exceeded",
            );
            return Ok(());
        }

        let (released, failed) = scheduler::reconcile_gates(&mut plan)?;
        if released + failed > 0 {
            runplan::save_async(root, &plan).await?;
        }

        let max = if plan.environment.worktree_path.is_some() {
            1
        } else {
            plan.max_concurrency.max(1) as usize
        };
        while running.len() < max {
            if cancel.load(Ordering::SeqCst)
                || clock.remaining(resolved_run_timeout(&plan)).is_zero()
            {
                break;
            }
            let in_flight: HashSet<String> = running
                .values()
                .map(|(index, _)| plan.phases[*index].execution_id.clone())
                .collect();
            let Some(index) = scheduler::select_ready(&plan, &in_flight, 1)
                .first()
                .copied()
            else {
                break;
            };
            let running_status =
                transition_phase(plan.phases[index].status, RunPhaseStatus::Running)?;
            let started = session_started.clone();
            match prepare_phase(app, state, root, &mut plan, index, &clock, move |id| {
                let _ = started.send((index, id));
            })
            .await
            {
                Ok(task) => {
                    let workdir = task.workdir.clone();
                    let app_handle = app.clone();
                    let run_root = root.to_path_buf();
                    let cancel_flag = Arc::clone(cancel);
                    let phase = &mut plan.phases[index];
                    phase.session_id.clone_from(&task.resume_session_id);
                    phase.status = running_status;
                    phase.allow_fresh_recovery = false;
                    phase.attempt = phase.attempt.saturating_add(1);
                    if phase.recovery_requested && phase.recovery_notes.is_none() {
                        phase.recovery_notes = phase
                            .park_payload
                            .as_deref()
                            .map(crate::provider_normalize::redact_text);
                    }
                    phase.park_payload = None;
                    runplan::save_async(root, &plan).await?;
                    let task = tasks.spawn(async move {
                        let state = app_handle.state::<AppState>();
                        run_phase_turn(&state, &run_root, &cancel_flag, task).await
                    });
                    running.insert(task.id(), (index, workdir));
                }
                Err(error) => {
                    let (status, reason) = match error {
                        PhasePrepareError::Parked(reason) => (RunPhaseStatus::Parked, reason),
                        PhasePrepareError::Failed(reason) => (
                            RunPhaseStatus::Failed,
                            format!("phase preparation failed: {reason}"),
                        ),
                    };
                    let execution_id = plan.phases[index].execution_id.clone();
                    let phase = &mut plan.phases[index];
                    phase.status = transition_phase(phase.status, status)?;
                    phase.park_payload = Some(reason.clone());
                    plan.environment.worktree_kept = true;
                    scheduler::fail_dependents(&mut plan, &execution_id, &reason)?;
                    runplan::save_async(root, &plan).await?;
                }
            }
        }

        if cancel.load(Ordering::SeqCst) || clock.remaining(resolved_run_timeout(&plan)).is_zero() {
            continue;
        }
        if running.is_empty() {
            if !scheduler::has_active_phases(&plan) {
                break;
            }
            let stalled: Vec<String> = plan
                .phases
                .iter()
                .filter(|phase| scheduler::is_active(phase.status))
                .map(|phase| phase.execution_id.clone())
                .collect();
            for phase in &mut plan.phases {
                if scheduler::is_active(phase.status) {
                    phase.status = transition_phase(phase.status, RunPhaseStatus::Failed)?;
                    phase.park_payload = Some(format!(
                        "scheduler stalled: no runnable phase (dependency gate blocked: {})",
                        stalled.join(", ")
                    ));
                }
            }
            plan.environment.worktree_kept = true;
            runplan::save_async(root, &plan).await?;
            break;
        }

        tokio::select! {
            biased;
            Some((index, id)) = session_updates.recv() => {
                let phase = &mut plan.phases[index];
                if phase.status == RunPhaseStatus::Running && phase.session_id.as_ref() != Some(&id) {
                    phase.session_id = Some(id);
                    runplan::save_async(root, &plan).await?;
                }
            }
            joined = tasks.join_next_with_id() => {
                match joined {
                    Some(Ok((task_id, outcome))) => {
                        running.remove(&task_id);
                        let index = outcome.index;
                        let provider = outcome.provider;
                        if let Err(error) =
                            apply_phase_outcome(app, state, root, &mut plan, &clock, cancel, outcome).await
                        {
                            for (_, worktree) in running.values() {
                                let _ = terminate_session(state, worktree);
                            }
                            tasks.abort_all();
                            while tasks.join_next().await.is_some() {}
                            return Err(error);
                        }
                        record_phase_failure(root, &plan, index, provider);
                    }
                    Some(Err(join_error)) => {
                        if let Some((index, worktree)) = running.remove(&join_error.id()) {
                            let phase = &mut plan.phases[index];
                            phase.status = transition_phase(phase.status, RunPhaseStatus::Failed)?;
                            let _ = terminate_session(state, &worktree);
                            let reason = format!("phase task failed unexpectedly: {join_error}");
                            phase.park_payload = Some(reason.clone());
                            let execution_id = phase.execution_id.clone();
                            scheduler::fail_dependents(&mut plan, &execution_id, &reason)?;
                            plan.environment.worktree_kept = true;
                            runplan::save_async(root, &plan).await?;
                            end_phase_execution(root, &execution_id, reason).await?;
                        }
                    }
                    None => {}
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
    }

    park_waiting_at_run_end(&mut plan, "run ended with an unmet handoff dependency")?;
    plan.wall_clock_secs = clock.elapsed().as_secs();
    finalize_worktree(&mut plan);
    runplan::save_async(root, &plan).await?;

    let all_completed = plan.phases.iter().all(|p| {
        matches!(
            p.status,
            RunPhaseStatus::Completed | RunPhaseStatus::Delivered
        )
    });
    let any_parked = plan
        .phases
        .iter()
        .any(|p| matches!(p.status, RunPhaseStatus::Parked | RunPhaseStatus::Waiting));

    if all_completed {
        events::notify_run_terminal(
            app,
            &plan.project,
            "Selasar run completed",
            "All phases passed — morning report ready for review",
        );
    } else if any_parked {
        events::notify_run_terminal(
            app,
            &plan.project,
            "Selasar run parked",
            "Phases need attention — open the morning report to review parked items",
        );
    }

    Ok(())
}

fn stop_unfinished_phases(plan: &mut RunPlan, reason: &str) -> Result<(), AppError> {
    for phase in &mut plan.phases {
        if scheduler::is_active(phase.status) {
            phase.status = transition_phase(phase.status, RunPhaseStatus::Killed)?;
            phase.park_payload = Some(reason.to_string());
        }
    }
    Ok(())
}

pub(crate) fn terminate_session(state: &AppState, path: &Path) -> Result<(), AppError> {
    let session = state
        .sessions
        .claude_sessions
        .lock()
        .map_err(|_| AppError::LockError)?
        .remove(path);
    info!(
        target: "loopdeck::run_queue",
        path = %path.display(),
        had_session = session.is_some(),
        "run queue removed cached agent session"
    );
    drop(session);
    Ok(())
}

struct KeepAwake(Option<Child>);

impl KeepAwake {
    fn acquire() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self(
                Command::new("/usr/bin/caffeinate")
                    .args(["-dimsu", "-w"])
                    .arg(std::process::id().to_string())
                    .spawn()
                    .ok(),
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self(None)
        }
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
