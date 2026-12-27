use super::state::{fire_interrupt, resolve_root, AppState};
use crate::error::AppError;
use crate::run_executor::budget::validate_budgets;
use crate::run_executor::recovery::{lock_inactive_run, reconcile_inactive_execution};
use crate::run_executor::{events, validate_output_topic, RunHandle};
use crate::run_status_events::{self, ChangeKind};
use crate::runplan::non_code::{
    apply_phase_pipelines, phase_artifact_dir, validate_phase_pipelines,
};
use crate::runplan::{InterviewStatus, RunBudgets, RunPhaseStatus, RunPlan, StallPolicy};
use crate::transition::transition_phase;
use crate::{epic, handoff, limits, operational_store, scheduler};
use crate::{execution, run_executor, runplan};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::{AppHandle, Manager, State};
use tokio::sync::MutexGuard;
use tracing::{info, warn};
use uuid::Uuid;

pub(crate) mod interview;
pub(crate) mod recovery;

pub(crate) use crate::run_executor::recovery::requeue_terminal_phase;
#[cfg(test)]
pub(crate) use crate::run_executor::worktree::ensure_phase_worktree;

#[derive(Serialize)]
pub struct RunQueueStatus {
    plan: Option<RunPlan>,
    active: bool,
}

#[derive(Deserialize)]
pub struct ExpectedRunPlan {
    id: Option<String>,
}

impl ExpectedRunPlan {
    fn validate_replacement(&self, existing: Option<&RunPlan>) -> Result<(), AppError> {
        if existing.map(|plan| plan.id.as_str()) != self.id.as_deref() {
            return Err(AppError::Conflict(
                "The saved run plan changed. Reopen the planner and review it again.".into(),
            ));
        }
        if existing.is_some_and(|plan| {
            plan.phases
                .iter()
                .any(|phase| phase.status == RunPhaseStatus::Delivered)
        }) {
            return Err(AppError::Conflict(
                "Link the delivered work in the Run Queue before replacing this plan.".into(),
            ));
        }
        Ok(())
    }
}

/// Apply queue-time handoff topics to a freshly built plan
/// (`prd-agent-handoff` Phase 1). One artifact = one topic = one file, so a
/// topic must be a kebab-case slug, belong to a phase in this plan, and be
/// unique both per phase and across the plan — a duplicate would otherwise
/// park the second phase at emission time ("original preserved"). The slug is
/// always supplied by the caller; the executor never derives it from the
/// execution id.
fn apply_handoff_topics(
    plan: &mut RunPlan,
    execution_ids: &[String],
    handoff_topics: Vec<runplan::PhaseHandoffTopic>,
) -> Result<(), AppError> {
    let mut configured_phases = HashSet::new();
    let mut configured_topics = HashSet::new();
    for configured in handoff_topics {
        if !execution_ids.contains(&configured.execution_id) {
            return Err(AppError::RunPlan(format!(
                "handoff topic references phase \"{}\", which is not part of this plan",
                configured.execution_id
            )));
        }
        if configured.topic.is_empty()
            || handoff::topic_for_phase(&configured.topic) != configured.topic
            || !configured_phases.insert(configured.execution_id.clone())
            || !configured_topics.insert(configured.topic.clone())
        {
            return Err(AppError::RunPlan(
                "handoff topics must be unique kebab-case slugs configured once per phase".into(),
            ));
        }
        let phase = plan
            .phases
            .iter_mut()
            .find(|phase| phase.execution_id == configured.execution_id)
            .expect("validated phase id");
        phase.handoff_topic = Some(configured.topic);
    }
    Ok(())
}

fn apply_output_types(
    plan: &mut RunPlan,
    output_types: HashMap<String, handoff::OutputType>,
) -> Result<(), AppError> {
    for (id, output_type) in output_types {
        let phase = plan
            .phases
            .iter_mut()
            .find(|phase| phase.execution_id == id)
            .ok_or_else(|| {
                AppError::RunPlan(format!(
                    "output type references phase \"{id}\", which is not part of this plan"
                ))
            })?;
        validate_output_topic(phase, output_type)?;
        phase.output_type = output_type;
    }
    Ok(())
}

