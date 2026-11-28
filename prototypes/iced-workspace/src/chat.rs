use iced::{
    futures::{SinkExt, Stream, channel::mpsc},
    stream,
};
use serde_json::{Value, json};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{ChildStdin, ChildStdout, Command},
    time::timeout,
};

const TURN_TIMEOUT: Duration = Duration::from_secs(300);
const TURN_REQUEST: u32 = 3;

#[derive(Debug, Clone)]
pub enum Update {
    Delta { item: String, text: String },
    ItemCompleted { item: String, text: String },
    Tool(ToolCall),
    Finished(Result<String, String>),
}

#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub detail: Option<String>,
    pub status: ToolStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Running,
    Done,
    Failed,
    Declined,
    Unfinished,
}

impl ToolStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Done => "Done",
            Self::Failed => "Failed",
            Self::Declined => "Declined",
            Self::Unfinished => "Unfinished",
        }
    }
}

impl ToolCall {
    fn from_item(item: &Value, completed: bool) -> Option<Self> {
        let tool = field(item, "/tool");
        let (name, detail) = match field(item, "/type")? {
            "commandExecution" => ("Shell command".into(), field(item, "/command")),
            "fileChange" => ("File changes".into(), field(item, "/changes/0/path")),
            "mcpToolCall" => (
                format!(
                    "{} · {}",
                    field(item, "/server").unwrap_or("MCP"),
                    tool.unwrap_or("Tool")
                ),
                None,
            ),
            "dynamicToolCall" => (tool.unwrap_or("Tool").into(), None),
            "collabAgentToolCall" => ("Subagent tool".into(), tool),
            "webSearch" => ("Web search".into(), field(item, "/query")),
            "imageView" => ("View image".into(), field(item, "/path")),
            "imageGeneration" => ("Generate image".into(), None),
            "sleep" => ("Wait".into(), None),
            _ => return None,
        };

        let status = match field(item, "/status") {
            Some("failed") => ToolStatus::Failed,
            Some("declined") => ToolStatus::Declined,
            _ if item.get("success").and_then(Value::as_bool) == Some(false)
                || item
                    .get("exitCode")
                    .and_then(Value::as_i64)
                    .is_some_and(|code| code != 0) =>
            {
                ToolStatus::Failed
            }
            _ if completed => ToolStatus::Done,
            _ => ToolStatus::Running,
        };

        Some(Self {
            id: field(item, "/id")?.to_owned(),
            name,
            detail: detail
                .filter(|text| !text.trim().is_empty())
                .map(str::to_owned),
            status,
        })
    }
}

pub fn ask(path: PathBuf, thread_id: Option<String>, prompt: String) -> impl Stream<Item = Update> {
    stream::channel(32, async move |mut updates| {
        let result = timeout(
            TURN_TIMEOUT,
            run_turn(&path, thread_id.as_deref(), &prompt, &mut updates),
        )
        .await
        .unwrap_or_else(|_| Err("Codex took more than five minutes to finish this turn.".into()));

        let _ = updates.send(Update::Finished(result)).await;
    })
}

