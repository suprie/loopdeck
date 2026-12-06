use super::parking::{park_until, turn_deadline_expired_error, ParkOutcome};
use super::stream::{read_bounded_line, BoundedRead};
use super::{
    ClaudeSession, ParkSlots, PendingPermission, PendingPlan, PendingQuestion, PermissionSlot,
    PlanSlot, QuestionAnswers, QuestionSlot, ASK_USER_QUESTION_TOOL, EXIT_PLAN_MODE_TOOL,
};
use crate::agents::{
    parse_ask_user_questions, parse_exit_plan, parse_stream_line, ClaudeEvent, ControlRequestBody,
    ControlResponsePayload, StreamEvent,
};
use crate::error::AppError;
use crate::permission::Decision;
use crate::provider_event::DecisionState;
use std::collections::HashMap;
use std::time::Duration;
use tauri::ipc::Channel;
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;

/// A mode switch is a control exchange, not a model turn.
const SET_PERMISSION_MODE_TIMEOUT: Duration = Duration::from_secs(10);

impl ClaudeSession {
    pub(super) async fn write_interrupt_control_request(&mut self) -> std::io::Result<()> {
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
    pub(super) async fn ensure_permission_mode(&mut self, plan_mode: bool) -> Result<(), AppError> {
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

    pub(super) async fn answer_control_request(
        &mut self,
        request_id: &str,
        request: &ControlRequestBody,
        channel: Option<&Channel<ClaudeEvent>>,
        slots: &ParkSlots<'_>,
        turn_deadline: Option<tokio::time::Instant>,
    ) -> Result<(), AppError> {
        if request.tool_name == EXIT_PLAN_MODE_TOOL {
            return self
                .answer_plan_approval(request_id, request, channel, slots.plan, turn_deadline)
                .await;
        }

        if request.tool_name == ASK_USER_QUESTION_TOOL {
            return self
                .answer_ask_user_question(
                    request_id,
                    request,
                    channel,
                    slots.question,
                    turn_deadline,
                )
                .await;
        }

        let input_str = request.input.to_string();
        let policy_decision = self.policy.decide(&request.tool_name, &request.input);

        let role_auto_allow = policy_decision == Decision::Allow
            && self.policy.role_allows(&request.tool_name, &request.input);
        if policy_decision == Decision::Allow
            && !self.policy.is_autonomous()
            && !role_auto_allow
            && crate::permission::requires_manual_approval(&request.tool_name)
        {
            return self
                .answer_manual_permission(
                    request_id,
                    request,
                    &input_str,
                    channel,
                    slots.permission,
                    turn_deadline,
                )
                .await;
        }

        let decision = policy_decision;
        let autonomous_auto_allow =
            (self.policy.is_autonomous() || role_auto_allow) && decision == Decision::Allow;
        tracing::info!(
            tool = %request.tool_name,
            input = %input_str,
            behavior = decision.behavior(),
            reason = decision.reason(),
            autonomous = autonomous_auto_allow,
            "permission decision",
        );

        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| AppError::Agent("session stdin already closed".into()))?;
        let payload = match &decision {
            Decision::Allow => ControlResponsePayload::allow(request_id, request.input.clone()),
            Decision::Deny(reason) => ControlResponsePayload::deny(request_id, reason),
        };
        let mut line = payload.to_json().to_string();
        line.push('\n');
        tracing::debug!(target: "loopdeck::claude_wire", "→ control_response: {}", line.trim());
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| AppError::Agent(format!("control_response write failed: {}", e)))?;
        stdin
            .flush()
            .await
            .map_err(|e| AppError::Agent(format!("control_response flush failed: {}", e)))?;

        if let Some(channel) = channel {
            let _ = channel.send(ClaudeEvent::PermissionRequest {
                request_id: request_id.to_string(),
                tool_name: request.tool_name.clone(),
                input: input_str,
                decision: if autonomous_auto_allow {
                    String::from("auto-allow")
                } else {
                    decision.behavior().to_string()
                },
                reason: decision.reason().to_string(),
            });
        }

        if let Some(sink) = self.run_events.as_mut() {
            let state = match &decision {
                Decision::Allow => DecisionState::Allowed,
                Decision::Deny(_) => DecisionState::Denied,
            };
            let event = sink.normalizer().approval_resolved(
                request_id,
                &request.tool_name,
                &request.input,
                state,
                decision.reason(),
                autonomous_auto_allow,
            );
            sink.send(event);
        }

        Ok(())
    }

