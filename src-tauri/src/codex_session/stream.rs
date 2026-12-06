use super::app_server_protocol::{self, TurnSandbox, TurnStart};
use super::control::log_dynamic_tool_call;
use super::transport::HANDSHAKE_READ_TIMEOUT;
use super::CodexSession;
use crate::agents::{AgentResponse, ClaudeEvent, ContentBlockRecord, TokenBudget, UsageInfo};
use crate::claude_session::{InterruptSlot, ParkSlots, PermissionSlot, QuestionSlot};
use crate::conversation::{Attachment, ToolCallRecord};
use crate::error::AppError;
use crate::provider_event::Provider;
use crate::provider_normalize::{terminal_outcome_for_error, RunEventSink};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use tauri::ipc::Channel;
use tokio::sync::oneshot;

/// A graceful Stop should complete quickly. If app-server itself is wedged,
/// waiting forever would leave the project locked in "Agent is working".
const INTERRUPT_GRACE_TIMEOUT: Duration = Duration::from_secs(15);

impl CodexSession {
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

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn send_turn(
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
}

/// Preserve semantic block ordering without persisting one block per streamed
/// token. A tool/thinking block remains a boundary, so only adjacent text
/// deltas are coalesced.
pub(super) fn append_text_block(blocks: &mut Vec<ContentBlockRecord>, delta: &str) {
    match blocks.last_mut() {
        Some(ContentBlockRecord::Text { text }) => text.push_str(delta),
        _ => blocks.push(ContentBlockRecord::Text {
            text: delta.to_owned(),
        }),
    }
}

/// Thinking deltas follow the same adjacency rule as assistant text.
pub(super) fn append_thinking_block(blocks: &mut Vec<ContentBlockRecord>, delta: &str) {
    match blocks.last_mut() {
        Some(ContentBlockRecord::Thinking { thinking }) => thinking.push_str(delta),
        _ => blocks.push(ContentBlockRecord::Thinking {
            thinking: delta.to_owned(),
        }),
    }
}
