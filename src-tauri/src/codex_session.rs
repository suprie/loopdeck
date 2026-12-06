//! Persistent Codex app-server adapter.
//!
//! The app-server protocol is newline-delimited JSON-RPC over stdio. One
//! process owns one Selasar project thread; turns reuse that thread, while a
//! persisted `codex:<thread-id>` resumes it after an app restart.

use crate::agents::{AgentResponse, ClaudeEvent, ContentBlockRecord, TokenBudget, UsageInfo};
use crate::claude_session::{
    InterruptSlot, ParkSlots, PendingPermission, PendingQuestion, PermissionSlot, QuestionAnswers,
    QuestionSlot,
};
use crate::config::AgentConfig;
use crate::conversation::{Attachment, ToolCallRecord};
use crate::error::AppError;
use crate::harness::HarnessAdapter;
use crate::permission::{Decision, PermissionPolicy};
use crate::provider_event::{DecisionState, Provider};
use crate::provider_normalize::{
    redact_value, terminal_outcome_for_error, RunEventChannel, RunEventSink,
};
use app_server_protocol::{TurnSandbox, TurnStart};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Child as StdChild, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::ipc::Channel;
use tokio::io::BufReader;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

mod app_server_protocol;
mod code_mode_host;

pub(crate) use app_server_protocol::{
    approval_tool_context, codex_questions, collab_tool_completion, tool_from_item,
};

