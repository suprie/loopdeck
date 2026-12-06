//! Start or resume harness sessions and record their turns.

use super::{mark_turn_terminal, send_streaming_with_retry, send_with_retry, truncate_prompt};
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

/// Archive the transcript and replace the idle session with a fresh harness.
/// The caller acquires the returned session's turn lock before sending.
pub(crate) async fn spawn_fresh(
    state: &AppState,
    path: &Path,
    policy_root: &Path,
    force_autonomous: bool,
) -> Result<Arc<tokio::sync::Mutex<HarnessSession>>, AppError> {
    // ── Phase 1: try_lock the existing arc to prove it's idle. ──
    // Scoped so the map's std Mutex guard is dropped before we await anything.
    {
        let map_guard = state
            .claude_sessions
            .lock()
            .map_err(|_| AppError::LockError)?;
        if let Some(arc) = map_guard.get(path) {
            // Try to acquire the per-project turn lock non-blockingly. Holding
            // the std Mutex here is fine — try_lock is synchronous, no .await.
            if arc.try_lock().is_err() {
                return Err(AppError::Agent(
                    "agent is busy — wait for the current turn to finish before starting a new conversation".into(),
                ));
            }
            // try_lock succeeded ⇒ idle. The guard drops here; we proceed to
            // replace the session below.
        }
    }

    // ── Phase 2: drop the old arc from the map (reaps the child via Drop). ──
    let dropped = state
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

    // ── Phase 3: archive the transcript (rotate active.jsonl aside). ──
    // Surfaced as a real error: the user asked for a fresh conversation and
    // didn't get one.
    // A run may execute in an isolated worktree while its user-visible
    // transcript belongs to the registered project. Archive the latter so
    // the Agent surface can show the unattended turn instead of hiding it in
    // the worktree's private `.loopdeck` directory.
    conversation::archive_conversation(policy_root)?;

    let agent_config = resolve_agent_config(state)?;
    spawn_fresh_with_config(state, path, policy_root, &agent_config, force_autonomous)
}

/// The fresh-session primitive with an already resolved profile. Multi-agent
/// runs resolve every roster entry before worktrees are spawned, then use this
/// function so a later settings edit cannot change an in-flight sub-run.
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

/// Resume-aware counterpart of [`spawn_fresh_with_config`]. Restart
/// reconciliation (`parallel-scheduling/restart-reconcile`) passes the saved
/// provider session id so an auto-resumed phase keeps its model context in a
/// surviving worktree. `None` preserves the fresh-session behavior every
/// other caller relies on.
pub(crate) fn spawn_fresh_with_config_resume(
    state: &AppState,
    path: &Path,
    policy_root: &Path,
    agent_config: &crate::config::AgentConfig,
    force_autonomous: bool,
    resume_session_id: Option<&str>,
) -> Result<Arc<tokio::sync::Mutex<HarnessSession>>, AppError> {
    // The caller has already performed the busy check / archive steps when it
    // is the normal `spawn_fresh` path. Multi-agent worktrees are unique, so
    // their maps cannot collide with an existing session.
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

/// Fresh-start send pipeline used by `agent_start_loop`. Mirrors
/// `send_and_record` but spawns a brand-new session (no `--resume`) and rejects
/// when busy instead of queueing. See `spawn_fresh` for the lifecycle.
///
/// `pub(crate)` so the `prd-run-queue` executor (`commands::run_queue`) can
/// drive one orchestrated turn per queued phase through the same
/// retry/transcript/park-slot pipeline a human-initiated "Start Loop" uses —
/// an unattended phase run and a manual one are the same primitive, run
/// without a human clicking the button each time.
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

    // 1. Record the user turn first (crash-safety: intent survives).
    //    Marked `user_loop` — this prompt was auto-built from
    //    `.loopdeck/loops.md` by `build_next_loop_prompt`, not typed by the
    //    human. The UI renders these as compact system rows instead of
    //    user chat bubbles so they don't drown out real messages.
    if let Err(e) = conversation::append_turn(path, &ConversationTurn::user_loop(prompt, title)) {
        tracing::warn!("failed to append user turn to transcript: {e}");
    }

    tracing::info!(
        "sending loop prompt ({} chars) to claude: {:?}",
        prompt.len(),
        truncate_prompt(prompt),
    );

    // 2. Send + receive (with retry on transient 529 overload). The `Err` arm
    //    here is a transport/child/spawn failure *before* any result event —
    //    distinct from an `Ok(is_error)` outcome (auth failure, exhausted 529
    //    retries), which records a real assistant turn at step 3 and so is not
    //    an orphan. The `Err` path skips that recording, leaving the user turn
    //    from step 1 dangling; reconcile it to a truthful `interrupted` state
    //    before re-propagating so the transcript never hangs unanswered.
    //
    //    No attachments: this is the auto-built loop prompt, which is text by
    //    construction (there is no composer in the loop path to attach from).
    let response = match send_with_retry(&mut session, prompt, &[], &slots, &islot).await {
        Ok(r) => r,
        Err(e) => {
            mark_turn_terminal(path, &e);
            return Err(e);
        }
    };

    // 3. Record the assistant turn (best-effort, includes thinking + tool calls).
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

    // 4. Propagate claude-level errors (is_error: true) as a real Err so every
    //    caller surfaces them instead of silently treating the turn as success.
    if response.is_error {
        return Err(AppError::Agent(response.result.clone().trim().to_string()));
    }

    Ok(response)
}

