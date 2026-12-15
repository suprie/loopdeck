//! Persistent Codex app-server adapter.
//!
//! The app-server protocol is newline-delimited JSON-RPC over stdio. One
//! process owns one Selasar project thread; turns reuse that thread, while a
//! persisted `codex:<thread-id>` resumes it after an app restart.

use crate::agents::{AgentResponse, ClaudeEvent, TokenBudget};
use crate::claude_session::{InterruptSlot, ParkSlots};
use crate::config::AgentConfig;
use crate::conversation::Attachment;
use crate::error::AppError;
use crate::harness::HarnessAdapter;
use crate::permission::PermissionPolicy;
use crate::provider_normalize::{RunEventChannel, RunEventSink};
use serde_json::Value;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Child as StdChild;
use std::sync::{Arc, Mutex};
use tauri::ipc::Channel;
use tokio::io::BufReader;
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::task::JoinHandle;

mod app_server_protocol;
mod code_mode_host;
mod control;
mod process;
mod stream;
mod transport;

pub(crate) use app_server_protocol::{
    approval_tool_context, codex_questions, collab_tool_completion, tool_from_item,
};

pub struct CodexSession {
    child: Option<Child>,
    code_mode_host: Option<StdChild>,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr_drain: Option<JoinHandle<()>>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    cwd: PathBuf,
    model: Option<String>,
    effort: Option<String>,
    resume_thread_id: Option<String>,
    pub(crate) require_native_resume: bool,
    thread_id: Option<String>,
    next_request_id: u64,
    initialized: bool,
    /// App-server-provided Plan preset, used only for interactive interviews.
    plan_collaboration_mode: Option<Value>,
    policy: PermissionPolicy,
    /// Shared writing guidance and optional role charter, pending injection.
    /// Codex's app-server protocol has no system-prompt override, so this is prepended to the
    /// *first* task prompt sent on this session (role identity first, task
    /// second) and consumed — later turns already share the thread's context.
    charter_prompt: Option<String>,
    /// Optional provider-neutral dual-emit target (see the provider contract).
    /// Legacy `ClaudeEvent` channel payloads are unchanged when this is set.
    run_event_channel: Option<RunEventChannel>,
    run_events: Option<RunEventSink>,
}

impl CodexSession {
    /// Attach the separate normalized `RunEvent` stream for this run.
    pub fn attach_run_events(&mut self, channel: RunEventChannel) {
        self.run_event_channel = Some(channel);
    }
}

impl HarnessAdapter for CodexSession {
    fn spawn(
        cwd: &Path,
        config: &AgentConfig,
        resume_session_id: Option<&str>,
        policy: PermissionPolicy,
    ) -> Result<Self, AppError> {
        Self::spawn(cwd, config, resume_session_id, policy)
    }

    fn is_usable(&mut self) -> bool {
        Self::is_usable(self)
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

#[cfg(test)]
mod tests;
