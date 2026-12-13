use crate::commands::state::{blocking_task_failed, resolve_root, AppState};
use crate::conversation;
use crate::error::AppError;
use chrono::{DateTime, Duration, Utc};
use ruzstd::decoding::StreamingDecoder;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use tauri::State;
use walkdir::WalkDir;

const TOOLS: [ExternalSessionTool; 2] = [ExternalSessionTool::Claude, ExternalSessionTool::Codex];
const MAX_SESSIONS_PER_TOOL: usize = 50;
const RECENT_DAYS: i64 = 30;
const PREVIEW_RECORDS: usize = 100;
const MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ExternalSessionTool {
    Claude,
    Codex,
}

impl ExternalSessionTool {
    fn managed_ids(self, project: &Path) -> HashSet<String> {
        match self {
            Self::Claude => conversation::managed_session_ids(project),
            Self::Codex => HashSet::new(),
        }
    }

    fn active_root(self) -> Option<PathBuf> {
        let (variable, default_dir, active_dir) = match self {
            Self::Claude => ("CLAUDE_CONFIG_DIR", ".claude", "projects"),
            Self::Codex => ("CODEX_HOME", ".codex", "sessions"),
        };
        let home = directories::BaseDirs::new();
        let base = configured_root(
            std::env::var_os(variable),
            home.as_ref().map(|h| h.home_dir()),
            default_dir,
        )?;
        let active = base.canonicalize().ok()?.join(active_dir);
        fs::symlink_metadata(&active)
            .is_ok_and(|meta| meta.is_dir())
            .then_some(active)
    }

    fn max_depth(self) -> usize {
        match self {
            Self::Claude => 2,
            Self::Codex => 4,
        }
    }

    fn default_title(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code session",
            Self::Codex => "Codex CLI session",
        }
    }

    fn cwd(self, record: &Value) -> Option<&str> {
        match self {
            Self::Claude
                if matches!(record["type"].as_str(), Some("user" | "assistant"))
                    && record["isSidechain"].as_bool() != Some(true) =>
            {
                record["cwd"].as_str()
            }
            Self::Codex if record["type"] == "session_meta" => record["payload"]["cwd"].as_str(),
            _ => None,
        }
    }

    fn message(self, record: &Value) -> Option<ExternalSessionMessage> {
        let (role, content) = match self {
            Self::Claude
                if record["isSidechain"].as_bool() != Some(true)
                    && record["isMeta"].as_bool() != Some(true) =>
            {
                (record["type"].as_str()?, &record["message"]["content"])
            }
            Self::Codex
                if record["type"] == "response_item" && record["payload"]["type"] == "message" =>
            {
                let message = &record["payload"];
                (message["role"].as_str()?, &message["content"])
            }
            Self::Codex if record["type"] == "event_msg" => {
                let event = &record["payload"];
                match event["type"].as_str()? {
                    "user_message" => ("user", &event["message"]),
                    "agent_message" => ("assistant", &event["message"]),
                    "item_completed" => match event["item"]["type"].as_str()? {
                        "UserMessage" => ("user", &event["item"]["content"]),
                        "AgentMessage" => ("assistant", &event["item"]["content"]),
                        _ => return None,
                    },
                    _ => return None,
                }
            }
            _ => return None,
        };
        let role = match role {
            "user" => MessageRole::User,
            "assistant" => MessageRole::Assistant,
            _ => return None,
        };
        let codex_response =
            self == Self::Codex && role == MessageRole::User && record["type"] == "response_item";
        let text = match content.as_str() {
            Some(text) => text.to_owned(),
            None => content
                .as_array()?
                .iter()
                .filter_map(|part| match part["type"].as_str()? {
                    "text" | "Text" | "input_text" | "output_text" => part["text"].as_str(),
                    _ => None,
                })
                .filter(|text| !codex_response || !is_codex_context(text))
                .collect::<Vec<_>>()
                .join("\n"),
        };
        (!text.trim().is_empty()).then_some(ExternalSessionMessage { role, text })
    }
}