/// Streaming variant of `start_fresh_and_record`, used by
/// `agent_start_loop_streaming`. Same fresh-start + reject-when-busy semantics.
/// `pub(crate)` (rather than private) because `commands::run_queue`'s
/// executor reuses this pipeline too (Phase 4) — a streaming send is what
/// lets a mid-run `AskUserQuestion`/permission/plan card actually park
/// instead of being auto-denied like the non-streaming `send_message` path
/// does when it has no channel to surface a card on.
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
    /// Additive normalized stream for this turn; `None` keeps dual-emit off.
    pub(crate) run_events: Option<RunEventChannel>,
}

/// Streaming fresh turn whose process/transcript live in `path`, but whose
/// project-facing state (permission tier, pending-card slots, and interrupts)
/// belongs to the registered project `policy_root`. Unattended runs use this
/// to execute inside an isolated worktree without silently falling back from
/// the configured policy or hiding parked cards under an unregistered path.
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

/// Profile-pinned counterpart of [`start_fresh_and_record_streaming_in_root`].
/// `agent_config` is intentionally owned by the caller's run snapshot; it is
/// never re-read from global settings after a multi-agent loop has begun.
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
    // The key used for cached sessions and interactive control slots. Legacy
    // worktree callers retain `policy_root`; multi-agent workers pass their
    // own linked worktree so sibling controls can never collide.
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

/// Resume-aware counterpart of
/// [`start_fresh_and_record_streaming_in_root_with_config`]. The run-queue
/// executor passes a phase's saved session id only when restart
/// reconciliation classified it auto-resumable; every other caller goes
/// through the wrapper above with `None`.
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

    // 1. Record the user turn first (crash-safety: intent survives).
    //    Marked `user_loop` (see `start_fresh_and_record` for rationale).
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

    // 2. Send + stream (with retry on transient 529 overload). See the
    //    non-streaming pipelines for the interruption-recovery rationale: a
    //    transport/child failure (`Err`) orphans the user turn from step 1, so
    //    we reconcile it to `interrupted` before re-propagating the error.
    // Most fresh loop turns are autonomous. Pre-flight interviews are the
    // exception and deliberately use interactive Plan mode.
    // No attachments — the loop prompt is text by construction (see the
    // non-streaming fresh-start path).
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

    // 3. Record the assistant turn (best-effort, includes thinking + tool calls).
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

    // 4. Propagate claude-level errors as a real Err, mirroring `send_and_record`
    //    (its step 4). claude completes the stream with `is_error: true` on
    //    API/auth failures (e.g. a 429 rate limit) instead of crashing; passing
    //    Ok through would let headless callers (multi-agent workers, night runs)
    //    persist the run as done despite the failure.
    if response.is_error {
        return Err(AppError::Agent(response.result.clone().trim().to_string()));
    }

    Ok(response)
}
