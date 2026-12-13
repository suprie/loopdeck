//! Conversation persistence for agent sessions.
//!
//! Each project keeps its conversation transcript in
//! `<project>/.loopdeck/sessions/active.jsonl` — one JSON object per line,
//! append-only. On reset, `active.jsonl` is rotated to
//! `archive-<timestamp>.jsonl` so history is never lost.
//!
//! The transcript serves two purposes:
//! 1. **Display** — the Agent tab shows prior turns even before the live
//!    process is spawned.
//! 2. **Resume** — `last_session_id` reads the most recent assistant
//!    `session_id` so a re-spawned `claude --resume <id>` restores the model's
//!    own context across app restarts.
//!
//! All reads are lenient: a missing file or a malformed line degrades to an
//! empty/partial result rather than an error, so a corrupted append never
//! bricks the UI.

use crate::agents::{ContentBlockRecord, UsageInfo};
use crate::error::AppError;
use crate::{limits, persist};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

/// The on-disk identifier for one conversation.
///
/// `"active"` is the live transcript (`active.jsonl`); any other value is an
/// archive stem (e.g. `"archive-20260703T101811Z"`) corresponding to a file
/// named `<id>.jsonl` in the sessions dir. This is the handle the history UI
/// passes back to `agent_get_conversation_by_id`.
pub type ConversationId = String;

/// One row in the conversation history list.
///
/// Built by `list_conversations` from a filesystem scan of the sessions dir:
/// one entry for `active.jsonl` (when present) plus one per `archive-*.jsonl`.
/// Each carries enough info for the history UI to show a meaningful row
/// (relative time, first-message excerpt, turn count) without reading the file
/// again. Frontend-facing — mirrors `ConversationSummary` in `types/index.ts`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConversationSummary {
    /// `"active"` or the archive stem — pass this to load the turns.
    pub id: ConversationId,
    /// `"active"` for the live transcript, `"archived"` otherwise.
    pub kind: String,
    /// ISO-8601 timestamp of the first turn (conversation start). Empty when
    /// the transcript has no turns (an empty active file, or a corrupt one).
    pub started_ts: String,
    /// ISO-8601 timestamp of the last turn. Drives newest-first sort order.
    pub last_ts: String,
    /// Turn count for the row badge. Counts ALL turns incl. user turns.
    pub turn_count: usize,
    /// First user prompt, truncated for the row preview. Empty when the
    /// transcript has no user turns (e.g. all orphans filtered out).
    pub first_user_excerpt: String,
    /// The loop/step title (from `.loopdeck/loops.md` or `docs/epics/`) when
    /// the first user turn was auto-built by "Start next loop", not typed by
    /// the human. Preferred over `first_user_excerpt` for the row label,
    /// since the excerpt would otherwise be generic boilerplate text rather
    /// than the actual step being worked on. `None` for human-typed
    /// conversations.
    #[serde(default)]
    pub loop_title: Option<String>,
}

/// A tool call made by the assistant during a turn, persisted in the transcript.
///
/// Captured so the transcript records not just the model's final summary text
/// but also *how* it got there (which files it read, what it edited, which
/// commands it ran). Mirrors the live `ClaudeEvent::ToolUse` payload shape.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolCallRecord {
    pub name: String,
    /// The raw tool input object, serialized to a JSON string.
    pub input: String,
}

/// One task lifecycle event captured from a `tool_use_result.task` line.
///
/// Claude's TodoWrite/Task tool returns structured task state as a tool result
/// (carried on a `type: "user"` event under `tool_use_result.task`). We persist
/// one `TaskRecord` per such event so the transcript records task creates /
/// updates the agent made — the same "record how the turn unfolded" principle
/// as `ToolCallRecord`, and the foundation for a future live Tasks panel.
///
/// `id` is the stable task identifier Claude assigns; correlating updates to
/// creates across turns is keyed on it. `subject` is the human-readable title;
/// `status` is our best-effort read of the action ("created"/"updated"/"…")
/// since the wire shape carries it in the surrounding text content rather than
/// a structured field.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskRecord {
    /// Claude's stable task identifier, e.g. `"10"`. Correlates updates to
    /// their originating create across turns.
    pub id: String,
    /// The task title / subject text.
    pub subject: String,
    /// What happened to the task in this event — `"created"`, `"updated"`, or
    /// the raw verb when we can't classify it. Best-effort, derived from the
    /// tool-result text content.
    pub status: String,
}

