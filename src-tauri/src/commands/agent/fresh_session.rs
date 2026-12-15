use super::send::{mark_turn_terminal, send_streaming_with_retry, send_with_retry};
use super::truncate_prompt;
use crate::agents::{AgentResponse, ClaudeEvent, TokenBudget};
use crate::claude_session::ParkSlots;
use crate::commands::state::{
    interrupt_slot, permission_slot, plan_slot, question_slot, resolve_agent_config,
    resolve_permission_policy, AppState,
};
use crate::conversation;
use crate::conversation::ConversationTurn;
use crate::error::AppError;
use crate::harness::HarnessSession;
use crate::permission::{PermissionMode, PermissionPolicy};
use crate::provider_normalize::RunEventChannel;
use std::path::Path;
use std::sync::Arc;
use tauri::ipc::Channel;
use tracing::debug;

pub(crate) async fn spawn_fresh(
    state: &AppState,
    path: &Path,
    policy_root: &Path,
    force_autonomous: bool,
) -> Result<Arc<tokio::sync::Mutex<HarnessSession>>, AppError> {
    {
        let map_guard = state
            .sessions
            .claude_sessions
            .lock()
            .map_err(|_| AppError::LockError)?;
        if let Some(arc) = map_guard.get(path) {
            if arc.try_lock().is_err() {
                return Err(AppError::Agent(
                    "agent is busy — wait for the current turn to finish before starting a new conversation".into(),
                ));
            }
        }
    }

    let dropped = state
        .sessions
        .claude_sessions
        .lock()
        .map_err(|_| AppError::LockError)?
        .remove(path);
    if dropped.is_some() {
        debug!(
            "dropped live claude session for fresh start: {}",
            path.display()
        );
    }

    conversation::archive_conversation(policy_root)?;

    let agent_config = resolve_agent_config(state)?;
    spawn_fresh_with_config(state, path, policy_root, &agent_config, force_autonomous)
}

pub(crate) fn spawn_fresh_with_config(
    state: &AppState,
    path: &Path,
    policy_root: &Path,
    agent_config: &crate::config::AgentConfig,
    force_autonomous: bool,
) -> Result<Arc<tokio::sync::Mutex<HarnessSession>>, AppError> {
    spawn_fresh_with_config_resume(
        state,
        path,
        policy_root,
        agent_config,
        force_autonomous,
        None,
    )
}

pub(crate) fn spawn_fresh_with_config_resume(
    state: &AppState,
    path: &Path,
    policy_root: &Path,
    agent_config: &crate::config::AgentConfig,
    force_autonomous: bool,
    resume_session_id: Option<&str>,
) -> Result<Arc<tokio::sync::Mutex<HarnessSession>>, AppError> {
    let policy = if force_autonomous {
        PermissionPolicy::with_mode(PermissionMode::Autonomous)
    } else {
        resolve_permission_policy(state, policy_root)
    };

    if let Some(id) = resume_session_id {
        let codex = matches!(agent_config.harness, crate::config::AgentHarness::Codex);
        if id.starts_with("codex:") != codex {
            return Err(AppError::RunSessionUnavailable);
        }
    }
    let mut session = match HarnessSession::spawn(path, agent_config, resume_session_id, policy) {
        Ok(session) => session,
        Err(error) if resume_session_id.is_some() && native_resume_unavailable(&error) => {
            return Err(AppError::RunSessionUnavailable);
        }
        Err(error) => return Err(error),
    };
    if let HarnessSession::Codex(session) = &mut session {
        session.require_native_resume = resume_session_id.is_some();
    }
    let arc = Arc::new(tokio::sync::Mutex::new(session));
    state
        .sessions
        .claude_sessions
        .lock()
        .map_err(|_| AppError::LockError)?
        .insert(path.to_path_buf(), Arc::clone(&arc));

    Ok(arc)
}