/// Every ID is validated against `docs/epics/` (`epic::find_loop_by_id`) so a
/// stale or mistyped ID is rejected before it's written to disk, not
/// discovered later at run time. Each phase's `assigned_agent` (when the
/// picker set one) is validated against the agent roster the same way, so a
/// deleted profile is caught at queue time — the executor's missing-agent
/// park is only the overnight safety net for entries removed between plan
/// creation and execution. If no dependency map is supplied, each phase
/// depends on its predecessor in selection order. An explicit map names all
/// dependency edges, so a missing entry marks an independent phase.
/// Every phase starts queued and awaiting a pre-flight interview.
///
/// Replaces any existing plan outright — a fresh picker selection is always
/// meant to start a new plan, not merge into a stale one — but refuses while
/// a run is actively executing (same guard `queue_run` uses), so a picker
/// selection can't clobber the plan an in-flight executor is reading.
// Tauri commands receive their arguments as a flat IPC object, so the queue
// request's independent knobs stay top-level rather than nesting new structs.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn create_run_plan(
    path: String,
    execution_ids: Vec<String>,
    stall_policy: StallPolicy,
    draft_pr_authorized: bool,
    budgets: RunBudgets,
    assignments: Option<Vec<runplan::PhaseAgentAssignment>>,
    handoff_topics: Option<Vec<runplan::PhaseHandoffTopic>>,
    phase_pipelines: Option<Vec<runplan::PhasePipeline>>,
    output_types: Option<HashMap<String, handoff::OutputType>>,
    // Maximum phases that may execute at once (`prd-parallel-scheduling`
    // Phase 2). `None` keeps the four-phase default; the picker may set any
    // value in 1..=MAX_RUN_MAX_CONCURRENCY.
    max_concurrency: Option<u32>,
    dependencies: Option<HashMap<String, Vec<String>>>,
    expected_plan: Option<ExpectedRunPlan>,
    state: State<'_, AppState>,
) -> Result<RunPlan, AppError> {
    let root = resolve_root(&state, &path)?;
    validate_budgets(&budgets)?;
    let max_concurrency = max_concurrency.unwrap_or(limits::DEFAULT_RUN_MAX_CONCURRENCY);
    if max_concurrency == 0 || max_concurrency > limits::MAX_RUN_MAX_CONCURRENCY {
        return Err(AppError::RunPlan(format!(
            "max concurrency must be between 1 and {} phases",
            limits::MAX_RUN_MAX_CONCURRENCY
        )));
    }

    if execution_ids.is_empty() {
        return Err(AppError::RunPlan(
            "select at least one phase to queue".into(),
        ));
    }
    if execution_ids.iter().collect::<HashSet<_>>().len() != execution_ids.len() {
        return Err(AppError::RunPlan(
            "a phase can only appear once in a run plan".into(),
        ));
    }

    let execution = execution::load_async(&root).await?.state;
    let pull_requests = crate::pull_requests::load_async(&root).await;
    let delivered = execution.delivered_ids(&pull_requests);
    for id in &execution_ids {
        epic::unique_loop_location(&root, id)?;
        if delivered.contains(id.as_str()) {
            return Err(AppError::Conflict(format!(
                "loop {id} is already completed or in review"
            )));
        }
    }

    // Resolve staffing against the roster before persisting: an unknown
    // execution_id is a picker/UI bug, an unknown agent_id is a stale roster
    // reference — both must fail the create, never queue a phase that can
    // never spawn. The roster's own `name` is captured here so attribution in
    // the run report is durable (survives later renames/deletes).
    let assignments = assignments.unwrap_or_default();
    let mut resolved_assignments = Vec::with_capacity(assignments.len());
    {
        let config = state.config.lock().map_err(|_| AppError::LockError)?;
        for assignment in &assignments {
            if !execution_ids.contains(&assignment.execution_id) {
                return Err(AppError::RunPlan(format!(
                    "assignment references phase \"{}\", which is not part of this plan",
                    assignment.execution_id
                )));
            }
            let named = config
                .find_agent_config(&assignment.agent_id)
                .ok_or_else(|| {
                    AppError::RunPlan(format!(
                        "assigned agent '{}' was not found on the roster",
                        assignment.agent_id
                    ))
                })?;
            resolved_assignments.push(runplan::PhaseAgentAssignment {
                execution_id: assignment.execution_id.clone(),
                agent_id: assignment.agent_id.clone(),
                agent_name: Some(named.name.clone()),
            });
        }
    }

    let _handles = lock_inactive_run(
        &state,
        &root,
        "a run is already in progress for this project — cancel it before queuing a new plan",
    )
    .await?;
    let existing = runplan::load_async(&root).await?;
    if let Some(expected) = expected_plan {
        expected.validate_replacement(existing.as_ref())?;
    }
    if let Some(existing) = existing {
        for phase in &existing.phases {
            let has_draft_pr = phase
                .park_payload
                .as_deref()
                .is_some_and(|payload| payload.starts_with("draft PR: https://github.com/"));
            if has_draft_pr
                && execution_ids.iter().any(|id| id == &phase.execution_id)
                && matches!(
                    phase.status,
                    RunPhaseStatus::Completed | RunPhaseStatus::Delivered
                )
            {
                return Err(AppError::RunPlan(format!(
                    "phase \"{}\" already has recorded draft-PR delivery; relink or review that PR instead of rerunning it",
                    phase.execution_id
                )));
            }
        }
    }

    let mut plan = run_executor::build_run_plan(
        format!("run-{}", Uuid::new_v4()),
        root.clone(),
        Utc::now(),
        &execution_ids,
        stall_policy,
        draft_pr_authorized,
        &resolved_assignments,
    );
    apply_handoff_topics(
        &mut plan,
        &execution_ids,
        handoff_topics.unwrap_or_default(),
    )?;
    apply_output_types(&mut plan, output_types.unwrap_or_default())?;
    if let Some(dependencies) = dependencies {
        plan.set_dependencies(dependencies)?;
    }
    apply_phase_pipelines(&mut plan, phase_pipelines.unwrap_or_default())?;
    plan.budgets = budgets;
    plan.max_concurrency = max_concurrency;
    scheduler::validate_dependency_graph(&plan.phases)?;

    runplan::save_async(&root, &plan).await?;
    info!(
        "run plan queued for {} with {} phase(s), max concurrency {}",
        root.display(),
        plan.phases.len(),
        plan.max_concurrency
    );
    Ok(plan)
}

