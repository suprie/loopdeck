use crate::error::AppError;
use crate::runplan;
use crate::runplan::{
    InterviewStatus, RunBudgets, RunConsent, RunEnvironment, RunPhase, RunPhaseStatus, RunPlan,
    StallPolicy,
};
use chrono::{DateTime, Utc};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

mod prompts;

pub(crate) use prompts::{
    build_artifact_phase_prompt, build_batch_interview_prompt, build_codex_batch_interview_prompt,
    build_codex_interview_prompt, build_combined_phase_prompt, build_interview_prompt,
    extract_batch_interview_answers, extract_interview_answers, ResolvedBudgets,
};

/// Per-project handle for a live queued run. See `AppState::run_handles`.
pub struct RunHandle {
    /// Registered root used for this run's interrupt slot and events.
    pub root: PathBuf,
    /// Checked by the executor loop between phases (and passed through to
    /// `cancel_run`, which also fires the project's interrupt slot so an
    /// in-flight turn stops immediately rather than waiting for the phase to
    /// finish on its own).
    pub cancel: Arc<AtomicBool>,
}

impl RunHandle {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

/// Roll-up verdict from `loopdeck-prd-verifier`'s report, per its documented
/// greppable line: `**Verdict:** PASS | WARN | BLOCK`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunVerdict {
    Pass,
    Warn,
    Block,
}

/// Extract the roll-up verdict from a turn's final response text.
///
/// Scans for the **last** `**Verdict:**` occurrence (a turn's own reasoning
/// may quote the marker while explaining the convention; the final one is the
/// actual roll-up) and reads the token that follows. Returns `None` when no
/// marker is present or the token after it isn't one of the three known
/// verdicts — both treated identically by the executor (non-green, phase
/// does not advance).
pub(crate) fn extract_verdict(text: &str) -> Option<RunVerdict> {
    const MARKER: &str = "**Verdict:**";
    let idx = text.rfind(MARKER)?;
    let rest = text[idx + MARKER.len()..]
        .trim_start()
        .trim_start_matches('*');
    if rest.starts_with("PASS") {
        Some(RunVerdict::Pass)
    } else if rest.starts_with("WARN") {
        Some(RunVerdict::Warn)
    } else if rest.starts_with("BLOCK") {
        Some(RunVerdict::Block)
    } else {
        None
    }
}

/// Compute which of `plan`'s still-`Queued` phases become blocked once
/// `parked_id` parks, per `policy` (`prd-run-queue.md` Phase 4).
///
/// `StallPolicy::Halt`: every remaining `Queued` phase is blocked — a park
/// stops the whole run, preserving strict sequence.
///
/// `StallPolicy::ContinueIndependent`: a `Queued` phase is blocked only if
/// its `depends_on` chain reaches `parked_id`, directly or transitively
/// through another phase this same call also blocks. A phase with no such
/// path stays `Queued` — the executor is free to run it next. Computed as a
/// fixed point over `plan.phases` so edge order doesn't matter.
///
/// Pure and side-effect-free: returns the blocked execution IDs; the caller
/// applies the `Parked` status/payload writes and persists the plan.
///
/// `prd-parallel-scheduling` supersedes this for live execution:
/// [`crate::scheduler::fail_dependents`] fails dependents instead of parking
/// them. Retained as the canonical stall-policy computation for tests and for
/// future manual-park paths.
#[allow(dead_code)]
pub(crate) fn phases_blocked_by_park(
    plan: &RunPlan,
    parked_id: &str,
    policy: StallPolicy,
) -> Vec<String> {
    match policy {
        StallPolicy::Halt => plan
            .phases
            .iter()
            .filter(|p| p.status == RunPhaseStatus::Queued)
            .map(|p| p.execution_id.clone())
            .collect(),
        StallPolicy::ContinueIndependent => {
            let mut blocked: HashSet<String> = std::iter::once(parked_id.to_string()).collect();
            loop {
                let mut changed = false;
                for phase in &plan.phases {
                    if phase.status != RunPhaseStatus::Queued
                        || blocked.contains(&phase.execution_id)
                    {
                        continue;
                    }
                    if phase.depends_on.iter().any(|d| blocked.contains(d)) {
                        blocked.insert(phase.execution_id.clone());
                        changed = true;
                    }
                }
                if !changed {
                    break;
                }
            }
            blocked.remove(parked_id);
            plan.phases
                .iter()
                .filter(|p| p.status == RunPhaseStatus::Queued && blocked.contains(&p.execution_id))
                .map(|p| p.execution_id.clone())
                .collect()
        }
    }
}

