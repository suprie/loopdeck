//! Drive unattended runs and persist each phase outcome.

use super::events;
use super::recovery::{saved_recovery, PhaseRecovery};
use super::validate_output_topic;
use super::worktree::{
    bootstrap_worktree, ensure_phase_worktree, ignore_managed_runs_dir, BootstrapStop,
};
use crate::agents::{AgentResponse, ClaudeEvent, TokenBudget};
use crate::commands::agent::{
    mark_turn_terminal, start_fresh_and_record_streaming_in_root_with_config_resume,
};
use crate::commands::state::{
    fire_interrupt, resolve_agent_config, resolve_agent_config_by_id, AppState,
};
use crate::config::AgentHarness;
use crate::error::AppError;
use crate::execution::LoopOrigin;
use crate::provider_event::{Provider, RunEvent, RunEventPayload, TerminalOutcome};
use crate::provider_normalize::RunEventChannel;
use crate::run_executor::{
    build_combined_phase_prompt, extract_verdict, ResolvedBudgets, RunVerdict,
};
use crate::runplan::non_code::{
    checked_approved_artifact_path, checked_artifact_path, create_phase_artifact_dir, parse_review,
    publish_approved_artifact, read_artifact,
};
use crate::runplan::{RunPhase, RunPhaseStatus, RunPlan};
use crate::{delivery, delivery_retry, epic, git, handoff, limits, runplan, scheduler};
use crate::{execution, run_executor};
use chrono::Utc;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Child;
#[cfg(target_os = "macos")]
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager};
use tracing::{info, warn};

#[derive(Debug)]
pub(super) enum WatchdogOutcome<T> {
    /// The turn finished within its budget — carries its own `Result`
    /// (a turn-level error is still possible; that's unrelated to the clock).
    Completed(Result<T, AppError>),
    TimedOut,
}

/// Bound one phase turn. The caller reaps the session and records the timeout.
pub(super) async fn race_with_watchdog<F, T>(
    watchdog_timeout: Duration,
    turn: F,
) -> WatchdogOutcome<T>
where
    F: std::future::Future<Output = Result<T, AppError>>,
{
    match tokio::time::timeout(watchdog_timeout, turn).await {
        Ok(result) => WatchdogOutcome::Completed(result),
        Err(_) => WatchdogOutcome::TimedOut,
    }
}
/// Promote one phase's agent-authored artifact from its worktree into the
/// project's persistent handoff store. Validation and duplicate detection
/// live in `handoff`; a missing or mismatched artifact errors so the executor
/// can park the phase without losing the original.
pub(super) fn emit_phase_artifact(
    root: &Path,
    worktree: &Path,
    phase: &RunPhase,
) -> Result<(), AppError> {
    validate_output_topic(phase, phase.output_type)?;
    if let Some(topic) = phase.handoff_topic.as_deref() {
        handoff::copy_agent_artifact(
            root,
            worktree,
            &phase.execution_id,
            topic,
            phase.output_type,
        )?;
    }
    Ok(())
}

/// Load the upstream artifacts each consumer phase in `locs` must receive
/// (`prd-agent-handoff` Phase 2). A missing or oversized artifact is an error
/// so the executor parks the batch instead of improvising a replacement, per
/// the contract's consumer obligations.
pub(super) fn handoff_injections(
    root: &Path,
    plan: &RunPlan,
    locs: &[(String, epic::LoopLocation, Vec<runplan::PinnedAnswer>)],
) -> Result<HashMap<String, Vec<handoff::InjectedArtifact>>, AppError> {
    let mut injections = HashMap::new();
    for (execution_id, _, _) in locs {
        let phase = plan
            .phases
            .iter()
            .find(|phase| phase.execution_id == *execution_id)
            .ok_or_else(|| {
                AppError::RunPlan(format!(
                    "phase \"{execution_id}\" is missing from its run plan"
                ))
            })?;
        let mut artifacts = Vec::new();
        for ancestor in run_executor::publishing_ancestors(plan, phase) {
            let Some(topic) = ancestor.handoff_topic.as_deref() else {
                continue;
            };
            artifacts.push(handoff::InjectedArtifact {
                topic: topic.to_string(),
                artifact: handoff::load_for_injection(root, topic)?,
            });
        }
        if !artifacts.is_empty() {
            injections.insert(execution_id.clone(), artifacts);
        }
    }
    Ok(injections)
}