    async fn answer_plan_approval(
        &mut self,
        request_id: &str,
        request: &ControlRequestBody,
        channel: Option<&Channel<ClaudeEvent>>,
        plan_slot: &PlanSlot,
        turn_deadline: Option<tokio::time::Instant>,
    ) -> Result<(), AppError> {
        let plan = parse_exit_plan(&request.input).unwrap_or_default();

        if self.policy.is_autonomous() {
            self.plan_mode_active = None;
            tracing::info!(
                request_id = %request_id,
                "ExitPlanMode auto-allowed (autonomous mode)",
            );
            self.write_allow(request_id, request.input.clone()).await?;
            self.plan_mode_active = Some(false);
            if let Some(channel) = channel {
                let _ = channel.send(ClaudeEvent::PlanApproval {
                    request_id: request_id.to_string(),
                    plan: plan.clone(),
                    decision: String::from("auto-allow"),
                    reason: String::new(),
                });
            }
            if let Some(sink) = self.run_events.as_mut() {
                let event = sink.normalizer().plan_resolved(
                    request_id,
                    &plan,
                    DecisionState::Allowed,
                    "",
                    true,
                );
                sink.send(event);
            }
            return Ok(());
        }

        if let Some(channel) = channel {
            let _ = channel.send(ClaudeEvent::PlanApproval {
                request_id: request_id.to_string(),
                plan: plan.clone(),
                decision: String::from("pending"),
                reason: String::new(),
            });
        }

        let (tx, rx) = oneshot::channel::<Decision>();
        {
            let mut guard = plan_slot.lock().map_err(|_| AppError::LockError)?;
            *guard = Some(PendingPlan {
                request_id: request_id.to_string(),
                plan: plan.clone(),
                sender: Some(tx),
            });
        }

        tracing::info!(
            request_id = %request_id,
            "ExitPlanMode received — parking for user approval",
        );

        if channel.is_none() {
            let _ = plan_slot.lock().ok().and_then(|mut g| g.take());
            tracing::warn!("ExitPlanMode on non-streaming path — no way to surface; denying");
            return self
                .write_deny(request_id, "plan approval is not supported on this path")
                .await;
        }

        let decision = match park_until(turn_deadline, rx).await {
            ParkOutcome::Answered(d) => d,
            ParkOutcome::Cancelled => {
                return Err(AppError::Agent(
                    "plan approval cancelled — answer channel closed".into(),
                ));
            }
            ParkOutcome::Expired => {
                let _ = self.write_interrupt_control_request().await;
                return Err(turn_deadline_expired_error(
                    &format!("plan approval — {plan}"),
                    None,
                ));
            }
        };

        tracing::info!(
            request_id = %request_id,
            behavior = decision.behavior(),
            reason = decision.reason(),
            "plan approval decided",
        );

        match &decision {
            Decision::Allow => {
                self.plan_mode_active = None;
                self.write_allow(request_id, request.input.clone()).await?;
                self.plan_mode_active = Some(false);
            }
            Decision::Deny(reason) => {
                self.write_deny(request_id, reason).await?;
            }
        }

        if let Some(channel) = channel {
            let _ = channel.send(ClaudeEvent::PlanApproval {
                request_id: request_id.to_string(),
                plan: plan.clone(),
                decision: decision.behavior().to_string(),
                reason: decision.reason().to_string(),
            });
        }

        if let Some(sink) = self.run_events.as_mut() {
            let state = match &decision {
                Decision::Allow => DecisionState::Allowed,
                Decision::Deny(_) => DecisionState::Denied,
            };
            let event =
                sink.normalizer()
                    .plan_resolved(request_id, &plan, state, decision.reason(), false);
            sink.send(event);
        }

        Ok(())
    }