/// Direct `depends_on` ancestors that publish a handoff artifact
/// (`prd-agent-handoff` Phase 2). Only direct edges count: the handoff turn
/// boundary is decided by the phase's own dependency list, not a transitive
/// chain.
pub(crate) fn publishing_ancestors<'a>(plan: &'a RunPlan, phase: &RunPhase) -> Vec<&'a RunPhase> {
    phase
        .depends_on
        .iter()
        .filter_map(|id| {
            plan.phases
                .iter()
                .find(|candidate| &candidate.execution_id == id)
        })
        .filter(|ancestor| ancestor.handoff_topic.is_some())
        .collect()
}

/// Park every still-`Waiting` phase when the run can make no further
/// progress, so an unattended run never leaves one waiting forever. Returns
/// `true` when anything changed.
pub(crate) fn park_waiting_at_run_end(plan: &mut RunPlan, reason: &str) -> Result<bool, AppError> {
    let mut changed = false;
    for phase in &mut plan.phases {
        if phase.status == RunPhaseStatus::Waiting {
            phase.status =
                crate::transition::transition_phase(phase.status, RunPhaseStatus::Parked)?;
            phase.park_payload = Some(reason.to_string());
            changed = true;
        }
    }
    Ok(changed)
}

/// Build a fresh [`RunPlan`] from a picker selection (Phase 5): the phases
/// the user checked, in the order they were selected, under one queue-time
/// `stall_policy` and draft-PR consent. Every phase starts `Queued` /
/// `Pending` (interview unanswered).
///
/// `depends_on` defaults to the authored selection order — each phase
/// depends only on its immediate predecessor — per the PRD's "linear chain,
/// no editor" v1 lean; there is no edge editor in this phase.
///
/// Pure and side-effect-free: does not validate the IDs against
/// `docs/epics/` or touch disk — the caller (`commands::run_queue::
/// create_run_plan`) does both, since ID validation needs the repo root and
/// persistence needs `AppState`'s run-lock guard.
pub(crate) fn build_run_plan(
    id: String,
    project: PathBuf,
    created: DateTime<Utc>,
    execution_ids: &[String],
    stall_policy: StallPolicy,
    draft_pr_authorized: bool,
    assignments: &[runplan::PhaseAgentAssignment],
) -> RunPlan {
    let phases = execution_ids
        .iter()
        .enumerate()
        .map(|(i, exec_id)| {
            let assignment = assignments.iter().find(|a| a.execution_id == *exec_id);
            RunPhase {
                execution_id: exec_id.clone(),
                status: RunPhaseStatus::Queued,
                attempt: 0,
                recovery_requested: false,
                allow_fresh_recovery: false,
                recovery_notes: None,
                interview: Vec::new(),
                interview_status: InterviewStatus::Pending,
                depends_on: if i == 0 {
                    Vec::new()
                } else {
                    vec![execution_ids[i - 1].clone()]
                },
                assigned_agent: None,
                park_payload: None,
                token_usage: 0,
                wall_clock_secs: 0,
                assigned_agent_id: assignment.map(|a| a.agent_id.clone()),
                assigned_agent_name: assignment.and_then(|a| a.agent_name.clone()),
                handoff_topic: None,
                ..Default::default()
            }
        })
        .collect();

    RunPlan {
        id,
        project,
        created,
        consent: RunConsent {
            draft_pr_authorized,
        },
        budgets: RunBudgets::default(),
        environment: RunEnvironment::default(),
        wall_clock_secs: 0,
        stall_policy,
        // `create_run_plan` overwrites this with the picker's value; the
        // builder itself stays deterministic for tests and callers that do
        // not expose the knob.
        max_concurrency: crate::limits::DEFAULT_RUN_MAX_CONCURRENCY,
        phases,
    }
}

/// Startup reconciliation for **multiple** in-flight phases
/// (`parallel-scheduling/restart-reconcile`, superseding the single-phase
/// `Interrupted` downgrade).
///
/// A `Running` phase left on disk from a killed/crashed process is not
/// actually running on a fresh process. Per the approved restart answer, the
/// next queue attempt **auto-resumes** each phase whose worktree and saved
/// provider session both survive — re-queuing it so the executor starts a
/// fresh turn in the surviving tree. Anything less parks the phase with a
/// reason for the morning report instead of guessing.
///
/// `queue_run` and `get_run_status` call this before deciding whether a run is
/// active, so a stale `Running` phase can't block a new attempt forever.
///
/// Returns `true` if the plan was rewritten. A missing plan is a no-op.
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
        // A `Waiting` phase from a crashed run has no live turn to re-check
        // it. Re-queue it so the next executor pass re-derives the hold and
        // parks it if its upstream is terminal-bad, rather than waiting
        // forever after a restart (`prd-agent-handoff` Phase 2).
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

#[cfg(test)]
mod tests;
