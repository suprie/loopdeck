use crate::config::AgentConfig;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Shared per-phase token budget for a streaming unattended turn.
///
/// Claude reports per-model-call usage, so that adapter adds deltas. Codex
/// reports a cumulative total, so that adapter raises the observed floor.
/// Keeping the counter outside either session also makes retries consume the
/// same phase budget instead of resetting the cap for every attempt.
#[derive(Clone, Debug)]
pub(crate) struct TokenBudget {
    cap: u64,
    used: Arc<AtomicU64>,
}

impl TokenBudget {
    pub(crate) fn new(cap: u64) -> Self {
        Self {
            cap,
            used: Arc::new(AtomicU64::new(0)),
        }
    }

    pub(crate) fn used(&self) -> u64 {
        self.used.load(Ordering::SeqCst)
    }

    /// Record usage that is incremental to everything observed so far.
    pub(crate) fn add(&self, tokens: u64) -> bool {
        let previous = self
            .used
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |used| {
                Some(used.saturating_add(tokens))
            })
            .unwrap_or_else(|used| used);
        previous.saturating_add(tokens) > self.cap
    }

    /// Record a provider-reported cumulative total without double-counting it.
    pub(crate) fn observe_total(&self, tokens: u64) -> bool {
        self.used.fetch_max(tokens, Ordering::SeqCst);
        self.used() > self.cap
    }

    pub(crate) fn exceeded_message(&self) -> String {
        format!(
            "phase token budget exceeded: {} > {}",
            self.used(),
            self.cap
        )
    }
}

pub(crate) trait CommandEnv {
    fn env<K, V>(&mut self, key: K, val: V) -> &mut Self
    where
        K: AsRef<std::ffi::OsStr>,
        V: AsRef<std::ffi::OsStr>;
}

impl CommandEnv for std::process::Command {
    fn env<K, V>(&mut self, key: K, val: V) -> &mut Self
    where
        K: AsRef<std::ffi::OsStr>,
        V: AsRef<std::ffi::OsStr>,
    {
        std::process::Command::env(self, key, val)
    }
}

impl CommandEnv for tokio::process::Command {
    fn env<K, V>(&mut self, key: K, val: V) -> &mut Self
    where
        K: AsRef<std::ffi::OsStr>,
        V: AsRef<std::ffi::OsStr>,
    {
        tokio::process::Command::env(self, key, val)
    }
}

/// A single assistant content block, recorded in **arrival order**.
///
/// This is the persistable/transcript mirror of the internal `ContentBlock`:
/// `ToolUse` carries its input as a JSON string (like `ToolCallRecord`) so the
/// shape round-trips cleanly through `active.jsonl`. Keeping the full ordered
/// sequence — rather than flattening it into separate `text` / `thinking` /
/// `tool_calls` fields — lets the UI render a turn exactly as it unfolded
/// (e.g. thinking → text → tool_use → thinking → text), instead of a fixed
/// grouping that loses the interleaving.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlockRecord {
    /// One `ContentBlock::Text` from an assistant message.
    Text { text: String },
    /// One `ContentBlock::Thinking` from an assistant message.
    Thinking { thinking: String },
    /// One `ContentBlock::ToolUse` from an assistant message.
    ToolUse {
        name: String,
        /// The raw tool input object, serialized to a JSON string.
        input: String,
    },
}

/// Structured result from a `call_agents` invocation.
#[derive(Debug, Clone, Serialize)]
pub struct AgentResponse {
    /// The concatenated text from assistant `text` blocks (streaming deltas).
    pub text: String,
    /// Raw thinking content, if the model returned it.
    pub thinking: Option<String>,
    /// The final `result` event's `result` field (the complete answer).
    pub result: String,
    /// Token usage and cost from the final `result` event.
    pub usage: Option<UsageInfo>,
    /// Whether the final result event indicated an error.
    pub is_error: bool,
    /// Wall-clock duration in milliseconds.
    pub duration_ms: u64,

