use super::{app_server_protocol, CodexSession};
use crate::agents::ClaudeEvent;
use crate::claude_session::{
    PendingPermission, PendingQuestion, PermissionSlot, QuestionAnswers, QuestionSlot,
};
use crate::error::AppError;
use crate::permission::Decision;
use crate::provider_event::DecisionState;
use crate::provider_normalize::redact_value;
use serde_json::{json, Value};
use std::collections::HashMap;
use tauri::ipc::Channel;
use tokio::sync::oneshot;

/// Tool arguments are diagnostic data and can be large (notably Code Mode
/// JavaScript cells). Keep logs useful without allowing a single request to
/// consume an unbounded amount of the rolling application log.
const CODEX_TOOL_LOG_MAX_CHARS: usize = 8_192;

impl CodexSession {
    pub(super) async fn handle_server_request(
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
}

pub(super) fn log_dynamic_tool_call(phase: &str, item: &Value) {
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