#[tauri::command]
pub async fn launch_quick_task(
    path: String,
    prompt: String,
    draft_pr_authorized: bool,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<RunPlan, AppError> {
    let root = resolve_root(&state, &path)?;
    let plan = build_quick_task_plan(&root, &prompt, draft_pr_authorized)?;
    if crate::git::head_commit(&root).is_none() {
        return Err(AppError::RunPlan(
            "A quick task needs a Git repository with at least one commit.".into(),
        ));
    }

    let handles = lock_inactive_run(
        &state,
        &root,
        "A run is already in progress for this project.",
    )
    .await?;
    run_executor::reconcile_running_phases_async(&root).await?;
    if let Some(existing) = runplan::load_async(&root).await? {
        ensure_quick_task_can_replace(&existing)?;
        reconcile_inactive_execution(&root, &existing).await?;
    }
    ensure_no_active_loop(&root).await?;

    runplan::save_async(&root, &plan).await?;
    start_run_executor(app, root, plan.id.clone(), handles);
    Ok(plan)
}

fn build_quick_task_plan(
    root: &Path,
    prompt: &str,
    draft_pr_authorized: bool,
) -> Result<RunPlan, AppError> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err(AppError::RunPlan("Enter a task or paste an issue.".into()));
    }

    let id = Uuid::new_v4();
    let mut plan = run_executor::build_run_plan(
        format!("run-{id}"),
        root.to_path_buf(),
        Utc::now(),
        &[format!("quick-task/{id}")],
        StallPolicy::default(),
        draft_pr_authorized,
        &[],
    );
    plan.max_concurrency = 1;
    let phase = &mut plan.phases[0];
    phase.quick_task_prompt = Some(prompt.to_owned());
    phase.interview_status = InterviewStatus::Skipped;
    Ok(plan)
}

fn ensure_quick_task_can_replace(plan: &RunPlan) -> Result<(), AppError> {
    if plan.phases.iter().any(|phase| {
        matches!(
            phase.status,
            RunPhaseStatus::Queued
                | RunPhaseStatus::Waiting
                | RunPhaseStatus::Running
                | RunPhaseStatus::Delivered
                | RunPhaseStatus::Parked
        )
    }) {
        return Err(AppError::Conflict(
            "This project already has queued work. Finish it before starting a quick task.".into(),
        ));
    }
    Ok(())
}