    async fn answer_ask_user_question(
        &mut self,
        request_id: &str,
        request: &ControlRequestBody,
        channel: Option<&Channel<ClaudeEvent>>,
        question_slot: &QuestionSlot,
        turn_deadline: Option<tokio::time::Instant>,
    ) -> Result<(), AppError> {
        let questions = parse_ask_user_questions(&request.input);
        if questions.is_empty() {
            tracing::warn!(
                request_id = %request_id,
                "AskUserQuestion arrived with no parseable questions — denying"
            );
            return self
                .write_deny(
                    request_id,
                    "AskUserQuestion request had no parseable questions",
                )
                .await;
        }

        let (tx, rx) = oneshot::channel::<QuestionAnswers>();
        {
            let mut guard = question_slot.lock().map_err(|_| AppError::LockError)?;
            *guard = Some(PendingQuestion {
                request_id: request_id.to_string(),
                questions: questions.clone(),
                sender: Some(tx),
            });
        }

        tracing::info!(
            request_id = %request_id,
            questions = questions.len(),
            "AskUserQuestion received — parking for user answer"
        );

        if let Some(channel) = channel {
            let _ = channel.send(ClaudeEvent::AskUserQuestion {
                request_id: request_id.to_string(),
                tool_name: request.tool_name.clone(),
                questions: questions.clone(),
            });
        } else {
            let _ = question_slot.lock().ok().and_then(|mut g| g.take());
            tracing::warn!("AskUserQuestion on non-streaming path — no way to surface; denying");
            return self
                .write_deny(request_id, "AskUserQuestion is not supported on this path")
                .await;
        }

        let answers = match park_until(turn_deadline, rx).await {
            ParkOutcome::Answered(answers) => answers,
            ParkOutcome::Cancelled => {
                return Err(AppError::Agent(
                    "AskUserQuestion cancelled — answer channel closed".into(),
                ));
            }
            ParkOutcome::Expired => {
                let _ = self.write_interrupt_control_request().await;
                let detail = format!(
                    "AskUserQuestion — {}",
                    questions
                        .iter()
                        .map(|q| q.question.as_str())
                        .collect::<Vec<_>>()
                        .join("; ")
                );
                let questions_json = serde_json::to_string(&questions).ok();
                return Err(turn_deadline_expired_error(&detail, questions_json));
            }
        };

        tracing::info!(
            request_id = %request_id,
            answered = answers.len(),
            "AskUserQuestion answered — writing control_response"
        );

        let mut updated_input = request.input.clone();
        let answers_json: HashMap<String, serde_json::Value> = questions
            .iter()
            .filter_map(|q| {
                answers.get(&q.question).map(|a| {
                    let value = if q.multi_select {
                        serde_json::Value::Array(
                            a.as_multi()
                                .into_iter()
                                .map(serde_json::Value::String)
                                .collect(),
                        )
                    } else {
                        serde_json::Value::String(a.as_single())
                    };
                    (q.question.clone(), value)
                })
            })
            .collect();
        if let Some(obj) = updated_input.as_object_mut() {
            obj.insert(
                "answers".to_string(),
                serde_json::to_value(&answers_json).unwrap_or(serde_json::Value::Null),
            );
        }

        let write = self
            .write_allow_with_updated_input(request_id, updated_input)
            .await;
        if write.is_ok() {
            if let Some(sink) = self.run_events.as_mut() {
                let event = sink.normalizer().question_answered(request_id, &questions);
                sink.send(event);
            }
        }
        write
    }