/// An image the human attached to a user turn.
///
/// Stored inline as base64 (not as a path to a file on disk) so a transcript
/// line is self-contained: no sidecar directory to keep in sync, nothing to
/// garbage-collect when a conversation is archived, and no broken thumbnails
/// if the project moves. The cost is transcript size, which the frontend
/// bounds by downscaling before it ever reaches this struct — see
/// `MAX_ATTACHMENT_BYTES` for the backstop that rejects anything larger.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Attachment {
    /// IANA media type, e.g. `image/png`. Passed straight through to the
    /// Anthropic content block, so it must be one the API accepts.
    pub media_type: String,
    /// Standard-alphabet base64 of the raw image bytes, **without** a
    /// `data:` URI prefix — the wire format the content block expects.
    pub data: String,
}

/// A single turn in the persisted conversation transcript.
///
/// Serialized as one JSON object per line in `active.jsonl`. The shape is
/// stable — adding fields should be `#[serde(default)]` so old transcripts
/// keep loading.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConversationTurn {
    /// ISO-8601 timestamp of when the turn was recorded.
    pub ts: String,
    /// `"user"` for prompts sent to the agent, `"assistant"` for replies.
    pub role: String,
    /// Who originated a user turn:
    /// - `"user"` (default): the human typed it into the composer.
    /// - `"loop"`: the backend auto-built it from `.loopdeck/loops.md` when the
    ///   user clicked "Start next loop". These prompts are long boilerplate
    ///   ("You are working on this Selasar project… The next unchecked step
    ///   is: …") that the human never wrote — without a marker they're
    ///   indistinguishable from real messages and drown out typed ones.
    ///   Absent on assistant turns and on user turns written before this
    ///   field existed (old transcripts load as `"user"` via the default).
    #[serde(default)]
    pub source: String,
    /// The turn body: user prompt text or assistant result text.
    pub text: String,
    /// Claude session id, present on assistant turns (drives `--resume`).
    /// Absent on user turns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Whether the assistant turn was an error. Always `false` for user turns.
    #[serde(default)]
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupt_kind: Option<String>,
    /// Token usage + cost from the assistant turn's `result` event.
    /// Absent on user turns and on assistant turns that didn't report usage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageInfo>,
    /// Wall-clock duration of the assistant turn in milliseconds.
    /// `0` for user turns (they're recorded instantly).
    #[serde(default)]
    pub duration_ms: u64,
    /// The model's extended-thinking chain for this assistant turn, if any.
    /// Absent on user turns and on assistant turns that produced no thinking.
    /// Added for transcript richness — `#[serde(default)]` keeps old lines loadable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    /// Tool calls the assistant made during this turn (name + input), in order.
    /// Empty/absent on user turns and on assistant turns that used no tools.
    /// Added for transcript richness — `#[serde(default)]` keeps old lines loadable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallRecord>,
    /// The assistant content blocks for the turn, in **arrival order**. This is
    /// the canonical order-preserving view used for rendering; `text` /
    /// `thinking` / `tool_calls` are the flattened legacy view. Lines written
    /// before this field existed load as an empty vec and the UI falls back to
    /// the flattened fields — `#[serde(default)]` keeps old transcripts working.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<ContentBlockRecord>,
    /// Task lifecycle events (`tool_use_result.task`) observed during the turn,
    /// in arrival order. Captured so the transcript records task creates /
    /// updates alongside the tool calls that produced them. Empty/absent on
    /// turns with no task activity; `#[serde(default)]` keeps old lines loadable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<TaskRecord>,
    /// Images the human attached to this user turn, in composer order. Always
    /// empty on assistant turns and on auto-generated loop prompts. Old
    /// transcripts load as an empty vec via `#[serde(default)]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// The loop/step title this auto-built prompt was generated for (see
    /// `user_loop`). Absent on human-typed user turns and on assistant turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_title: Option<String>,
}