    pub session_id: String,
    /// Tool calls the assistant made during the turn (name + input), in order.
    /// Captured so the transcript can record how the model reached its answer,
    /// not just the final summary text.
    pub tool_calls: Vec<crate::conversation::ToolCallRecord>,
    /// The assistant content blocks for the turn, in **arrival order**. This is
    /// the canonical, order-preserving view used for rendering; `text` /
    /// `thinking` / `tool_calls` above are kept as flattened conveniences and as
    /// a fallback for callers that don't yet consume `blocks`.
    pub blocks: Vec<ContentBlockRecord>,
    pub tasks: Vec<crate::conversation::TaskRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UsageInfo {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_cost_usd: f64,
}

/// Events emitted to the frontend via `Channel<ClaudeEvent>` during a
/// streaming turn. Each event maps to one content block from the NDJSON stream
/// (or the terminal `result`), so the UI can render tokens as they arrive.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClaudeEvent {
    /// A text delta — one `ContentBlock::Text` from an `assistant` message.
    TextDelta { text: String },
    /// A thinking delta — one `ContentBlock::Thinking` from an `assistant`
    /// message (only present when the model uses extended thinking).
    ThinkingDelta { thinking: String },
    /// A tool call — one `ContentBlock::ToolUse` from an `assistant` message.
    /// Surfaced so the UI can show live activity ("Reading X", "Editing Y")
    /// during long agentic turns where text deltas are sparse.
    ToolUse {
        name: String,
        /// The raw tool input object, serialized to a JSON string. The UI
        /// decides how much to show (path, command, etc.).
        input: String,
    },
    /// A task lifecycle event from a `tool_use_result.task` line — the agent
    /// created or updated a Task/TodoWrite item. Surfaced live so the streaming
    /// bubble can show "✓ Task #10 created: …" alongside tool activity, and
    /// persisted on the turn for replay. Foundation for a future Tasks panel.
    TaskUpdate {
        /// The structured task payload — id / subject / status. Mirrors
        /// `conversation::TaskRecord` so the persisted and live shapes match.
        task: crate::conversation::TaskRecord,
    },
    /// A permission decision made by the Selasar policy layer in response to a
    /// Claude `control_request`. Ephemeral — not part of the persisted
    /// transcript.
    ///
    /// **Three states for `decision`:**
    /// - `"pending"` — a mutating/executing tool (Bash/Edit/Write/…) needs
    ///   manual approval. Emitted BEFORE the `control_response` is written; the
    ///   read loop then parks until the user resolves it via
    ///   `agent_answer_permission`. The UI renders an Allow/Deny card and a
    ///   pending marker in the streaming bubble.
    /// - `"allow"` / `"deny"` — the final verdict. For manual-approval tools
    ///   this is emitted a second time (after the user's choice) so the UI's
    ///   pending marker becomes ✓/✗. For auto-decided tools (read-only tools
    ///   under allow-by-default, or destructive-floor denies) it's the only
    ///   emission and serves as post-hoc narration of the synchronous policy.
    PermissionRequest {
        request_id: String,
        tool_name: String,
        /// The raw tool input object, serialized to a JSON string.
        input: String,
        /// `"pending"` (awaiting user), `"allow"` / `"deny"` (resolved), or
        /// `"auto-allow"` (the autonomous-mode policy approved a floor-clearing
        /// mutating tool without parking). The UI uses `"auto-allow"` to tag
        /// unattended approvals in the transcript for the morning review.
        decision: String,
        /// Why Selasar allowed or denied. Empty for pending and plain allows.
        reason: String,
    },
    /// An `AskUserQuestion` tool call that needs the *human's* answer before
    /// the turn can proceed. Unlike `PermissionRequest` (auto-decided by the
    /// policy), this event is emitted **before** the `control_response` is
    /// written — the read loop parks on a oneshot until the frontend resolves
    /// it via the `agent_answer_question` command. Carries the structured
    /// questions/options so the UI can render option buttons directly.
    AskUserQuestion {
        /// Correlates to the originating `control_request`. The frontend echoes
        /// this back in `agent_answer_question`.
        request_id: String,
        /// Always `"AskUserQuestion"` — kept for symmetry with the wire shape.
        tool_name: String,
        /// The questions to surface, in order.
        questions: Vec<AskUserQuestionSpec>,
    },
    /// An `ExitPlanMode` tool call — Claude finished planning (while running
    /// under the CLI's `plan` permission mode, entered via
    /// `ClaudeSession::send_message_streaming`'s `plan_mode` flag) and wants to
    /// leave plan mode to start executing. Mirrors `PermissionRequest`'s
    /// pending/resolved shape rather than `AskUserQuestion`'s: there's no
    /// structured answer to feed back, just an allow/deny verdict, identical to
    /// a manual tool approval.
    ///
    /// **Four states for `decision`**, matching `PermissionRequest`:
    /// - `"pending"` — parked, awaiting the human's Approve/Reject via
    ///   `agent_answer_plan`. Emitted BEFORE the `control_response` is written.
    /// - `"allow"` — the human approved; the CLI's own `ExitPlanMode` handler
    ///   reverts the process out of plan mode.
    /// - `"deny"` — the human rejected (with optional feedback in `reason`);
    ///   the model stays in plan mode and is expected to revise and call
    ///   `ExitPlanMode` again.
    /// - `"auto-allow"` — an autonomous-mode project skipped the human review
    ///   entirely (same posture as `PermissionRequest`'s autonomous auto-allow).
    PlanApproval {
        request_id: String,
        /// The plan text Claude wrote, as passed to `ExitPlanMode`'s `plan`
        /// input field (markdown). Empty if the call was malformed.
        plan: String,
        /// `"pending"`, `"allow"`, `"deny"`, or `"auto-allow"`.
        decision: String,
        /// The human's feedback on a deny, surfaced to the model so it can
        /// revise the plan. Empty otherwise.
        reason: String,
    },
    /// The terminal event signalling the turn is complete. Carries the full
    /// aggregated `AgentResponse` so the UI can reconcile its streamed deltas
    /// and display usage/duration in a single payload.
    Result {
        /// Concatenated text from all text deltas in this turn.
        text: String,
        /// Aggregated thinking (if any). May be empty when thinking is absent.
        thinking: Option<String>,
        /// The final `result` field from the `result` event.
        result: String,
        /// Token usage + cost from the `result` event, when available.
        usage: Option<UsageInfo>,
        /// Whether this turn errored (from the `result` event).
        is_error: bool,
        /// Wall-clock duration of the turn in milliseconds.
        duration_ms: u64,
        /// The session id (drives `--resume`). Present on all assistant turns.
        session_id: String,
    },
    /// A transient provider error (e.g. `529 overloaded`) was hit and the turn
    /// is being retried after a backoff. Emitted *between* attempts on the
    /// streaming path, after the failed attempt's `Result` event but before the
    /// retry sends. Lets the UI show "Retrying 2/4 in 4s…" instead of a silent
    /// double-`Result`. The frontend treats the *final* `Result` (success or
    /// terminal failure) as authoritative.
    Retrying {
        /// 1-based index of the attempt that's about to run (e.g. `2` for the
        /// first retry after the initial attempt).
        attempt: u32,
        /// The configured maximum number of attempts.
        max_attempts: u32,
        /// The backoff duration in milliseconds that was slept before this event
        /// was emitted.
        backoff_ms: u64,
        /// The error message from the failed attempt that triggered the retry.
        error: String,
    },
}