fn is_codex_context(text: &str) -> bool {
    let text = text.trim();
    (text.starts_with("<environment_context>") && text.ends_with("</environment_context>"))
        || (text.starts_with("# AGENTS.md instructions for ")
            && text.contains("<INSTRUCTIONS>")
            && text.ends_with("</INSTRUCTIONS>"))
}

#[derive(Debug, Serialize)]
pub struct ExternalSession {
    id: String,
    tool: ExternalSessionTool,
    updated_at: DateTime<Utc>,
    title: String,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum MessageRole {
    User,
    Assistant,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct ExternalSessionMessage {
    role: MessageRole,
    text: String,
}

struct Candidate {
    id: String,
    path: PathBuf,
    updated_at: DateTime<Utc>,
    compressed: bool,
}

fn configured_root(
    override_dir: Option<OsString>,
    home: Option<&Path>,
    default_dir: &str,
) -> Option<PathBuf> {
    override_dir
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|path| path.join(default_dir)))
}

fn candidates(
    root: &Path,
    tool: ExternalSessionTool,
    now: DateTime<Utc>,
) -> impl Iterator<Item = Candidate> + '_ {
    let cutoff = now - Duration::days(RECENT_DAYS);
    WalkDir::new(root)
        .min_depth(1)
        .max_depth(tool.max_depth())
        .follow_root_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter_map(move |entry| {
            let path = entry.path();
            if !entry.file_type().is_file() {
                return None;
            }
            let id = path.strip_prefix(root).ok()?.to_str()?;
            let compressed = tool == ExternalSessionTool::Codex && id.ends_with(".jsonl.zst");
            let id = if compressed {
                if fs::symlink_metadata(path.with_extension("")).is_ok_and(|meta| meta.is_file()) {
                    return None;
                }
                id.strip_suffix(".zst")?
            } else if id.ends_with(".jsonl") {
                id
            } else {
                return None;
            };
            let updated_at = DateTime::<Utc>::from(entry.metadata().ok()?.modified().ok()?);
            (updated_at >= cutoff).then(|| Candidate {
                id: id.to_owned(),
                path: path.to_owned(),
                updated_at,
                compressed,
            })
        })
}

fn open_candidate(candidate: &Candidate, root: &Path) -> Option<impl BufRead> {
    let canonical = candidate.path.canonicalize().ok()?;
    if canonical != candidate.path || !canonical.starts_with(root) || !canonical.is_file() {
        return None;
    }
    let file = File::open(canonical).ok()?;
    let stream: Box<dyn Read> = if candidate.compressed {
        Box::new(StreamingDecoder::new(file).ok()?)
    } else {
        Box::new(file)
    };
    Some(BufReader::new(stream))
}

fn matches_project(project: &Path, cwd: &str) -> bool {
    let cwd = Path::new(cwd);
    cwd.is_absolute() && (cwd == project || cwd.canonicalize().is_ok_and(|cwd| cwd == project))
}

fn scan_transcript(
    reader: &mut impl BufRead,
    tool: ExternalSessionTool,
    project: &Path,
    managed_ids: &HashSet<String>,
    record_limit: usize,
    mut record_ready: impl FnMut(&Value) -> bool,
) -> Option<()> {
    let mut line = Vec::new();
    let mut matched = false;
    let mut stop = false;
    for index in 0..record_limit {
        if !matched && index == PREVIEW_RECORDS {
            return None;
        }
        line.clear();
        if reader
            .take(MAX_RECORD_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)
            .ok()?
            == 0
        {
            break;
        }
        if line.len() > MAX_RECORD_BYTES {
            if !line.ends_with(b"\n") {
                reader.skip_until(b'\n').ok()?;
            }
            continue;
        }
        let Ok(record) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if !matched {
            if let Some(cwd) = tool.cwd(&record) {
                let managed = match tool {
                    ExternalSessionTool::Claude => record["sessionId"]
                        .as_str()
                        .is_some_and(|id| managed_ids.contains(id)),
                    ExternalSessionTool::Codex => record["payload"]["originator"] == "loopdeck",
                };
                if managed || !matches_project(project, cwd) {
                    return None;
                }
                matched = true;
            }
        }
        if !stop {
            stop = record_ready(&record);
        }
        if matched && stop {
            break;
        }
    }
    matched.then_some(())
}