impl ConversationTurn {
    /// Attach images to a user turn.
    ///
    /// A builder step rather than a parameter on [`user`](Self::user) because
    /// the overwhelming majority of turns have none, and threading an empty
    /// `Vec` through every call site would be noise.
    pub fn with_attachments(mut self, attachments: Vec<Attachment>) -> Self {
        self.attachments = attachments;
        self
    }

    /// Build a user turn at the current time (typed by the human).
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            ts: Utc::now().to_rfc3339(),
            role: String::from("user"),
            source: String::from("user"),
            text: text.into(),
            session_id: None,
            is_error: false,
            // User turns are never interruptions.
            interrupt_kind: None,
            usage: None,
            duration_ms: 0,
            thinking: None,
            tool_calls: Vec::new(),
            blocks: Vec::new(),
            tasks: Vec::new(),
            attachments: Vec::new(),
            loop_title: None,
        }
    }

    /// Build a user turn that was auto-generated by the backend (e.g. the
    /// boilerplate "next unchecked step is: …" prompt built from
    /// `.loopdeck/loops.md`). Distinct from `user` so the UI can render these
    /// as compact system rows instead of human chat bubbles.
    ///
    /// `title` is the human-readable step/loop name (when the caller has
    /// one) — carried separately from `text` (the full boilerplate prompt)
    /// so the history list can show the real title instead of the prompt's
    /// generic opening line.
    pub fn user_loop(text: impl Into<String>, title: Option<String>) -> Self {
        Self {
            ts: Utc::now().to_rfc3339(),
            role: String::from("user"),
            source: String::from("loop"),
            text: text.into(),
            session_id: None,
            is_error: false,
            interrupt_kind: None,
            usage: None,
            duration_ms: 0,
            thinking: None,
            tool_calls: Vec::new(),
            blocks: Vec::new(),
            tasks: Vec::new(),
            // Auto-generated loop prompts are text-only by construction.
            attachments: Vec::new(),
            loop_title: title,
        }
    }

    /// Build an assistant turn from an `AgentResponse`-shaped result, including
    /// the model's thinking chain, the tool calls it made during the turn, and
    /// any task lifecycle events observed.
    //
    // Each parameter maps 1:1 to a `ConversationTurn` field, so the constructor
    // is just a field-wise projection with the empty-string filters applied —
    // there is no natural grouping that would shrink the list without inventing
    // a throwaway params struct. The ~30 call sites (mostly tests passing
    // positional literals) would read worse as a struct literal, and the
    // production sites in `commands/agent.rs` can't take `AgentResponse` by
    // value because `response` is still read after the call. `too_many_arguments`
    // is intentionally suppressible for constructors like this.
    #[allow(clippy::too_many_arguments)]
    pub fn assistant(
        text: impl Into<String>,
        session_id: String,
        is_error: bool,
        usage: Option<UsageInfo>,
        duration_ms: u64,
        thinking: Option<String>,
        tool_calls: Vec<ToolCallRecord>,
        blocks: Vec<ContentBlockRecord>,
        tasks: Vec<TaskRecord>,
    ) -> Self {
        Self {
            ts: Utc::now().to_rfc3339(),
            role: String::from("assistant"),
            // Assistant turns are never auto-generated. Empty string + serde
            // default keeps the wire shape stable for old transcripts.
            source: String::new(),
            text: text.into(),
            session_id: Some(session_id).filter(|s| !s.is_empty()),
            is_error,
            // Normal assistant turns are not interruptions.
            interrupt_kind: None,
            usage,
            duration_ms,
            // Don't persist empty thinking — keeps the transcript tidy.
            thinking: thinking.filter(|s| !s.is_empty()),
            tool_calls,
            blocks,
            tasks,
            // Attachments are a human-composer concept; the assistant never
            // produces them.
            attachments: Vec::new(),
            loop_title: None,
        }
    }

    pub fn interrupted() -> Self {
        Self::unfinished(
            "Interrupted — this run ended before the agent finished. Send a new message to continue.".into(),
            Some("interrupted"),
            true,
        )
    }

    pub(crate) fn terminal_error(error: &AppError) -> Self {
        match error {
            AppError::TurnStopped => Self::unfinished(
                format!("{error} Send a new message to continue."),
                Some("stopped"),
                false,
            ),
            AppError::TurnInterrupted => Self::interrupted(),
            AppError::TurnParked { .. } => Self::unfinished(error.to_string(), None, false),
            _ => Self::unfinished(error.to_string(), None, true),
        }
    }

    fn unfinished(text: String, interrupt_kind: Option<&str>, is_error: bool) -> Self {
        Self {
            ts: Utc::now().to_rfc3339(),
            role: "assistant".into(),
            source: String::new(),
            text,
            session_id: None,
            is_error,
            interrupt_kind: interrupt_kind.map(str::to_owned),
            usage: None,
            duration_ms: 0,
            thinking: None,
            tool_calls: Vec::new(),
            blocks: Vec::new(),
            tasks: Vec::new(),
            attachments: Vec::new(),
            loop_title: None,
        }
    }
}

