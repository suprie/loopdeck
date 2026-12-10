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
        let data = reader.fill_buf().await?;
        if data.is_empty() {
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
                let consume = nl + 1;
                if oversized || buf.len() + consume > max_bytes {
                    reader.consume(consume);
                    buf.clear();
                    return Ok(BoundedRead::Oversized);
                }
                buf.extend_from_slice(&data[..consume]);
                reader.consume(consume);
                return Ok(BoundedRead::Line);
            }
            None => {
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
                    None => continue,
                };

                if is_result {
                    break;
                }
            }

            acc.finish()
                .ok_or_else(|| AppError::Agent("no result event from claude".into()))
        }
        .await;

        let _ = slots.question.lock().ok().and_then(|mut g| g.take());
        let _ = slots.permission.lock().ok().and_then(|mut g| g.take());
        let _ = slots.plan.lock().ok().and_then(|mut g| g.take());

        result
    }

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

            let (interrupt_tx, mut interrupt_rx) = oneshot::channel::<()>();
            {
                let mut guard = interrupt_slot.lock().map_err(|_| AppError::LockError)?;
                *guard = Some(interrupt_tx);
            }

            let mut acc = ResponseAccumulator::new();
            let mut line_bytes: Vec<u8> = Vec::new();
            let interrupted = loop {
                let read_or_interrupt = tokio::select! {
                    biased;
                    res = &mut interrupt_rx => match res {
                        Ok(()) => ReadOutcome::Interrupted,
                        Err(_) => ReadOutcome::Read,
                    },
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
                    _ => 0,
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
                if let Some(sink) = self.run_events.as_mut() {
                    sink.convert_claude_line(trimmed);
                }
                let stream_event = match parse_stream_line(trimmed) {
                    Some(ev) => ev,
                    None => continue,
                };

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
                    continue;
                }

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
                            ContentBlock::ToolUse { name, input } => {
                                if name == "AskUserQuestion" {
                                    continue;
                                }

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

            let _ = channel.send(ClaudeEvent::Result {
                text: response.text.clone(),
                thinking: response.thinking.clone(),
                result: response.result.clone(),
                usage: response.usage.clone(),
                is_error: response.is_error,
                duration_ms: response.duration_ms,
                session_id: response.session_id.clone(),
            });

            let _ = interrupt_slot.lock().ok().and_then(|mut g| g.take());

            Ok(response)
        }
        .await;

        self.end_run_event_segment(&result);

        let _ = interrupt_slot.lock().ok().and_then(|mut g| g.take());
        let _ = slots.question.lock().ok().and_then(|mut g| g.take());
        let _ = slots.permission.lock().ok().and_then(|mut g| g.take());
        let _ = slots.plan.lock().ok().and_then(|mut g| g.take());

        result
    }
}