async fn run_turn(
    path: &Path,
    previous_thread: Option<&str>,
    prompt: &str,
    updates: &mut mpsc::Sender<Update>,
) -> Result<String, String> {
    let binary = codex_binary()
        .ok_or("Could not find an installed Codex CLI. Make sure codex is on PATH.")?;
    let mut child = Command::new(binary)
        .current_dir(path)
        .args([
            "app-server",
            "--listen",
            "stdio://",
            "-c",
            "sandbox_mode=\"read-only\"",
            "-c",
            "approval_policy=\"never\"",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("Could not start the Codex app server: {error}"))?;

    let mut server = AppServer {
        input: child.stdin.take().ok_or("Could not open Codex stdin.")?,
        output: BufReader::new(child.stdout.take().ok_or("Could not open Codex stdout.")?).lines(),
    };

    let result = server.turn(path, previous_thread, prompt, updates).await;
    drop(server);
    // Give Codex time to close its rollout before another process resumes it.
    let _ = timeout(Duration::from_secs(2), child.wait()).await;
    result
}

fn codex_binary() -> Option<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path)
        .chain(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from))
        .filter(|directory| directory.is_absolute() && !directory.ends_with("node_modules/.bin"))
        .map(|directory| directory.join("codex"))
        .find(|candidate| {
            fs::metadata(candidate).is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
}

struct AppServer {
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
}

impl AppServer {
    async fn turn(
        &mut self,
        path: &Path,
        previous_thread: Option<&str>,
        prompt: &str,
        updates: &mut mpsc::Sender<Update>,
    ) -> Result<String, String> {
        self.write(json!({
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": {
                    "name": "loopdeck_iced",
                    "title": "LoopDeck Iced",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }
        }))
        .await?;
        self.response(1).await?;
        self.write(json!({ "method": "initialized", "params": {} }))
            .await?;

        let mut params = json!({
            "cwd": path,
            "approvalPolicy": "never",
            "sandbox": "read-only",
        });
        let method = if let Some(thread) = previous_thread {
            params["threadId"] = json!(thread);
            "thread/resume"
        } else {
            "thread/start"
        };

        self.write(json!({ "id": 2, "method": method, "params": params }))
            .await?;
        let result = self.response(2).await?;
        let thread = field(&result, "/thread/id").ok_or("Codex did not return a thread ID.")?;

        self.write(json!({
            "id": TURN_REQUEST,
            "method": "turn/start",
            "params": {
                "threadId": thread,
                "cwd": path,
                "approvalPolicy": "never",
                "sandboxPolicy": { "type": "readOnly" },
                "input": [{ "type": "text", "text": prompt, "text_elements": [] }]
            }
        }))
        .await?;

        let mut early_notifications = Vec::new();
        let turn_id = loop {
            let message = self.read().await?;
            if is_response(&message, TURN_REQUEST) {
                let result = response_result(message)?;
                break field(&result, "/turn/id")
                    .ok_or("Codex did not return a turn ID.")?
                    .to_owned();
            }
            if is_turn_notification(&message) {
                early_notifications.push(message);
            }
        };
        let mut early_notifications = early_notifications.into_iter();
        let turn = Turn {
            thread,
            id: &turn_id,
        };

        loop {
            let message = match early_notifications.next() {
                Some(message) => message,
                None => self.read().await?,
            };
            if let Some(event) = turn.notification(&message) {
                match event? {
                    TurnEvent::Update(update) => updates
                        .send(update)
                        .await
                        .map_err(|_| "The chat window closed.".to_owned())?,
                    TurnEvent::Completed => return Ok(thread.to_owned()),
                }
            }
        }
    }

    async fn response(&mut self, id: u32) -> Result<Value, String> {
        loop {
            let message = self.read().await?;
            if is_response(&message, id) {
                return response_result(message);
            }
        }
    }

    async fn write(&mut self, message: Value) -> Result<(), String> {
        let mut line = message.to_string();
        line.push('\n');
        self.input
            .write_all(line.as_bytes())
            .await
            .map_err(|error| format!("Could not send a message to Codex: {error}"))
    }

    async fn read(&mut self) -> Result<Value, String> {
        loop {
            let line = self
                .output
                .next_line()
                .await
                .map_err(|error| format!("Could not read a message from Codex: {error}"))?
                .ok_or("Codex exited before completing the turn.")?;
            let message: Value = serde_json::from_str(&line)
                .map_err(|error| format!("Codex sent an invalid message: {error}"))?;
            if let (Some(id), Some(_)) = (message.get("id"), message.get("method")) {
                self.write(json!({
                    "id": id,
                    "error": { "code": -32601, "message": "This chat runs in read-only mode." }
                }))
                .await?;
            } else {
                return Ok(message);
            }
        }
    }
}

fn is_response(message: &Value, id: u32) -> bool {
    message.get("id").and_then(Value::as_u64) == Some(u64::from(id))
}

fn response_result(mut message: Value) -> Result<Value, String> {
    if let Some(error) = field(&message, "/error/message") {
        return Err(error.to_owned());
    }
    message
        .get_mut("result")
        .map(Value::take)
        .ok_or_else(|| "Codex returned a response without a result.".into())
}

fn field<'a>(message: &'a Value, path: &str) -> Option<&'a str> {
    message.pointer(path).and_then(Value::as_str)
}

fn is_turn_notification(message: &Value) -> bool {
    matches!(
        field(message, "/method"),
        Some("item/agentMessage/delta" | "item/started" | "item/completed" | "turn/completed")
    )
}

struct Turn<'a> {
    thread: &'a str,
    id: &'a str,
}

enum TurnEvent {
    Update(Update),
    Completed,
}

