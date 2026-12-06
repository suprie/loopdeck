//! Run pre-flight interviews and save answers to the run plan.

use crate::agents::{AskUserQuestionSpec, ClaudeEvent};
use crate::commands::agent::start_fresh_and_record_streaming_in_root_with_config;
use crate::commands::state::{
    resolve_agent_config, resolve_agent_config_by_id, resolve_root, AppState,
};
use crate::config::AgentHarness;
use crate::error::AppError;
use crate::run_executor::{
    build_batch_interview_prompt, build_codex_batch_interview_prompt, build_codex_interview_prompt,
    build_interview_prompt, extract_batch_interview_answers, extract_interview_answers,
};
use crate::runplan::{InterviewStatus, RunPhaseStatus, RunPlan};
use crate::{epic, runplan};
use tauri::ipc::Channel;
use tauri::State;
use tracing::info;

/// Run a pre-flight interview and pin the answers to the phase.
/// The streaming channel lets the shared pending-question UI surface the
/// provider's requests while this command waits for the turn to finish.
/// A finished interview can have zero answers. A phase awaiting retry can
/// also be interviewed.
#[tauri::command]
pub async fn run_phase_interview(
    path: String,
    execution_id: String,
    state: State<'_, AppState>,
) -> Result<RunPlan, AppError> {
    let root = resolve_root(&state, &path)?;

    let plan = runplan::load(&root)?
        .ok_or_else(|| AppError::RunPlan("no run plan is queued for this project".into()))?;
    let assigned_agent_id = plan
        .phases
        .iter()
        .find(|p| p.execution_id == execution_id)
        .ok_or_else(|| {
            AppError::RunPlan(format!("phase \"{execution_id}\" is not in the run plan"))
        })?
        // The interview runs with the phase's staffed agent (Phase 4), so
        // pinned answers come from the role that will act on them.
        .assigned_agent_id
        .clone();

    let loc = epic::find_loop_by_id(&root, &execution_id).ok_or_else(|| {
        AppError::RunPlan(format!(
            "queued phase \"{execution_id}\" no longer exists in docs/epics/"
        ))
    })?;

    let prompt = match resolve_agent_config(&state)?.harness {
        AgentHarness::Claude => build_interview_prompt(&execution_id, &loc),
        AgentHarness::Codex => build_codex_interview_prompt(&execution_id, &loc),
    };
    // No-op sink: nothing here needs to narrate turn events to a UI channel —
    // only the channel's *presence* matters, so a parked user question is
    // answerable instead of auto-denied (see this fn's doc comment).
    let channel: Channel<ClaudeEvent> = Channel::new(|_| Ok(()));
    let agent_config = match assigned_agent_id.as_deref() {
        Some(agent_id) => resolve_agent_config_by_id(&state, agent_id)?,
        None => resolve_agent_config(&state)?,
    };
    let response = start_fresh_and_record_streaming_in_root_with_config(
        &state,
        &root,
        &root,
        &prompt,
        Some(loc.title.clone()),
        &channel,
        None,
        None,
        Some(&agent_config),
        None,
        false,
        false,
    )
    .await?;
    let answers = extract_interview_answers(&response.result);

    // Reload rather than reuse the plan loaded before the (possibly long)
    // interview turn — `cancel_run`/the executor could have touched other
    // phases meanwhile; only this phase's fields are ours to set.
    let _handles = state.run_handles.lock().map_err(|_| AppError::LockError)?;
    let mut plan = runplan::load(&root)?
        .ok_or_else(|| AppError::RunPlan("run plan disappeared during interview".into()))?;
    let idx = plan
        .phases
        .iter()
        .position(|p| p.execution_id == execution_id)
        .ok_or_else(|| {
            AppError::RunPlan(format!(
                "phase \"{execution_id}\" was removed from the run plan during its interview"
            ))
        })?;
    let unavailable_questions = unavailable_codex_questions(&answers);
    if !unavailable_questions.is_empty() {
        let payload = preflight_question_payload(&unavailable_questions)?;
        let phase = &mut plan.phases[idx];
        phase.status = RunPhaseStatus::Parked;
        phase.park_payload = Some(payload);
        runplan::save(&root, &plan)?;
        return Ok(plan);
    }
    plan.phases[idx].interview = answers;
    plan.phases[idx].interview_status = InterviewStatus::Answered;
    runplan::save(&root, &plan)?;

    info!(
        "interview answered for phase \"{execution_id}\" in {}",
        root.display()
    );
    Ok(plan)
}