/// `<repo>/.loopdeck/sessions/`
fn sessions_dir(repo_path: &Path) -> std::path::PathBuf {
    repo_path.join(".loopdeck").join("sessions")
}

/// `<repo>/.loopdeck/sessions/active.jsonl`
fn active_file(repo_path: &Path) -> std::path::PathBuf {
    sessions_dir(repo_path).join("active.jsonl")
}

pub(crate) fn managed_session_ids(repo_path: &Path) -> HashSet<String> {
    #[derive(Deserialize)]
    struct RecordedSession {
        role: String,
        session_id: Option<String>,
    }

    let dir = sessions_dir(repo_path);
    let mut ids = HashSet::new();
    if !dir.canonicalize().is_ok_and(|canonical| canonical == dir) {
        return ids;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return ids;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let transcript =
            name == "active.jsonl" || (name.starts_with("archive-") && name.ends_with(".jsonl"));
        if !transcript || !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let Ok(content) =
            limits::read_bounded_tail_to_string(entry.path(), limits::TRANSCRIPT_MAX_BYTES)
        else {
            continue;
        };
        ids.extend(
            content
                .lines()
                .filter_map(|line| serde_json::from_str::<RecordedSession>(line).ok())
                .filter(|turn| turn.role == "assistant")
                .filter_map(|turn| turn.session_id.filter(|id| !id.is_empty())),
        );
    }
    ids
}

/// Resolve a conversation id to its file path.
///
/// `"active"` → `active.jsonl`; any other id → `<sessions>/<id>.jsonl`. This
/// is the load side of the id-from-stem convention used by `list_conversations`
/// — the id is always the filename stem, so resolution is just re-joining.
fn file_for_id(repo_path: &Path, id: &str) -> std::path::PathBuf {
    if id == "active" {
        active_file(repo_path)
    } else {
        sessions_dir(repo_path).join(format!("{id}.jsonl"))
    }
}

