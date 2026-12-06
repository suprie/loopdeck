use super::parking::TURN_DEADLINE;
use super::{ClaudeSession, InterruptSlot, ParkSlots};
use crate::agents::{
    parse_stream_line, AgentResponse, ClaudeEvent, ContentBlock, ResponseAccumulator, StreamEvent,
    TokenBudget,
};
use crate::conversation::Attachment;
use crate::error::AppError;
use crate::provider_event::{Provider, TerminalOutcome};
use crate::provider_normalize::{terminal_outcome_for_error, RunEventSink};
use std::time::Duration;
use tauri::ipc::Channel;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

const READ_LINE_TIMEOUT: Duration = Duration::from_secs(180);

enum ReadOutcome {
    ReadResult(usize),
    Read,
    Interrupted,
}

pub(super) enum BoundedRead {
    Line,
    Eof,
    Oversized,
}

/// Build the CLI user message; image blocks must precede any text block.
pub(super) fn user_turn_json(text: &str, attachments: &[Attachment]) -> serde_json::Value {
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
pub(super) async fn read_bounded_line<R>(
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

impl ClaudeSession {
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