/// One selectable option in an `AskUserQuestion` question.
///
/// Mirrors the wire shape of `AskUserQuestion`'s `options` array: a label the
/// user picks from, plus a longer description shown beneath it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AskUserQuestionOption {
    /// Short pickable text, e.g. `"suprie/ngopi-yuk"`.
    pub label: String,
    /// Longer explanation of what the option entails.
    pub description: String,
}

/// One question surfaced to the user via the `AskUserQuestion` tool.
///
/// Wire shape (under `control_request.request.input.questions[]`): `question`,
/// `header`, `options[]`, `multiSelect`. We deserialize the questions array
/// into these so the UI can render structured option buttons rather than a
/// flattened string.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AskUserQuestionSpec {
    /// The full question text. Also the key used in the `answers` map sent back
    /// to Claude (`answers: { "<question>": <label|labels> }`).
    pub question: String,
    /// Short tag rendered as a chip above the question (e.g. `"GitHub Repo"`).
    pub header: String,
    /// The selectable options.
    pub options: Vec<AskUserQuestionOption>,
    /// Whether the user may select multiple options (checkbox vs radio UX).
    #[serde(rename = "multiSelect")]
    pub multi_select: bool,
}

/// Parse the `questions` array out of an `AskUserQuestion` tool input.
///
/// Returns an empty vec on any shape mismatch (and the caller falls back to a
/// deny), so a malformed request can't panic the read loop. Used by
/// `ClaudeSession::answer_control_request` to build the `AskUserQuestion` event.
pub(crate) fn parse_ask_user_questions(input: &serde_json::Value) -> Vec<AskUserQuestionSpec> {
    let Some(arr) = input.get("questions").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|q| serde_json::from_value::<AskUserQuestionSpec>(q.clone()).ok())
        .collect()
}

/// Extract the plan text out of an `ExitPlanMode` tool input (`{"plan": "…"}`).
///
/// Returns `None` when the field is absent, non-string, or blank — the caller
/// (`ClaudeSession::answer_plan_approval`) falls back to an empty plan rather
/// than failing the whole request, since a malformed plan is still worth
/// surfacing to the user (better an empty card than a silent deny with no
/// explanation).
pub(crate) fn parse_exit_plan(input: &serde_json::Value) -> Option<String> {
    let plan = input.get("plan")?.as_str()?.trim();
    if plan.is_empty() {
        return None;
    }
    Some(plan.to_string())
}

// The `--output-format stream-json` flag produces one JSON object per line.
// We only model the fields we care about; serde ignores the rest.

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
pub(crate) enum StreamEvent {
    #[serde(rename = "system")]
    System,
    #[serde(rename = "assistant")]
    Assistant {
        message: AssistantMessage,
        session_id: String,
    },

    #[serde(rename = "result")]
    Result {
        result: String,
        is_error: bool,
        duration_ms: u64,
        #[serde(default)]
        total_cost_usd: Option<f64>,
        #[serde(default)]
        usage: Option<RawUsage>,
    },

    /// A `type: "user"` event carrying a `tool_use_result` for the
    /// Task/TodoWrite tool. Despite the `user` role, this is NOT a human turn —
    /// it's the tool's structured result routed back through the user role by
    /// Claude's stream protocol. We model it distinctly so the read loop never
    /// confuses it with real user input, and so its task payload can be
    /// surfaced + persisted.
    ///
    /// Only the task-bearing shape is modelled today; other `tool_use_result`
    /// payloads (file reads, command output) are still skipped as before, since
    /// their content already reaches us via the assistant `tool_use` block.
    #[serde(rename = "user")]
    ToolResult {
        /// The tool result body. `task` is populated when the originating tool
        /// was Task/TodoWrite; serde ignores the rest of the wire shape.
        #[serde(default)]
        tool_use_result: Option<ToolUseResult>,
        /// The `message.content[]` of the user event — each `tool_result`
        /// entry's plain text. We keep it because a `TaskCreate` result names its
        /// action only here, not in the structured `task` object. Read by
        /// `task_status_from`.
        #[serde(default)]
        message: Option<UserMessage>,
    },