/// Load the active conversation transcript.
///
/// Lenient: a missing file returns an empty vec; lines that fail to parse
/// are skipped (a truncated/corrupt append shouldn't hide the turns before it).
///
/// **Orphan filtering (defense-in-depth):** because the user turn is appended
/// *before* sending (crash-safety), a turn killed mid-flight (app crash, dev
/// rebuild, force-quit) leaves a `user` turn with no following `assistant`
/// reply. [`reconcile_interrupted`] is the primary recovery: it runs at startup
/// and on send failure to append a persisted `interrupted` marker, so the
/// transcript normally ends in a terminal assistant turn by the time anything
/// loads. This filter is the fallback for any orphan that still exists at load
/// time (e.g. an orphan in an archive, or one not yet reconciled): it drops
/// trailing unanswered `user` turns so the UI never shows a hanging prompt. A
/// `user` turn is kept only if some `assistant` turn follows it anywhere later
/// in the file.
pub fn load_conversation(repo_path: &Path) -> Vec<ConversationTurn> {
    load_conversation_by_id(repo_path, "active")
}

/// Load a conversation by id (`"active"` or an archive stem).
///
/// Same lenient parsing + orphan filtering as `load_conversation`. Unknown id
/// / missing file / unreadable file all degrade to an empty vec — a stale id
/// in the UI (e.g. an archive deleted out from under us) just shows nothing.
pub fn load_conversation_by_id(repo_path: &Path, id: &str) -> Vec<ConversationTurn> {
    let path = file_for_id(repo_path, id);
    let content = match limits::read_bounded_tail_to_string(&path, limits::TRANSCRIPT_MAX_BYTES) {
        Ok(c) => c,
        Err(e) => {
            // Missing file is the common case (no turns yet, or stale id) —
            // debug, not warn.
            tracing::debug!("conversation {id} not readable at {}: {e}", path.display());
            return Vec::new();
        }
    };
    parse_turns(&content)
}

fn parse_turns(content: &str) -> Vec<ConversationTurn> {
    let mut turns = Vec::new();
    for line in content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        match serde_json::from_str::<ConversationTurn>(line) {
            Ok(mut turn) => {
                if turn.interrupt_kind.as_deref() == Some("process_exited")
                    && turn.text.starts_with("⏹ Interrupted — this turn did not complete. The agent process exited before responding")
                {
                    let interrupted = ConversationTurn::interrupted();
                    turn.text = interrupted.text;
                    turn.interrupt_kind = interrupted.interrupt_kind;
                }
                turns.push(turn);
            }
            Err(error) => tracing::warn!("skipping malformed conversation line: {error}"),
        }
    }

    let answered_turn_count = turns
        .iter()
        .rposition(|turn| turn.role == "assistant")
        .map_or(0, |last_reply| last_reply + 1);
    turns.truncate(answered_turn_count);
    turns
}

/// Return the most recent non-empty assistant `session_id` in the active
/// transcript.
///
/// Used to re-spawn claude with `--resume <id>` after an app restart. Returns
/// `None` when there's no transcript yet (fresh conversation). Scans in file
/// order and takes the last non-empty id, so a provider that rotates session
/// ids mid-conversation is handled correctly.
pub fn last_session_id(repo_path: &Path) -> Option<String> {
    session_id_in(&load_conversation(repo_path))
}

/// The most recent non-empty assistant `session_id` in an arbitrary turn list.
///
/// Factored out of `last_session_id` so `agent_promote_to_active` can extract
/// the resume id from a *just-loaded archive* without re-reading the file.
pub fn session_id_in(turns: &[ConversationTurn]) -> Option<String> {
    turns
        .iter()
        .rev()
        .find_map(|t| t.session_id.clone().filter(|s| !s.is_empty()))
}

/// The `session_id` carried by the conversation with the given id, if any.
///
/// Used by `agent_promote_to_active` to pick the `--resume` target when the
/// user continues an archived conversation: we load its turns (already needed
/// to seed the new active transcript) and pull the resume id from them in one
/// pass. Returns `None` for an unknown id or a conversation with no assistant
/// turns (e.g. an empty or fully-orphaned transcript).
pub fn session_id_for_conversation(repo_path: &Path, id: &str) -> Option<String> {
    session_id_in(&load_conversation_by_id(repo_path, id))
}

