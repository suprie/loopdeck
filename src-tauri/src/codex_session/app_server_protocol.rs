use crate::agents::{AskUserQuestionOption, AskUserQuestionSpec};
use crate::conversation::Attachment;
use crate::error::AppError;
use crate::permission::{Decision, PermissionPolicy};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

const DEFAULT_MODE_REQUEST_USER_INPUT_FEATURE: &str = "default_mode_request_user_input";
pub(super) const CODEX_INTERACTION_GUIDANCE: &str = "When you need an answer or decision from the user before you can continue, use the request_user_input tool. Do not ask a blocking question only in ordinary prose.";
pub(crate) fn codex_questions(params: &Value) -> Vec<AskUserQuestionSpec> {
    params
        .get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|question| {
            let text = question.get("question")?.as_str()?.to_owned();
            let options = question
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|option| {
                    Some(AskUserQuestionOption {
                        label: option.get("label")?.as_str()?.to_owned(),
                        description: option
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    })
                })
                .collect();
            Some(AskUserQuestionSpec {
                question: text,
                header: question
                    .get("header")
                    .and_then(Value::as_str)
                    .unwrap_or("Question")
                    .to_owned(),
                options,
                multi_select: false,
            })
        })
        .collect()
}

pub(super) fn first_turn_prompt(charter: Option<String>, task: &str) -> String {
    match charter {
        Some(charter) => {
            format!("{charter}\n\n## LoopDeck interaction\n{CODEX_INTERACTION_GUIDANCE}\n\n{task}")
        }
        None => format!("## LoopDeck interaction\n{CODEX_INTERACTION_GUIDANCE}\n\n{task}"),
    }
}

pub(crate) fn collab_tool_completion(item: &Value) -> Option<(String, Value)> {
    if item.get("type").and_then(Value::as_str) != Some("collabAgentToolCall") {
        return None;
    }
    let (name, input) = tool_from_item(item)?;
    Some((format!("{name} result"), input))
}

pub(crate) fn tool_from_item(item: &Value) -> Option<(String, Value)> {
    match item.get("type")?.as_str()? {
        "commandExecution" => Some((
            "Bash".into(),
            json!({
                "command": item.get("command").cloned().unwrap_or(Value::Null),
                "cwd": item.get("cwd").cloned().unwrap_or(Value::Null),
            }),
        )),
        "fileChange" => Some((
            "Edit".into(),
            json!({ "changes": item.get("changes").cloned().unwrap_or_else(|| json!([])) }),
        )),
        "mcpToolCall" => {
            let server = item.get("server").and_then(Value::as_str).unwrap_or("mcp");
            let tool = item.get("tool").and_then(Value::as_str).unwrap_or("tool");
            Some((
                format!("mcp__{server}__{tool}"),
                item.get("arguments").cloned().unwrap_or_else(|| json!({})),
            ))
        }
        "collabAgentToolCall" => Some((
            format!(
                "Sub-agent {}",
                item.get("tool").and_then(Value::as_str).unwrap_or("call")
            ),
            json!({
                "tool": item.get("tool"),
                "status": item.get("status"),
                "model": item.get("model"),
                "prompt": item.get("prompt"),
                "receiverThreadIds": item.get("receiverThreadIds"),
                "agentsStates": item.get("agentsStates"),
            }),
        )),
        "dynamicToolCall" => Some((
            item.get("tool")
                .and_then(Value::as_str)
                .unwrap_or("Tool")
                .to_owned(),
            item.get("arguments").cloned().unwrap_or_else(|| json!({})),
        )),
        "webSearch" => Some((
            "WebSearch".into(),
            json!({ "query": item.get("query").cloned().unwrap_or(Value::Null) }),
        )),
        "imageView" => Some((
            "Read".into(),
            json!({ "path": item.get("path").cloned().unwrap_or(Value::Null) }),
        )),
        _ => None,
    }
}

pub(super) fn initialize_params() -> Value {
    json!({
        "clientInfo": {
            "name": "loopdeck",
            "title": "Selasar",
            "version": env!("CARGO_PKG_VERSION")
        },
        "capabilities": { "experimentalApi": true }
    })
}

pub(super) fn app_server_args(code_mode_host_url: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "app-server".into(),
        "--enable".into(),
        DEFAULT_MODE_REQUEST_USER_INPUT_FEATURE.into(),
    ];
    if let Some(url) = code_mode_host_url {
        args.extend([
            "--enable".into(),
            "code_mode_host".into(),
            "--code-mode-host".into(),
            url.into(),
        ]);
    }
    args.extend(["--listen".into(), "stdio://".into()]);
    args
}

pub(super) enum TurnSandbox {
    ReadOnly,
    WorkspaceWrite,
}

pub(super) struct TurnStart<'request> {
    pub(super) thread_id: &'request str,
    pub(super) text: &'request str,
    pub(super) attachments: &'request [Attachment],
    pub(super) cwd: &'request Path,
    pub(super) model: Option<&'request str>,
    pub(super) effort: Option<&'request str>,
    pub(super) collaboration_mode: Option<&'request Value>,
    pub(super) sandbox: TurnSandbox,
}