    /// A permission/approval request emitted via `--permission-prompt-tool stdio`.
    ///
    /// Claude sends this whenever a tool call doesn't match an allow rule, and
    /// then **blocks** until we write back a `control_response` with the same
    /// `request_id`. Before this variant existed, the read loop silently
    /// skipped these lines (they didn't match any known `type`) and Claude
    /// hung forever waiting for a response — see `claude_session.rs`.
    #[serde(rename = "control_request")]
    ControlRequest {
        /// Correlates the request to our response. Claude matches its next
        /// action off this id.
        request_id: String,
        /// The request body — we only model the fields we act on; serde
        /// ignores the rest (permission_suggestions, display_name, …).
        request: ControlRequestBody,
    },

    /// A `control_response` line — claude's reply to a `control_request`
    /// **we** sent. Only `set_permission_mode` currently reads this back
    /// (`ClaudeSession::write_set_permission_mode`); the `interrupt` subtype
    /// we also send has no reply and is fire-and-forget. Modeled so a
    /// CLI-side rejection (the installed CLI has explicit reject paths for
    /// `set_permission_mode`, e.g. "onSetPermissionMode callback not
    /// registered") surfaces as an error instead of being silently assumed
    /// to have succeeded once the request_id write itself didn't error.
    #[serde(rename = "control_response")]
    ControlResponse { response: ControlResponseBody },
}

/// The body of a `control_response` line — the inner `response` object.
///
/// Wire shape: `{"subtype":"success","request_id":"…"}` on success, or
/// `{"subtype":"error","request_id":"…","error":"…"}` on rejection. Lenient
/// on missing fields (defaults to empty/`None`) so a shape we don't fully
/// recognize still deserializes rather than being silently dropped as an
/// unparseable line.
#[derive(Debug, Deserialize)]
pub(crate) struct ControlResponseBody {
    #[serde(default)]
    pub(crate) subtype: String,
    #[serde(default)]
    pub(crate) request_id: String,
    #[serde(default)]
    pub(crate) error: Option<String>,
}

/// The body of a `control_request`. Only the `permission`/`can_use_tool`
/// subtype is modelled; `subtype` is kept as a free-form string so a future
/// subtype (e.g. a user-input prompt) deserializes instead of failing.
#[derive(Debug, Deserialize)]
pub(crate) struct ControlRequestBody {
    /// e.g. `"can_use_tool"`. We don't match on it yet — recorded for logs
    /// and assertions in tests, not read by production code.
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) subtype: String,
    /// Tool name, e.g. "Bash", "Edit". Falls back to empty if absent.
    #[serde(default)]
    pub(crate) tool_name: String,
    /// The raw tool input object (e.g. `{"command":"git add ."}`).
    #[serde(default = "default_tool_input")]
    pub(crate) input: serde_json::Value,
    /// The originating tool_use id, when present. Useful for log correlation.
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) tool_use_id: Option<String>,
}

/// The response we write back to Claude's stdin in reply to a `control_request`.
///
/// Wire shape (per the Claude control protocol):
/// ```json
/// { "type":"control_response", "response": {
///     "subtype":"success", "request_id":"<id>",
///     "response": { "behavior":"allow", "updatedInput": { … } }   // or
///     "response": { "behavior":"deny", "message":"…" }
/// }}
/// ```
/// The CLI's response schema requires `updatedInput` on every allow and
/// `message` on every deny; a bare `{ "behavior":"allow" }` is rejected
/// before the tool runs. Matched by `request_id`, not tool_use_id. Built from
/// a `Decision` so the `permission` module stays the single source of policy
/// truth. Plain approvals echo the original tool input; `AskUserQuestion`
/// rewrites it to carry the user's answers (per the Claude Code "Handle
/// approvals and user input" protocol).
pub(crate) struct ControlResponsePayload {
    request_id: String,
    behavior: &'static str,
    /// Present on deny — Claude surfaces this to the model as the reason.
    message: Option<String>,
    /// Present on allow — the tool input to execute. Plain approvals echo the
    /// originating input; `AskUserQuestion` rewrites it with the user's
    /// answers. Serialized as `response.response.updatedInput`.
    updated_input: Option<serde_json::Value>,
}

impl ControlResponsePayload {
    pub(crate) fn allow(request_id: impl Into<String>, updated_input: serde_json::Value) -> Self {
        Self {
            request_id: request_id.into(),
            behavior: "allow",
            message: None,
            updated_input: Some(updated_input),
        }
    }

    pub(crate) fn deny(request_id: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            request_id: request_id.into(),
            behavior: "deny",
            message: Some(reason.into()),
            updated_input: None,
        }
    }

    /// Allow the tool call but rewrite its input before it runs. Used to feed
    /// the user's answers back into `AskUserQuestion` — Claude executes the
    /// tool with `updated_input` (which contains `answers`), reads the result,
    /// and continues the turn. Every allow carries `updatedInput`, so this is
    /// a named alias for `allow()` at rewrite call sites.
    pub(crate) fn allow_with_updated_input(
        request_id: impl Into<String>,
        updated_input: serde_json::Value,
    ) -> Self {
        Self::allow(request_id, updated_input)
    }

    /// Serialize to the single NDJSON line to write to stdin (trailing `\n`
    /// added by the caller).
    pub(crate) fn to_json(&self) -> serde_json::Value {
        // The CLI schema requires `updatedInput` for allow and `message` for
        // deny. Constructors populate the matching field; the empty fallbacks
        // keep a malformed payload off the wire if a future caller bypasses
        // them.
        let inner = if self.behavior == "allow" {
            serde_json::json!({
                "behavior": "allow",
                "updatedInput": self
                    .updated_input
                    .clone()
                    .unwrap_or_else(|| serde_json::json!({})),
            })
        } else {
            serde_json::json!({
                "behavior": self.behavior,
                "message": self.message.clone().unwrap_or_default(),
            })
        };
        serde_json::json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": self.request_id,
                "response": inner,
            }
        })
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct AssistantMessage {
    pub(crate) content: Vec<ContentBlock>,
    /// Claude's stream-json assistant messages carry usage for that model
    /// invocation. Unlike the terminal result total, this arrives early enough
    /// to stop an agentic turn between tool calls.
    #[serde(default)]
    pub(crate) usage: Option<RawUsage>,
}

