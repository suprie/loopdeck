use crate::agents::{
    apply_agent_config, parse_stream_line, AgentResponse, ClaudeEvent, ContentBlock,
    ResponseAccumulator, StreamEvent, TokenBudget,
};
use crate::config::AgentConfig;
use crate::conversation::Attachment;
use crate::error::AppError;
use crate::harness::HarnessAdapter;
use crate::permission::PermissionPolicy;
use crate::provider_event::{Provider, TerminalOutcome};
use crate::provider_normalize::{terminal_outcome_for_error, RunEventChannel, RunEventSink};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tauri::ipc::Channel;
use tokio::io::BufReader;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

mod control_requests;

mod parking;

pub use parking::{
    InterruptSlot, ParkSlots, PendingPermission, PendingPlan, PendingQuestion, PermissionSlot,
    PlanSlot, QuestionAnswer, QuestionAnswers, QuestionSlot,
};

/// Bounds active stdout reads while the agent is running.
const READ_LINE_TIMEOUT: Duration = Duration::from_secs(180);

/// A mode switch is a control exchange, not a model turn.
const SET_PERMISSION_MODE_TIMEOUT: Duration = Duration::from_secs(10);

/// Backstop for unattended turns parked on a decision.
const TURN_DEADLINE: Duration = Duration::from_secs(30 * 60);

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

enum ReadOutcome {
    ReadResult(usize),
    Read,
    Interrupted,
}

enum BoundedRead {
    Line,
    Eof,
    Oversized,
}

#[derive(Debug)]
enum ParkOutcome<T> {
    Answered(T),
    Cancelled,
    Expired,
}

async fn park_until<T>(
    deadline: Option<tokio::time::Instant>,
    rx: oneshot::Receiver<T>,
) -> ParkOutcome<T> {
    let Some(deadline) = deadline else {
        return match rx.await {
            Ok(value) => ParkOutcome::Answered(value),
            Err(_) => ParkOutcome::Cancelled,
        };
    };
    match tokio::time::timeout_at(deadline, rx).await {
        Ok(Ok(value)) => ParkOutcome::Answered(value),
        Ok(Err(_)) => ParkOutcome::Cancelled,
        Err(_) => ParkOutcome::Expired,
    }
}

/// Build the CLI user message; image blocks must precede any text block.
fn user_turn_json(text: &str, attachments: &[Attachment]) -> serde_json::Value {
    let mut content: Vec<serde_json::Value> = attachments
        .iter()
        .map(|a| {
            serde_json::json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": a.media_type,
                    "data": a.data,
                }
            })
        })
        .collect();
    // "Here, look at this" with no words is a legitimate message, and the API
    // rejects an empty text block — so drop the block entirely rather than
    // sending a blank one. Only when there is nothing else to say: a turn with
    // neither text nor images keeps the empty text block, preserving the
    // pre-attachment behaviour for that (composer-blocked) case.
    if !text.is_empty() || content.is_empty() {
        content.push(serde_json::json!({ "type": "text", "text": text }));
    }

    serde_json::json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": content,
        }
    })
}

/// Preserve a bounded description for unattended callers when a park expires.
fn turn_deadline_expired_error(pending_detail: &str, questions_json: Option<String>) -> AppError {
    const MAX_DETAIL_CHARS: usize = 200;
    let detail: String = if pending_detail.chars().count() > MAX_DETAIL_CHARS {
        format!(
            "{}…",
            pending_detail
                .chars()
                .take(MAX_DETAIL_CHARS)
                .collect::<String>()
        )
    } else {
        pending_detail.to_string()
    };
    AppError::TurnParked {
        detail: format!(
            "turn deadline ({} minutes) elapsed while parked for a decision — the \
             project lock was released; the live session survived, so re-send to \
             resume. Pending: {detail}",
            TURN_DEADLINE.as_secs() / 60
        ),
        parked_questions_json: questions_json,
    }
}