pub(super) fn turn_start_params(request: TurnStart<'_>) -> Value {
    let TurnStart {
        thread_id,
        text,
        attachments,
        cwd,
        model,
        effort,
        collaboration_mode,
        sandbox,
    } = request;
    let mut input: Vec<Value> = vec![json!({ "type": "text", "text": text })];
    input.extend(attachments.iter().map(|a| {
        json!({
            "type": "image",
            "url": format!("data:{};base64,{}", a.media_type, a.data),
        })
    }));
    let sandbox_type = match sandbox {
        TurnSandbox::ReadOnly => "readOnly",
        TurnSandbox::WorkspaceWrite => "workspaceWrite",
    };
    let mut params = json!({
        "threadId": thread_id,
        "input": input,
        "cwd": cwd,
        "approvalPolicy": "on-request",
        "sandboxPolicy": { "type": sandbox_type }
    });
    if let Some(model) = model.filter(|value| !value.is_empty()) {
        params["model"] = Value::String(model.to_owned());
    }
    if let Some(effort) = effort.filter(|value| !value.is_empty()) {
        params["effort"] = Value::String(effort.to_owned());
    }
    if let Some(collaboration_mode) = collaboration_mode {
        params["collaborationMode"] = collaboration_mode.clone();
    }
    params
}

pub(super) fn plan_collaboration_mode(
    response: &Value,
    models_response: &Value,
    configured_model: Option<&str>,
    configured_effort: Option<&str>,
) -> Option<Value> {
    let modes = response.get("data")?.as_array()?;
    let plan = modes
        .iter()
        .find(|mode| mode.get("mode").and_then(Value::as_str) == Some("plan"));
    let default = modes
        .iter()
        .find(|mode| mode.get("mode").and_then(Value::as_str) == Some("default"));
    let available_model = preferred_codex_model(models_response);
    let model = plan
        .and_then(|mode| mode.get("model"))
        .and_then(Value::as_str)
        .or_else(|| configured_model.filter(|model| !model.is_empty()))
        .or_else(|| {
            default
                .and_then(|mode| mode.get("model"))
                .and_then(Value::as_str)
        })
        .or_else(|| {
            available_model
                .and_then(|model| model.get("model"))
                .and_then(Value::as_str)
        })
        .or_else(|| {
            available_model
                .and_then(|model| model.get("id"))
                .and_then(Value::as_str)
        })?;
    let effort = plan
        .and_then(|mode| mode.get("reasoning_effort"))
        .cloned()
        .or_else(|| {
            configured_effort
                .filter(|effort| !effort.is_empty())
                .map(|effort| Value::String(effort.to_owned()))
        })
        .or_else(|| {
            default
                .and_then(|mode| mode.get("reasoning_effort"))
                .cloned()
        })
        .or_else(|| {
            available_model
                .and_then(|model| model.get("defaultReasoningEffort"))
                .cloned()
        })
        .unwrap_or(Value::Null);
    Some(json!({
        "mode": "plan",
        "settings": {
            "model": model,
            "reasoning_effort": effort,
            "developer_instructions": Value::Null,
        }
    }))
}

fn preferred_codex_model(response: &Value) -> Option<&Value> {
    let models = response.get("data")?.as_array()?;
    models
        .iter()
        .find(|model| model.get("isDefault").and_then(Value::as_bool) == Some(true))
        .or_else(|| models.first())
}

pub(crate) fn approval_tool_context(
    method: &str,
    params: &Value,
    item_tools: &HashMap<String, (String, Value)>,
) -> (String, Value) {
    let item_id = params
        .get("itemId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if let Some(context) = item_tools.get(item_id) {
        return context.clone();
    }

    if method.contains("commandExecution") {
        (
            "Bash".to_owned(),
            json!({
                "command": params.get("command").cloned().unwrap_or(Value::Null),
                "cwd": params.get("cwd").cloned().unwrap_or(Value::Null),
                "reason": params.get("reason").cloned().unwrap_or(Value::Null),
            }),
        )
    } else {
        (
            "Edit".to_owned(),
            json!({
                "itemId": item_id,
                "reason": params.get("reason").cloned().unwrap_or(Value::Null),
                "grantRoot": params.get("grantRoot").cloned().unwrap_or(Value::Null),
            }),
        )
    }
}

pub(super) fn automatic_permission_decision(
    policy: &PermissionPolicy,
    tool_name: &str,
    input: &Value,
) -> Option<Decision> {
    match policy.decide(tool_name, input) {
        denied @ Decision::Deny(_) => Some(denied),
        Decision::Allow if policy.is_autonomous() || policy.role_allows(tool_name, input) => {
            Some(Decision::Allow)
        }
        Decision::Allow => None,
    }
}

pub(super) fn display_request_id(id: &Value) -> String {
    id.as_str()
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| id.to_string())
}

pub(super) fn format_rpc_error(error: &Value) -> String {
    error
        .get("message")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("Codex RPC error: {error}"))
}

pub(super) fn nonnegative_u64(value: Option<&Value>) -> u64 {
    value
        .and_then(Value::as_i64)
        .and_then(|value| u64::try_from(value).ok())
        .unwrap_or_default()
}

pub(super) fn missing_resume_thread(error: &AppError) -> bool {
    let message = error.to_string().to_ascii_lowercase();
    (message.contains("thread") || message.contains("rollout"))
        && (message.contains("not found")
            || message.contains("does not exist")
            || message.contains("no rollout found"))
}