/// The `tool_use_result` body of a `type: "user"` tool-result event.
///
/// Only the `task` field is modelled — it's the structured payload the
/// Task/TodoWrite tool returns. Other tools' result bodies are ignored (their
/// content already arrives via the assistant `tool_use` block), so this is a
/// narrow lens rather than a general tool-result decoder.
#[derive(Debug, Deserialize)]
pub(crate) struct ToolUseResult {
    #[serde(default)]
    pub(crate) task: Option<TaskWire>,
}

/// The structured task payload inside a `tool_use_result`.
///
/// Wire shape (under `tool_use_result.task`): `id` + `subject`, plus `status`
/// on `TaskGet` results. `TaskCreate` results have no `status`, so their action
/// is read from the surrounding text content by `task_status_from`.
#[derive(Debug, Deserialize)]
pub(crate) struct TaskWire {
    #[serde(default)]
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) subject: String,
    #[serde(default)]
    pub(crate) status: Option<String>,
}

/// The `message.content[]` entry of a `type: "user"` tool-result event.
///
/// Each entry is a `tool_result` carrying plain-text `content`. We extract the
/// text to read the action when the structured `task` object has no `status`. Other shapes are ignored via the catch-all.
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
pub(crate) enum UserContentItem {
    #[serde(rename = "tool_result")]
    ToolResult {
        #[serde(default)]
        content: serde_json::Value,
    },
    /// Any other shape — ignored. Keeping a catch-all (rather than failing)
    /// means a new content-item type can't break parsing.
    #[serde(other)]
    Other,
}

/// The `message` envelope of a `type: "user"` event.
///
/// Mirrors `AssistantMessage`'s shape but for the user role: a `content` array
/// whose entries are `tool_result` items (or other shapes we ignore). Used only
/// to mine the create/update verb text from task tool results.
#[derive(Debug, Deserialize)]
pub(crate) struct UserMessage {
    #[serde(default)]
    pub(crate) content: Vec<UserContentItem>,
}

/// Read the plain-text content out of a `tool_result` content item, regardless
/// of whether it's a string or an array of `{type:"text", text:"…"}` blocks
/// (Claude uses both shapes). Returns `None` for non-text payloads.
fn user_content_item_text(content: &serde_json::Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    if let Some(arr) = content.as_array() {
        let mut texts = Vec::new();
        for item in arr {
            if item.get("type").and_then(|v| v.as_str()) == Some("text") {
                if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                    texts.push(t.to_string());
                }
            }
        }
        if !texts.is_empty() {
            return Some(texts.join("\n"));
        }
    }
    None
}

/// Status for a task result whose action we can't identify. Kept distinct from
/// `"updated"` so ambiguity stays visible in the panel and transcript.
const TASK_STATUS_UNKNOWN: &str = "unknown";

/// Read the action from a result shaped `Task #<id> <action>[ successfully][: <subject>]`.
///
/// Only the words between the id and the first `:` are compared, and they must
/// match in full, so words in a subject or description never pick the status.
fn task_status_from(text: &str, id: &str) -> &'static str {
    let action = text
        .lines()
        .next()
        .and_then(|line| line.trim().strip_prefix("Task #"))
        .and_then(|rest| rest.strip_prefix(id))
        .and_then(|rest| rest.strip_prefix(' '))
        .map(|rest| rest.split(':').next().unwrap_or(rest).trim())
        .map(|action| action.strip_suffix(" successfully").unwrap_or(action));
    match action {
        Some("created") => "created",
        Some("updated" | "modified") => "updated",
        Some("completed" | "done") => "completed",
        Some("deleted" | "removed") => "deleted",
        _ => TASK_STATUS_UNKNOWN,
    }
}