/// Promote a conversation to active: archive the current `active.jsonl` aside
/// (so it survives in history), then copy the named conversation's turns into a
/// fresh `active.jsonl`.
///
/// This is the "continue an old conversation" primitive. The user picks an
/// archive from the history list and sends a follow-up; we make that archive
/// the live conversation so the new turn — and its `--resume`d context —
/// appends to it naturally. The previously-active conversation isn't lost:
/// it's rotated to `archive-<ts>.jsonl` first, exactly as `agent_reset_session`
/// would, so it stays browsable in history.
///
/// - `id == "active"` is a no-op (already active) — returns `Ok(())`.
/// - Unknown / empty source → returns `Ok(())` and leaves active untouched
///   rather than clobbering the current conversation with nothing. The caller
///   treats this as "nothing to promote, proceed with a fresh active."
/// - The source archive file is left in place — history is append-only; we
///   don't move or delete it. The active transcript becomes the canonical
///   going-forward copy.
pub fn promote_to_active(repo_path: &Path, id: &str) -> Result<(), std::io::Error> {
    if id == "active" {
        return Ok(());
    }

    let source = file_for_id(repo_path, id);
    let turns = if source.exists() {
        parse_turns(
            &limits::read_bounded_tail_to_string(&source, limits::TRANSCRIPT_MAX_BYTES)
                .unwrap_or_default(),
        )
    } else {
        return Ok(()); // unknown id — nothing to promote
    };
    if turns.is_empty() {
        // Don't clobber active with an empty source — see the doc comment.
        return Ok(());
    }

    // Rotate the current active aside (if any) so it survives in history.
    archive_conversation(repo_path)?;

    // Seed a fresh active.jsonl with the source conversation's turns.
    // Atomic so a crash here can't leave a truncated transcript that breaks
    // the next agent resume — either the old active (now archived) or the
    // new complete one survives.
    let dir = sessions_dir(repo_path);
    std::fs::create_dir_all(&dir)?;
    let mut content = String::new();
    for turn in &turns {
        let mut line = serde_json::to_string(turn).map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("serialize turn: {e}"),
            )
        })?;
        line.push('\n');
        content.push_str(&line);
    }
    persist::atomic_write(&active_file(repo_path), &content)?;
    Ok(())
}

/// Append a single turn to `active.jsonl`, creating the sessions dir if needed.
///
/// Append-only, so this is O(1) regardless of transcript length. The user
/// turn is appended *before* `send_message` in the caller so a crash mid-turn
/// still records the user's intent.
pub fn append_turn(repo_path: &Path, turn: &ConversationTurn) -> Result<(), std::io::Error> {
    let dir = sessions_dir(repo_path);
    std::fs::create_dir_all(&dir)?;

    let mut line = serde_json::to_string(turn).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("serialize turn: {e}"),
        )
    })?;
    line.push('\n');

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(active_file(repo_path))?;
    file.write_all(line.as_bytes())?;
    // Flush to the OS page cache (no fsync — that would tank streaming
    // throughput). The PRD accepts line-atomic appends as sufficient for
    // transcripts; flush() is enough to make the append visible to a
    // subsequent read from the same process without waiting for the OS
    // writeback delay.
    file.flush()?;
    Ok(())
}

/// Rotate `active.jsonl` to `archive-<timestamp>.jsonl`.
///
/// Called on reset so the next Start is a fresh conversation (no `--resume`).
/// No-op when there's no active transcript. Uses a filesystem timestamp so
/// two resets in the same second don't collide (suffix counter).
pub fn archive_conversation(repo_path: &Path) -> Result<(), std::io::Error> {
    let active = active_file(repo_path);
    if !active.exists() {
        return Ok(());
    }

    let dir = sessions_dir(repo_path);
    let stem = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();

    // Avoid clobbering an existing archive from the same second.
    let mut target = dir.join(format!("archive-{stem}.jsonl"));
    let mut i = 1;
    while target.exists() {
        target = dir.join(format!("archive-{stem}-{i}.jsonl"));
        i += 1;
    }

    std::fs::rename(&active, &target)?;
    Ok(())
}