/// Start executing a project's queued run plan in the background.
///
/// Returns immediately once the executor task is spawned — a run is
/// typically hours long, so the caller polls `get_run_status` rather than
/// awaiting completion. Refuses to start when: no plan is queued, a run is
/// already active for this project, no phase is `Queued`, or a loop is
/// already `current` in `execution.yaml` (queuing would race a manual loop).
#[tauri::command]
pub async fn queue_run(
    path: String,
    expected_plan_id: Option<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    let root = resolve_root(&state, &path)?;
    let handles = lock_inactive_run(
        &state,
        &root,
        "a run is already in progress for this project",
    )
    .await?;

    // A `Running` phase left over from a prior crash isn't actually running
    // on this fresh process — reconcile before deciding whether a run is
    // already active, so a stale status can't block queuing forever.
    run_executor::reconcile_running_phases_async(&root).await?;

    let plan = runplan::load_async(&root)
        .await?
        .ok_or_else(|| AppError::RunPlan("no run plan is queued for this project".into()))?;
    if expected_plan_id.as_deref().is_some_and(|id| id != plan.id) {
        return Err(AppError::Conflict(
            "The saved run plan changed. Open the Run Queue and review it before starting.".into(),
        ));
    }
    validate_phase_pipelines(&plan)?;
    reconcile_inactive_execution(&root, &plan).await?;

    if !plan
        .phases
        .iter()
        .any(|p| matches!(p.status, RunPhaseStatus::Queued | RunPhaseStatus::Waiting))
    {
        return Err(AppError::RunPlan(
            "the run plan has no queued phases".into(),
        ));
    }

    if let Some(phase) = plan.phases.iter().find(|p| {
        matches!(p.status, RunPhaseStatus::Queued | RunPhaseStatus::Waiting)
            && p.interview_status == InterviewStatus::Pending
    }) {
        return Err(AppError::RunPlan(format!(
            "phase \"{}\" has not been interviewed — answer or skip its pre-flight interview before queuing the run",
            phase.execution_id
        )));
    }

    ensure_no_active_loop(&root).await?;
    start_run_executor(app, root, plan.id, handles);
    Ok(())
}

async fn ensure_no_active_loop(root: &Path) -> Result<(), AppError> {
    if execution::load_async(root).await?.state.current.is_some() {
        return Err(AppError::RunPlan(
            "a loop is already active in execution.yaml — complete or abandon it before queuing a run".into(),
        ));
    }
    Ok(())
}

fn start_run_executor(
    app: AppHandle,
    root: PathBuf,
    run_id: String,
    mut handles: MutexGuard<'_, HashMap<PathBuf, RunHandle>>,
) {
    let key = operational_store::project_root(&root);
    let handle = RunHandle::new(root.clone());
    let cancel = Arc::clone(&handle.cancel);
    handles.insert(key.clone(), handle);
    drop(handles);
    run_status_events::notify(&key, ChangeKind::Activity);

    info!("queued run started for {}", root.display());
    tokio::spawn(async move {
        let state = app.state::<AppState>();
        let outcome = run_executor::execute_run(&app, &state, &root, &cancel).await;
        let (terminal_message, is_error) = match outcome {
            Ok(()) => ("Run queue finished".into(), false),
            Err(error) => {
                warn!(
                    "run queue executor for {} ended with error: {error}",
                    root.display()
                );
                (error.to_string(), true)
            }
        };
        events::emit_run_queue_terminal(&app, &root, &run_id, terminal_message, is_error);
        state.runs.run_handles.lock().await.remove(&key);
        run_status_events::notify(&key, ChangeKind::Activity);
    });
}

#[tauri::command]
pub async fn cancel_run(path: String, state: State<'_, AppState>) -> Result<(), AppError> {
    let root = resolve_root(&state, &path)?;
    let key = operational_store::project_root(&root);
    let root = {
        let handles = state.runs.run_handles.lock().await;
        let handle = handles
            .get(&key)
            .ok_or_else(|| AppError::RunPlan("no run is in progress for this project".into()))?;
        handle.cancel.store(true, Ordering::SeqCst);
        handle.root.clone()
    };

    let _ = fire_interrupt(&state, &root)?;
    if let Some(plan) = runplan::load_async(&root).await? {
        if let Some(worktree) = plan.environment.worktree_path.as_ref() {
            let _ = fire_interrupt(&state, worktree)?;
        }
        for (index, phase) in plan.phases.iter().enumerate().filter(|(_, phase)| {
            scheduler::is_active(phase.status) || phase.status == RunPhaseStatus::Running
        }) {
            if !phase.phase_kind.is_code() {
                let directory = phase_artifact_dir(&root, &plan, index)?;
                let _ = fire_interrupt(&state, &directory)?;
            } else if let Some(worktree) = phase.worktree_path.as_ref() {
                let _ = fire_interrupt(&state, worktree)?;
            }
        }
    }
    info!("cancel_run fired for {}", root.display());
    Ok(())
}