fn native_resume_unavailable(error: &AppError) -> bool {
    let message = error.to_string().to_ascii_lowercase();
    [
        "session not found",
        "no conversation found",
        "invalid session",
        "no conversation found with session id",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

pub(crate) async fn start_fresh_and_record(
    state: &AppState,
    path: &Path,
    prompt: &str,
    title: Option<String>,
) -> Result<AgentResponse, AppError> {
    let session_arc = spawn_fresh(state, path, path, false).await?;
    let mut session = session_arc.lock().await;
    let qslot = question_slot(state, path)?;
    let pslot = permission_slot(state, path)?;
    let plnslot = plan_slot(state, path)?;
    let islot = interrupt_slot(state, path)?;
    let slots = ParkSlots {
        question: &qslot,
        permission: &pslot,
        plan: &plnslot,
    };

    if let Err(e) = conversation::append_turn(path, &ConversationTurn::user_loop(prompt, title)) {
        tracing::warn!("failed to append user turn to transcript: {e}");
    }

    tracing::info!(
        "sending loop prompt ({} chars) to claude: {:?}",
        prompt.len(),
        truncate_prompt(prompt),
    );

    let response = match send_with_retry(&mut session, prompt, &[], &slots, &islot).await {
        Ok(r) => r,
        Err(e) => {
            mark_turn_terminal(path, &e);
            return Err(e);
        }
    };

    let assistant_turn = ConversationTurn::assistant(
        response.result.clone(),
        response.session_id.clone(),
        response.is_error,
        response.usage.clone(),
        response.duration_ms,
        response.thinking.clone(),
        response.tool_calls.clone(),
        response.blocks.clone(),
        response.tasks.clone(),
    );
    if let Err(e) = conversation::append_turn(path, &assistant_turn) {
        tracing::warn!("failed to append assistant turn to transcript: {e}");
    }

    if response.is_error {
        return Err(AppError::Agent(response.result.clone().trim().to_string()));
    }

    Ok(response)
}

pub(crate) async fn start_fresh_and_record_streaming(
    state: &AppState,
    path: &Path,
    prompt: &str,
    title: Option<String>,
    channel: &Channel<ClaudeEvent>,
    run_events: Option<RunEventChannel>,
) -> Result<AgentResponse, AppError> {
    start_fresh_and_record_streaming_in_root(
        state,
        path,
        path,
        prompt,
        title,
        channel,
        StreamingRunOptions {
            run_events,
            ..StreamingRunOptions::default()
        },
    )
    .await
}

#[derive(Default)]
pub(crate) struct StreamingRunOptions<'a> {
    pub(crate) token_budget: Option<&'a TokenBudget>,
    pub(crate) force_autonomous: bool,
    pub(crate) plan_mode: bool,
    pub(crate) run_events: Option<RunEventChannel>,
}

pub(crate) async fn start_fresh_and_record_streaming_in_root(
    state: &AppState,
    path: &Path,
    policy_root: &Path,
    prompt: &str,
    title: Option<String>,
    channel: &Channel<ClaudeEvent>,
    options: StreamingRunOptions<'_>,
) -> Result<AgentResponse, AppError> {
    start_fresh_and_record_streaming_in_root_with_config(
        state,
        path,
        policy_root,
        prompt,
        title,
        channel,
        options.token_budget,
        options.run_events,
        None,
        None,
        options.force_autonomous,
        options.plan_mode,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn start_fresh_and_record_streaming_in_root_with_config(
    state: &AppState,
    path: &Path,
    policy_root: &Path,
    prompt: &str,
    title: Option<String>,
    channel: &Channel<ClaudeEvent>,
    token_budget: Option<&TokenBudget>,
    run_events: Option<RunEventChannel>,
    agent_config: Option<&crate::config::AgentConfig>,
    control_key: Option<&Path>,
    force_autonomous: bool,
    plan_mode: bool,
) -> Result<AgentResponse, AppError> {
    start_fresh_and_record_streaming_in_root_with_config_resume(
        state,
        path,
        policy_root,
        prompt,
        title,
        channel,
        token_budget,
        run_events,
        agent_config,
        control_key,
        force_autonomous,
        plan_mode,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn start_fresh_and_record_streaming_in_root_with_config_resume(
    state: &AppState,
    path: &Path,
    policy_root: &Path,
    prompt: &str,
    title: Option<String>,
    channel: &Channel<ClaudeEvent>,
    token_budget: Option<&TokenBudget>,
    run_events: Option<RunEventChannel>,
    agent_config: Option<&crate::config::AgentConfig>,
    control_key: Option<&Path>,
    force_autonomous: bool,
    plan_mode: bool,
    resume_session_id: Option<&str>,
) -> Result<AgentResponse, AppError> {
    let session_arc = match agent_config {
        Some(config) => spawn_fresh_with_config_resume(
            state,
            path,
            policy_root,
            config,
            force_autonomous,
            resume_session_id,
        )?,
        None => spawn_fresh(state, path, policy_root, force_autonomous).await?,
    };
    let mut session = session_arc.lock().await;
    if let Some(events) = run_events.clone() {
        session.attach_run_events(events);
    }
    let control_key = control_key.unwrap_or(policy_root);
    let qslot = question_slot(state, control_key)?;
    let pslot = permission_slot(state, control_key)?;
    let plnslot = plan_slot(state, control_key)?;
    let islot = interrupt_slot(state, control_key)?;
    let slots = ParkSlots {
        question: &qslot,
        permission: &pslot,
        plan: &plnslot,
    };

    if let Err(e) =
        conversation::append_turn(policy_root, &ConversationTurn::user_loop(prompt, title))
    {
        tracing::warn!("failed to append user turn to transcript: {e}");
    }

    tracing::info!(
        "sending loop prompt ({} chars) to claude [streaming]: {:?}",
        prompt.len(),
        truncate_prompt(prompt),
    );

    let outcome = send_streaming_with_retry(
        &mut session,
        prompt,
        &[],
        channel,
        &slots,
        &islot,
        run_events.as_ref(),
        plan_mode,
        token_budget,
    )
    .await;
    drop(session);
    if let Ok(response) = &outcome {
        if resume_session_id.is_some()
            && response.is_error
            && response.tool_calls.is_empty()
            && native_resume_unavailable(&AppError::Agent(response.result.clone()))
        {
            mark_turn_terminal(policy_root, &AppError::RunSessionUnavailable);
            return Err(AppError::RunSessionUnavailable);
        }
    }
    let response = match outcome {
        Ok(r) => r,
        Err(e) => {
            mark_turn_terminal(policy_root, &e);
            return Err(e);
        }
    };

    let assistant_turn = ConversationTurn::assistant(
        response.result.clone(),
        response.session_id.clone(),
        response.is_error,
        response.usage.clone(),
        response.duration_ms,
        response.thinking.clone(),
        response.tool_calls.clone(),
        response.blocks.clone(),
        response.tasks.clone(),
    );
    if let Err(e) = conversation::append_turn(policy_root, &assistant_turn) {
        tracing::warn!("failed to append assistant turn to transcript: {e}");
    }

    if response.is_error {
        return Err(AppError::Agent(response.result.clone().trim().to_string()));
    }

    Ok(response)
}