/// Bound app-server setup handshakes so a broken child cannot hold the first
/// turn forever. Once a turn has been accepted, protocol silence is valid:
/// Codex may spend longer than this inside a tool without emitting JSONL.
const HANDSHAKE_READ_TIMEOUT: Duration = Duration::from_secs(300);
/// A graceful Stop should complete quickly. If app-server itself is wedged,
/// waiting forever would leave the project locked in "Agent is working".
const INTERRUPT_GRACE_TIMEOUT: Duration = Duration::from_secs(15);
/// Tool arguments are diagnostic data and can be large (notably Code Mode
/// JavaScript cells). Keep logs useful without allowing a single request to
/// consume an unbounded amount of the rolling application log.
const CODEX_TOOL_LOG_MAX_CHARS: usize = 8_192;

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
    pub(crate) fn process_id(&self) -> Option<u32> {
        self.child.as_ref().and_then(Child::id)
    }

    pub(crate) fn process_exit_status(&mut self) -> Option<std::process::ExitStatus> {
        self.child.as_mut()?.try_wait().ok().flatten()
    }

    pub(crate) async fn shutdown(&mut self) -> Result<(), AppError> {
        self.stdin.take();
        if let Some(child) = self.child.as_mut() {
            child.kill().await?;
        }
        if let Some(mut drain) = self.stderr_drain.take() {
            if tokio::time::timeout(Duration::from_millis(250), &mut drain)
                .await
                .is_err()
            {
                drain.abort();
            }
        }
        Ok(())
    }

    pub(crate) fn stderr_tail(&self) -> String {
        self.stderr_tail.lock().map_or_else(
            |_| String::new(),
            |lines| lines.iter().cloned().collect::<Vec<_>>().join("\n"),
        )
    }

    pub(crate) async fn prepare_thread(&mut self) -> Result<String, AppError> {
        self.ensure_initialized().await?;
        self.thread_id
            .clone()
            .ok_or_else(|| AppError::Agent("Codex did not provide a thread ID".into()))
    }

    /// Attach the separate normalized `RunEvent` stream for this run.
    pub fn attach_run_events(&mut self, channel: RunEventChannel) {
        self.run_event_channel = Some(channel);
    }

    fn begin_run_event_segment(&mut self) {
        self.run_events = self.run_event_channel.as_ref().map(|config| {
            RunEventSink::new(
                config.run_id.clone(),
                Provider::Codex,
                config.channel.clone(),
            )
        });
    }

    fn end_run_event_segment(&mut self, result: &Result<AgentResponse, AppError>) {
        if let Err(error) = result {
            if let Some(sink) = self.run_events.as_mut() {
                sink.terminal(terminal_outcome_for_error(error), Some(error.to_string()));
            }
        }
        self.run_events = None;
    }
    pub fn spawn(
        cwd: &Path,
        config: &AgentConfig,
        resume_thread_id: Option<&str>,
        policy: PermissionPolicy,
    ) -> Result<Self, AppError> {
        Self::spawn_with_binary(
            crate::binary::codex()?,
            cwd,
            config,
            resume_thread_id,
            policy,
            true,
        )
    }

    pub(crate) fn spawn_with_binary(
        binary: &Path,
        cwd: &Path,
        config: &AgentConfig,
        resume_thread_id: Option<&str>,
        policy: PermissionPolicy,
        enable_code_mode: bool,
    ) -> Result<Self, AppError> {
        tracing::info!(
            target: "loopdeck::codex",
            binary = %binary.display(),
            cwd = %cwd.display(),
            resume = resume_thread_id.is_some(),
            "spawning Codex app-server harness"
        );

        // Code Mode is optional in the npm distribution. The regular app-server
        // (including request_user_input) must remain usable when the optional
        // sidecar package is not installed.
        let code_mode_host = if enable_code_mode {
            match code_mode_host::code_mode_host_binary(binary) {
                Ok(host_binary) => Some(code_mode_host::spawn_code_mode_host_binary(&host_binary)?),
                Err(error) => {
                    tracing::warn!(
                        target: "loopdeck::codex",
                        "Codex Code Mode host unavailable; continuing without Code Mode: {error}"
                    );
                    None
                }
            }
        } else {
            None
        };
        let code_mode_host_url = code_mode_host
            .as_ref()
            .map(|(_, endpoint)| endpoint.as_str());
        let mut command = Command::new(binary);
        command
            .args(app_server_protocol::app_server_args(code_mode_host_url))
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                if let Some((mut code_mode_host, _)) = code_mode_host {
                    code_mode_host::terminate_code_mode_host(&mut code_mode_host);
                }
                return Err(AppError::Agent(format!(
                    "failed to start Codex app-server: {error}"
                )));
            }
        };
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| AppError::Agent("Codex app-server stdin unavailable".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AppError::Agent("Codex app-server stdout unavailable".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| AppError::Agent("Codex app-server stderr unavailable".into()))?;
        let stderr_tail = Arc::new(Mutex::new(VecDeque::new()));
        let tail = stderr_tail.clone();
        let stderr_drain = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(target: "loopdeck::codex_stderr", "{line}");
                if !line.trim().is_empty() {
                    if let Ok(mut tail) = tail.lock() {
                        if tail.len() == 4 {
                            tail.pop_front();
                        }
                        tail.push_back(
                            crate::secret_scan::redact_secrets(&line)
                                .chars()
                                .take(480)
                                .collect(),
                        );
                    }
                }
            }
        });

        Ok(Self {
            child: Some(child),
            code_mode_host: code_mode_host.map(|(child, _)| child),
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
            stderr_drain: Some(stderr_drain),
            stderr_tail,
            cwd: cwd.to_path_buf(),
            model: config.model.clone().filter(|v| !v.is_empty()),
            effort: config.effort.clone().filter(|v| !v.is_empty()),
            resume_thread_id: resume_thread_id.map(ToOwned::to_owned),
            require_native_resume: false,
            thread_id: None,
            next_request_id: 1,
            initialized: false,
            plan_collaboration_mode: None,
            policy,
            charter_prompt: Some(crate::harness::session_prompt(config)),
            run_event_channel: None,
            run_events: None,
        })
    }

    /// `slots.plan` is unused here — Codex has no `ExitPlanMode` concept (its
    /// own approval model is `readOnly` + `on-request` for interactive turns
    /// and `workspaceWrite` + `never` for autonomous turns), so only the
    /// question/permission slots this session actually parks on are threaded
    /// down to `send_turn`. `ParkSlots` is accepted (rather than separate
    /// `question_slot`/`permission_slot` params) purely so `HarnessSession`
    /// can hand the same bundle to either backend.
    pub async fn send_message(
        &mut self,
        text: &str,
        attachments: &[Attachment],
        slots: &ParkSlots<'_>,
        interrupt_slot: &InterruptSlot,
    ) -> Result<AgentResponse, AppError> {
        self.send_turn(
            text,
            attachments,
            None,
            slots.question,
            slots.permission,
            interrupt_slot,
            None,
            false,
        )
        .await
    }

    /// Codex Plan collaboration mode is used for interactive interviews;
    /// ordinary agent turns remain in the default mode.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_message_streaming(
        &mut self,
        text: &str,
        attachments: &[Attachment],
        channel: &Channel<ClaudeEvent>,
        slots: &ParkSlots<'_>,
        interrupt_slot: &InterruptSlot,
        plan_mode: bool,
        token_budget: Option<&TokenBudget>,
    ) -> Result<AgentResponse, AppError> {
        self.send_turn(
            text,
            attachments,
            Some(channel),
            slots.question,
            slots.permission,
            interrupt_slot,
            token_budget,
            plan_mode,
        )
        .await
    }

    async fn ensure_initialized(&mut self) -> Result<(), AppError> {
        if self.initialized {
            return Ok(());
        }

        let initialize_id = self.next_id();
        self.write_message(json!({
            "method": "initialize",
            "id": initialize_id,
            "params": app_server_protocol::initialize_params()
        }))
        .await?;
        self.write_message(json!({"method": "initialized", "params": {}}))
            .await?;
        self.wait_for_response(initialize_id).await?;

        let modes_id = self.next_id();
        self.write_message(json!({
            "method": "collaborationMode/list",
            "id": modes_id,
            "params": {}
        }))
        .await?;
        let modes = self.wait_for_response(modes_id).await?;

        let models_id = self.next_id();
        self.write_message(json!({
            "method": "model/list",
            "id": models_id,
            "params": { "limit": 20, "includeHidden": false }
        }))
        .await?;
        let models = self.wait_for_response(models_id).await?;
        self.plan_collaboration_mode = app_server_protocol::plan_collaboration_mode(
            &modes,
            &models,
            self.model.as_deref(),
            self.effort.as_deref(),
        );

        let thread_id = self.next_id();
        let mut params = if let Some(resume_id) = self.resume_thread_id.take() {
            json!({
                "threadId": resume_id,
                "cwd": self.cwd,
                "approvalPolicy": "on-request",
                "sandbox": "workspace-write",
            })
        } else {
            json!({
                "cwd": self.cwd,
                "approvalPolicy": "on-request",
                "sandbox": "workspace-write",
            })
        };
        if let Some(model) = &self.model {
            params["model"] = Value::String(model.clone());
        }
        let method = if params.get("threadId").is_some() {
            "thread/resume"
        } else {
            "thread/start"
        };
        self.write_message(json!({"method": method, "id": thread_id, "params": params}))
            .await?;
        let result = match self.wait_for_response(thread_id).await {
            Ok(result) => result,
            Err(error)
                if method == "thread/resume"
                    && app_server_protocol::missing_resume_thread(&error) =>
            {
                if self.require_native_resume {
                    return Err(AppError::RunSessionUnavailable);
                }
                // No task has been sent yet. A missing provider-local thread
                // can safely fall back to a new thread with the recovery prompt.
                tracing::warn!(
                    "saved Codex thread is unavailable; starting recovery thread: {error}"
                );
                let fresh_id = self.next_id();
                let mut fresh_params = params;
                if let Some(object) = fresh_params.as_object_mut() {
                    object.remove("threadId");
                }
                self.write_message(
                    json!({"method": "thread/start", "id": fresh_id, "params": fresh_params}),
                )
                .await?;
                self.wait_for_response(fresh_id).await?
            }
            Err(error) => return Err(error),
        };
        let id = result
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                AppError::Agent(format!(
                    "Codex {method} response did not include a thread id"
                ))
            })?;
        self.thread_id = Some(id.to_owned());
        self.initialized = true;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_turn(
        &mut self,
        text: &str,
        attachments: &[Attachment],
        channel: Option<&Channel<ClaudeEvent>>,
        question_slot: &QuestionSlot,
        permission_slot: &PermissionSlot,
        interrupt_slot: &InterruptSlot,
        token_budget: Option<&TokenBudget>,
        plan_mode: bool,
    ) -> Result<AgentResponse, AppError> {
        self.begin_run_event_segment();
        let result = self
            .send_turn_inner(
                text,
                attachments,
                channel,
                question_slot,
                permission_slot,
                interrupt_slot,
                token_budget,
                plan_mode,
            )
            .await;
        self.end_run_event_segment(&result);
        match &result {
            Ok(response) => tracing::info!(
                target: "loopdeck::codex_lifecycle",
                thread_id = self.thread_id.as_deref().unwrap_or("unknown"),
                duration_ms = response.duration_ms,
                tool_count = response.tool_calls.len(),
                "Codex turn finished"
            ),
            Err(error) => tracing::warn!(
                target: "loopdeck::codex_lifecycle",
                thread_id = self.thread_id.as_deref().unwrap_or("unknown"),
                error = %error,
                "Codex turn failed"
            ),
        }
        let _ = interrupt_slot.lock().ok().and_then(|mut g| g.take());
        let _ = question_slot.lock().ok().and_then(|mut g| g.take());
        let _ = permission_slot.lock().ok().and_then(|mut g| g.take());
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_turn_inner(
        &mut self,
        text: &str,
        attachments: &[Attachment],
        channel: Option<&Channel<ClaudeEvent>>,
        question_slot: &QuestionSlot,
        permission_slot: &PermissionSlot,
        interrupt_slot: &InterruptSlot,
        token_budget: Option<&TokenBudget>,
        plan_mode: bool,
    ) -> Result<AgentResponse, AppError> {
        self.ensure_initialized().await?;
        let started = Instant::now();
        let thread_id = self
            .thread_id
            .clone()
            .ok_or_else(|| AppError::Agent("Codex thread was not initialized".into()))?;
        if let Some(sink) = self.run_events.as_mut() {
            if let Some(event) = sink.normalizer().started(Some(thread_id.clone())) {
                sink.send(event);
            }
        }
        let request_id = self.next_id();
        // Charter injection: a pending charter (set at spawn) is prepended to
        // this first task prompt — role identity first, task second. Consumed
        // on take, so subsequent turns on the same thread don't repeat it.
        let text = app_server_protocol::first_turn_prompt(self.charter_prompt.take(), text);
        let collaboration_mode = if plan_mode {
            Some(self.plan_collaboration_mode.as_ref().ok_or_else(|| {
                AppError::Agent(
                    "Codex did not provide a model for interactive pre-flight questions".into(),
                )
            })?)
        } else {
            None
        };
        let sandbox = if self.policy.is_autonomous() {
            TurnSandbox::WorkspaceWrite
        } else {
            TurnSandbox::ReadOnly
        };
        let params = app_server_protocol::turn_start_params(TurnStart {
            thread_id: &thread_id,
            text: &text,
            attachments,
            cwd: &self.cwd,
            model: self.model.as_deref(),
            effort: self.effort.as_deref(),
            collaboration_mode,
            sandbox,
        });
        self.write_message(json!({
            "method": "turn/start",
            "id": request_id,
            "params": params
        }))
        .await?;
        tracing::info!(
            target: "loopdeck::codex_lifecycle",
            request_id,
            thread_id,
            cwd = %self.cwd.display(),
            "Codex turn start requested"
        );

        let (interrupt_tx, mut interrupt_rx) = oneshot::channel::<()>();
        *interrupt_slot.lock().map_err(|_| AppError::LockError)? = Some(interrupt_tx);

        let mut text_acc = String::new();
        let mut thinking_acc = String::new();
        let mut tool_calls = Vec::new();
        let mut blocks = Vec::new();
        let mut seen_tools = HashSet::new();
        let mut item_tools: HashMap<String, (String, Value)> = HashMap::new();
        let mut usage: Option<UsageInfo> = None;
        let mut final_answer: Option<String> = None;
        let mut active_turn_id: Option<String> = None;
        let mut start_response_seen = false;
        let mut interrupt_requested = false;
        let mut interrupt_sent = false;
        let mut interrupt_deadline: Option<tokio::time::Instant> = None;
        let mut budget_exceeded: Option<String> = None;

        loop {
            if interrupt_requested {
                interrupt_deadline
                    .get_or_insert_with(|| tokio::time::Instant::now() + INTERRUPT_GRACE_TIMEOUT);
                if let Some(turn_id) = active_turn_id.as_deref().filter(|_| !interrupt_sent) {
                    let id = self.next_id();
                    self.write_message(json!({
                        "method": "turn/interrupt",
                        "id": id,
                        "params": { "threadId": thread_id, "turnId": turn_id }
                    }))
                    .await?;
                    interrupt_sent = true;
                    tracing::info!(target: "loopdeck::codex_lifecycle", thread_id, turn_id, "Codex turn interrupt sent");
                }
            }
            let stop_deadline = interrupt_deadline;
            let message = tokio::select! {
                biased;
                _ = async move {
                    match stop_deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    self.abort_child();
                    return Err(match budget_exceeded {
                        Some(reason) => AppError::Limit(reason),
                        None => AppError::Agent(format!(
                            "Codex did not complete the interrupted turn within {}s; the wedged app-server was terminated",
                            INTERRUPT_GRACE_TIMEOUT.as_secs()
                        )),
                    });
                }
                _ = &mut interrupt_rx, if !interrupt_requested => {
                    interrupt_requested = true;
                    continue;
                }
                message = async {
                    if start_response_seen {
                        self.read_message().await
                    } else {
                        self.read_message_with_timeout(Some(HANDSHAKE_READ_TIMEOUT)).await
                    }
                } => message?,
            };

            if message.get("method").is_none()
                && message.get("id").and_then(Value::as_u64) == Some(request_id)
            {
                start_response_seen = true;
                if let Some(error) = message.get("error") {
                    return Err(AppError::Agent(app_server_protocol::format_rpc_error(
                        error,
                    )));
                }
                active_turn_id = message
                    .pointer("/result/turn/id")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                tracing::info!(
                    target: "loopdeck::codex_lifecycle",
                    request_id,
                    thread_id,
                    turn_id = active_turn_id.as_deref().unwrap_or("unknown"),
                    "Codex turn start accepted"
                );
                continue;
            }

            let Some(method) = message.get("method").and_then(Value::as_str) else {
                continue;
            };
            if message.get("id").is_some() {
                if interrupt_requested {
                    continue;
                }
                let request = self.handle_server_request(
                    &message,
                    channel,
                    question_slot,
                    permission_slot,
                    &item_tools,
                );
                if matches!(
                    method,
                    "item/tool/requestUserInput"
                        | "item/commandExecution/requestApproval"
                        | "item/fileChange/requestApproval"
                        | "item/permissions/requestApproval"
                ) {
                    tokio::select! {
                        biased;
                        result = request => result?,
                        _ = &mut interrupt_rx => {
                            interrupt_requested = true;
                            let _ = question_slot.lock().ok().and_then(|mut g| g.take());
                            let _ = permission_slot.lock().ok().and_then(|mut g| g.take());
                        }
                    }
                } else {
                    request.await?;
                }
                continue;
            }

            let params = message.get("params").cloned().unwrap_or(Value::Null);
            let event_thread_id = params.get("threadId").and_then(Value::as_str);
            let event_turn_id = params
                .get("turnId")
                .or_else(|| params.pointer("/turn/id"))
                .and_then(Value::as_str);
            let other_thread = event_thread_id.is_some_and(|id| id != thread_id);
            let other_turn = active_turn_id
                .as_deref()
                .zip(event_turn_id)
                .is_some_and(|(active, event)| active != event);
            if other_thread || other_turn {
                // Child approvals still need the tool context, but child events
                // must not affect the parent transcript, budget, or completion.
                if other_thread && method == "item/started" {
                    if let Some(item) = params.get("item") {
                        if let (Some(id), Some(tool)) = (
                            item.get("id").and_then(Value::as_str),
                            app_server_protocol::tool_from_item(item),
                        ) {
                            item_tools.insert(id.to_owned(), tool);
                        }
                    }
                }
                continue;
            }

            if let Some(sink) = self.run_events.as_mut() {
                sink.convert_codex_message(&message);
            }
            match method {
                "turn/started" => {
                    active_turn_id = params
                        .pointer("/turn/id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    tracing::info!(
                        target: "loopdeck::codex_lifecycle",
                        thread_id,
                        turn_id = active_turn_id.as_deref().unwrap_or("unknown"),
                        "Codex turn started event received"
                    );
                }
                "item/agentMessage/delta" => {
                    if let Some(delta) = params.get("delta").and_then(Value::as_str) {
                        text_acc.push_str(delta);
                        append_text_block(&mut blocks, delta);
                        if let Some(channel) = channel {
                            let _ = channel.send(ClaudeEvent::TextDelta {
                                text: delta.to_owned(),
                            });
                        }
                    }
                }
                "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                    if let Some(delta) = params.get("delta").and_then(Value::as_str) {
                        thinking_acc.push_str(delta);
                        append_thinking_block(&mut blocks, delta);
                        if let Some(channel) = channel {
                            let _ = channel.send(ClaudeEvent::ThinkingDelta {
                                thinking: delta.to_owned(),
                            });
                        }
                    }
                }
                "item/started" => {
                    if let Some(item) = params.get("item") {
                        tracing::debug!(
                            target: "loopdeck::codex_lifecycle",
                            thread_id,
                            turn_id = active_turn_id.as_deref().unwrap_or("unknown"),
                            item_id = item.get("id").and_then(|value| value.as_str()).unwrap_or("unknown"),
                            item_type = item.get("type").and_then(|value| value.as_str()).unwrap_or("unknown"),
                            "Codex item started"
                        );
                        if item.get("type").and_then(Value::as_str) == Some("dynamicToolCall") {
                            log_dynamic_tool_call("started", item);
                        }
                        if let Some((name, input)) = app_server_protocol::tool_from_item(item) {
                            if let Some(item_id) = item.get("id").and_then(Value::as_str) {
                                item_tools
                                    .insert(item_id.to_owned(), (name.clone(), input.clone()));
                                if seen_tools.insert(item_id.to_owned()) {
                                    let input_string = input.to_string();
                                    tool_calls.push(ToolCallRecord {
                                        name: name.clone(),
                                        input: input_string.clone(),
                                    });
                                    blocks.push(ContentBlockRecord::ToolUse {
                                        name: name.clone(),
                                        input: input_string.clone(),
                                    });
                                    if let Some(channel) = channel {
                                        let _ = channel.send(ClaudeEvent::ToolUse {
                                            name,
                                            input: input_string,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                "item/completed" => {
                    if let Some(item) = params.get("item") {
                        tracing::debug!(
                            target: "loopdeck::codex_lifecycle",
                            thread_id,
                            turn_id = active_turn_id.as_deref().unwrap_or("unknown"),
                            item_id = item.get("id").and_then(|value| value.as_str()).unwrap_or("unknown"),
                            item_type = item.get("type").and_then(|value| value.as_str()).unwrap_or("unknown"),
                            "Codex item completed"
                        );
                        // A collab result can include newly assigned child IDs and
                        // statuses that were unavailable when the call started.
                        if let Some((name, input)) =
                            app_server_protocol::collab_tool_completion(item)
                        {
                            let key = format!(
                                "completed:{}",
                                item.get("id").and_then(Value::as_str).unwrap_or_default()
                            );
                            if seen_tools.insert(key) {
                                let input = input.to_string();
                                tool_calls.push(ToolCallRecord {
                                    name: name.clone(),
                                    input: input.clone(),
                                });
                                blocks.push(ContentBlockRecord::ToolUse {
                                    name: name.clone(),
                                    input: input.clone(),
                                });
                                if let Some(channel) = channel {
                                    let _ = channel.send(ClaudeEvent::ToolUse { name, input });
                                }
                            }
                        }
                        if item.get("type").and_then(Value::as_str) == Some("agentMessage") {
                            if let Some(final_text) = item.get("text").and_then(Value::as_str) {
                                if item.get("phase").and_then(Value::as_str) == Some("final_answer")
                                {
                                    final_answer = Some(final_text.to_owned());
                                }
                                // Deltas are expected, but the completed item
                                // is authoritative and can be the only text on
                                // older/newer servers or after notification
                                // suppression. Preserve a usable transcript.
                                if text_acc.is_empty() && !final_text.is_empty() {
                                    text_acc.push_str(final_text);
                                    append_text_block(&mut blocks, final_text);
                                    if let Some(channel) = channel {
                                        let _ = channel.send(ClaudeEvent::TextDelta {
                                            text: final_text.to_owned(),
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                "thread/tokenUsage/updated" => {
                    let last = params.pointer("/tokenUsage/last");
                    if let Some(last) = last {
                        usage = Some(UsageInfo {
                            input_tokens: app_server_protocol::nonnegative_u64(
                                last.get("inputTokens"),
                            ),
                            output_tokens: app_server_protocol::nonnegative_u64(
                                last.get("outputTokens"),
                            ),
                            total_cost_usd: 0.0,
                        });
                    }
                    if budget_exceeded.is_none() {
                        if let (Some(budget), Some(total)) =
                            (token_budget, params.pointer("/tokenUsage/total"))
                        {
                            let tokens =
                                app_server_protocol::nonnegative_u64(total.get("inputTokens"))
                                    .saturating_add(app_server_protocol::nonnegative_u64(
                                        total.get("outputTokens"),
                                    ));
                            if budget.observe_total(tokens) {
                                budget_exceeded = Some(budget.exceeded_message());
                                interrupt_requested = true;
                            }
                        }
                    }
                }
                "error" => {
                    let error = params.get("error").unwrap_or(&params);
                    tracing::warn!(target: "loopdeck::codex", "Codex turn error: {error}");
                }
                "turn/completed" => {
                    let turn = params.get("turn").unwrap_or(&Value::Null);
                    let status = turn
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("failed");
                    let error_message = turn
                        .pointer("/error/message")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let is_error = matches!(status, "failed" | "killed");
                    let interrupted = matches!(status, "interrupted" | "cancelled");
                    let result = if is_error {
                        if error_message.is_empty() {
                            "The Codex run failed before completing.".to_owned()
                        } else {
                            error_message.to_owned()
                        }
                    } else if interrupted {
                        if interrupt_sent {
                            AppError::TurnStopped.to_string()
                        } else {
                            AppError::TurnInterrupted.to_string()
                        }
                    } else {
                        final_answer.unwrap_or_else(|| text_acc.clone())
                    };
                    let duration_ms =
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    tracing::info!(
                        target: "loopdeck::codex_lifecycle",
                        thread_id,
                        turn_id = active_turn_id.as_deref().unwrap_or("unknown"),
                        status,
                        duration_ms,
                        tool_count = tool_calls.len(),
                        has_error = is_error,
                        interrupted,
                        "Codex turn completed event received"
                    );
                    let response = AgentResponse {
                        text: text_acc.clone(),
                        thinking: (!thinking_acc.is_empty()).then_some(thinking_acc.clone()),
                        result: result.clone(),
                        usage: usage.clone(),
                        is_error,
                        duration_ms,
                        session_id: format!("codex:{thread_id}"),
                        tool_calls,
                        blocks,
                        tasks: Vec::new(),
                    };
                    if let Some(channel) = channel {
                        let _ = channel.send(ClaudeEvent::Result {
                            text: response.text.clone(),
                            thinking: response.thinking.clone(),
                            result: response.result.clone(),
                            usage: response.usage.clone(),
                            is_error: response.is_error,
                            duration_ms: response.duration_ms,
                            session_id: response.session_id.clone(),
                        });
                    }
                    if let Some(reason) = budget_exceeded {
                        return Err(AppError::Limit(reason));
                    }
                    if interrupted {
                        return Err(if interrupt_sent {
                            AppError::TurnStopped
                        } else {
                            AppError::TurnInterrupted
                        });
                    }
                    return Ok(response);
                }
                _ => {}
            }

            if !start_response_seen && self.child_exited()? {
                return Err(AppError::Agent(
                    "Codex app-server exited before accepting the turn".into(),
                ));
            }
        }
    }

    async fn handle_server_request(
        &mut self,
        message: &Value,
        channel: Option<&Channel<ClaudeEvent>>,
        question_slot: &QuestionSlot,
        permission_slot: &PermissionSlot,
        item_tools: &HashMap<String, (String, Value)>,
    ) -> Result<(), AppError> {
        let id = message
            .get("id")
            .cloned()
            .ok_or_else(|| AppError::Agent("Codex server request missing id".into()))?;
        let request_id = app_server_protocol::display_request_id(&id);
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let params = message.get("params").cloned().unwrap_or(Value::Null);

        match method {
            "item/tool/call" => {
                let tool = params.get("tool").and_then(Value::as_str).unwrap_or("Tool");
                let arguments = params
                    .get("arguments")
                    .map(Value::to_string)
                    .unwrap_or_else(|| "null".into());
                let call_id = params
                    .get("callId")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                tracing::info!(
                    target: "loopdeck::codex",
                    tool,
                    call_id,
                    arguments = %truncate_log_value(&arguments),
                    "Codex dynamic tool call requested"
                );
                if let Some(sink) = self.run_events.as_mut() {
                    sink.unsupported("client_declared_dynamic_tool", Some(redact_value(&params)));
                }
                // Code Mode's host currently owns execution. This response is
                // retained as a truthful fallback for client-declared dynamic
                // tools that Selasar has not registered.
                self.write_message(json!({
                    "id": id,
                    "error": {
                        "code": -32601,
                        "message": "Selasar does not implement client-declared dynamic tools"
                    }
                }))
                .await?;
            }
            "item/tool/requestUserInput" => {
                let questions = app_server_protocol::codex_questions(&params);
                let (sender, receiver) = oneshot::channel::<QuestionAnswers>();
                *question_slot.lock().map_err(|_| AppError::LockError)? = Some(PendingQuestion {
                    request_id: request_id.clone(),
                    questions: questions.clone(),
                    sender: Some(sender),
                });
                if let Some(sink) = self.run_events.as_mut() {
                    sink.question_pending(&request_id, &questions);
                }
                if let Some(channel) = channel {
                    let _ = channel.send(ClaudeEvent::AskUserQuestion {
                        request_id: request_id.clone(),
                        tool_name: "AskUserQuestion".into(),
                        questions: questions.clone(),
                    });
                }
                let answers = receiver.await.map_err(|_| {
                    AppError::Agent("Codex user-question answer channel closed".into())
                })?;
                let mut mapped = serde_json::Map::new();
                for (index, question) in questions.iter().enumerate() {
                    let key = params
                        .pointer(&format!("/questions/{index}/id"))
                        .and_then(Value::as_str)
                        .unwrap_or(&question.question);
                    let answer = answers
                        .get(&question.question)
                        .map(|answer| answer.as_multi())
                        .unwrap_or_default();
                    mapped.insert(key.to_owned(), json!({ "answers": answer }));
                }
                self.write_message(json!({
                    "id": id,
                    "result": { "answers": mapped }
                }))
                .await?;
                if let Some(sink) = self.run_events.as_mut() {
                    sink.question_answered(&request_id, &questions);
                }
            }
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                let (tool_name, input) =
                    app_server_protocol::approval_tool_context(method, &params, item_tools);
                if let Some(sink) = self.run_events.as_mut() {
                    sink.approval_pending(&request_id, &tool_name, &input);
                }
                let decision = self
                    .resolve_permission(request_id, tool_name, input, channel, permission_slot)
                    .await?;
                let wire_decision = match decision {
                    Decision::Allow => "accept",
                    Decision::Deny(_) => "decline",
                };
                self.write_message(json!({
                    "id": id,
                    "result": { "decision": wire_decision }
                }))
                .await?;
            }
            "item/permissions/requestApproval" => {
                let input = json!({
                    "permissions": params.get("permissions").cloned().unwrap_or_else(|| json!({})),
                    "cwd": params.get("cwd").cloned().unwrap_or(Value::Null),
                });
                if let Some(sink) = self.run_events.as_mut() {
                    sink.approval_pending(&request_id, "RequestPermissions", &input);
                }
                let decision = self
                    .resolve_permission(
                        request_id,
                        "RequestPermissions".into(),
                        input,
                        channel,
                        permission_slot,
                    )
                    .await?;
                let permissions = match decision {
                    Decision::Allow => params
                        .get("permissions")
                        .cloned()
                        .unwrap_or_else(|| json!({})),
                    Decision::Deny(_) => json!({}),
                };
                self.write_message(json!({
                    "id": id,
                    "result": { "permissions": permissions, "scope": "turn" }
                }))
                .await?;
            }
            _ => {
                if let Some(sink) = self.run_events.as_mut() {
                    // Codex has no plan-approval capability; an attempted plan
                    // request stays an explicit gap, not a generic request.
                    let capability = if method.contains("plan") {
                        "plan_approval"
                    } else {
                        "codex_server_request"
                    };
                    sink.unsupported(capability, Some(redact_value(&params)));
                }
                // Unknown client-side request: return a JSON-RPC-style error so
                // Codex can recover instead of hanging forever.
                self.write_message(json!({
                    "id": id,
                    "error": {
                        "code": -32601,
                        "message": format!("Selasar does not implement {method}")
                    }
                }))
                .await?;
            }
        }
        Ok(())
    }

    async fn resolve_permission(
        &mut self,
        request_id: String,
        tool_name: String,
        input: Value,
        channel: Option<&Channel<ClaudeEvent>>,
        permission_slot: &PermissionSlot,
    ) -> Result<Decision, AppError> {
        if let Some(decision) =
            app_server_protocol::automatic_permission_decision(&self.policy, &tool_name, &input)
        {
            match &decision {
                Decision::Deny(reason) => {
                    emit_permission(channel, &request_id, &tool_name, &input, "deny", reason);
                    if let Some(sink) = self.run_events.as_mut() {
                        sink.approval_resolved(
                            &request_id,
                            &tool_name,
                            &input,
                            DecisionState::Denied,
                            reason,
                            false,
                        );
                    }
                }
                Decision::Allow => {
                    emit_permission(channel, &request_id, &tool_name, &input, "auto-allow", "");
                    if let Some(sink) = self.run_events.as_mut() {
                        sink.approval_resolved(
                            &request_id,
                            &tool_name,
                            &input,
                            DecisionState::Allowed,
                            "",
                            true,
                        );
                    }
                }
            }
            return Ok(decision);
        }

        let (sender, receiver) = oneshot::channel::<Decision>();
        *permission_slot.lock().map_err(|_| AppError::LockError)? = Some(PendingPermission {
            request_id: request_id.clone(),
            tool_name: tool_name.clone(),
            input: input.to_string(),
            sender: Some(sender),
        });
        emit_permission(channel, &request_id, &tool_name, &input, "pending", "");
        let decision = receiver
            .await
            .map_err(|_| AppError::Agent("Codex permission answer channel closed".into()))?;
        emit_permission(
            channel,
            &request_id,
            &tool_name,
            &input,
            decision.behavior(),
            decision.reason(),
        );
        if let Some(sink) = self.run_events.as_mut() {
            let state = match &decision {
                Decision::Allow => DecisionState::Allowed,
                Decision::Deny(_) => DecisionState::Denied,
            };
            sink.approval_resolved(
                &request_id,
                &tool_name,
                &input,
                state,
                decision.reason(),
                false,
            );
        }
        Ok(decision)
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        id
    }

    async fn write_message(&mut self, message: Value) -> Result<(), AppError> {
        tracing::debug!(target: "loopdeck::codex_wire", "→ codex: {message}");
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| AppError::Agent("Codex app-server stdin already closed".into()))?;
        let mut bytes = serde_json::to_vec(&message)
            .map_err(|e| AppError::Agent(format!("encode Codex request failed: {e}")))?;
        bytes.push(b'\n');
        stdin
            .write_all(&bytes)
            .await
            .map_err(|e| AppError::Agent(format!("write to Codex failed: {e}")))?;
        stdin
            .flush()
            .await
            .map_err(|e| AppError::Agent(format!("flush Codex request failed: {e}")))
    }

    async fn read_message(&mut self) -> Result<Value, AppError> {
        self.read_message_with_timeout(None).await
    }

    async fn read_message_with_timeout(
        &mut self,
        timeout: Option<Duration>,
    ) -> Result<Value, AppError> {
        let mut line = String::new();
        let bytes = match timeout {
            Some(timeout) => tokio::time::timeout(timeout, self.stdout.read_line(&mut line))
                .await
                .map_err(|_| {
                    AppError::Agent(format!(
                        "Codex app-server did not respond to a handshake within {}s",
                        timeout.as_secs()
                    ))
                })?
                .map_err(|e| AppError::Agent(format!("read from Codex failed: {e}")))?,
            None => self
                .stdout
                .read_line(&mut line)
                .await
                .map_err(|e| AppError::Agent(format!("read from Codex failed: {e}")))?,
        };
        if bytes == 0 {
            tracing::warn!(
                target: "loopdeck::codex_lifecycle",
                "Codex app-server closed stdout unexpectedly"
            );
            return Err(AppError::Agent(
                "Codex app-server closed stdout unexpectedly".into(),
            ));
        }
        if bytes > crate::limits::STREAM_LINE_MAX_BYTES {
            return Err(AppError::Limit(format!(
                "Codex stream line exceeded {} bytes",
                crate::limits::STREAM_LINE_MAX_BYTES
            )));
        }
        let trimmed = line.trim();
        tracing::debug!(target: "loopdeck::codex_wire", "← codex: {trimmed}");
        serde_json::from_str(trimmed)
            .map_err(|e| AppError::Agent(format!("invalid Codex JSON message: {e}")))
    }

    async fn wait_for_response(&mut self, id: u64) -> Result<Value, AppError> {
        loop {
            let message = self
                .read_message_with_timeout(Some(HANDSHAKE_READ_TIMEOUT))
                .await?;
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = message.get("error") {
                return Err(AppError::Agent(app_server_protocol::format_rpc_error(
                    error,
                )));
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    fn child_exited(&mut self) -> Result<bool, AppError> {
        let Some(child) = self.child.as_mut() else {
            return Ok(true);
        };
        child
            .try_wait()
            .map(|status| status.is_some())
            .map_err(|e| AppError::Agent(format!("failed to inspect Codex process: {e}")))
    }

    pub(crate) fn is_usable(&mut self) -> bool {
        matches!(self.child_exited(), Ok(false))
    }

    fn abort_child(&mut self) {
        self.stdin.take();
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
        }
        if let Some(mut host) = self.code_mode_host.take() {
            code_mode_host::terminate_code_mode_host(&mut host);
        }
        self.initialized = false;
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

impl Drop for CodexSession {
    fn drop(&mut self) {
        self.stdin.take();
        if let Some(task) = self.stderr_drain.take() {
            task.abort();
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
        }
        if let Some(mut host) = self.code_mode_host.take() {
            code_mode_host::terminate_code_mode_host(&mut host);
        }
    }
}

fn log_dynamic_tool_call(phase: &str, item: &Value) {
    let tool = item.get("tool").and_then(Value::as_str).unwrap_or("Tool");
    let arguments = item
        .get("arguments")
        .map(Value::to_string)
        .unwrap_or_else(|| "null".into());
    let item_id = item.get("id").and_then(Value::as_str).unwrap_or("unknown");
    tracing::info!(
        target: "loopdeck::codex",
        phase,
        tool,
        item_id,
        arguments = %truncate_log_value(&arguments),
        "Codex dynamic tool call"
    );
}

fn truncate_log_value(value: &str) -> String {
    if value.len() <= CODEX_TOOL_LOG_MAX_CHARS {
        return value.to_owned();
    }
    let mut end = CODEX_TOOL_LOG_MAX_CHARS;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}… [truncated after {CODEX_TOOL_LOG_MAX_CHARS} chars]",
        &value[..end]
    )
}

/// Preserve semantic block ordering without persisting one block per streamed
/// token. A tool/thinking block remains a boundary, so only adjacent text
/// deltas are coalesced.
fn append_text_block(blocks: &mut Vec<ContentBlockRecord>, delta: &str) {
    match blocks.last_mut() {
        Some(ContentBlockRecord::Text { text }) => text.push_str(delta),
        _ => blocks.push(ContentBlockRecord::Text {
            text: delta.to_owned(),
        }),
    }
}

/// Thinking deltas follow the same adjacency rule as assistant text.
fn append_thinking_block(blocks: &mut Vec<ContentBlockRecord>, delta: &str) {
    match blocks.last_mut() {
        Some(ContentBlockRecord::Thinking { thinking }) => thinking.push_str(delta),
        _ => blocks.push(ContentBlockRecord::Thinking {
            thinking: delta.to_owned(),
        }),
    }
}

fn emit_permission(
    channel: Option<&Channel<ClaudeEvent>>,
    request_id: &str,
    tool_name: &str,
    input: &Value,
    decision: &str,
    reason: &str,
) {
    if let Some(channel) = channel {
        let _ = channel.send(ClaudeEvent::PermissionRequest {
            request_id: request_id.to_owned(),
            tool_name: tool_name.to_owned(),
            input: input.to_string(),
            decision: decision.to_owned(),
            reason: reason.to_owned(),
        });
    }
}

#[cfg(test)]
mod tests;