/// Record one ledger entry per artifact injected into this batch's consumer
/// phases (`prd-agent-handoff` Phase 3). Coverage-only: a missing or thin
/// `## Handoff citations` block is recorded as `missing`/`partial`, never as a
/// judgement of the consumer's prose.
pub(super) fn record_handoff_citations(
    root: &Path,
    plan: &RunPlan,
    locs: &[(String, epic::LoopLocation, Vec<runplan::PinnedAnswer>)],
    injections: &HashMap<String, Vec<handoff::InjectedArtifact>>,
    response: &str,
) {
    let mut entries = Vec::new();
    for (execution_id, _, _) in locs {
        let Some(artifacts) = injections.get(execution_id) else {
            continue;
        };
        let to_role = plan
            .phases
            .iter()
            .find(|phase| phase.execution_id == *execution_id)
            .and_then(|phase| phase.assigned_agent_name.clone())
            .unwrap_or_else(|| "planner".to_string());
        for injected in artifacts {
            entries.push(handoff::HandoffLedgerEntry {
                run_id: Some(plan.id.clone()),
                from_role: injected.artifact.record.author_role.clone(),
                to_role: to_role.clone(),
                artifact_path: handoff::store_relative_path(&injected.topic),
                citation: handoff::citation_result(&injected.artifact, response),
            });
        }
    }
    if let Err(error) = handoff::record_handoffs(root, &entries) {
        warn!("could not record handoff attribution in the ledger: {error}");
    }
}
pub(super) fn terminate_session(state: &AppState, path: &Path) -> Result<(), AppError> {
    let session = state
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

/// Holds macOS awake while a run is active. Other platforms retain the same
/// safe execution semantics and the UI documents the plugged-in/lid-open
/// fallback from the PRD.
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

pub(super) fn resolved_phase_token_cap(plan: &RunPlan) -> u64 {
    plan.budgets
        .per_phase_token_cap
        .unwrap_or(limits::DEFAULT_RUN_PHASE_TOKEN_CAP)
}

pub(super) fn resolved_phase_timeout(plan: &RunPlan) -> Duration {
    Duration::from_secs(
        plan.budgets
            .per_phase_wall_clock_secs
            .unwrap_or(limits::DEFAULT_RUN_PHASE_WALL_CLOCK_SECS),
    )
}

pub(super) fn resolved_run_timeout(plan: &RunPlan) -> Duration {
    Duration::from_secs(
        plan.budgets
            .total_run_wall_clock_secs
            .unwrap_or(limits::DEFAULT_RUN_TOTAL_WALL_CLOCK_SECS),
    )
}

fn resolved_budgets(plan: &RunPlan) -> ResolvedBudgets {
    ResolvedBudgets {
        phase_token_cap: resolved_phase_token_cap(plan),
        phase_wall_clock_secs: resolved_phase_timeout(plan).as_secs(),
        run_wall_clock_secs: resolved_run_timeout(plan).as_secs(),
    }
}

pub(super) struct RunClock {
    saved_elapsed: Duration,
    started: Instant,
}

impl RunClock {
    pub(super) fn new(saved_elapsed: Duration) -> Self {
        Self {
            saved_elapsed,
            started: Instant::now(),
        }
    }

    pub(super) fn elapsed(&self) -> Duration {
        self.saved_elapsed.saturating_add(self.started.elapsed())
    }

    pub(super) fn remaining(&self, cap: Duration) -> Duration {
        cap.saturating_sub(self.elapsed())
    }
}
/// One phase's turn, prepared by the scheduler and moved into its own
/// Tokio task. Everything is owned so the future is `'static`; the plan
/// itself is never moved into a task — only the main scheduler loop mutates
/// and persists it, which is what keeps concurrent phase bookkeeping safe.
struct PhaseTask {
    index: usize,
    execution_id: String,
    workdir: PathBuf,
    branch: Option<String>,
    review_input: Option<ReviewInput>,
    loc: epic::LoopLocation,
    prompt: String,
    agent_config: crate::config::AgentConfig,
    title: String,
    channel: Channel<ClaudeEvent>,
    run_events: Option<RunEventChannel>,
    draft_pr_authorized: bool,
    token_cap: u64,
    phase_timeout: Duration,
    run_timeout: Duration,
    resume_session_id: Option<String>,
    injections: HashMap<String, Vec<handoff::InjectedArtifact>>,
}

struct RecoveredDraft {
    draft: git::PhaseDraft,
    rubric: delivery::RubricResult,
}

pub(super) struct ReviewInput {
    pub(super) source: usize,
    pub(super) path: PathBuf,
    pub(super) contents: String,
}

struct PhaseTurnOutcome {
    index: usize,
    execution_id: String,
    workdir: PathBuf,
    branch: Option<String>,
    review_input: Option<ReviewInput>,
    loc: epic::LoopLocation,
    elapsed: Duration,
    tokens: u64,
    exceeded: bool,
    exceeded_message: String,
    result: Result<AgentResponse, AppError>,
    provider: Provider,
    recovered_draft: Option<RecoveredDraft>,
    injections: HashMap<String, Vec<handoff::InjectedArtifact>>,
}

/// Dispatch the provider within the phase budget. Only code phases need
/// worktree bootstrap or draft PR recovery.
async fn run_phase_turn(
    state: &AppState,
    root: &Path,
    cancel: &AtomicBool,
    task: PhaseTask,
) -> PhaseTurnOutcome {
    let started = Instant::now();
    let run_remaining = task.run_timeout;
    let (bootstrap_timeout, bootstrap_reason) =
        scheduler::phase_watchdog(task.phase_timeout, run_remaining);
    let bootstrapped = if task.branch.is_some() {
        bootstrap_worktree(&task.workdir, bootstrap_timeout, cancel).await
    } else {
        Ok(BootstrapStop::Completed)
    };
    let mut recovered_draft = None;
    let outcome = match bootstrapped {
        Ok(BootstrapStop::Completed) => {
            let token_budget = TokenBudget::new(task.token_cap);
            let run_events = task.run_events.clone();
            let turn = start_fresh_and_record_streaming_in_root_with_config_resume(
                state,
                &task.workdir,
                root,
                &task.prompt,
                Some(task.title.clone()),
                &task.channel,
                Some(&token_budget),
                run_events,
                Some(&task.agent_config),
                // Per-phase control key: sibling phases must never collide on
                // pending-question, permission, plan, or interrupt slots.
                Some(&task.workdir),
                true,
                false,
                task.resume_session_id.as_deref(),
            );
            let elapsed = started.elapsed();
            let (watchdog_timeout, watchdog_reason) = scheduler::phase_watchdog(
                task.phase_timeout.saturating_sub(elapsed),
                run_remaining.saturating_sub(elapsed),
            );
            info!(
                target: "loopdeck::run_queue",
                execution_id = %task.execution_id,
                workdir = %task.workdir.display(),
                watchdog_secs = watchdog_timeout.as_secs(),
                watchdog_reason,
                "run queue starting phase turn"
            );
            let result = match race_with_watchdog(watchdog_timeout, turn).await {
                WatchdogOutcome::Completed(result) => result,
                WatchdogOutcome::TimedOut => {
                    let _ = terminate_session(state, &task.workdir);
                    let error = AppError::RunPlan(format!(
                        "{watchdog_reason} after {} seconds",
                        watchdog_timeout.as_secs()
                    ));
                    mark_turn_terminal(root, &error);
                    if let Some(branch) = task.branch.as_deref().filter(|_| {
                        task.draft_pr_authorized
                            && token_budget.used() <= task.token_cap
                            && !cancel.load(Ordering::SeqCst)
                    }) {
                        let lookup_budget = run_remaining
                            .saturating_sub(started.elapsed())
                            .min(Duration::from_secs(10));
                        if !lookup_budget.is_zero() {
                            recovered_draft = tokio::time::timeout(lookup_budget, async {
                                let draft = git::lookup_phase_draft(&task.workdir, branch).await?;
                                let rubric = delivery::rubric_from_phase_draft(
                                    &draft.body,
                                    &task.execution_id,
                                    Utc::now(),
                                )?;
                                Some(RecoveredDraft { draft, rubric })
                            })
                            .await
                            .ok()
                            .flatten();
                        }
                    }
                    Err(error)
                }
            };
            (result, token_budget)
        }
        Ok(BootstrapStop::Cancelled) => (
            Err(AppError::RunPlan(
                "run cancelled during worktree bootstrap".into(),
            )),
            TokenBudget::new(task.token_cap),
        ),
        Ok(BootstrapStop::TimedOut) => (
            Err(AppError::RunPlan(format!(
                "{bootstrap_reason} during worktree bootstrap after {} seconds",
                bootstrap_timeout.as_secs()
            ))),
            TokenBudget::new(task.token_cap),
        ),
        Err(error) => (Err(error), TokenBudget::new(task.token_cap)),
    };
    let (result, token_budget) = outcome;
    let mut tokens = token_budget.used();
    let mut exceeded = false;
    if let Ok(response) = &result {
        let observed = response
            .usage
            .as_ref()
            .map(|usage| usage.input_tokens.saturating_add(usage.output_tokens))
            .unwrap_or_default();
        tokens = tokens.max(observed);
        exceeded = token_budget.observe_total(observed);
    }
    PhaseTurnOutcome {
        index: task.index,
        execution_id: task.execution_id,
        workdir: task.workdir,
        branch: task.branch,
        review_input: task.review_input,
        loc: task.loc,
        elapsed: started.elapsed(),
        tokens,
        exceeded,
        exceeded_message: token_budget.exceeded_message(),
        injections: task.injections,
        result,
        provider: match task.agent_config.harness {
            AgentHarness::Claude => Provider::Claude,
            AgentHarness::Codex => Provider::Codex,
        },
        recovered_draft,
    }
}

/// Build the single-phase prompt: the existing loop prompt for exactly one
/// loop, plus this phase's handoff contract and the upstream artifacts the
/// dependency gate guarantees exist.
pub(super) fn build_phase_prompt(
    plan: &RunPlan,
    index: usize,
    loc: &epic::LoopLocation,
    branch: &str,
) -> String {
    let phase = &plan.phases[index];
    let mut prompt = build_combined_phase_prompt(
        &[(
            phase.execution_id.clone(),
            loc.clone(),
            phase.interview.clone(),
        )],
        plan.consent.draft_pr_authorized,
        resolved_budgets(plan),
    );
    prompt.push_str(&format!(
        "\n\nThis phase runs in its own worktree on branch `{branch}`, cut from the repository's default branch. Do not merge or rebase onto another phase's branch."
    ));
    if phase.recovery_requested || phase.resume_session_id.is_some() {
        prompt.insert_str(0, "Continue from the first unfinished step in this phase. Review prior tool results when available, then inspect the current diff, commits, and artifacts. Preserve completed work and use the phase instructions below as acceptance criteria. Verify existing results before deciding whether to repeat a command. Do not reset, clean, or recreate the worktree.\n\n");
        if let Some(reason) = &phase.park_payload {
            prompt.push_str(&format!(
                "\nPrevious outcome: {}",
                reason.chars().take(4000).collect::<String>()
            ));
        }
        if let Some(notes) = &phase.recovery_notes {
            prompt.push_str(&format!("\nLast worker report (context):\n{notes}"));
        }
    }
    if let Some(topic) = phase.handoff_topic.as_deref() {
        // Only phases opted into a handoff carry an artifact contract; the
        // topic is fixed by the plan so a downstream consumer's reference
        // never changes.
        prompt.push_str(&format!(
            "\n\nThis phase must write its required contract artifact to `.loopdeck/handoff-artifacts/{topic}.md`. If the general instructions above name a different artifact topic, this configured topic wins. Use YAML frontmatter with `artifact: {topic}`, `author_role` set to the assigned role name or `planner`, `phase: {}`, `type: report`, `created` as today's date, and a one-line `summary`; then include `## Summary` and concise sections matching `docs/epics/role-based-orchestration/handoff-artifact-contract.md`. Do not choose or derive a different topic.",
            phase.execution_id
        ));
        if let Some(section) = phase.output_type.required_section() {
            let output_type = phase.output_type.as_str();
            prompt.push_str(&format!(
                "\n\nAdd `output_type: {output_type}` to this artifact's YAML frontmatter. Write the output in a nonempty `## {section}` section.",
            ));
        }
    }
    let upstream: Vec<(&str, &str)> = phase
        .depends_on
        .iter()
        .filter_map(|dependency| {
            plan.phases
                .iter()
                .find(|candidate| &candidate.execution_id == dependency)
                .and_then(|upstream| upstream.handoff_topic.as_deref())
                .map(|topic| (dependency.as_str(), topic))
        })
        .collect();
    if !upstream.is_empty() {
        prompt.push_str(
            "\n\nUpstream handoff artifacts (already published by completed phases; read them from this worktree):\n",
        );
        for (dependency, topic) in upstream {
            prompt.push_str(&format!(
                "- phase `{dependency}` → `.loopdeck/handoffs/{topic}.md`\n"
            ));
        }
        prompt.push_str(
            "Depend only on these artifacts — never on another phase's branch code. In your own artifact, cite every section and item you used in a `## Handoff citations` block per the contract.",
        );
    }
    prompt
}

/// Promote a phase into `execution.yaml`'s `current` pointer, but only when
/// no sibling owns it. `run-plan.yaml` is the authoritative per-phase record;
/// `current` is a UI-focus pointer and must never make two parallel turns
/// fight over one slot.
fn begin_phase_execution(
    root: &Path,
    execution_id: &str,
    loc: &epic::LoopLocation,
) -> Result<(), AppError> {
    let loaded = execution::load(root)?;
    if let Some(current) = loaded.state.current.as_ref() {
        if current.id != execution_id {
            return Ok(());
        }
        return Ok(());
    }
    let promoted = loaded.state.promote_loop_into_current(
        execution_id,
        &loc.title,
        LoopOrigin {
            epic: loc.epic.clone(),
            prd: loc.prd.clone(),
            phase: loc.phase.clone(),
        },
        Utc::now(),
    )?;
    execution::save(root, &promoted, loaded.state.revision)?;
    Ok(())
}

/// Terminal bookkeeping for a non-green phase. Only touches `current` when
/// this phase owns it; a parallel sibling's focus pointer is left alone.
fn end_phase_execution(root: &Path, execution_id: &str, reason: String) -> Result<(), AppError> {
    let loaded = execution::load(root)?;
    let owns_current = loaded
        .state
        .current
        .as_ref()
        .map(|current| current.id == execution_id)
        .unwrap_or(false);
    if !owns_current {
        return Ok(());
    }
    let abandoned = loaded.state.abandon_current(reason, Utc::now(), false)?;
    execution::save(root, &abandoned, loaded.state.revision)?;
    Ok(())
}

fn complete_artifact_execution(root: &Path, execution_id: &str) -> Result<(), AppError> {
    let loaded = execution::load(root)?;
    let owns_current = loaded
        .state
        .current
        .as_ref()
        .map(|current| current.id == execution_id)
        .unwrap_or(false);
    if !owns_current {
        return Ok(());
    }
    let revision = loaded.state.revision;
    let mut state = loaded.state;
    if let Some(current) = state.current.as_mut() {
        current.delivery = None;
    }
    let completed = state.complete_current(Utc::now(), None, false)?;
    execution::save(root, &completed, revision)?;
    Ok(())
}

/// Park one phase with a reason, fail its not-yet-started dependents, and
/// persist. Independent in-flight phases keep running (approved gated-start
/// answer).
fn park_phase(
    root: &Path,
    plan: &mut RunPlan,
    index: usize,
    reason: String,
) -> Result<(), AppError> {
    let execution_id = plan.phases[index].execution_id.clone();
    plan.phases[index].status = RunPhaseStatus::Parked;
    plan.phases[index].park_payload = Some(reason.clone());
    plan.environment.worktree_kept = true;
    scheduler::fail_dependents(plan, &execution_id, &reason);
    runplan::save(root, plan)?;
    end_phase_execution(root, &execution_id, reason)?;
    Ok(())
}

fn record_phase_failure(root: &Path, plan: &RunPlan, index: usize, provider: Provider) {
    let phase = &plan.phases[index];
    let outcome = match phase.status {
        RunPhaseStatus::Failed | RunPhaseStatus::Parked => TerminalOutcome::Error,
        RunPhaseStatus::Killed => TerminalOutcome::Killed,
        RunPhaseStatus::Interrupted => TerminalOutcome::Interrupted,
        _ => return,
    };
    let message = phase.park_payload.as_deref().map(|reason| {
        if reason.starts_with("__QUESTIONS__") {
            "The phase paused for a response.".into()
        } else {
            crate::provider_normalize::redact_text(reason)
        }
    });
    let event = RunEvent::new(
        plan.id.clone(),
        format!("{}:{index}:{}:phase-stop", plan.id, phase.attempt),
        Utc::now(),
        provider,
        RunEventPayload::Terminal {
            outcome,
            message_redacted: message,
        },
    );
    if let Err(error) = crate::phase_activity::log_path(root, &plan.id, index, phase.attempt)
        .and_then(|path| path.map_or(Ok(()), |path| crate::phase_activity::append(&path, &event)))
    {
        warn!("could not record phase outcome: {error}");
    }
}

pub(super) fn assess_artifact_phase(
    root: &Path,
    plan: &RunPlan,
    index: usize,
    review_input: Option<&ReviewInput>,
    report: &str,
) -> Result<Option<runplan::Review>, AppError> {
    if plan.phases[index].phase_kind.is_author() {
        checked_artifact_path(root, plan, index)?;
        return Ok(None);
    }
    let input = review_input.ok_or_else(|| AppError::RunPlan("review input is missing".into()))?;
    let (path, contents) = read_artifact(root, plan, input.source)?;
    if path != input.path || contents != input.contents {
        return Err(AppError::RunPlan(
            "the source artifact changed during review".into(),
        ));
    }
    let verdict = parse_review(report)?;
    if verdict.outcome == "approve" {
        publish_approved_artifact(root, plan, index, &contents)?;
    }
    let artifact_topic = path
        .strip_prefix(root)
        .unwrap_or(&path)
        .display()
        .to_string();
    Ok(Some(runplan::Review {
        artifact_topic,
        verdict,
    }))
}

fn apply_artifact_outcome(
    root: &Path,
    plan: &mut RunPlan,
    outcome: &PhaseTurnOutcome,
    report: &str,
) -> Result<(), AppError> {
    let index = outcome.index;
    match assess_artifact_phase(root, plan, index, outcome.review_input.as_ref(), report) {
        Ok(Some(review)) => {
            let parked = (review.verdict.outcome != "approve").then(|| {
                format!(
                    "review {}: {}",
                    review.verdict.outcome, review.verdict.rationale
                )
            });
            plan.phases[index].reviews.push(review);
            if let Some(reason) = parked {
                return park_phase(root, plan, index, reason);
            }
        }
        Ok(None) => {}
        Err(error) => return park_phase(root, plan, index, error.to_string()),
    }
    plan.phases[index].status = RunPhaseStatus::Completed;
    runplan::save(root, plan)?;
    complete_artifact_execution(root, &outcome.execution_id)
}

/// Apply one finished phase turn to the plan. Runs **only** in the scheduler
/// loop, which serializes every durable write; phase tasks themselves never
/// touch the plan.
async fn apply_phase_outcome(
    app: &AppHandle,
    state: &AppState,
    root: &Path,
    plan: &mut RunPlan,
    clock: &RunClock,
    cancel: &Arc<AtomicBool>,
    outcome: PhaseTurnOutcome,
) -> Result<(), AppError> {
    let index = outcome.index;
    let execution_id = outcome.execution_id.clone();
    plan.phases[index].wall_clock_secs = outcome.elapsed.as_secs();
    plan.phases[index].token_usage = outcome.tokens;
    plan.wall_clock_secs = clock.elapsed().as_secs();
    plan.phases[index].recovery_requested = false;

    if outcome.exceeded {
        // Per-phase budget kill: end only this phase, never the run.
        let reason = outcome.exceeded_message.clone();
        plan.phases[index].status = RunPhaseStatus::Killed;
        plan.phases[index].park_payload = Some(reason.clone());
        plan.environment.worktree_kept = true;
        scheduler::fail_dependents(plan, &execution_id, &reason);
        runplan::save(root, plan)?;
        let _ = terminate_session(state, &outcome.workdir);
        end_phase_execution(root, &execution_id, reason)?;
        events::notify_run_terminal(
            app,
            root,
            "Selasar phase killed",
            "A phase exceeded its token budget — independent phases continue",
        );
        return Ok(());
    }

    let report = match &outcome.recovered_draft {
        Some(recovery) => {
            info!(
                target: "loopdeck::run_queue",
                execution_id,
                url = %recovery.draft.url,
                "recovered verified draft after the phase watchdog expired"
            );
            Ok((
                recovery.draft.body.as_str(),
                Some((
                    recovery.draft.url.clone(),
                    recovery.rubric.clone(),
                    recovery.draft.head_ref_oid.clone(),
                )),
            ))
        }
        None => outcome.result.as_ref().map(|response| {
            if !response.session_id.is_empty() {
                plan.phases[index].session_id = Some(response.session_id.clone());
            }
            (response.result.as_str(), None)
        }),
    };
    match report {
        Ok((report, recovered_delivery)) => {
            let notes = crate::secret_scan::redact_secrets(report);
            plan.phases[index].recovery_notes = Some(notes.chars().take(6000).collect());
            let locs = [(
                execution_id.clone(),
                outcome.loc.clone(),
                plan.phases[index].interview.clone(),
            )];
            let Some(branch) = outcome.branch.as_deref() else {
                record_handoff_citations(root, plan, &locs, &outcome.injections, report);
                return apply_artifact_outcome(root, plan, &outcome, report);
            };
            let verdict = if recovered_delivery.is_some() {
                Some(RunVerdict::Pass)
            } else {
                extract_verdict(report)
            };
            if verdict == Some(RunVerdict::Pass) {
                if let Err(error) = emit_phase_artifact(root, &outcome.workdir, &plan.phases[index])
                {
                    return park_phase(
                        root,
                        plan,
                        index,
                        format!("handoff artifact emission failed: {error}"),
                    );
                }
                record_handoff_citations(root, plan, &locs, &outcome.injections, report);
            }
            if verdict == Some(RunVerdict::Pass) && plan.consent.draft_pr_authorized {
                let rubric = recovered_delivery
                    .as_ref()
                    .map(|(_, rubric, _)| rubric.clone())
                    .or_else(|| delivery::extract_rubric_result(report, Utc::now()));
                let location = epic::unique_loop_location(root, &execution_id);
                if let Some((file, _)) = location.as_ref().ok().filter(|(_, current)| {
                    recovered_delivery.is_none()
                        && (current.epic != outcome.loc.epic || current.prd != outcome.loc.prd)
                }) {
                    let prior = &outcome.loc;
                    return park_phase(
                        root,
                        plan,
                        index,
                        format!(
                            "delivery gate blocked: {execution_id} was verified for {}/{} and now resolves to {file}",
                            prior.epic, prior.prd
                        ),
                    );
                }
                let checked = epic::loop_checked(root, &execution_id);
                let blocks = delivery::evaluate_delivery_gates(
                    checked.map(|checked| !checked || recovered_delivery.is_some()),
                    git::current_branch(&outcome.workdir).as_deref() == Some(branch),
                    checked.is_some(),
                    rubric.as_ref().filter(|rubric| !rubric.criteria.is_empty()),
                );
                if recovered_delivery.is_none() && (!blocks.is_empty() || location.is_err()) {
                    if let Err(error) = location {
                        let reason = match epic::find_replacement_loop_id(root, &outcome.loc) {
                            Some(id) => format!(
                                "{error}. The matching PRD item now has ID {id}; restore {execution_id} before continuing."
                            ),
                            None => error.to_string(),
                        };
                        return park_phase(root, plan, index, reason);
                    }
                    let reason = blocks
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("; ");
                    return park_phase(
                        root,
                        plan,
                        index,
                        format!("delivery gate blocked: {reason}"),
                    );
                }
                let mut record = delivery_retry::DeliveryRetryRecord {
                    execution_ids: vec![execution_id.clone()],
                    branch: branch.to_owned(),
                    worktree: outcome.workdir,
                    stage: delivery_retry::DeliveryStage::ReadyToCommit,
                    reason: "verified changes are pending delivery".into(),
                    rubric,
                    pr_title: outcome.loc.title,
                    recorded_at: Utc::now(),
                    checkpoint: None,
                    prd_file: location.ok().map(|(file, _)| format!("docs/epics/{file}")),
                    budget_summary: Some(format!(
                        "{} tokens total · {}s phase wall-clock cap · {}s total-run wall-clock cap",
                        resolved_phase_token_cap(plan),
                        resolved_phase_timeout(plan).as_secs(),
                        resolved_run_timeout(plan).as_secs(),
                    )),
                };
                let delivery_root = root.to_owned();
                let run_id = plan.id.clone();
                let time_left = clock.remaining(resolved_run_timeout(plan));
                let started = Instant::now();
                let cancel = Arc::clone(cancel);
                let delivery = tokio::task::spawn_blocking(move || {
                    if let Some((url, _, commit)) = recovered_delivery {
                        record.stage = delivery_retry::DeliveryStage::Finalizing;
                        record.checkpoint = Some(delivery_retry::DeliveryCheckpoint {
                            run_id,
                            head: commit.clone(),
                            tree: String::new(),
                            base: String::new(),
                            commit: Some(commit),
                            pr_url: Some(url.clone()),
                        });
                        delivery_retry::save(&delivery_root, &record)
                            .map_err(|error| error.to_string())?;
                        return Ok((record, url));
                    }
                    delivery_retry::checkpoint(&delivery_root, &mut record, &run_id)
                        .map_err(|error| error.to_string())?;
                    let url = delivery_retry::publish(&delivery_root, &mut record, || {
                        cancel.load(Ordering::SeqCst) || started.elapsed() >= time_left
                    })?;
                    Ok::<_, String>((record, url))
                })
                .await
                .map_err(|error| AppError::RunPlan(format!("delivery task failed: {error}")))?;
                match delivery {
                    Ok((record, url)) => {
                        if let Err(error) = delivery_retry::finish(root, &record, &url, Some(plan))
                        {
                            return park_phase(
                                root,
                                plan,
                                index,
                                format!("draft PR: {url}\nBookkeeping pending: {error}"),
                            );
                        }
                        return Ok(());
                    }
                    Err(reason) => return park_phase(root, plan, index, reason),
                }
            }

            let reason = match verdict {
                Some(RunVerdict::Pass) => "green verification passed, but queue-time consent for an unattended draft PR is required".to_string(),
                Some(RunVerdict::Warn) => "verify verdict: WARN".to_string(),
                Some(RunVerdict::Block) => "verify verdict: BLOCK".to_string(),
                _ => "no verify verdict found in the turn's final response".to_string(),
            };
            park_phase(root, plan, index, reason)
        }
        Err(AppError::RunSessionUnavailable) => {
            plan.phases[index].session_id = None;
            plan.phases[index].resume_session_id = None;
            let _ = terminate_session(state, &outcome.workdir);
            park_phase(
                root,
                plan,
                index,
                AppError::RunSessionUnavailable.to_string(),
            )
        }
        Err(AppError::TurnParked {
            detail,
            parked_questions_json,
        }) => {
            // Store the structured question payload when available, so the
            // morning report can reconstruct AskUserQuestionCard components.
            let payload = match parked_questions_json {
                Some(ref json) => format!("__QUESTIONS__{json}__END__ {detail}"),
                None => detail.clone(),
            };
            park_phase(root, plan, index, payload)
        }
        Err(error) => {
            let message = error.to_string();
            let killed_by_budget = message.contains("wall-clock budget exceeded")
                || message.contains("token budget exceeded");
            let status = if killed_by_budget {
                RunPhaseStatus::Killed
            } else {
                RunPhaseStatus::Failed
            };
            plan.phases[index].status = status;
            plan.phases[index].park_payload = Some(message.clone());
            plan.environment.worktree_kept = true;
            // A non-green phase fails its dependents; independent in-flight
            // phases continue (approved gated-start answer).
            scheduler::fail_dependents(plan, &execution_id, &message);
            runplan::save(root, plan)?;
            if message.contains("token budget exceeded") {
                let _ = terminate_session(state, &outcome.workdir);
            }
            end_phase_execution(root, &execution_id, message.clone())?;
            if killed_by_budget {
                events::notify_run_terminal(
                    app,
                    root,
                    "Selasar phase killed",
                    "A phase hit its budget — independent phases continue",
                );
            }
            Ok(())
        }
    }
}

/// Mark every unfinished phase terminal with one reason. Used by the run-level
/// cancel and total-wall-clock paths, which stop the whole run by design.
fn stop_unfinished_phases(plan: &mut RunPlan, reason: &str) {
    for phase in &mut plan.phases {
        if scheduler::is_active(phase.status) {
            phase.status = RunPhaseStatus::Killed;
            phase.park_payload = Some(reason.to_string());
        }
    }
}

/// The run executor. One turn per run-plan phase, with phases whose
/// `depends_on` edges are satisfied running concurrently in separate
/// worktrees up to `RunPlan::max_concurrency`.
pub(super) async fn execute_run(
    app: &AppHandle,
    state: &AppState,
    root: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<(), AppError> {
    let Some(mut plan) = runplan::load(root)? else {
        return Ok(());
    };
    let _keep_awake = KeepAwake::acquire();
    let clock = RunClock::new(Duration::from_secs(plan.wall_clock_secs));
    if plan.phases.iter().any(|phase| phase.phase_kind.is_code()) {
        ignore_managed_runs_dir(root);
    }
    // A cycle would leave every member Waiting forever; reject before any
    // worktree or provider process exists.
    scheduler::validate_dependency_graph(&plan.phases)?;
    // Legacy plans start all-Queued; compute the initial gate now. Then
    // release any phase whose upstream already completed in a prior attempt.
    scheduler::mark_waiting(&mut plan);
    scheduler::reconcile_gates(&mut plan);
    runplan::save(root, &plan)?;

    let mut tasks: tokio::task::JoinSet<PhaseTurnOutcome> = tokio::task::JoinSet::new();
    let mut running: HashMap<tokio::task::Id, (usize, PathBuf)> = HashMap::new();
    let (session_started, mut session_updates) = tokio::sync::mpsc::unbounded_channel();

    loop {
        plan.wall_clock_secs = clock.elapsed().as_secs();

        if cancel.load(Ordering::SeqCst) {
            for (_, worktree) in running.values() {
                let _ = terminate_session(state, worktree);
                let _ = fire_interrupt(state, worktree);
            }
            stop_unfinished_phases(&mut plan, "run cancelled");
            plan.environment.worktree_kept = true;
            runplan::save(root, &plan)?;
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
            // Aborting a task after it inserted its session leaves the child
            // in the cache map; evict again so no orphan process survives.
            for (_, worktree) in running.values() {
                let _ = terminate_session(state, worktree);
            }
            events::notify_run_terminal(app, root, "Selasar run killed", "Run was cancelled");
            return Ok(());
        }

        if clock.remaining(resolved_run_timeout(&plan)).is_zero() {
            for (_, worktree) in running.values() {
                let _ = terminate_session(state, worktree);
            }
            stop_unfinished_phases(&mut plan, "total run wall-clock budget exceeded");
            plan.environment.worktree_kept = true;
            runplan::save(root, &plan)?;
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

        let (released, failed) = scheduler::reconcile_gates(&mut plan);
        if released + failed > 0 {
            runplan::save(root, &plan)?;
        }

        // Recompute readiness after each preparation: a failure can park a
        // previously eligible phase or leave another independent phase ready.
        // Older plans can share one retained worktree across several phases.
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
            let started = session_started.clone();
            match prepare_phase(app, state, root, &mut plan, index, &clock, move |id| {
                let _ = started.send((index, id));
            }) {
                Ok(task) => {
                    let workdir = task.workdir.clone();
                    let app_handle = app.clone();
                    let run_root = root.to_path_buf();
                    let cancel_flag = Arc::clone(cancel);
                    let phase = &mut plan.phases[index];
                    phase.session_id.clone_from(&task.resume_session_id);
                    phase.status = RunPhaseStatus::Running;
                    phase.allow_fresh_recovery = false;
                    phase.attempt = phase.attempt.saturating_add(1);
                    if phase.recovery_requested && phase.recovery_notes.is_none() {
                        phase.recovery_notes = phase
                            .park_payload
                            .as_deref()
                            .map(crate::provider_normalize::redact_text);
                    }
                    phase.park_payload = None;
                    runplan::save(root, &plan)?;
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
                    plan.phases[index].status = status;
                    plan.phases[index].park_payload = Some(reason.clone());
                    plan.environment.worktree_kept = true;
                    scheduler::fail_dependents(&mut plan, &execution_id, &reason);
                    runplan::save(root, &plan)?;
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
            // Active phases but nothing runnable and nothing in flight: the
            // gate can never open (for example every upstream was parked
            // before the gate ran). Fail them instead of spinning.
            let stalled: Vec<String> = plan
                .phases
                .iter()
                .filter(|phase| scheduler::is_active(phase.status))
                .map(|phase| phase.execution_id.clone())
                .collect();
            for phase in &mut plan.phases {
                if scheduler::is_active(phase.status) {
                    phase.status = RunPhaseStatus::Failed;
                    phase.park_payload = Some(format!(
                        "scheduler stalled: no runnable phase (dependency gate blocked: {})",
                        stalled.join(", ")
                    ));
                }
            }
            plan.environment.worktree_kept = true;
            runplan::save(root, &plan)?;
            break;
        }

        // Wait for one phase to finish, but wake periodically so cancel and
        // the total-run cap stay responsive while long turns run.
        tokio::select! {
            biased;
            Some((index, id)) = session_updates.recv() => {
                let phase = &mut plan.phases[index];
                if phase.status == RunPhaseStatus::Running && phase.session_id.as_ref() != Some(&id) {
                    phase.session_id = Some(id);
                    runplan::save(root, &plan)?;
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
                            // Bookkeeping failure is fatal for the run, but
                            // sibling turns must not be left orphaned.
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
                            let _ = terminate_session(state, &worktree);
                            let reason = format!("phase task failed unexpectedly: {join_error}");
                            plan.phases[index].status = RunPhaseStatus::Failed;
                            plan.phases[index].park_payload = Some(reason.clone());
                            let execution_id = plan.phases[index].execution_id.clone();
                            scheduler::fail_dependents(&mut plan, &execution_id, &reason);
                            plan.environment.worktree_kept = true;
                            runplan::save(root, &plan)?;
                            end_phase_execution(root, &execution_id, reason)?;
                        }
                    }
                    None => {}
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
    }

    // A `Waiting` phase left after the loop has no run left to satisfy it:
    // park it so it is visible in the morning report rather than waiting
    // forever unattended (`prd-agent-handoff` Phase 2).
    run_executor::park_waiting_at_run_end(&mut plan, "run ended with an unmet handoff dependency")?;
    plan.wall_clock_secs = clock.elapsed().as_secs();
    finalize_worktree(&mut plan);
    runplan::save(root, &plan)?;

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

/// Why a phase could not be prepared. A missing roster entry is recoverable
/// (park, user fixes the roster and retries); every other preparation error
/// is a hard failure for that phase only.
enum PhasePrepareError {
    Failed(String),
    Parked(String),
}

fn review_source(plan: &RunPlan, phase: &runplan::RunPhase) -> Result<usize, AppError> {
    phase
        .review_phase_id
        .as_deref()
        .and_then(|id| {
            plan.phases
                .iter()
                .position(|source| source.execution_id == id)
        })
        .ok_or_else(|| {
            AppError::RunPlan(format!("review source missing for {}", phase.execution_id))
        })
}

pub(super) fn append_approved_artifacts(
    root: &Path,
    plan: &RunPlan,
    index: usize,
    prompt: &mut String,
) -> Result<(), AppError> {
    for (gate_index, gate) in plan.phases.iter().enumerate().filter(|(_, phase)| {
        phase.phase_kind == runplan::RunPhaseKind::ReviewGate
            && plan.phases[index].depends_on.contains(&phase.execution_id)
    }) {
        if !gate
            .reviews
            .last()
            .is_some_and(|review| review.verdict.outcome == "approve")
        {
            return Err(AppError::RunPlan(format!(
                "review gate {} has no approval",
                gate.execution_id
            )));
        }
        let path = checked_approved_artifact_path(root, plan, gate_index)?;
        prompt.push_str(&format!(
            "\n\nRead the approved artifact from review gate `{}` at `{}`.",
            gate.execution_id,
            path.display()
        ));
    }
    Ok(())
}

/// Prepare the phase's provider directory, input artifacts and prompt.
fn prepare_phase(
    app: &AppHandle,
    state: &AppState,
    root: &Path,
    plan: &mut RunPlan,
    index: usize,
    clock: &RunClock,
    on_session_started: impl Fn(String) + Send + Sync + 'static,
) -> Result<PhaseTask, PhasePrepareError> {
    let execution_id = plan.phases[index].execution_id.clone();
    if plan.phases[index].recovery_requested {
        let pending = delivery_retry::load_all(root)
            .map_err(|error| PhasePrepareError::Failed(error.to_string()))?;
        if pending.iter().any(|record| {
            record.execution_ids.contains(&execution_id)
                && record
                    .checkpoint
                    .as_ref()
                    .is_some_and(|checkpoint| checkpoint.run_id == plan.id)
                && delivery_retry::awaiting_delivery(record)
        }) {
            return Err(PhasePrepareError::Parked(
                "Verified work is waiting for delivery. Use Retry delivery in the Delivery report."
                    .into(),
            ));
        }
    }
    let Some(loc) = epic::find_loop_by_id(root, &execution_id) else {
        return Err(PhasePrepareError::Failed(format!(
            "queued phase \"{execution_id}\" no longer exists in docs/epics/"
        )));
    };

    let agent_config = match plan.phases[index].assigned_agent_id.as_deref() {
        Some(agent_id) => resolve_agent_config_by_id(state, agent_id).map_err(|error| {
            PhasePrepareError::Parked(format!(
                "assigned agent \"{agent_id}\" is not on the roster: {error}"
            ))
        })?,
        None => resolve_agent_config(state)
            .map_err(|error| PhasePrepareError::Failed(error.to_string()))?,
    };

    let phase = &plan.phases[index];
    if phase.recovery_requested || phase.resume_session_id.is_some() {
        let recovery = saved_recovery(root, plan, index)
            .map_err(|error| PhasePrepareError::Parked(error.to_string()))?;
        match recovery {
            PhaseRecovery::Missing => {
                return Err(PhasePrepareError::Parked(if phase.phase_kind.is_code() {
                    "The phase’s saved worktree is missing.".into()
                } else {
                    "The phase’s saved artifact directory is missing.".into()
                }));
            }
            PhaseRecovery::WrongBranch => {
                return Err(PhasePrepareError::Parked(
                    "The phase’s saved worktree is on a different branch.".into(),
                ));
            }
            PhaseRecovery::SavedFiles if !phase.allow_fresh_recovery => {
                return Err(PhasePrepareError::Parked(
                    "The previous agent session cannot be resumed. Review the phase before continuing from saved files.".into(),
                ));
            }
            PhaseRecovery::Start | PhaseRecovery::Resume | PhaseRecovery::SavedFiles => {}
        }
    }
    let kind = plan.phases[index].phase_kind;
    let (workdir, branch, review_input, mut prompt) = if kind.is_code() {
        let (worktree, branch, _created) =
            ensure_phase_worktree(root, plan, index).map_err(|error| match error {
                AppError::Conflict(reason) => PhasePrepareError::Parked(reason),
                other => PhasePrepareError::Failed(other.to_string()),
            })?;
        plan.phases[index].worktree_path = Some(worktree.clone());
        plan.phases[index].worktree_branch = Some(branch.clone());
        if let Err(error) = handoff::seed_worktree_store(root, &worktree) {
            warn!(
                "could not seed upstream handoff artifacts into {}: {error}",
                worktree.display()
            );
        }
        let prompt = build_phase_prompt(plan, index, &loc, &branch);
        (worktree, Some(branch), None, prompt)
    } else {
        let directory = create_phase_artifact_dir(root, plan, index)
            .map_err(|error| PhasePrepareError::Failed(error.to_string()))?;
        let review = if kind == runplan::RunPhaseKind::ReviewGate {
            let source = review_source(plan, &plan.phases[index])
                .map_err(|error| PhasePrepareError::Failed(error.to_string()))?;
            let source_id = &plan.phases[source].execution_id;
            let source_loc = epic::find_loop_by_id(root, source_id).ok_or_else(|| {
                PhasePrepareError::Parked(format!(
                    "review source phase {source_id:?} is missing from docs/epics/"
                ))
            })?;
            let (path, contents) = read_artifact(root, plan, source)
                .map_err(|error| PhasePrepareError::Parked(error.to_string()))?;
            Some((
                ReviewInput {
                    source,
                    path,
                    contents,
                },
                source_loc,
            ))
        } else {
            None
        };
        let prompt = run_executor::build_artifact_phase_prompt(
            plan,
            index,
            &loc,
            &directory,
            review
                .as_ref()
                .map(|(input, location)| (input.path.as_path(), location)),
            resolved_budgets(plan),
        );
        (directory, None, review.map(|(input, _)| input), prompt)
    };
    let injections = handoff_injections(
        root,
        plan,
        &[(
            execution_id.clone(),
            loc.clone(),
            plan.phases[index].interview.clone(),
        )],
    )
    .map_err(|error| {
        PhasePrepareError::Parked(format!("handoff artifact injection failed: {error}"))
    })?;
    if kind.is_code()
        && (plan.phases[index].recovery_requested || plan.phases[index].resume_session_id.is_some())
    {
        for (label, args) in [
            (
                "Retained worktree changes",
                vec!["status", "--short", "--untracked-files=all"],
            ),
            (
                "Recent commits on this branch",
                vec!["log", "-5", "--format=%h %s"],
            ),
        ] {
            let text = git::checked(&workdir, &args).map_err(PhasePrepareError::Parked)?;
            if !text.trim().is_empty() {
                let text = crate::secret_scan::redact_secrets(&text);
                prompt.push_str(&format!(
                    "\n{label}:\n{}",
                    text.chars().take(4000).collect::<String>()
                ));
            }
        }
    }
    if !kind.is_code() {
        if let Some(notes) = &plan.phases[index].recovery_notes {
            prompt.push_str(&format!("\nLast worker report (context):\n{notes}"));
        }
    }
    if let Some(artifacts) = injections.get(&execution_id) {
        if !kind.is_code() {
            prompt.push_str(&format!(
                "\n\nRead handoff paths relative to the project root `{}`. Cite paths as shown below.",
                root.display()
            ));
        }
        prompt.push_str(&handoff::render_injection(&execution_id, artifacts));
    }
    append_approved_artifacts(root, plan, index, &mut prompt)
        .map_err(|error| PhasePrepareError::Parked(error.to_string()))?;
    let phase = &mut plan.phases[index];
    let resume_session_id = phase.resume_session_id.take().or_else(|| {
        if phase.recovery_requested {
            phase.session_id.clone()
        } else {
            None
        }
    });
    begin_phase_execution(root, &execution_id, &loc)
        .map_err(|error| PhasePrepareError::Failed(error.to_string()))?;

    let channel = events::legacy_run_channel(
        app.clone(),
        root.to_string_lossy().into_owned(),
        execution_id.clone(),
    );
    let run_events = Some(RunEventChannel::new(
        plan.id.clone(),
        events::normalized_run_channel(
            app.clone(),
            root.to_string_lossy().into_owned(),
            execution_id.clone(),
            workdir.to_string_lossy().into_owned(),
            crate::phase_activity::log_path(root, &plan.id, index, phase.attempt.saturating_add(1))
                .unwrap_or_else(|error| {
                    warn!("could not locate phase activity: {error}");
                    None
                }),
            on_session_started,
        ),
    ));

    Ok(PhaseTask {
        index,
        execution_id,
        workdir,
        branch,
        review_input,
        title: loc.title.clone(),
        loc,
        prompt,
        agent_config,
        channel,
        run_events,
        draft_pr_authorized: plan.consent.draft_pr_authorized,
        token_cap: resolved_phase_token_cap(plan),
        phase_timeout: resolved_phase_timeout(plan),
        run_timeout: clock.remaining(resolved_run_timeout(plan)),
        resume_session_id,
        injections,
    })
}

pub(super) fn finalize_worktree(plan: &mut RunPlan) {
    plan.environment.worktree_kept = true;
}