// ── Interruption recovery ───────────────────────────────────────────────────
//
// The user turn is appended *before* the send (crash-safety), so a turn killed
// mid-flight — app restart/crash, force-quit, or a child/transport failure that
// aborts the send before any `result` event — leaves a trailing `user` turn in
// `active.jsonl` with no following `assistant` reply. That orphan IS the signal
// of incomplete work, so recovery is transcript-based: no separate run record
// is persisted (PRD FR5 — "persist a separate run record only if
// transcript-based recovery proves insufficient"; it does not).

pub fn reconcile_interrupted(repo_path: &Path) -> Result<bool, std::io::Error> {
    append_terminal_if_orphan(repo_path, &ConversationTurn::interrupted())
}

/// If the active transcript ends in an orphaned `user` turn, append the given
/// terminal `ConversationTurn` so the transcript ends in a truthful state
/// instead of a hanging unanswered prompt.
///
/// Reads the active transcript's last line; if (and only if) it is a `user`
/// turn (an unanswered prompt), appends `turn`. Returns `true` when a marker
/// was appended (for logging), `false` on a no-op. The caller picks the turn —
/// the reason the orphan exists is known at the send-failure call site but not
/// at startup, hence the parameter.
///
/// **Idempotent:** a no-op when the transcript is empty, missing, ends in an
/// `assistant` turn (already terminal), or has a partial/corrupt tail (left to
/// load-time leniency). Safe to call repeatedly.
///
/// **Call-site safety (no reconcile-on-load):** this must NOT be called from a
/// read path like `load_conversation`. A legitimately in-flight turn spends
/// seconds between appending its user turn and appending the assistant reply,
/// and a concurrent read that reconciled in that window would wrongly mark a
/// live turn interrupted. The two safe call sites are (1) startup — no turn is
/// in flight on a fresh process, and (2) the send-failure path — the failed
/// send still holds the per-project lock and the turn is definitively over.
pub(crate) fn append_terminal_if_orphan(
    repo_path: &Path,
    turn: &ConversationTurn,
) -> Result<bool, std::io::Error> {
    // Read the raw transcript (NO orphan filtering — we need to SEE the orphan
    // to classify it). Only the tail matters (see below), so this is bounded
    // by `TRANSCRIPT_MAX_BYTES` per FR4 via the tail-preserving reader — an
    // orphan at the very end of a >16 MiB transcript is still seen.
    let content = match limits::read_bounded_tail_to_string(
        active_file(repo_path),
        limits::TRANSCRIPT_MAX_BYTES,
    ) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };

    // Only the tail matters: a turn is "incomplete" iff the last recorded line
    // is an unanswered user prompt. `next_back()` short-circuits from the end
    // rather than walking the whole transcript.
    let last_line = content
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty());
    let Some(line) = last_line else {
        return Ok(false); // empty transcript — nothing to reconcile
    };
    let tail: ConversationTurn = match serde_json::from_str(line) {
        Ok(t) => t,
        Err(e) => {
            // Partial/corrupt tail (a crash mid-append). Leave it for the
            // load-time lenient parser rather than guessing — earlier valid
            // turns still load.
            tracing::debug!("append_terminal_if_orphan: unparseable tail, skipping: {e}");
            return Ok(false);
        }
    };
    if tail.role != "user" {
        return Ok(false); // already terminal (assistant turn, or interrupted marker)
    }

    append_turn(repo_path, turn)?;
    Ok(true)
}

/// The maximum length of the `first_user_excerpt` shown in the history list.
///
/// Capped so the row stays one line — the full prompt is available once the
/// user opens the conversation. Chosen to fit ~80 columns minus the prefix.
const EXCERPT_MAX: usize = 80;