#[tauri::command]
pub async fn get_run_project_path(
    path: String,
    state: State<'_, AppState>,
) -> Result<String, AppError> {
    let root = resolve_root(&state, &path)?;
    Ok(operational_store::project_root(&root)
        .to_string_lossy()
        .into_owned())
}

/// Read the current run plan (and thus its live per-phase status) for a
/// project. `None` when no plan has ever been queued. Reconciles a stale
/// `Running` phase (process restarted since it was marked) when this project
/// has no live executor handle in memory.
#[tauri::command]
pub async fn get_run_status(
    path: String,
    state: State<'_, AppState>,
) -> Result<RunQueueStatus, AppError> {
    let root = resolve_root(&state, &path)?;
    let key = operational_store::project_root(&root);
    let handles = state.runs.run_handles.lock().await;
    let active = handles.contains_key(&key);
    if !active {
        run_executor::reconcile_running_phases_async(&root).await?;
    }
    let plan = runplan::load_async(&root).await?;
    if !active {
        if let Some(plan) = &plan {
            reconcile_inactive_execution(&root, plan).await?;
        }
    }
    Ok(RunQueueStatus { plan, active })
}

/// Morning report read model — joins the on-disk run plan with derived
/// per-phase verdict labels and the overnight audit slice (prd-wake-up Phase 2).
/// Pure read: no side effects, no new storage.
#[tauri::command]
pub async fn get_run_report(
    path: String,
    state: State<'_, AppState>,
) -> Result<crate::runplan::RunReport, AppError> {
    let root = resolve_root(&state, &path)?;
    let mut report = runplan::RunReport::load_async(&root)
        .await?
        .ok_or_else(|| AppError::RunPlan("no run plan is available for this project".into()))?;
    report.audit = build_audit_slice(&root, &report.plan).unwrap_or_default();
    let handoffs = handoff::handoffs_for_run(&root, &report.plan.id).unwrap_or_default();
    Ok(report.with_handoffs(handoffs))
}

/// Answer a parked phase's `AskUserQuestion`, pin the answers into its
/// interview, and requeue it (prd-wake-up Phase 2). The phase must be `Parked`
/// and its `park_payload` must carry a `__QUESTIONS__` marker (meaning the
/// turn parked on an unanswered question, not a verify-verdict park).
#[tauri::command]
pub async fn answer_parked_question(
    path: String,
    execution_id: String,
    answers: std::collections::HashMap<String, super::agent::AnswerWire>,
    state: State<'_, AppState>,
) -> Result<crate::runplan::RunPlan, AppError> {
    let root = resolve_root(&state, &path)?;
    let _handles = state.runs.run_handles.lock().await;
    let mut plan = runplan::load_async(&root)
        .await?
        .ok_or_else(|| AppError::RunPlan("no run plan is available for this project".into()))?;

    let phase = plan
        .phases
        .iter_mut()
        .find(|p| p.execution_id == execution_id)
        .ok_or_else(|| AppError::RunPlan(format!("phase \"{execution_id}\" does not exist")))?;
    if phase.status != RunPhaseStatus::Parked {
        return Err(AppError::InvalidTransition {
            entity: "run".into(),
            from: format!("{:?}", phase.status),
            to: format!("{:?}", RunPhaseStatus::Queued),
            reason: format!("phase \"{execution_id}\" is not parked on a question"),
        });
    }
    let status = transition_phase(phase.status, RunPhaseStatus::Queued)?;
    let interview_status = if phase.interview_status == InterviewStatus::Pending {
        interview::resolve_interview(phase.interview_status, InterviewStatus::Answered)?
    } else {
        phase.interview_status
    };

    for (question, answer) in &answers {
        let text = if !answer.other_text.as_deref().unwrap_or("").trim().is_empty() {
            answer.other_text.clone().unwrap_or_default()
        } else {
            answer.labels.join(", ")
        };
        if !text.is_empty() {
            phase.interview.push(crate::runplan::PinnedAnswer {
                question: question.clone(),
                answer: text,
            });
        }
    }
    phase.interview_status = interview_status;
    phase.status = status;
    phase.recovery_requested = phase.attempt > 0 || phase.worktree_path.is_some();
    phase.park_payload = None;

    runplan::save_async(&root, &plan).await?;
    Ok(plan)
}