/// Extract a `TaskRecord` from a parsed `StreamEvent::ToolResult`, if it
/// carries a task payload.
///
/// Single source of truth for "tool-result line → task record" so the live
/// streaming path (`send_message_streaming`) and the accumulator
/// (`ingest_event`) can't drift apart — both call this. Returns `None` for
/// tool results without a task (the common case: file reads, command output).
pub(crate) fn extract_task_from_tool_result(
    event: &StreamEvent,
) -> Option<crate::conversation::TaskRecord> {
    let StreamEvent::ToolResult {
        tool_use_result,
        message,
    } = event
    else {
        return None;
    };
    let TaskWire {
        id,
        subject,
        status,
    } = tool_use_result.as_ref()?.task.as_ref()?;
    if id.is_empty() && subject.is_empty() {
        return None;
    }
    let status = match status.as_deref() {
        Some(status) if !status.is_empty() => status,
        _ => message
            .as_ref()
            .and_then(|m| {
                m.content.iter().find_map(|item| match item {
                    UserContentItem::ToolResult { content } => user_content_item_text(content),
                    _ => None,
                })
            })
            .map_or(TASK_STATUS_UNKNOWN, |text| task_status_from(&text, id)),
    }
    .to_string();
    Some(crate::conversation::TaskRecord {
        id: id.clone(),
        subject: subject.clone(),
        status,
    })
}

/// Extract a `TaskRecord` from an assistant `tool_use` block, if it is a
/// `TaskUpdate` call.
///
/// This is the *second* task signal — the first is `extract_task_from_tool_result`
/// above, which fires on a `TaskCreate` **result** (`tool_use_result.task`). But
/// Claude's `TaskUpdate` tool carries its state change in the **call input**
/// (`{taskId, status}`), not in the result payload: when the agent marks a task
/// in_progress / completed / deleted, the result echoes nothing we can parse as a
/// task, so without this helper every update was dropped (the TaskPanel froze at
/// "created" forever).
///
/// Reads `taskId` + `status` + optional `subject` straight off the structured
/// input. `subject` is usually absent on an update (only the status changes), so
/// the frontend merges it onto the prior record rather than blanking it — see
/// `streamingState.applyTask`. Returns `None` for any other tool name
/// (including `TaskCreate`, whose input has no id).
pub(crate) fn extract_task_from_tool_use(
    name: &str,
    input: &serde_json::Value,
) -> Option<crate::conversation::TaskRecord> {
    if name != "TaskUpdate" {
        return None;
    }
    let id = input.get("taskId").and_then(|v| v.as_str())?.to_string();
    if id.is_empty() {
        return None;
    }
    let subject = input
        .get("subject")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    // `status` is required-by-convention on TaskUpdate but the schema only
    // mandates `taskId`; fall back to "updated" so the panel always has a label
    // even for a malformed/best-effort call.
    let status = input
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("updated")
        .to_string();
    Some(crate::conversation::TaskRecord {
        id,
        subject,
        status,
    })
}

/// Default for `ContentBlock::ToolUse::input` when the block omits it.
/// An empty object (not `null`) so downstream `input["field"]` lookups are safe.
fn default_tool_input() -> serde_json::Value {
    serde_json::json!({})
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
pub(crate) enum ContentBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "thinking")]
    Thinking { thinking: String },
    // `name` is always present on a tool_use block; `input` may be absent or
    // null in edge cases, so default to an empty object. We capture both so
    // the streaming UI can show live activity during agentic turns.
    #[serde(rename = "tool_use")]
    ToolUse {
        #[serde(default)]
        name: String,
        #[serde(default = "default_tool_input")]
        input: serde_json::Value,
    },
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawUsage {
    pub(crate) input_tokens: u64,
    pub(crate) output_tokens: u64,
}

/// Incrementally accumulate stream events into an `AgentResponse`.
///
/// Shared between `parse_response` (which drains a full NDJSON blob at once)
/// and `ClaudeSession::send_message` (which feeds events line-by-line as they
/// arrive over the persistent process's stdout). Keeping one accumulation
/// implementation means the two paths can never drift.
#[derive(Default)]
pub(crate) struct ResponseAccumulator {
    text: String,
    thinking: Option<String>,
    result_text: String,
    is_error: bool,
    duration_ms: u64,
    usage: Option<UsageInfo>,
    session_id: String,
    /// Tool calls collected from assistant `tool_use` blocks, in arrival order.
    /// Populated alongside the live ClaudeEvent::ToolUse emissions so the
    /// persisted transcript can record how the model reached its answer.
    tool_calls: Vec<crate::conversation::ToolCallRecord>,
    /// The assistant content blocks for the turn, in **arrival order**. Each
    /// `ContentBlock` from each assistant message is pushed here as it's
    /// ingested, so the flattened `text`/`thinking`/`tool_calls` fields above
    /// can be reconstructed *without* losing how the blocks interleaved.
    blocks: Vec<ContentBlockRecord>,
    /// Task lifecycle events (`tool_use_result.task`) collected from `type:
    /// "user"` tool-result lines, in arrival order. Populated alongside the
    /// live ClaudeEvent::TaskUpdate emissions so the persisted transcript
    /// records task creates / updates.
    tasks: Vec<crate::conversation::TaskRecord>,
    /// Running byte total of the accumulated content strings (text, thinking,
    /// tool-call input, task payloads). Bounded by [`crate::limits::ACCUMULATOR_MAX_BYTES`]
    /// (PRD FR4) so a runaway agent turn can't grow the persisted response
    /// without limit. `blocks` mirror the same content and are bounded
    /// separately by [`crate::limits::ACCUMULATOR_MAX_BLOCKS`].
    bytes: usize,
    /// Set once [`ACCUMULATOR_MAX_BLOCKS`] or [`ACCUMULATOR_MAX_BYTES`] is
    /// breached. Further content is dropped; [`finish`] / [`clone_partial`]
    /// stamp a truncation marker so the (persisted + streamed) result shows the
    /// turn was bounded. The terminal `Result` fields are still recorded.
    over_limit: bool,
}