/// Build the history list: one row per transcript file in the sessions dir.
///
/// Returns `active` (when present) plus every `archive-*.jsonl`, sorted
/// newest-first by the last turn's timestamp. Each row carries a one-line
/// preview (first user prompt, truncated) and a turn count, so the history UI
/// can render without re-reading files. Files we can't read are skipped
/// silently — a half-deleted state still yields the rows that survive.
///
/// The id (filename stem) is what `load_conversation_by_id` consumes, so the
/// UI can pass it straight back. Newest-first by `last_ts` (with empty
/// timestamps sorting last) keeps the most recent conversation at the top
/// where the user expects it.
pub fn list_conversations(repo_path: &Path) -> Vec<ConversationSummary> {
    let dir = sessions_dir(repo_path);
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(_) => return Vec::new(), // no sessions dir yet — common case
    };

    let mut summaries: Vec<ConversationSummary> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let (id, kind) = if name == "active.jsonl" {
                ("active".to_string(), "active")
            } else {
                // `archive-*.jsonl`. Anything else (the `?` below yields `None`)
                // is not a transcript file and is ignored — the sessions dir may
                // hold other files in the future; don't assume exclusivity.
                let stem = name
                    .strip_prefix("archive-")
                    .and_then(|s| s.strip_suffix(".jsonl"))?;
                (format!("archive-{stem}"), "archived")
            };

            // Head-read (not tail): `summarize` wants the *first* user turn
            // for the excerpt. For a file beyond `TRANSCRIPT_MAX_BYTES` this
            // means `last_ts`/`turn_count` are approximate — acceptable for a
            // history-list row (see limits.rs's "not a correctness limit"
            // design stance); the full-fidelity read is `load_conversation`.
            let turns = parse_turns(
                &limits::read_bounded_to_string(entry.path(), limits::TRANSCRIPT_MAX_BYTES)
                    .unwrap_or_default(),
            );
            Some(summarize(&id, kind, &turns))
        })
        .collect();

    // Newest-first by last_ts. Empty timestamps sort last so an empty/corrupt
    // active file doesn't pin itself to the top.
    summaries.sort_by(|a, b| b.last_ts.cmp(&a.last_ts));
    summaries
}

/// Reduce a parsed transcript to a `ConversationSummary`.
///
/// Pulled out of `list_conversations` so the rules for deriving timestamps and
/// the excerpt live in one place: `started_ts`/`last_ts` come from the first /
/// last turn's `ts` field, and the excerpt is the first *user* turn's text,
/// trimmed and truncated.
fn summarize(id: &str, kind: &str, turns: &[ConversationTurn]) -> ConversationSummary {
    let started_ts = turns.first().map(|t| t.ts.clone()).unwrap_or_default();
    let last_ts = turns.last().map(|t| t.ts.clone()).unwrap_or_default();
    let first_user_turn = turns.iter().find(|t| t.role == "user");
    let first_user_excerpt = first_user_turn
        .map(|t| truncate_preview(&t.text))
        .unwrap_or_default();
    let loop_title = first_user_turn.and_then(|t| t.loop_title.clone());
    ConversationSummary {
        id: id.to_string(),
        kind: kind.to_string(),
        started_ts,
        last_ts,
        turn_count: turns.len(),
        first_user_excerpt,
        loop_title,
    }
}

/// Collapse a prompt to a one-line preview: collapse runs of whitespace and
/// cap at `EXCERPT_MAX` chars with an ellipsis. Used by `summarize` for the
/// history row's excerpt — preserves the look of "first thing the user said"
/// without letting multi-line prompts blow up the row height.
fn truncate_preview(text: &str) -> String {
    let collapsed: String = text.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= EXCERPT_MAX {
        return collapsed;
    }
    let end = collapsed
        .char_indices()
        .nth(EXCERPT_MAX)
        .map(|(i, _)| i)
        .unwrap_or(collapsed.len());
    let mut s = collapsed[..end].to_string();
    s.push('…');
    s
}

#[cfg(test)]
mod tests;