fn build_audit_slice(
    _repo_path: &Path,
    plan: &crate::runplan::RunPlan,
) -> Result<crate::runplan::AuditSlice, AppError> {
    let Some(log_dir) = crate::logging::log_dir() else {
        return Ok(crate::runplan::AuditSlice::default());
    };
    let run_start = plan.created;
    let run_end = if plan.wall_clock_secs > 0 {
        run_start + chrono::Duration::seconds(plan.wall_clock_secs as i64)
    } else {
        chrono::Utc::now()
    };

    let mut auto_allow_count: u64 = 0;
    let mut floor_denials: Vec<String> = Vec::new();

    let mut day = run_start.date_naive();
    let end_day = run_end.date_naive();
    while day <= end_day {
        let filename = format!("loopdeck.log.{}", day.format("%Y-%m-%d"));
        let path = log_dir.join(&filename);
        if path.exists() {
            if let Ok(contents) = std::fs::read_to_string(&path) {
                for line in contents.lines() {
                    if !line.contains("permission decision") {
                        continue;
                    }
                    if let Some(ts_end) = line.find("Z ") {
                        let ts_str = &line[..=ts_end];
                        if let Ok(ts) = chrono::DateTime::parse_from_rfc3339(ts_str) {
                            let ts = ts.with_timezone(&chrono::Utc);
                            if ts < run_start || ts > run_end {
                                continue;
                            }
                        }
                    }
                    if line.contains("autonomous=true") {
                        auto_allow_count += 1;
                    }
                    if line.contains("behavior=deny") {
                        let tool = extract_field(line, "tool").unwrap_or_else(|| "unknown".into());
                        let reason = extract_field(line, "reason").unwrap_or_else(|| "".into());
                        let input = extract_field(line, "input").unwrap_or_else(|| "".into());
                        let summary = if reason.is_empty() {
                            format!("{tool}: {input}")
                        } else {
                            format!("{tool}: {input} — {reason}")
                        };
                        floor_denials.push(truncate(&summary, 200));
                    }
                }
            }
        }
        day = day.succ_opt().unwrap_or(end_day);
    }

    Ok(crate::runplan::AuditSlice {
        auto_allow_count,
        floor_denials,
    })
}

fn extract_field(line: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=");
    let start = line.find(&needle)? + needle.len();
    let rest = &line[start..];
    if let Some(inner) = rest.strip_prefix('"') {
        let end = inner.find('"')?;
        Some(inner[..end].to_string())
    } else {
        let end = rest.find(' ').unwrap_or(rest.len());
        Some(rest[..end].to_string())
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        format!("{}…", &s[..max - 1])
    }
}

#[cfg(test)]
mod unattended_tests;

#[cfg(test)]
mod quick_task_tests {
    use super::*;

    #[test]
    fn quick_task_plan_records_the_issue_and_draft_consent() {
        let root = Path::new("/repo");
        let issue = "  Fix launch errors\n\nSteps:\n- Open the app\n  ";
        let plan = build_quick_task_plan(root, issue, false).unwrap();
        let approved = build_quick_task_plan(root, issue, true).unwrap();

        assert_eq!(plan.project, root);
        assert_eq!(plan.max_concurrency, 1);
        assert_eq!(plan.phases.len(), 1);
        let phase = &plan.phases[0];
        assert!(phase.execution_id.starts_with("quick-task/"));
        assert_ne!(phase.execution_id, approved.phases[0].execution_id);
        assert_eq!(phase.quick_task_prompt.as_deref(), Some(issue.trim()));
        assert!(phase.depends_on.is_empty());
        assert_eq!(phase.status, RunPhaseStatus::Queued);
        assert_eq!(phase.interview_status, InterviewStatus::Skipped);
        assert!(!plan.consent.draft_pr_authorized);
        assert!(approved.consent.draft_pr_authorized);
        assert!(build_quick_task_plan(root, " \n\t ", false).is_err());
    }

    #[test]
    fn quick_task_preserves_pending_plans() {
        let mut plan = build_quick_task_plan(Path::new("/repo"), "Fix launch errors", false)
            .expect("quick task plan");
        for status in [
            RunPhaseStatus::Queued,
            RunPhaseStatus::Waiting,
            RunPhaseStatus::Running,
            RunPhaseStatus::Parked,
            RunPhaseStatus::Delivered,
        ] {
            plan.phases[0].status = status;
            assert!(matches!(
                ensure_quick_task_can_replace(&plan),
                Err(AppError::Conflict(_))
            ));
        }
        plan.phases[0].status = RunPhaseStatus::Completed;
        assert!(ensure_quick_task_can_replace(&plan).is_ok());
    }
}