/// Truncation marker appended to the `result` text when the accumulator hit a
/// block/byte budget (PRD FR4). Visible in both the transcript and the streamed
/// `ClaudeEvent::Result` so the user can tell the response was bounded.
const ACCUMULATOR_TRUNCATION_MARKER: &str =
    "\n\n[Selasar: response truncated — exceeded block or byte accumulation limit]";

impl ResponseAccumulator {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Whether the accumulator has breached a block/byte budget (PRD FR4).
    /// Once true, [`ingest_event`] drops further content pushes (the terminal
    /// `Result` fields are still recorded) and sets [`over_limit`] so the
    /// finished response carries a truncation marker.
    fn at_limit(&self) -> bool {
        self.over_limit
            || self.blocks.len() >= crate::limits::ACCUMULATOR_MAX_BLOCKS
            || self.bytes >= crate::limits::ACCUMULATOR_MAX_BYTES
    }

    /// Feed one parsed stream event. Returns true if this event was the
    /// terminal `Result` event — callers drive their read loop off this.
    #[must_use]
    pub(crate) fn ingest_event(&mut self, event: StreamEvent) -> bool {
        match event {
            StreamEvent::Assistant {
                message,
                session_id: sid,
            } => {
                for block in message.content {
                    // Budget guard (PRD FR4): once a block/byte ceiling is
                    // breached, stop ingesting further content for this turn —
                    // drop the remaining blocks, record the breach, and keep
                    // the session_id (still set below). The terminal Result
                    // event is unaffected, so the turn finishes naturally with
                    // a truncated response rather than aborting mid-stream.
                    if self.at_limit() {
                        self.over_limit = true;
                        break;
                    }
                    match block {
                        ContentBlock::Text { text: t } => {
                            self.bytes += t.len();
                            self.text.push_str(&t);
                            self.blocks.push(ContentBlockRecord::Text { text: t });
                        }
                        ContentBlock::Thinking { thinking: th } => {
                            self.bytes += th.len();
                            self.thinking.get_or_insert_default().push_str(&th);
                            self.blocks
                                .push(ContentBlockRecord::Thinking { thinking: th });
                        }
                        // Capture tool calls for the aggregated response so the
                        // transcript records them. Live streaming still emits
                        // ClaudeEvent::ToolUse separately in send_message_streaming.
                        //
                        // `AskUserQuestion` is intentionally NOT persisted as a
                        // tool_use block: it's surfaced to the user via the
                        // pinned question card (driven by the
                        // `ask_user_question` channel event), and a persisted
                        // `› AskUserQuestion · {json}` row would just be noise
                        // on reload. Skip both `tool_calls` and `blocks`.
                        ContentBlock::ToolUse { name, input } => {
                            if name == "AskUserQuestion" {
                                continue;
                            }
                            let input_str = input.to_string();
                            self.bytes += name.len() + input_str.len();
                            self.tool_calls.push(crate::conversation::ToolCallRecord {
                                name: name.clone(),
                                input: input_str.clone(),
                            });
                            self.blocks.push(ContentBlockRecord::ToolUse {
                                name: name.clone(),
                                input: input_str,
                            });
                            // TaskUpdate carries its state change in the *call*
                            // input, so capture it here (mirrors the live
                            // emission in send_message_streaming). TaskCreate's
                            // id+subject arrive via the tool *result* path below.
                            if let Some(task) = extract_task_from_tool_use(&name, &input) {
                                self.bytes +=
                                    task.id.len() + task.subject.len() + task.status.len();
                                self.tasks.push(task);
                            }
                        }
                    }
                }
                self.session_id = sid;
                false
            }
            StreamEvent::Result {
                result: r,
                is_error: e,
                duration_ms: d,
                total_cost_usd,
                usage: u,
            } => {
                self.result_text = r;
                self.is_error = e;
                self.duration_ms = d;
                self.usage = u.map(|u| UsageInfo {
                    input_tokens: u.input_tokens,
                    output_tokens: u.output_tokens,
                    total_cost_usd: total_cost_usd.unwrap_or(0.0),
                });
                true
            }
            StreamEvent::System => false,
            // Control requests are answered inline in the read loop
            // (`send_message[_streaming]`) before reaching the accumulator — by
            // the time we get here, the response has already been written. They
            // never carry assistant content and are never terminal, so this arm
            // is a no-op that exists to keep the match exhaustive.
            StreamEvent::ControlRequest { .. } => false,
            // A `control_response` line — the reply to a `control_request` we
            // sent. `write_set_permission_mode` consumes these directly via
            // its own dedicated read, ahead of the accumulator ever seeing
            // stream lines for a turn; this arm exists only to keep the match
            // exhaustive (a response line seen here — e.g. a stray echo
            // outside that dedicated wait — is harmless to ignore).
            StreamEvent::ControlResponse { .. } => false,
            // A `type: "user"` tool-result line. We only act on the
            // task-bearing shape: extract the structured task via the shared
            // helper (same one the streaming path uses for the live event) and
            // push a `TaskRecord`. Other tool results (file reads, command
            // output) are silently ignored here — their content already reached
            // us via the assistant `tool_use` block.
            StreamEvent::ToolResult { .. } => {
                if let Some(task) = extract_task_from_tool_result(&event) {
                    self.tasks.push(task);
                }
                false
            }
        }
    }