/// Read one newline-terminated line from `reader` into `buf`, bounding peak
/// memory to `max_bytes` (PRD FR4).
///
/// Drop-in for `AsyncBufReadExt::read_line` that never buffers more than
/// `max_bytes` for a single line: once a line exceeds the cap we drain it
/// (discarding bytes up to and including its newline) and report
/// [`BoundedRead::Oversized`], so a pathologically large NDJSON line from the
/// `claude` CLI (a tool result embedding a huge file, a runaway `result`
/// event) can't exhaust memory. On a normal line the full line — newline
/// included — lands in `buf`.
///
/// **Cancel-safe:** the only `.await` is `fill_buf`, which leaves the reader
/// consistent if the future is dropped mid-call (the internal buffer is
/// untouched until the synchronous `consume`). Safe to race in a `select!`
/// against an interrupt / a timeout, as the streaming loop does — a dropped
/// partial line is simply re-read on the next turn.
///
/// Generic over `AsyncBufRead + Unpin` so it's unit-testable with a `Cursor`.
async fn read_bounded_line<R>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<BoundedRead, std::io::Error>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    buf.clear();
    let mut oversized = false;
    loop {
        // `fill_buf` borrows `reader` for the lifetime of `data`; we lift
        // everything we need (lengths, whether to append) into locals below so
        // the borrow ends before the `&mut self` `consume`.
        let data = reader.fill_buf().await?;
        if data.is_empty() {
            // EOF. A pending oversized line with no terminating newline still
            // counts as oversized; otherwise an empty buffer is a clean EOF.
            return Ok(if oversized {
                BoundedRead::Oversized
            } else if buf.is_empty() {
                BoundedRead::Eof
            } else {
                BoundedRead::Line
            });
        }
        match data.iter().position(|&b| b == b'\n') {
            Some(nl) => {
                // The line ends within this chunk.
                let consume = nl + 1;
                if oversized || buf.len() + consume > max_bytes {
                    // Whole line is oversized — discard it (consume through the
                    // newline) and report. `consume` is a copy, so `data`'s
                    // borrow has ended by the time we mutably borrow `reader`.
                    reader.consume(consume);
                    buf.clear();
                    return Ok(BoundedRead::Oversized);
                }
                // Last use of `data` — the borrow ends here, so `consume` below
                // can take `&mut reader`.
                buf.extend_from_slice(&data[..consume]);
                reader.consume(consume);
                return Ok(BoundedRead::Line);
            }
            None => {
                // No newline yet. Capture the length (a copy) so the `data`
                // borrow ends before `consume`.
                let len = data.len();
                let over = oversized || buf.len() + len > max_bytes;
                if over {
                    oversized = true;
                } else {
                    buf.extend_from_slice(data);
                }
                reader.consume(len);
            }
        }
    }
}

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

    fn begin_run_event_segment(&mut self) {
        // Every turn is its own run segment. The provider's `system` init line
        // supplies `started` (with the session ID) on a fresh process; a
        // cached session that never re-emits init simply has no start event
        // for that later segment, which the contract allows.
        self.run_events = self.run_event_channel.as_ref().map(|config| {
            RunEventSink::new(
                config.run_id.clone(),
                Provider::Claude,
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
    /// Spawn a persistent `claude --input-format stream-json` process.
    ///
    /// `resume_session_id` is forwarded to claude as `--resume <id>` when set,
    /// so a process re-spawned after an app restart restores the model's
    /// conversation context. `None` starts a fresh conversation. Within a
    /// single live process, context is retained across turns automatically —
    /// resume is only needed for cross-restart continuity.
    pub fn spawn(
        project_path: &PathBuf,
        agent_config: &AgentConfig,
        resume_session_id: Option<&str>,
        policy: PermissionPolicy,
    ) -> Result<Self, AppError> {
        // Resolve `claude` to an absolute, vetted path ourselves rather than
        // handing a bare name to the OS PATH search — defeats the cwd-hijack
        // vector (a `.`/empty PATH entry resolving against `project_path`, which
        // is a user-selected, untrusted directory) and pins the binary for the
        // process lifetime. See `binary`.
        let claude_path = crate::binary::claude()
            .map_err(|e| AppError::Agent(format!("failed to resolve claude binary: {e}")))?;
        let mut cmd = Command::new(claude_path);
        cmd.args([
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            // Route permission prompts over stdio as `control_request` lines
            // so Selasar can answer them via `control_response`. Without this,
            // un-approved tools would prompt the (absent) TTY and stall.
            "--permission-prompt-tool",
            "stdio",
        ]);
        if let Some(id) = resume_session_id {
            cmd.args(["--resume", id]);
        }
        // `default` permission mode: every tool call that doesn't match an
        // allow rule in `.claude/settings.json` emits a `control_request`
        // that Selasar decides (floor → manual approval → auto-policy).
        // This is the honest single-source-of-truth: nothing is silently
        // auto-approved by Claude itself. Earlier iterations used
        // `acceptEdits`, which auto-approves Edit/Write/NotebookEdit inside
        // Claude and made the `MANUAL_APPROVAL_TOOLS` entries for those tools
        // dead code. See docs/PRD-trust-boundary-hardening.md FR1.
        cmd.args(["--permission-mode", "default"]);

        // Shared writing guidance applies to every session. An optional role
        // charter precedes it in the same system-prompt argument.
        let prompt = crate::harness::session_prompt(agent_config);
        cmd.args(["--append-system-prompt", &prompt]);

        if let Some(model) = agent_config.model.clone() {
            cmd.args(["--model", &model]);
        }

        // Load user + project + local settings so the curated
        // `permissions.allow` list written by `skills::setup_hooks` (and any
        // user allow rules) short-circuit the control protocol for known-safe
        // commands, while everything else still routes through `policy`.
        cmd.args(["--setting-sources", "user,project,local"]);
        // Reuse the same env-var wiring as call_agents so the single-shot and
        // persistent paths can't drift out of sync.
        apply_agent_config(&mut cmd, agent_config);
        cmd.current_dir(project_path);
        cmd.stdin(Stdio::piped());
        cmd.stdout(Stdio::piped());
        // stderr must be piped (not null) so a verbose child can't fill its
        // OS pipe buffer and deadlock. A drain task below keeps it empty and
        // surfaces the output via tracing.
        cmd.stderr(Stdio::piped());

        // Log the resolved spawn config at INFO so a gateway error (e.g. 529
        // overloaded, 401 bad token, wrong base URL) is diagnosable without
        // guessing what model/endpoint the CLI actually used. The
        // AgentConfig Debug impl redacts the auth token. The binary path is the
        // vetted, absolute resolution from `binary::claude` — logging it makes a
        // hostile `$PATH` (a different claude than the user expects) visible.
        tracing::info!(
            "spawning claude in {} | binary={} | model={} | base_url={} | auth_token={} | effort={} | resume={}",
            project_path.display(),
            claude_path.display(),
            agent_config.model.as_deref().unwrap_or("<cli default>"),
            agent_config.base_url.as_deref().unwrap_or("<cli default>"),
            if agent_config.auth_token.is_some() { "set" } else { "<none>" },
            agent_config.effort.as_deref().unwrap_or("<none>"),
            resume_session_id.unwrap_or("none"),
        );

        let mut child = cmd
            .spawn()
            .map_err(|e| AppError::Agent(format!("failed to spawn claude: {}", e)))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| AppError::Agent("failed to get stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AppError::Agent("failed to get stdout".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| AppError::Agent("failed to get stderr".into()))?;

        // Drain claude's stderr in the background so it can't deadlock the
        // stdout read. Verbose `--verbose` output lands here as line-delimited
        // diagnostics; we log them at debug so they're available when
        // troubleshooting but don't spam at the default level.
        let stderr_drain = tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) => return, // EOF — child closed stderr (usually exiting)
                    Ok(_) => {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            tracing::debug!("[claude stderr] {trimmed}");
                        }
                    }
                    Err(e) => {
                        tracing::warn!("claude stderr read error: {e}");
                        return;
                    }
                }
            }
        });

        Ok(Self {
            child: Some(child),
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
            stderr_drain: Some(stderr_drain),
            policy,
            // A freshly-spawned process starts in `default` permission mode
            // (the CLI's own default, never overridden by our spawn args) —
            // a real confirmed fact, not an assumption, so `Some(false)` is
            // correct here rather than `None`.
            plan_mode_active: Some(false),
            run_event_channel: None,
            run_events: None,
        })
    }

    /// Ask Claude to stop the active turn without closing the session.
    async fn write_interrupt_control_request(&mut self) -> std::io::Result<()> {
        let stdin = self.stdin.as_mut().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "Claude session stdin is closed",
            )
        })?;
        let line = b"{\"type\":\"control_request\",\"request\":{\"subtype\":\"interrupt\"}}\n";
        tracing::debug!(target: "loopdeck::claude_wire", "sending interrupt control request");
        let write = async {
            stdin.write_all(line).await?;
            stdin.flush().await
        };
        write
            .await
            .inspect_err(|error| tracing::warn!("Claude interrupt failed: {error}"))
    }

    /// Enter or leave the CLI's `plan` permission mode for the upcoming turn.
    ///
    /// `plan_mode` mirrors Claude Code's own shift-tab toggle: when true, the
    /// CLI restricts the model to read-only tools plus `ExitPlanMode` (which
    /// `answer_plan_approval` intercepts) for the duration of plan mode —
    /// entirely client-enforced, not something Selasar's permission layer has
    /// to police.
    ///
    /// Tracks the last mode we asked for in `plan_mode_active` so this is a
    /// no-op when nothing changed, and — importantly — so a turn that leaves
    /// plan mode without ever calling `ExitPlanMode` (Stop, an error, or the
    /// model just answering directly without proposing anything) is
    /// defensively reset to `default` the next time a normal (non-plan) send
    /// goes out. Without this, a stuck `plan_mode_active` would silently keep
    /// every later turn read-only-restricted with no visible cause. An
    /// approved `ExitPlanMode` clears the flag itself (the CLI reverts
    /// internally), so the common path never re-sends here.
    ///
    /// **Failure is fatal, by design.** If the write, flush, or response
    /// validation fails we return `Err` — the caller propagates this as a
    /// turn failure rather than sending the user's message anyway. The
    /// alternative (log-and-continue, updating the flag regardless) would let
    /// a turn silently run under `default` permissions — full edit access —
    /// right after the user asked for a read-only plan-first review, which is
    /// exactly the kind of unattended mutation this app's whole
    /// confirm-before-mutate posture exists to prevent.
    ///
    /// **On failure, the cached state is marked unknown (`None`), not left
    /// unchanged.** `write_set_permission_mode`'s write can succeed and the
    /// CLI can apply the new mode even when we then fail to *confirm* it (a
    /// lost/errored/timed-out `control_response`) — so "unchanged" would
    /// mean "possibly wrong". Marking it unknown forces the *next* call,
    /// whichever mode it requests, to skip the equality shortcut and always
    /// re-send + revalidate, rather than trusting stale cached state that may
    /// no longer match what the live process is actually doing.
    async fn ensure_permission_mode(&mut self, plan_mode: bool) -> Result<(), AppError> {
        if self.plan_mode_active == Some(plan_mode) {
            return Ok(());
        }
        self.plan_mode_active = None;
        self.write_set_permission_mode(if plan_mode { "plan" } else { "default" })
            .await?;
        self.plan_mode_active = Some(plan_mode);
        Ok(())
    }

    /// Write a `set_permission_mode` control_request to the live process and
    /// wait for the matching `control_response`.
    ///
    /// A successful *write* is not the same as a successful mode switch: the
    /// installed CLI has explicit rejection paths for `set_permission_mode`
    /// (e.g. "onSetPermissionMode callback not registered"), so we read
    /// stdout until we see the `control_response` carrying our `request_id`
    /// and only return `Ok` for `subtype: "success"` — a `subtype: "error"`
    /// (or a timeout) is surfaced as a real error, which `ensure_permission_mode`
    /// propagates instead of flipping `plan_mode_active` on an unconfirmed
    /// change.
    ///
    /// This is safe to read here (outside the normal per-turn read loop)
    /// because no turn is in flight at this call site — it always runs
    /// before the user-turn line is written (see `ensure_permission_mode`'s
    /// caller), so the CLI cannot be emitting assistant/result events in this
    /// window. Any unrelated line encountered while waiting (the one-time
    /// `system` init line on a fresh process, or a stray non-matching
    /// response) is skipped rather than treated as the answer, bounded overall
    /// by [`SET_PERMISSION_MODE_TIMEOUT`].
    async fn write_set_permission_mode(&mut self, mode: &str) -> Result<(), AppError> {
        let request_id = format!("set-mode-{}", uuid::Uuid::new_v4());
        {
            let stdin = self
                .stdin
                .as_mut()
                .ok_or_else(|| AppError::Agent("session stdin already closed".into()))?;
            let line = serde_json::json!({
                "type": "control_request",
                "request_id": request_id,
                "request": { "subtype": "set_permission_mode", "mode": mode },
            });
            let mut full = line.to_string();
            full.push('\n');
            tracing::info!(target: "loopdeck::claude_wire", "→ set_permission_mode control_request: {full}");
            stdin
                .write_all(full.as_bytes())
                .await
                .map_err(|e| AppError::Agent(format!("set_permission_mode write failed: {e}")))?;
            stdin
                .flush()
                .await
                .map_err(|e| AppError::Agent(format!("set_permission_mode flush failed: {e}")))?;
        }

        let deadline = tokio::time::Instant::now() + SET_PERMISSION_MODE_TIMEOUT;
        let mut line_bytes: Vec<u8> = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(AppError::Agent(format!(
                    "set_permission_mode({mode}): no control_response from claude within {}s",
                    SET_PERMISSION_MODE_TIMEOUT.as_secs()
                )));
            }
            let read = tokio::time::timeout(
                remaining,
                read_bounded_line(
                    &mut self.stdout,
                    &mut line_bytes,
                    crate::limits::STREAM_LINE_MAX_BYTES,
                ),
            )
            .await
            .map_err(|_| {
                AppError::Agent(format!(
                    "set_permission_mode({mode}): no control_response from claude within {}s",
                    SET_PERMISSION_MODE_TIMEOUT.as_secs()
                ))
            })?
            .map_err(|e| {
                AppError::Agent(format!("set_permission_mode({mode}): read failed: {e}"))
            })?;

            match read {
                BoundedRead::Eof => {
                    return Err(AppError::Agent(format!(
                        "claude closed stdout while waiting for the set_permission_mode({mode}) response"
                    )));
                }
                // Discard and keep waiting — an oversized line can't be our
                // small control_response.
                BoundedRead::Oversized => continue,
                BoundedRead::Line => {}
            }

            let line = String::from_utf8_lossy(&line_bytes);
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            tracing::debug!(target: "loopdeck::claude_wire", "← claude: {trimmed}");
            match parse_stream_line(trimmed) {
                Some(StreamEvent::ControlResponse { response })
                    if response.request_id == request_id =>
                {
                    return if response.subtype == "success" {
                        Ok(())
                    } else {
                        Err(AppError::Agent(format!(
                            "claude rejected set_permission_mode({mode}): {}",
                            response.error.unwrap_or_else(|| "no reason given".into())
                        )))
                    };
                }
                // Not our response (the one-time `system` init line on a
                // fresh process, or an unrelated echo) — keep waiting,
                // bounded by the deadline above.
                _ => continue,
            }
        }
    }

    /// Send one user turn and block until claude emits its `result` event.
    ///
    /// Returns the aggregated `AgentResponse` for the whole turn. Output is
    /// buffered until the turn completes — this is the batch (non-streaming)
    /// variant; a future version can emit each `StreamEvent` to the frontend
    /// as it arrives.
    ///
    /// `question_slot` is the shared bridge for `AskUserQuestion`: if Claude
    /// asks a question mid-turn, the read loop parks on it until the
    /// `agent_answer_question` command resolves it. (On this non-streaming
    /// path there's no channel to surface the question, so a question is
    /// denied — but the slot is still threaded for consistency.)
    pub async fn send_message(
        &mut self,
        text: &str,
        attachments: &[Attachment],
        slots: &ParkSlots<'_>,
        _interrupt_slot: &InterruptSlot,
    ) -> Result<AgentResponse, AppError> {
        let turn_deadline = Some(tokio::time::Instant::now() + TURN_DEADLINE);
        self.begin_run_event_segment();
        let result = async {
            let stdin = self
                .stdin
                .as_mut()
                .ok_or_else(|| AppError::Agent("session stdin already closed".into()))?;

            let input = user_turn_json(text, attachments);
            let json_str = format!("{}\n", input);
            stdin
                .write_all(json_str.as_bytes())
                .await
                .map_err(|e| AppError::Agent(format!("write failed: {}", e)))?;

            stdin
                .flush()
                .await
                .map_err(|e| AppError::Agent(format!("flush failed: {}", e)))?;
            let mut acc = ResponseAccumulator::new();
            let mut line_bytes: Vec<u8> = Vec::new();
            loop {
                // Bounded line read (PRD FR4): a single NDJSON line is capped
                // at STREAM_LINE_MAX_BYTES so a pathologically large line (a
                // tool result embedding a huge file) can't exhaust memory. The
                // per-read timeout catches a stuck peer (no stdout for
                // READ_LINE_TIMEOUT seconds) without bounding the parked phase.
                let read = match tokio::time::timeout(
                    READ_LINE_TIMEOUT,
                    read_bounded_line(
                        &mut self.stdout,
                        &mut line_bytes,
                        crate::limits::STREAM_LINE_MAX_BYTES,
                    ),
                )
                .await
                {
                    Ok(Ok(read)) => read,
                    Ok(Err(e)) => {
                        return Err(AppError::Agent(format!("read failed: {}", e)));
                    }
                    Err(_) => {
                        return Err(AppError::Agent(format!(
                            "claude produced no stdout for {}s — assuming stuck",
                            READ_LINE_TIMEOUT.as_secs()
                        )));
                    }
                };

                match read {
                    BoundedRead::Eof => {
                        return Err(AppError::Agent(
                            "claude closed stdout before sending a result event".into(),
                        ));
                    }
                    BoundedRead::Oversized => {
                        return Err(AppError::Limit(format!(
                            "claude stream line exceeded {} bytes — discarded",
                            crate::limits::STREAM_LINE_MAX_BYTES
                        )));
                    }
                    BoundedRead::Line => {}
                }

                let line = String::from_utf8_lossy(&line_bytes);
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                tracing::debug!(target: "loopdeck::claude_wire", "← claude: {trimmed}");
                let is_result = match parse_stream_line(trimmed) {
                    // Intercept permission requests and answer them inline —
                    // never let them reach the accumulator (which would no-op
                    // them) without first writing the control_response, or
                    // Claude blocks forever. See `answer_control_request`.
                    Some(StreamEvent::ControlRequest {
                        request_id,
                        request,
                    }) => {
                        self.answer_control_request(
                            &request_id,
                            &request,
                            None,
                            slots,
                            turn_deadline,
                        )
                        .await?;
                        false
                    }
                    Some(event) => acc.ingest_event(event),
                    None => continue, // not a recognized event line — skip silently
                };

                if is_result {
                    break;
                }
            }

            acc.finish()
                .ok_or_else(|| AppError::Agent("no result event from claude".into()))
        }
        .await;

        // Defensive: clear any stale parking entries left by an errored /
        // timed-out turn. Best-effort; locks can't deadlock (no await).
        // Done unconditionally on every exit (success or error) so a phantom
        // prompt can't survive into the next turn.
        let _ = slots.question.lock().ok().and_then(|mut g| g.take());
        let _ = slots.permission.lock().ok().and_then(|mut g| g.take());
        let _ = slots.plan.lock().ok().and_then(|mut g| g.take());

        result
    }

    /// Send one user turn and stream events to the frontend as they arrive.
    ///
    /// Like `send_message`, but instead of buffering all output until the turn
    /// completes, each assistant content block is emitted immediately via
    /// `channel`. The frontend receives:
    ///
    /// - Zero or more `TextDelta` / `ThinkingDelta` events (one per content block).
    /// - Exactly one terminal `Result` event with the aggregated response.
    ///
    /// Channel sends are best-effort — if the frontend closes the channel
    /// (e.g. navigates away mid-turn), the send is silently dropped and the
    /// turn continues to completion (the transcript is still recorded).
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
        // Budgeted runs have a watchdog. Interactive turns wait for an answer or Stop.
        let turn_deadline = token_budget.map(|_| tokio::time::Instant::now() + TURN_DEADLINE);
        let result = async {
            // Enter/leave `plan` permission mode BEFORE writing the user turn
            // line below — the CLI processes stdin strictly in order, so the
            // mode is guaranteed to apply to this turn's generation. A
            // failure here fails the whole turn (via `?`) rather than
            // sending the user's message under an unconfirmed permission
            // mode — see `ensure_permission_mode`.
            self.ensure_permission_mode(plan_mode).await?;

            let stdin = self
                .stdin
                .as_mut()
                .ok_or_else(|| AppError::Agent("session stdin already closed".into()))?;

            let input = user_turn_json(text, attachments);
            let json_str = format!("{}\n", input);
            stdin
                .write_all(json_str.as_bytes())
                .await
                .map_err(|e| AppError::Agent(format!("write failed: {}", e)))?;

            stdin
                .flush()
                .await
                .map_err(|e| AppError::Agent(format!("flush failed: {}", e)))?;

            // ---- read stdout, emit per-block events as they arrive ----
            // Install the interrupt sender for this turn: the read loop
            // `select!`s between the next stdout line and the receiver, so
            // `agent_interrupt` can end the turn gracefully (writing the
            // `interrupt` control_request) without taking the per-project turn
            // lock (which this loop holds). Stashed into the shared slot —
            // same pattern as the question/permission slots.
            let (interrupt_tx, mut interrupt_rx) = oneshot::channel::<()>();
            {
                let mut guard = interrupt_slot.lock().map_err(|_| AppError::LockError)?;
                // Overwrite any sender left by a prior turn that ended without
                // clearing (defensive — the turn-end paths clear it below).
                *guard = Some(interrupt_tx);
            }

            let mut acc = ResponseAccumulator::new();
            let mut line_bytes: Vec<u8> = Vec::new();
            let interrupted = loop {
                let read_or_interrupt = tokio::select! {
                    biased; // interrupt wins the race when both are ready
                    res = &mut interrupt_rx => match res {
                        Ok(()) => ReadOutcome::Interrupted,
                        Err(_) => ReadOutcome::Read, // sender dropped w/o firing — keep reading
                    },
                    // Per-read idle timeout: catches a stuck peer (no stdout for
                    // READ_LINE_TIMEOUT seconds) without bounding the parked
                    // phase — when parked on a control_request we're awaiting
                    // the oneshot in answer_control_request, not this select.
                    _ = tokio::time::sleep(READ_LINE_TIMEOUT) => {
                        return Err(AppError::Agent(format!(
                            "claude produced no stdout for {}s — assuming stuck",
                            READ_LINE_TIMEOUT.as_secs()
                        )));
                    },
                    read = read_bounded_line(
                        &mut self.stdout,
                        &mut line_bytes,
                        crate::limits::STREAM_LINE_MAX_BYTES,
                    ) => match read {
                        Ok(BoundedRead::Line) => ReadOutcome::ReadResult(1),
                        Ok(BoundedRead::Eof) => ReadOutcome::ReadResult(0),
                        Ok(BoundedRead::Oversized) => {
                            return Err(AppError::Limit(format!(
                                "claude stream line exceeded {} bytes — discarded",
                                crate::limits::STREAM_LINE_MAX_BYTES
                            )))
                        }
                        Err(e) => return Err(AppError::Agent(format!("read failed: {}", e))),
                    },
                };
                if matches!(read_or_interrupt, ReadOutcome::Interrupted) {
                    break true;
                }
                let n = match read_or_interrupt {
                    ReadOutcome::ReadResult(n) => n,
                    _ => 0, // unreachable — handled above
                };

                if n == 0 {
                    return Err(AppError::Agent(
                        "claude closed stdout before sending a result event".into(),
                    ));
                }

                let line = String::from_utf8_lossy(&line_bytes);
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                tracing::debug!(target: "loopdeck::claude_wire", "← claude: {trimmed}");
                // Dual-emit: convert the same wire line into the normalized
                // stream before any legacy handling. Control requests become
                // a pending decision here; their resolution is emitted by the
                // answer_* methods below.
                if let Some(sink) = self.run_events.as_mut() {
                    sink.convert_claude_line(trimmed);
                }
                let stream_event = match parse_stream_line(trimmed) {
                    Some(ev) => ev,
                    None => continue, // unrecognized line — skip
                };

                // Claude includes usage on each assistant message, before the
                // terminal result event. Count those model-call deltas against
                // the shared phase budget so an agentic turn is interrupted
                // between tool calls instead of only being labelled after it
                // has already finished overspending.
                if let (
                    Some(budget),
                    StreamEvent::Assistant {
                        message,
                        session_id: _,
                    },
                ) = (token_budget, &stream_event)
                {
                    if let Some(usage) = &message.usage {
                        let tokens = usage.input_tokens.saturating_add(usage.output_tokens);
                        if budget.add(tokens) {
                            let _ = self.write_interrupt_control_request().await;
                            return Err(AppError::Limit(budget.exceeded_message()));
                        }
                    }
                }

                // Intercept permission requests and answer them inline (with UI
                // narration) before any other handling — Claude blocks until it
                // gets the control_response, and the accumulator can't send one.
                if let StreamEvent::ControlRequest {
                    request_id,
                    request,
                } = &stream_event
                {
                    tokio::select! {
                        biased;
                        result = self.answer_control_request(
                            request_id, request, Some(channel), slots, turn_deadline,
                        ) => result?,
                        _ = &mut interrupt_rx => break true,
                    }
                    continue; // control events are not turn content — keep reading
                }

                // Emit per-content-block events for assistant messages.
                // The accumulator also processes the message below (capturing
                // session_id, text, and thinking for the terminal Result event).
                if let StreamEvent::Assistant { message, .. } = &stream_event {
                    for block in &message.content {
                        match block {
                            ContentBlock::Text { text: t } => {
                                let _ = channel.send(ClaudeEvent::TextDelta { text: t.clone() });
                            }
                            ContentBlock::Thinking { thinking: th } => {
                                let _ = channel.send(ClaudeEvent::ThinkingDelta {
                                    thinking: th.clone(),
                                });
                            }
                            // Surface tool calls as live activity. During an
                            // agentic turn (reading files, editing, running
                            // commands) text deltas are sparse — without these
                            // events the UI would show only a spinner for the
                            // whole multi-minute turn.
                            ContentBlock::ToolUse { name, input } => {
                                // `AskUserQuestion` is surfaced via the
                                // dedicated `ask_user_question` channel event
                                // (which shows the pinned question card), so
                                // emitting its raw tool_use block here would
                                // only produce a redundant activity row in the
                                // transcript. Skip it on the wire entirely —
                                // the frontend filters it too, but stopping it
                                // at the source keeps the persisted blocks and
                                // the live view consistent.
                                if name == "AskUserQuestion" {
                                    continue;
                                }

                                // `TaskUpdate` carries its state change in the
                                // call input, not the result. Emit a live
                                // `task_update` from here (the dedicated
                                // TaskPanel is the surface for it) and skip the
                                // generic activity row — a `› TaskUpdate ·
                                // {json}` line would be pure noise above the
                                // panel, same reasoning as AskUserQuestion.
                                // (Persisted copies land in the accumulator's
                                // `tasks` via the same helper.)
                                if name == "TaskUpdate" {
                                    if let Some(task) =
                                        crate::agents::extract_task_from_tool_use(name, input)
                                    {
                                        let _ = channel.send(ClaudeEvent::TaskUpdate { task });
                                    }
                                    continue;
                                }

                                let _ = channel.send(ClaudeEvent::ToolUse {
                                    name: name.clone(),
                                    input: input.to_string(),
                                });
                            }
                        }
                    }
                }

                // Surface task lifecycle events (Task/TodoWrite creates /
                // updates) as live activity — same rationale as tool_use: a
                // long agentic turn otherwise shows only a spinner, and task
                // progress is exactly the kind of signal the user wants to see.
                // Mirrors the persisted `tasks` field; uses the shared
                // extractor so live + persisted stay in sync.
                if let Some(task) = crate::agents::extract_task_from_tool_result(&stream_event) {
                    let _ = channel.send(ClaudeEvent::TaskUpdate { task });
                }

                let is_result = acc.ingest_event(stream_event);

                if is_result {
                    break false;
                }
            };

            if interrupted {
                self.write_interrupt_control_request()
                    .await
                    .map_err(|error| AppError::Agent(format!("Could not stop Claude: {error}")))?;
                // Best-effort: flush whatever the turn accumulated so the
                // partial transcript is recorded. The terminal result
                // event never arrives on interrupt, so we synthesize a
                // minimal response + emit Result so the frontend
                // reconciles (clears streaming bubble, reloads transcript).
                // The provider never sends a terminal line for an
                // interrupt, so the normalized stream records the
                // LoopDeck-owned outcome here. The terminal gate makes
                // this a no-op if a real result already landed.
                if let Some(sink) = self.run_events.as_mut() {
                    sink.terminal(
                        TerminalOutcome::Interrupted,
                        Some(AppError::TurnStopped.to_string()),
                    );
                }
                let partial = acc.clone_partial();
                let _ = channel.send(ClaudeEvent::Result {
                    text: partial.text.clone(),
                    thinking: partial.thinking.clone(),
                    result: AppError::TurnStopped.to_string(),
                    usage: partial.usage.clone(),
                    is_error: false,
                    duration_ms: partial.duration_ms,
                    session_id: partial.session_id.clone(),
                });
                return Err(AppError::TurnStopped);
            }

            let response = acc
                .finish()
                .ok_or_else(|| AppError::Agent("no result event from claude".into()))?;

            // Emit the terminal result event so the frontend can reconcile
            // streamed deltas and display usage/duration in one payload.
            let _ = channel.send(ClaudeEvent::Result {
                text: response.text.clone(),
                thinking: response.thinking.clone(),
                result: response.result.clone(),
                usage: response.usage.clone(),
                is_error: response.is_error,
                duration_ms: response.duration_ms,
                session_id: response.session_id.clone(),
            });

            // Turn ended normally — clear the interrupt sender so a stale
            // interrupt from the next turn (or a no-op) can't fire into a
            // dropped receiver. Best-effort; the lock can't deadlock (no await).
            let _ = interrupt_slot.lock().ok().and_then(|mut g| g.take());

            Ok(response)
        }
        .await;

        // Close the normalized segment: an Err that produced no provider
        // terminal gets one synthesized from the adapter's error taxonomy.
        // A normal result already emitted its terminal, so the gate drops any
        // duplicate here.
        self.end_run_event_segment(&result);

        // Defensive: clear any stale parking entries. A normal turn end already
        // cleared them via the result/answer paths, but an errored / timed-out /
        // interrupted turn may have left a pending approval or question whose
        // oneshot will never resolve. Without this, agent_pending_* would keep
        // reporting a phantom prompt. Runs on every exit (Ok and Err).
        let _ = interrupt_slot.lock().ok().and_then(|mut g| g.take());
        let _ = slots.question.lock().ok().and_then(|mut g| g.take());
        let _ = slots.permission.lock().ok().and_then(|mut g| g.take());
        let _ = slots.plan.lock().ok().and_then(|mut g| g.take());

        result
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