fn preview(
    reader: &mut impl BufRead,
    tool: ExternalSessionTool,
    project: &Path,
    managed_ids: &HashSet<String>,
) -> Option<String> {
    let mut title = None;
    scan_transcript(
        reader,
        tool,
        project,
        managed_ids,
        PREVIEW_RECORDS,
        |record| {
            title = tool
                .message(record)
                .filter(|message| message.role == MessageRole::User)
                .and_then(|message| {
                    message
                        .text
                        .trim()
                        .lines()
                        .next()
                        .map(|line| line.chars().take(100).collect())
                });
            title.is_some()
        },
    )?;
    Some(title.unwrap_or_else(|| tool.default_title().into()))
}

fn list_from_root(
    root: &Path,
    tool: ExternalSessionTool,
    project: &Path,
    now: DateTime<Utc>,
) -> Vec<ExternalSession> {
    let mut recent: Vec<_> = candidates(root, tool, now).collect();
    recent.sort_unstable_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    let managed_ids = tool.managed_ids(project);
    recent
        .into_iter()
        .filter_map(|candidate| {
            let mut reader = open_candidate(&candidate, root)?;
            let title = preview(&mut reader, tool, project, &managed_ids)?;
            Some(ExternalSession {
                id: candidate.id,
                tool,
                updated_at: candidate.updated_at,
                title,
            })
        })
        .take(MAX_SESSIONS_PER_TOOL)
        .collect()
}

fn read_from_root(
    root: &Path,
    tool: ExternalSessionTool,
    project: &Path,
    now: DateTime<Utc>,
    id: &str,
) -> Option<Vec<ExternalSessionMessage>> {
    let candidate = candidates(root, tool, now).find(|candidate| candidate.id == id)?;
    let mut reader = open_candidate(&candidate, root)?;
    let mut messages = Vec::new();
    let mut last_was_event = None;
    let managed_ids = tool.managed_ids(project);
    scan_transcript(
        &mut reader,
        tool,
        project,
        &managed_ids,
        usize::MAX,
        |record| {
            if let Some(message) = tool.message(record) {
                let is_event = record["type"] == "event_msg";
                // Codex can store both the visible event and its model message.
                if last_was_event == Some(!is_event) && messages.last() == Some(&message) {
                    last_was_event = None;
                } else {
                    messages.push(message);
                    last_was_event = Some(is_event);
                }
            }
            false
        },
    )?;
    Some(messages)
}

#[tauri::command]
pub async fn list_external_sessions(
    project_path: String,
    state: State<'_, AppState>,
) -> Result<Vec<ExternalSession>, AppError> {
    let project = resolve_root(&state, &project_path)?;
    tokio::task::spawn_blocking(move || {
        let now = Utc::now();
        let mut sessions = Vec::new();
        for tool in TOOLS {
            if let Some(root) = tool.active_root() {
                sessions.extend(list_from_root(&root, tool, &project, now));
            }
        }
        sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        sessions
    })
    .await
    .map_err(blocking_task_failed)
}

#[tauri::command]
pub async fn read_external_session(
    project_path: String,
    tool: ExternalSessionTool,
    session_id: String,
    state: State<'_, AppState>,
) -> Result<Vec<ExternalSessionMessage>, AppError> {
    let project = resolve_root(&state, &project_path)?;
    tokio::task::spawn_blocking(move || {
        tool.active_root()
            .and_then(|root| read_from_root(&root, tool, &project, Utc::now(), &session_id))
            .ok_or_else(|| AppError::Scan("External session is no longer available".into()))
    })
    .await
    .map_err(blocking_task_failed)?
}

#[cfg(test)]
mod tests;