    /// Produce the final response. Returns `None` if we never saw any
    /// assistant text or a result event — useful for the caller to detect
    /// "claude produced nothing".
    pub(crate) fn finish(mut self) -> Option<AgentResponse> {
        if self.result_text.is_empty() && self.text.is_empty() {
            return None;
        }
        // Stamp the truncation marker (PRD FR4) onto the visible result text so
        // the user/transcript can see the turn was bounded by a block/byte
        // ceiling. `result_text` is set by the terminal Result event; if it's
        // empty the marker alone still surfaces the condition.
        if self.over_limit {
            self.result_text.push_str(ACCUMULATOR_TRUNCATION_MARKER);
        }

        Some(AgentResponse {
            text: self.text,
            thinking: self.thinking,
            result: self.result_text,
            usage: self.usage,
            is_error: self.is_error,
            duration_ms: self.duration_ms,
            session_id: self.session_id,
            tool_calls: self.tool_calls,
            blocks: self.blocks,
            tasks: self.tasks,
        })
    }

    /// Snapshot the accumulator's state as a partial `AgentResponse`.
    ///
    /// Used by the streaming loop on graceful interrupt: the terminal `result`
    /// event never arrives (the turn was stopped), so we synthesize one from
    /// whatever was accumulated so far and emit it as a `ClaudeEvent::Result`
    /// so the frontend reconciles (clears the streaming bubble + reloads the
    /// transcript). `result_text` is empty until the real result event, so the
    /// caller stamps a "(interrupted)" marker onto the synthesized result.
    pub(crate) fn clone_partial(&self) -> AgentResponse {
        // Stamp the truncation marker (PRD FR4) so an interrupted turn that had
        // already breached a budget still surfaces it in the synthesized result.
        let mut result = self.result_text.clone();
        if self.over_limit {
            result.push_str(ACCUMULATOR_TRUNCATION_MARKER);
        }
        AgentResponse {
            text: self.text.clone(),
            thinking: self.thinking.clone(),
            result,
            usage: self.usage.clone(),
            is_error: self.is_error,
            duration_ms: self.duration_ms,
            session_id: self.session_id.clone(),
            tool_calls: self.tool_calls.clone(),
            blocks: self.blocks.clone(),
            tasks: self.tasks.clone(),
        }
    }
}

/// Parse a single NDJSON line into a `StreamEvent`, if it is one.
///
/// Non-JSON / unrecognized lines (blank lines, stray stderr leaking into the
/// stream, etc.) silently yield `None` — callers decide whether to skip or err.
pub(crate) fn parse_stream_line(line: &str) -> Option<StreamEvent> {
    serde_json::from_str::<StreamEvent>(line.trim()).ok()
}

/// Parse a full NDJSON string into a structured `AgentResponse`.
///
/// Test-only helper: drains a canned NDJSON blob into one `AgentResponse`. The
/// production paths feed the `ResponseAccumulator` line-by-line as events
/// arrive, so this whole-blob entry point has no non-test caller.
#[cfg(test)]
fn parse_response(ndjson: &str) -> Option<AgentResponse> {
    let mut acc = ResponseAccumulator::new();
    for line in ndjson.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(event) = parse_stream_line(line) {
            // The returned "is_result" flag is meaningless here: we drain the
            // whole blob regardless. Batch parse doesn't short-circuit.
            let _ = acc.ingest_event(event);
        }
    }
    acc.finish()
}

/// Apply agent config as environment variables on a `Command`.
///
/// Extracted for testability — allows verifying env vars without spawning.
/// Also reused by `ClaudeSession::spawn`, so both the single-shot
/// (`call_agents`) and persistent (`ClaudeSession`) paths stay in sync.
///
/// If `model` is unset, a default is injected so the `claude` CLI doesn't
/// silently fall back to an unknown model — the default is logged at spawn
/// and can be overridden from Settings.
pub(crate) fn apply_agent_config<C: CommandEnv>(cmd: &mut C, agent_config: &AgentConfig) {
    if let Some(auth_token) = &agent_config.auth_token {
        cmd.env("ANTHROPIC_AUTH_TOKEN", auth_token);
    }

    if let Some(base_url) = &agent_config.base_url {
        cmd.env("ANTHROPIC_BASE_URL", base_url);
    }

    // Fall back to a default model so the CLI never uses an unknown one
    // silently. The user can override in Settings or via ANTHROPIC_MODEL
    // in their shell env (which the child inherits if we don't set it).
    let model = agent_config.model.as_deref().unwrap_or(DEFAULT_MODEL);
    cmd.env("ANTHROPIC_MODEL", model);

    if let Some(effort) = &agent_config.effort {
        cmd.env("CLAUDE_CODE_EFFORT_LEVEL", effort);
    }
}

/// Default model id used when `AgentConfig.model` is unset. Mirrors the
/// documented default in `.env.example`.
pub const DEFAULT_MODEL: &str = "claude-sonnet-4-5";

#[cfg(test)]
mod tests;