impl Drop for ClaudeSession {
    fn drop(&mut self) {
        // Close stdin FIRST so claude sees EOF and exits on its own. We are
        // inside drop(), so struct fields have NOT dropped yet — without this
        // explicit close, the reap below would wait on a process that's itself
        // blocked reading more stdin.
        self.stdin.take();

        // Move the child + stderr-drain handle out so the reap task can own
        // them without touching `self` (being torn down). Both are `Option`
        // precisely so Drop can take them here.
        let child = self.child.take();
        let stderr_drain = self.stderr_drain.take();

        let Some(child) = child else {
            return; // already taken — nothing to reap
        };

        // Reap the child OFF the tokio worker thread. `poll_reap` sleeps up to
        // 7s (5s graceful EOF window + 2s after SIGKILL) using `thread::sleep`;
        // running that on an async worker stalls every other task sharing it
        // (and `ClaudeSession` is dropped from inside async Tauri commands). We
        // fire-and-forget a `spawn_blocking` task that owns the child + drain,
        // reaps the child, then aborts the drain. `tokio::spawn` + `child
        // .wait().await` would also avoid blocking, but `spawn_blocking` lets
        // us keep the bounded graceful-then-forceful reap (claude gets a chance
        // to flush its `--resume` session state before SIGKILL).
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                // Detach: `spawn_blocking` has already queued the closure on the
                // blocking pool, so dropping the JoinHandle does NOT cancel it —
                // it runs to completion and reaps the child. (Distinct from
                // `Child::kill()`, whose future must be *awaited* to send the
                // signal — dropping that one unawaited was the checkpoint-4 bug.)
                drop(handle.spawn_blocking(move || reap_child(child, stderr_drain)));
            }
            Err(_) => {
                // No runtime context (e.g. process teardown, or dropped from a
                // non-runtime thread). Block here — there's no async worker to
                // stall — so we still reap instead of leaking a zombie.
                reap_child(child, stderr_drain);
            }
        }
    }
}

