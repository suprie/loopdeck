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

// ── Transient-error retry wrappers ─────────────────────────────────────────
//
// The `claude` CLI surfaces a gateway `529 overloaded` (or similar transient
// failure) as a normal `Ok(AgentResponse { is_error: true, result: "API Error:
// 529 ..." })` — it doesn't crash. These wrappers re-send the same prompt with
// exponential backoff until the turn succeeds, the error turns out to be
// non-transient (auth, bad request), or `retry::MAX_ATTEMPTS` is exhausted.
// Non-transient errors are returned immediately (retrying won't help) and left
// for the caller's `is_error` check to convert into an `Err`.
//
// Transcript recording stays OUT of these wrappers: the pipeline helpers record
// the user turn once before and the (final) assistant turn once after, so a
// retried turn appears as a single exchange, not N.

/// Send a prompt with retry on transient gateway overload.
///
/// Wraps [`HarnessSession::send_message`]: loops until a non-retryable outcome
/// (success, non-overload error, or exhausted retries) and returns the final
/// `AgentResponse`. The response may still carry `is_error: true` if every
/// attempt overloaded or the failure was non-transient — the caller decides
/// whether to propagate that as an `Err`.
pub(super) async fn send_with_retry(
    session: &mut HarnessSession,
    prompt: &str,
    attachments: &[Attachment],
    slots: &ParkSlots<'_>,
    interrupt_slot: &crate::claude_session::InterruptSlot,
) -> Result<AgentResponse, AppError> {
    // `attempt` is the 0-based index of the attempt that just ran. `elapsed_ms`
    // accumulates backoff sleeps so `retry::next_backoff` can enforce both the
    // count bound (MAX_ATTEMPTS) and the wall-clock budget
    // (BACKOFF_TOTAL_BUDGET_MS) in one place.
    let mut attempt: u32 = 0;
    let mut elapsed_ms: u64 = 0;
    loop {
        let response = session
            .send_message(prompt, attachments, slots, interrupt_slot)
            .await?;

        // Done unless this is a retryable transient overload.
        if !(response.is_error && retry::is_overloaded(&response.result)) {
            return Ok(response);
        }

        // Overloaded — back off and retry if attempts + budget remain.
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

/// Streaming send with retry on transient gateway overload.
///
/// Wraps [`HarnessSession::send_message_streaming`]. Between a failed attempt
/// and its retry, emits a [`ClaudeEvent::Retrying`] so the UI can show
/// "Retrying 2/4 in 4s…" — otherwise the frontend would see a terminal
/// `Result{is_error:true}` followed, silently, by a second `Result`. The final
/// `Result` event (success or terminal failure) remains authoritative.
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
                // `attempt` is the 0-based index of the attempt that just
                // failed, so the upcoming retry is the 1-based `attempt + 2`.
                let _ = channel.send(ClaudeEvent::Retrying {
                    attempt: attempt + 2,
                    max_attempts: MAX_ATTEMPTS,
                    backoff_ms: delay,
                    error: response.result.clone(),
                });
                // Dual-emit the transient retry signal. It is not a durable
                // terminal; each attempt is its own segment and the final
                // terminal stays authoritative.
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

// ── Interruption recovery ──────────────────────────────────────────────────
//
// Each send pipeline records the user turn *before* sending (crash-safety),
// then the assistant turn *after*. A send that returns `Err` — a transport
// failure, child exit, or spawn failure before any `result` event — skips the
// assistant-turn recording, orphaning the user turn. (An `Ok(response)` with
// `is_error: true`, e.g. auth failure or exhausted 529 retries, is NOT an
// orphan: the assistant turn is recorded from it before the error propagates.)
// Reconciling the orphan to a persisted `interrupted` marker keeps the
// transcript truthful instead of leaving a hanging unanswered prompt.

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

    // 1. Record the user turn first (crash-safety: intent survives).
    if let Err(e) = conversation::append_turn(
        path,
        &ConversationTurn::user(prompt).with_attachments(attachments.to_vec()),
    ) {
        tracing::warn!("failed to append user turn to transcript: {e}");
    }

    // 2. Send + receive (with retry on transient 529 overload). The `Err` arm
    //    here is a transport/child/spawn failure *before* any result event —
    //    distinct from an `Ok(is_error)` outcome (auth failure, exhausted 529
    //    retries), which records a real assistant turn at step 3 and so is not
    //    an orphan. The `Err` path skips that recording, leaving the user turn
    //    from step 1 dangling; reconcile it to a truthful `interrupted` state
    //    before re-propagating so the transcript never hangs unanswered.
    let response = match send_with_retry(&mut session, prompt, attachments, &slots, &islot).await {
        Ok(r) => r,
        Err(e) => {
            mark_turn_terminal(path, &e);
            return Err(e);
        }
    };

    // 3. Record the assistant turn (best-effort). Done BEFORE the error check
    //    below so a failed turn (e.g. "Not logged in") still lands in the
    //    transcript — the user sees the error bubble AND its session_id is
    //    captured for a potential resume after they fix auth. Includes the
    //    model's thinking chain and tool calls so the transcript records how
    //    the answer was reached, not just the final summary.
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

    // 4. Propagate claude-level errors as a real Err. claude doesn't crash on
    //    auth/config failures — it completes the stream with `is_error: true`
    //    and a human-readable `result` (e.g. "Not logged in · Please run
    //    /login"). Converting that to an AppError here makes the failure
    //    un-ignorable at the IPC boundary: every caller surfaces it instead of
    //    silently treating the turn as a success.
    if response.is_error {
        return Err(AppError::Agent(response.result.clone().trim().to_string()));
    }

    Ok(response)
}

/// Streaming variant of `send_and_record`.
///
/// Records the user turn, sends via `send_message_streaming` (which emits
/// per-block `ClaudeEvent`s on the channel as they arrive), then records the
/// assistant turn from the returned `AgentResponse`. The channel carries the
/// terminal `ClaudeEvent::Result` so the frontend gets the full aggregated
/// response inline — the return value here is just for transcript recording.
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

    // 1. Record the user turn first (crash-safety: intent survives).
    if let Err(e) = conversation::append_turn(
        path,
        &ConversationTurn::user(prompt).with_attachments(attachments.to_vec()),
    ) {
        tracing::warn!("failed to append user turn to transcript: {e}");
    }

    // 2. Send + stream (with retry on transient 529 overload). See the
    //    non-streaming pipelines for the interruption-recovery rationale: a
    //    transport/child failure (`Err`) orphans the user turn from step 1, so
    //    we reconcile it to `interrupted` before re-propagating the error.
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

    // 3. Record the assistant turn (best-effort). Includes thinking + tool
    //    calls so the persisted transcript captures the full reasoning trail,
    //    not just the final summary text.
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
