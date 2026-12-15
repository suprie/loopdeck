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
use crate::runplan::{InterviewStatus, RunPhase, RunPhaseStatus, RunPlan};
use crate::transition::{transition_decision, transition_phase, DecisionStatus};
use crate::{epic, runplan};
use tauri::ipc::Channel;
use tauri::State;
use tracing::info;

pub(super) fn resolve_interview(
    from: InterviewStatus,
    to: InterviewStatus,
) -> Result<InterviewStatus, AppError> {
    let decision_status = |status| match status {
        InterviewStatus::Pending => DecisionStatus::Pending,
        InterviewStatus::Answered => DecisionStatus::Answered,
        InterviewStatus::Skipped => DecisionStatus::Cancelled,
    };
    transition_decision(decision_status(from), decision_status(to))?;
    Ok(to)
}

fn resolve_queued_interview(
    phase: &RunPhase,
    to: InterviewStatus,
) -> Result<InterviewStatus, AppError> {
    let interview_status = resolve_interview(phase.interview_status, to)?;
    if phase.status != RunPhaseStatus::Queued {
        return Err(AppError::RunPlan(format!(
            "phase \"{}\" no longer needs a pre-flight interview",
            phase.execution_id
        )));
    }
    Ok(interview_status)
}

#[tauri::command]
pub async fn run_phase_interview(
    path: String,
    execution_id: String,
    state: State<'_, AppState>,
) -> Result<RunPlan, AppError> {
    let root = resolve_root(&state, &path)?;

    let plan = runplan::load(&root)?
        .ok_or_else(|| AppError::RunPlan("no run plan is queued for this project".into()))?;
    let phase = plan
        .phases
        .iter()
        .find(|p| p.execution_id == execution_id)
        .ok_or_else(|| {
            AppError::RunPlan(format!("phase \"{execution_id}\" is not in the run plan"))
        })?;
    resolve_queued_interview(phase, InterviewStatus::Answered)?;
    let assigned_agent_id = phase.assigned_agent_id.as_deref();
    let plan_id = plan.id.clone();

    let loc = epic::find_loop_by_id(&root, &execution_id).ok_or_else(|| {
        AppError::RunPlan(format!(
            "queued phase \"{execution_id}\" no longer exists in docs/epics/"
        ))
    })?;

    let prompt = match resolve_agent_config(&state)?.harness {
        AgentHarness::Claude => build_interview_prompt(&execution_id, &loc),
        AgentHarness::Codex => build_codex_interview_prompt(&execution_id, &loc),
    };
    let channel: Channel<ClaudeEvent> = Channel::new(|_| Ok(()));
    let agent_config = match assigned_agent_id {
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

    let _handles = state
        .runs
        .run_handles
        .lock()
        .map_err(|_| AppError::LockError)?;
    let mut plan = runplan::load(&root)?
        .filter(|plan| plan.id == plan_id)
        .ok_or_else(|| AppError::RunPlan("run plan changed during interview".into()))?;
    let phase = plan
        .phases
        .iter_mut()
        .find(|phase| phase.execution_id == execution_id)
        .ok_or_else(|| {
            AppError::RunPlan(format!(
                "phase \"{execution_id}\" was removed from the run plan during its interview"
            ))
        })?;
    let interview_status = resolve_queued_interview(phase, InterviewStatus::Answered)?;
    let unavailable_questions = unavailable_codex_questions(&answers);
    if !unavailable_questions.is_empty() {
        let payload = preflight_question_payload(&unavailable_questions)?;
        phase.status = transition_phase(phase.status, RunPhaseStatus::Parked)?;
        phase.park_payload = Some(payload);
        runplan::save(&root, &plan)?;
        return Ok(plan);
    }
    phase.interview = answers;
    phase.interview_status = interview_status;
    runplan::save(&root, &plan)?;

    info!(
        "interview answered for phase \"{execution_id}\" in {}",
        root.display()
    );
    Ok(plan)
}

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
    let plan_id = plan.id.clone();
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
        resolve_queued_interview(phase, InterviewStatus::Answered)?;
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

    let _handles = state
        .runs
        .run_handles
        .lock()
        .map_err(|_| AppError::LockError)?;
    let mut plan = runplan::load(&root)?
        .filter(|plan| plan.id == plan_id)
        .ok_or_else(|| AppError::RunPlan("run plan changed during interview".into()))?;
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
        let interview_status = resolve_queued_interview(phase, InterviewStatus::Answered)?;
        let answers = answers_by_phase
            .get(&execution_id)
            .cloned()
            .unwrap_or_default();
        let unavailable_questions = unavailable_codex_questions(&answers);
        if unavailable_questions.is_empty() {
            phase.interview = answers;
            phase.interview_status = interview_status;
        } else {
            phase.status = transition_phase(phase.status, RunPhaseStatus::Parked)?;
            phase.park_payload = Some(preflight_question_payload(&unavailable_questions)?);
        }
    }
    runplan::save(&root, &plan)?;
    Ok(plan)
}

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

#[tauri::command]
pub async fn skip_phase_interview(
    path: String,
    execution_id: String,
    state: State<'_, AppState>,
) -> Result<RunPlan, AppError> {
    let root = resolve_root(&state, &path)?;

    let _handles = state
        .runs
        .run_handles
        .lock()
        .map_err(|_| AppError::LockError)?;
    let mut plan = runplan::load(&root)?
        .ok_or_else(|| AppError::RunPlan("no run plan is queued for this project".into()))?;
    let phase = plan
        .phases
        .iter_mut()
        .find(|phase| phase.execution_id == execution_id)
        .ok_or_else(|| {
            AppError::RunPlan(format!("phase \"{execution_id}\" is not in the run plan"))
        })?;

    phase.interview_status = resolve_queued_interview(phase, InterviewStatus::Skipped)?;
    runplan::save(&root, &plan)?;

    info!(
        "interview skipped for phase \"{execution_id}\" in {}",
        root.display()
    );
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_second_resolution_of_preflight_interview() {
        for resolution in [InterviewStatus::Answered, InterviewStatus::Skipped] {
            let resolved = resolve_interview(InterviewStatus::Pending, resolution).unwrap();
            assert_eq!(resolved, resolution);
            for second in [InterviewStatus::Answered, InterviewStatus::Skipped] {
                assert!(matches!(
                    resolve_interview(resolved, second),
                    Err(AppError::InvalidTransition { entity, .. }) if entity == "decision"
                ));
            }
        }
    }
}