/// Graceful-then-forceful reap of a claude child, then abort the stderr drain.
///
/// Phase 1 gives the child a bounded window to exit on EOF (stdin was closed
/// before this is called). Phase 2 SIGKILLs and reaps again. The stderr-drain
/// task is kept alive *throughout* the reap so a verbose child can't fill its
/// stderr pipe buffer and block on exit; it's aborted only after the child is
/// gone (its stderr then EOFs and the drain would end on its own anyway — the
/// abort is a defensive backstop for a stuck read). `start_kill()` is
/// synchronous — the correct tokio API from a sync context; its `kill()`
/// counterpart returns a future that can't be awaited here, and `let _ =
/// kill()` would silently leak the child instead of killing it.
fn reap_child(mut child: Child, stderr_drain: Option<JoinHandle<()>>) {
    let reaped = poll_reap(&mut child, Duration::from_secs(5));

    if !reaped {
        tracing::debug!("claude session didn't exit on EOF; force-killing");
        let _ = child.start_kill();
        poll_reap(&mut child, Duration::from_secs(2));
    }

    if let Some(handle) = stderr_drain {
        handle.abort();
    }
}

/// Synchronously poll `try_wait()` in a tight loop until the child exits or
/// the deadline passes.
///
/// Drop can't `.await` tokio futures, so we use the non-blocking `try_wait()`
/// paced with short `thread::sleep`s — the pattern tokio itself recommends for
/// reaping from a sync context. Returns `true` if the child was reaped,
/// `false` on timeout or `try_wait` error.
fn poll_reap(child: &mut Child, window: Duration) -> bool {
    let deadline = Instant::now() + window;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true, // reaped
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => return false, // wait errored or window expired
        }
    }
}

#[cfg(test)]
mod tests;
