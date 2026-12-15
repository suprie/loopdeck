use crate::agents::{AgentResponse, ClaudeEvent, TokenBudget};
use crate::config::AgentConfig;
use crate::conversation::Attachment;
use crate::error::AppError;
use crate::harness::HarnessAdapter;
use crate::permission::PermissionPolicy;
use crate::provider_normalize::{RunEventChannel, RunEventSink};
use std::path::Path;
use tauri::ipc::Channel;
use tokio::io::BufReader;
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::task::JoinHandle;

mod control_requests;
mod parking;
mod process;
mod stream;
#[cfg(test)]
mod tests;

pub use parking::{
    InterruptSlot, ParkSlots, PendingPermission, PendingPlan, PendingQuestion, PermissionSlot,
    PlanSlot, QuestionAnswer, QuestionAnswers, QuestionSlot,
};

/// The tool name Claude uses when it wants to ask the user a clarifying
/// question. We intercept this *before* the auto-permission policy so the
/// question can be surfaced to the human instead of auto-allowed with empty
/// answers.
pub(crate) const ASK_USER_QUESTION_TOOL: &str = "AskUserQuestion";

/// The tool name Claude uses to leave `plan` permission mode once it has
/// finished planning. Intercepted with the same precedence as
/// `ASK_USER_QUESTION_TOOL` — before the destructive floor / manual-approval /
/// auto-policy arms — since it's neither a mutating tool call nor a floor
/// candidate, just a request for the human to review the plan.
pub(crate) const EXIT_PLAN_MODE_TOOL: &str = "ExitPlanMode";

/// A long-lived `claude --input-format stream-json` process.
///
/// Unlike `agents::call_agents` (which spawns a fresh process per prompt and
/// relies on `--resume`), a `ClaudeSession` spawns once and keeps stdin open.
/// Conversation context lives inside the process itself, so follow-up turns
/// are just another line written to stdin — no `--resume`, no respawn.
pub struct ClaudeSession {
    // `Option` so `Drop` can `take()` the child and hand ownership to a
    // fire-and-forget `spawn_blocking` reap task — it must not touch `self`
    // (which is being torn down) or block the dropping thread.
    child: Option<Child>,
    // `Option` so `Drop` can close stdin explicitly before reaping the child;
    // also doubles as a "still usable" flag.
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    // Background task that drains claude's stderr so a verbose child can't
    // fill its OS pipe buffer and deadlock. `Option` so `Drop` can abort it.
    // Ends naturally on stderr EOF when the child exits.
    stderr_drain: Option<JoinHandle<()>>,
    // The permission policy consulted for each `control_request`. Pure logic
    // (see `permission.rs`) — the decision is written back to stdin as a
    // `control_response` and surfaced via `ClaudeEvent::PermissionRequest`.
    policy: PermissionPolicy,
    // Whether we last **confirmed** the live process is running in `plan`
    // permission mode (via a `set_permission_mode` control_request — see
    // `ensure_permission_mode`). Tracked here, not just inferred from the
    // per-call `plan_mode` flag, so a turn that leaves plan mode without ever
    // approving `ExitPlanMode` (Stop, error, or the model just answering
    // directly) is still defensively reset to `default` on the next send.
    //
    // `None` means "unknown, not merely unchanged" — set whenever a mode
    // switch is attempted but its outcome couldn't be confirmed (the write
    // failed, or the CLI's `control_response` never arrived / errored). The
    // write may still have reached and been applied by the CLI even though
    // we couldn't observe that; treating it as "still whatever it was
    // before" would let a later call take the `Some(x) == plan_mode`
    // shortcut against state that no longer matches reality, sending the
    // user's message under the wrong permission mode without even trying to
    // fix it. `None` forces the next call to always re-send and revalidate,
    // regardless of which mode it requests.
    plan_mode_active: Option<bool>,
    /// Optional provider-neutral dual-emit target, attached by the command
    /// layer for the duration of a run. When absent, the legacy `ClaudeEvent`
    /// channel behaves exactly as before.
    run_event_channel: Option<RunEventChannel>,
    /// Per-turn sink; created from `run_event_channel` at the start of a
    /// streaming send and cleared on every exit path.
    run_events: Option<RunEventSink>,
}

impl ClaudeSession {
    /// Attach the separate normalized `RunEvent` stream. The legacy
    /// `Channel<ClaudeEvent>` is untouched — this is the additive half of the
    /// dual-emit.
    pub fn attach_run_events(&mut self, channel: RunEventChannel) {
        self.run_event_channel = Some(channel);
    }
}

impl HarnessAdapter for ClaudeSession {
    fn spawn(
        cwd: &Path,
        config: &AgentConfig,
        resume_session_id: Option<&str>,
        policy: PermissionPolicy,
    ) -> Result<Self, AppError> {
        Self::spawn(&cwd.to_path_buf(), config, resume_session_id, policy)
    }

    fn is_usable(&mut self) -> bool {
        // Claude owns no explicit wedge marker: an existing cached process is
        // reused just as it was before the adapter extraction.
        true
    }

    async fn send_message(
        &mut self,
        text: &str,
        attachments: &[Attachment],
        slots: &ParkSlots<'_>,
        interrupt_slot: &InterruptSlot,
    ) -> Result<AgentResponse, AppError> {
        Self::send_message(self, text, attachments, slots, interrupt_slot).await
    }

    async fn send_message_streaming(
        &mut self,
        text: &str,
        attachments: &[Attachment],
        channel: &Channel<ClaudeEvent>,
        slots: &ParkSlots<'_>,
        interrupt_slot: &InterruptSlot,
        plan_mode: bool,
        token_budget: Option<&TokenBudget>,
    ) -> Result<AgentResponse, AppError> {
        Self::send_message_streaming(
            self,
            text,
            attachments,
            channel,
            slots,
            interrupt_slot,
            plan_mode,
            token_budget,
        )
        .await
    }
}