    async fn answer_manual_permission(
        &mut self,
        request_id: &str,
        request: &ControlRequestBody,
        input_str: &str,
        channel: Option<&Channel<ClaudeEvent>>,
        permission_slot: &PermissionSlot,
        turn_deadline: Option<tokio::time::Instant>,
    ) -> Result<(), AppError> {
        if let Some(channel) = channel {
            let _ = channel.send(ClaudeEvent::PermissionRequest {
                request_id: request_id.to_string(),
                tool_name: request.tool_name.clone(),
                input: input_str.to_string(),
                decision: String::from("pending"),
                reason: String::new(),
            });
        }

        let (tx, rx) = oneshot::channel::<Decision>();
        {
            let mut guard = permission_slot.lock().map_err(|_| AppError::LockError)?;
            *guard = Some(PendingPermission {
                request_id: request_id.to_string(),
                tool_name: request.tool_name.clone(),
                input: input_str.to_string(),
                sender: Some(tx),
            });
        }

        tracing::info!(
            request_id = %request_id,
            tool = %request.tool_name,
            input = %input_str,
            "manual approval required — parking for user decision",
        );

        if channel.is_none() {
            let _ = permission_slot.lock().ok().and_then(|mut g| g.take());
            tracing::warn!(
                "manual-approval tool {tool} on non-streaming path — no way to surface; denying",
                tool = request.tool_name,
            );
            let reason = "this tool requires approval, but no UI is available on this path";
            self.write_deny(request_id, reason).await?;
            return Ok(());
        }

        let decision = match park_until(turn_deadline, rx).await {
            ParkOutcome::Answered(d) => d,
            ParkOutcome::Cancelled => {
                return Err(AppError::Agent(
                    "manual approval cancelled — answer channel closed".into(),
                ));
            }
            ParkOutcome::Expired => {
                let _ = self.write_interrupt_control_request().await;
                let detail = format!("{} — {input_str}", request.tool_name);
                return Err(turn_deadline_expired_error(&detail, None));
            }
        };

        tracing::info!(
            request_id = %request_id,
            tool = %request.tool_name,
            behavior = decision.behavior(),
            reason = decision.reason(),
            "manual approval decided",
        );

        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| AppError::Agent("session stdin already closed".into()))?;
        let payload = match &decision {
            Decision::Allow => ControlResponsePayload::allow(request_id, request.input.clone()),
            Decision::Deny(reason) => ControlResponsePayload::deny(request_id, reason),
        };
        let mut line = payload.to_json().to_string();
        line.push('\n');
        tracing::debug!(target: "loopdeck::claude_wire", "→ control_response: {}", line.trim());
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| AppError::Agent(format!("control_response write failed: {}", e)))?;
        stdin
            .flush()
            .await
            .map_err(|e| AppError::Agent(format!("control_response flush failed: {}", e)))?;

        if let Some(channel) = channel {
            let _ = channel.send(ClaudeEvent::PermissionRequest {
                request_id: request_id.to_string(),
                tool_name: request.tool_name.clone(),
                input: input_str.to_string(),
                decision: decision.behavior().to_string(),
                reason: decision.reason().to_string(),
            });
        }

        if let Some(sink) = self.run_events.as_mut() {
            let state = match &decision {
                Decision::Allow => DecisionState::Allowed,
                Decision::Deny(_) => DecisionState::Denied,
            };
            let event = sink.normalizer().approval_resolved(
                request_id,
                &request.tool_name,
                &request.input,
                state,
                decision.reason(),
                false,
            );
            sink.send(event);
        }

        Ok(())
    }

    async fn write_allow_with_updated_input(
        &mut self,
        request_id: &str,
        updated_input: serde_json::Value,
    ) -> Result<(), AppError> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| AppError::Agent("session stdin already closed".into()))?;
        let payload = ControlResponsePayload::allow_with_updated_input(request_id, updated_input);
        let mut line = payload.to_json().to_string();
        line.push('\n');
        tracing::debug!(target: "loopdeck::claude_wire", "→ control_response: {}", line.trim());
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| AppError::Agent(format!("control_response write failed: {}", e)))?;
        stdin
            .flush()
            .await
            .map_err(|e| AppError::Agent(format!("control_response flush failed: {}", e)))?;
        Ok(())
    }

    async fn write_deny(&mut self, request_id: &str, reason: &str) -> Result<(), AppError> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| AppError::Agent("session stdin already closed".into()))?;
        let payload = ControlResponsePayload::deny(request_id, reason);
        let mut line = payload.to_json().to_string();
        line.push('\n');
        tracing::debug!(target: "loopdeck::claude_wire", "→ control_response: {}", line.trim());
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| AppError::Agent(format!("control_response write failed: {}", e)))?;
        stdin
            .flush()
            .await
            .map_err(|e| AppError::Agent(format!("control_response flush failed: {}", e)))?;
        Ok(())
    }

    async fn write_allow(
        &mut self,
        request_id: &str,
        updated_input: serde_json::Value,
    ) -> Result<(), AppError> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| AppError::Agent("session stdin already closed".into()))?;
        let payload = ControlResponsePayload::allow(request_id, updated_input);
        let mut line = payload.to_json().to_string();
        line.push('\n');
        tracing::debug!(target: "loopdeck::claude_wire", "→ control_response: {}", line.trim());
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| AppError::Agent(format!("control_response write failed: {}", e)))?;
        stdin
            .flush()
            .await
            .map_err(|e| AppError::Agent(format!("control_response flush failed: {}", e)))?;
        Ok(())
    }
}
