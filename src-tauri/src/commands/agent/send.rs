use crate::agents::{AgentResponse, ClaudeEvent, TokenBudget};
use crate::claude_session::ParkSlots;
use crate::commands::state::{
    interrupt_slot, permission_slot, plan_slot, question_slot, with_session, AppState,
};
use crate::conversation::{self, Attachment, ConversationTurn};
use crate::error::AppError;
use crate::harness::HarnessSession;
use crate::provider_event::Provider;
use crate::provider_normalize::{retrying_event, RunEventChannel};
use crate::retry::{self, MAX_ATTEMPTS};
use std::path::Path;
use tauri::ipc::Channel;
use tracing::{info, warn};

pub(super) async fn send_with_retry(
    session: &mut HarnessSession,
    prompt: &str,
    attachments: &[Attachment],
    slots: &ParkSlots<'_>,
    interrupt_slot: &crate::claude_session::InterruptSlot,
) -> Result<AgentResponse, AppError> {
    let mut attempt: u32 = 0;
    let mut elapsed_ms: u64 = 0;
    loop {
        let response = session
            .send_message(prompt, attachments, slots, interrupt_slot)
            .await?;

        if !(response.is_error && retry::is_overloaded(&response.result)) {
            return Ok(response);
        }

        match retry::next_backoff(attempt, elapsed_ms) {
            Some(delay) => {
                warn!(
                    attempt = attempt + 1,
                    max_attempts = MAX_ATTEMPTS,
                    delay_ms = delay,
                    elapsed_ms,
                    "provider overloaded; retrying in {} ms: {}",
                    delay,
                    response.result.trim(),
                );
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                elapsed_ms = elapsed_ms.saturating_add(delay);
                attempt += 1;
            }
            None => {
                warn!(
                    max_attempts = MAX_ATTEMPTS,
                    elapsed_ms,
                    "provider overloaded; exhausted retries ({} attempts, ~{}ms backoff), surfacing error: {}",
                    attempt + 1,
                    elapsed_ms,
                    response.result.trim(),
                );
                return Ok(response);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn send_streaming_with_retry(
    session: &mut HarnessSession,
    prompt: &str,
    attachments: &[Attachment],
    channel: &Channel<ClaudeEvent>,
    slots: &ParkSlots<'_>,
    interrupt_slot: &crate::claude_session::InterruptSlot,
    run_events: Option<&RunEventChannel>,
    plan_mode: bool,
    token_budget: Option<&TokenBudget>,
) -> Result<AgentResponse, AppError> {
    let mut attempt: u32 = 0;
    let mut elapsed_ms: u64 = 0;
    loop {
        let response = session
            .send_message_streaming(
                prompt,
                attachments,
                channel,
                slots,
                interrupt_slot,
                plan_mode,
                token_budget,
            )
            .await?;

        if !(response.is_error && retry::is_overloaded(&response.result)) {
            return Ok(response);
        }

        match retry::next_backoff(attempt, elapsed_ms) {
            Some(delay) => {
                warn!(
                    attempt = attempt + 1,
                    max_attempts = MAX_ATTEMPTS,
                    delay_ms = delay,
                    elapsed_ms,
                    "provider overloaded [streaming]; retrying in {} ms: {}",
                    delay,
                    response.result.trim(),
                );
                let _ = channel.send(ClaudeEvent::Retrying {
                    attempt: attempt + 2,
                    max_attempts: MAX_ATTEMPTS,
                    backoff_ms: delay,
                    error: response.result.clone(),
                });
                if let Some(run_events) = run_events {
                    let provider = match session.harness() {
                        crate::config::AgentHarness::Claude => Provider::Claude,
                        crate::config::AgentHarness::Codex => Provider::Codex,
                    };
                    let _ = run_events.channel.send(retrying_event(
                        &run_events.run_id,
                        provider,
                        attempt + 2,
                        MAX_ATTEMPTS,
                        &response.result,
                    ));
                }
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                elapsed_ms = elapsed_ms.saturating_add(delay);
                attempt += 1;
            }
            None => {
                warn!(
                    max_attempts = MAX_ATTEMPTS,
                    elapsed_ms,
                    "provider overloaded [streaming]; exhausted retries ({} attempts, ~{}ms backoff), surfacing error: {}",
                    attempt + 1,
                    elapsed_ms,
                    response.result.trim(),
                );
                return Ok(response);
            }
        }
    }
}

pub(crate) fn mark_turn_terminal(path: &Path, error: &AppError) {
    let turn = ConversationTurn::terminal_error(error);
    match conversation::append_terminal_if_orphan(path, &turn) {
        Ok(true) => info!(
            "marked terminal turn in transcript ({}): {}",
            turn.interrupt_kind.as_deref().unwrap_or("ended"),
            path.display()
        ),
        Ok(false) => {}
        Err(e) => warn!(
            "failed to reconcile terminal turn for {}: {e}",
            path.display()
        ),
    }
}

pub(super) async fn send_and_record(
    state: &AppState,
    path: &Path,
    prompt: &str,
    attachments: &[Attachment],
) -> Result<AgentResponse, AppError> {
    let session_arc = with_session(state, path).await?;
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

    if let Err(e) = conversation::append_turn(
        path,
        &ConversationTurn::user(prompt).with_attachments(attachments.to_vec()),
    ) {
        tracing::warn!("failed to append user turn to transcript: {e}");
    }

    let response = match send_with_retry(&mut session, prompt, attachments, &slots, &islot).await {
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

pub(super) async fn send_and_record_streaming(
    state: &AppState,
    path: &Path,
    prompt: &str,
    attachments: &[Attachment],
    channel: &Channel<ClaudeEvent>,
    run_events: Option<RunEventChannel>,
    plan_mode: bool,
) -> Result<(), AppError> {
    let session_arc = with_session(state, path).await?;
    let mut session = session_arc.lock().await;
    if let Some(events) = run_events.clone() {
        session.attach_run_events(events);
    }
    let qslot = question_slot(state, path)?;
    let pslot = permission_slot(state, path)?;
    let plnslot = plan_slot(state, path)?;
    let islot = interrupt_slot(state, path)?;
    let slots = ParkSlots {
        question: &qslot,
        permission: &pslot,
        plan: &plnslot,
    };

    if let Err(e) = conversation::append_turn(
        path,
        &ConversationTurn::user(prompt).with_attachments(attachments.to_vec()),
    ) {
        tracing::warn!("failed to append user turn to transcript: {e}");
    }

    let response = match send_streaming_with_retry(
        &mut session,
        prompt,
        attachments,
        channel,
        &slots,
        &islot,
        run_events.as_ref(),
        plan_mode,
        None,
    )
    .await
    {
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

    Ok(())
}