/// Run one shared pre-flight interview for several queued phases. The agent
/// receives every selected phase's context in one turn and asks all necessary
/// questions through the single pending-question slot, avoiding one tap per
/// phase while preserving phase-specific pinned answers.
#[tauri::command]
pub async fn run_batch_phase_interviews(
    path: String,
    execution_ids: Vec<String>,
    state: State<'_, AppState>,
) -> Result<RunPlan, AppError> {
    if execution_ids.is_empty() {
        return Err(AppError::RunPlan(
            "choose at least one phase to interview".into(),
        ));
    }

    let root = resolve_root(&state, &path)?;
    let plan = runplan::load(&root)?
        .ok_or_else(|| AppError::RunPlan("no run plan is queued for this project".into()))?;
    // Preserve picker order in the shared context; a duplicate ID must not
    // cause an extra phase heading or a second state mutation.
    let mut ids = Vec::with_capacity(execution_ids.len());
    for execution_id in execution_ids {
        if !ids.contains(&execution_id) {
            ids.push(execution_id);
        }
    }
    let mut phases = Vec::with_capacity(ids.len());
    for execution_id in &ids {
        let phase = plan
            .phases
            .iter()
            .find(|phase| phase.execution_id == *execution_id)
            .ok_or_else(|| {
                AppError::RunPlan(format!("phase \"{execution_id}\" is not in the run plan"))
            })?;
        if phase.status != RunPhaseStatus::Queued
            || phase.interview_status != InterviewStatus::Pending
        {
            return Err(AppError::RunPlan(format!(
                "phase \"{execution_id}\" no longer needs a pre-flight interview"
            )));
        }
        let loc = epic::find_loop_by_id(&root, execution_id).ok_or_else(|| {
            AppError::RunPlan(format!(
                "queued phase \"{execution_id}\" no longer exists in docs/epics/"
            ))
        })?;
        phases.push((execution_id.clone(), loc));
    }

    let prompt = match resolve_agent_config(&state)?.harness {
        AgentHarness::Claude => build_batch_interview_prompt(&phases),
        AgentHarness::Codex => build_codex_batch_interview_prompt(&phases),
    };
    let channel: Channel<ClaudeEvent> = Channel::new(|_| Ok(()));
    // One shared turn, so one agent: the lead phase's staffing (Phase 4).
    // Mixed-assignment batches keep the first phase's role; the per-phase
    // interviews remain available for role-specific questioning.
    let lead_agent_id = plan
        .phases
        .iter()
        .find(|phase| phase.execution_id == ids[0])
        .and_then(|phase| phase.assigned_agent_id.clone());
    let agent_config = match lead_agent_id.as_deref() {
        Some(agent_id) => resolve_agent_config_by_id(&state, agent_id)?,
        None => resolve_agent_config(&state)?,
    };
    let response = start_fresh_and_record_streaming_in_root_with_config(
        &state,
        &root,
        &root,
        &prompt,
        Some(format!("Pre-flight interview ({} phases)", phases.len())),
        &channel,
        None,
        None,
        Some(&agent_config),
        None,
        false,
        false,
    )
    .await?;
    let answers_by_phase = extract_batch_interview_answers(&response.result);

    let _handles = state.run_handles.lock().map_err(|_| AppError::LockError)?;
    let mut plan = runplan::load(&root)?
        .ok_or_else(|| AppError::RunPlan("run plan disappeared during interview".into()))?;
    for execution_id in ids {
        let phase = plan
            .phases
            .iter_mut()
            .find(|phase| phase.execution_id == execution_id)
            .ok_or_else(|| {
                AppError::RunPlan(format!(
                    "phase \"{execution_id}\" was removed from the run plan during its interview"
                ))
            })?;
        let answers = answers_by_phase
            .get(&execution_id)
            .cloned()
            .unwrap_or_default();
        let unavailable_questions = unavailable_codex_questions(&answers);
        if unavailable_questions.is_empty() {
            phase.interview = answers;
            phase.interview_status = InterviewStatus::Answered;
        } else {
            phase.status = RunPhaseStatus::Parked;
            phase.park_payload = Some(preflight_question_payload(&unavailable_questions)?);
        }
    }
    runplan::save(&root, &plan)?;
    Ok(plan)
}

/// A Codex model may report that its native input request is unavailable in
/// the current collaboration mode. That is not an answer: preserve the
/// question as a standard parked card, where the user can answer it and
/// requeue the phase without losing the pre-flight decision.
pub(super) fn unavailable_codex_questions(
    answers: &[crate::runplan::PinnedAnswer],
) -> Vec<AskUserQuestionSpec> {
    answers
        .iter()
        .filter(|answer| {
            let text = answer.answer.to_ascii_lowercase();
            text.contains("native input request unavailable")
                || text.contains("askuserquestion unavailable")
        })
        .map(|answer| AskUserQuestionSpec {
            question: answer.question.clone(),
            header: "Pre-flight question".into(),
            // The card's built-in Other field accepts the user's free-text
            // response when Codex could not supply selectable options.
            options: Vec::new(),
            multi_select: false,
        })
        .collect()
}

pub(super) fn preflight_question_payload(
    questions: &[AskUserQuestionSpec],
) -> Result<String, AppError> {
    let encoded = serde_json::to_string(questions).map_err(|error| {
        AppError::RunPlan(format!("failed to encode pre-flight question: {error}"))
    })?;
    Ok(format!(
        "__QUESTIONS__{encoded}__END__ Codex needs your pre-flight answer before this phase can run."
    ))
}

/// Explicitly skip a queued phase's pre-flight interview — no session is
/// run, `interview` is left as-is (typically empty), `interview_status`
/// becomes `Skipped`. Lets the user unblock `queue_run` for a phase they've
/// judged unambiguous without opening a turn for it.
#[tauri::command]
pub async fn skip_phase_interview(
    path: String,
    execution_id: String,
    state: State<'_, AppState>,
) -> Result<RunPlan, AppError> {
    let root = resolve_root(&state, &path)?;

    let _handles = state.run_handles.lock().map_err(|_| AppError::LockError)?;
    let mut plan = runplan::load(&root)?
        .ok_or_else(|| AppError::RunPlan("no run plan is queued for this project".into()))?;
    let idx = plan
        .phases
        .iter()
        .position(|p| p.execution_id == execution_id)
        .ok_or_else(|| {
            AppError::RunPlan(format!("phase \"{execution_id}\" is not in the run plan"))
        })?;

    plan.phases[idx].interview_status = InterviewStatus::Skipped;
    runplan::save(&root, &plan)?;

    info!(
        "interview skipped for phase \"{execution_id}\" in {}",
        root.display()
    );
    Ok(plan)
}