impl Turn<'_> {
    fn notification(&self, message: &Value) -> Option<Result<TurnEvent, String>> {
        let method = field(message, "/method")?;
        let params = message.get("params")?;
        if field(params, "/threadId")? != self.thread {
            return None;
        }
        let id = field(params, "/turnId").or_else(|| field(params, "/turn/id"))?;
        if id != self.id {
            return None;
        }

        let update = match method {
            "item/agentMessage/delta" => Update::Delta {
                item: field(params, "/itemId")?.to_owned(),
                text: field(params, "/delta")?.to_owned(),
            },
            "item/completed" if field(params, "/item/type") == Some("agentMessage") => {
                Update::ItemCompleted {
                    item: field(params, "/item/id")?.to_owned(),
                    text: field(params, "/item/text")?.to_owned(),
                }
            }
            "item/started" | "item/completed" => Update::Tool(ToolCall::from_item(
                params.get("item")?,
                method == "item/completed",
            )?),
            "turn/completed" => {
                return Some(match field(params, "/turn/status") {
                    Some("completed") => Ok(TurnEvent::Completed),
                    Some("interrupted") => Err("Codex interrupted this turn.".into()),
                    _ => Err(field(params, "/turn/error/message")
                        .unwrap_or("Codex could not complete this turn.")
                        .to_owned()),
                });
            }
            _ => return None,
        };
        Some(Ok(TurnEvent::Update(update)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emits_tool_start_and_completion_for_the_active_turn() {
        let turn = Turn {
            thread: "project-chat",
            id: "turn-1",
        };
        let mut event = json!({
            "method": "item/started",
            "params": {
                "threadId": "project-chat", "turnId": "turn-1",
                "item": {"type": "commandExecution", "id": "call", "command": "pwd", "status": "inProgress"}
            }
        });
        assert!(is_turn_notification(&event));
        assert!(matches!(
            turn.notification(&event),
            Some(Ok(TurnEvent::Update(Update::Tool(call))))
                if call.id == "call" && call.detail.as_deref() == Some("pwd") && call.status == ToolStatus::Running
        ));

        event["method"] = json!("item/completed");
        event["params"]["item"]["status"] = json!("failed");
        assert!(matches!(
            turn.notification(&event),
            Some(Ok(TurnEvent::Update(Update::Tool(call))))
                if call.id == "call" && call.status == ToolStatus::Failed
        ));

        event["params"]["turnId"] = json!("previous-turn");
        assert!(turn.notification(&event).is_none());
    }

    #[test]
    fn emits_deltas_and_authoritative_text_before_turn_completion() {
        let turn = Turn {
            thread: "project-chat",
            id: "turn-1",
        };
        let delta = json!({
            "method": "item/agentMessage/delta",
            "params": {"threadId": "project-chat", "turnId": "turn-1", "itemId": "reply-1", "delta": "Hel"}
        });
        let complete = json!({
            "method": "item/completed",
            "params": {"threadId": "project-chat", "turnId": "turn-1",
                       "item": {"id": "reply-1", "type": "agentMessage", "text": "Hello"}}
        });
        let end = json!({
            "method": "turn/completed",
            "params": {"threadId": "project-chat", "turn": {"id": "turn-1", "status": "completed"}}
        });

        assert!(matches!(
            turn.notification(&delta),
            Some(Ok(TurnEvent::Update(Update::Delta { item, text })))
                if item == "reply-1" && text == "Hel"
        ));
        assert!(matches!(
            turn.notification(&complete),
            Some(Ok(TurnEvent::Update(Update::ItemCompleted { item, text })))
                if item == "reply-1" && text == "Hello"
        ));
        assert!(matches!(
            turn.notification(&end),
            Some(Ok(TurnEvent::Completed))
        ));
    }

    #[test]
    fn ignores_other_threads_and_turns() {
        let turn = Turn {
            thread: "project-chat",
            id: "turn-1",
        };
        let mut delta = json!({
            "method": "item/agentMessage/delta",
            "params": {"threadId": "different-chat", "turnId": "turn-1", "itemId": "reply-1", "delta": "Hel"}
        });
        assert!(turn.notification(&delta).is_none());
        delta["params"]["threadId"] = json!("project-chat");
        delta["params"]["turnId"] = json!("different-turn");
        assert!(turn.notification(&delta).is_none());
    }

    #[test]
    fn reads_terminal_failure() {
        let turn = Turn {
            thread: "project-chat",
            id: "turn-1",
        };
        let event = json!({
            "method": "turn/completed",
            "params": {
                "threadId": "project-chat",
                "turn": {"id": "turn-1", "status": "failed", "error": {"message": "Connection closed"}}
            }
        });
        assert!(
            matches!(turn.notification(&event), Some(Err(error)) if error == "Connection closed")
        );
    }
}
