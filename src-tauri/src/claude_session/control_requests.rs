//! Resolve Claude control requests through the permission policy and parked interactions.

use super::{
    park_until, turn_deadline_expired_error, ClaudeSession, ParkOutcome, ParkSlots,
    PendingPermission, PendingPlan, PendingQuestion, PermissionSlot, PlanSlot, QuestionAnswers,
    QuestionSlot, ASK_USER_QUESTION_TOOL, EXIT_PLAN_MODE_TOOL,
};
use crate::agents::{
    parse_ask_user_questions, parse_exit_plan, ClaudeEvent, ControlRequestBody,
    ControlResponsePayload,
};
use crate::error::AppError;
use crate::permission::Decision;
use crate::provider_event::DecisionState;
use std::collections::HashMap;
use tauri::ipc::Channel;
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;

impl ClaudeSession {
    /// Resolve a control request in precedence order: plan exit, question, floor, manual approval, then policy.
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

        // Autonomous mode — or a role rule that explicitly covers this
        // floor-clearing request — skips only floor-clearing manual approvals.
        // `policy_decision` already ran the destructive floor, so role-scoped
        // autonomy can never reach past it.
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

    /// Handle an `ExitPlanMode` control request by parking the read loop until
    /// the user approves or rejects the plan via `agent_answer_plan`.
    ///
    /// Mirrors `answer_manual_permission`'s park-then-write shape (same
    /// `Decision` payload, with an allow echoing the `ExitPlanMode` input as
    /// `updatedInput`), but keyed on the dedicated `plan_slot` so a plan
    /// approval can never collide with an unrelated tool approval, and with
    /// its own autonomous short-circuit.
    ///
    /// **Autonomous projects skip the park.** The entire point of autonomous
    /// mode is unattended operation (see `PermissionPolicy::is_autonomous`);
    /// stopping for a plan review would just reintroduce the manual gate that
    /// mode exists to remove. The plan is still narrated via
    /// `ClaudeEvent::PlanApproval { decision: "auto-allow" }` so the morning
    /// review can see what the agent decided to do.
    ///
    /// On `Decision::Allow`, the CLI's own `ExitPlanMode` handler reverts the
    /// process's permission mode back to whatever preceded `plan` — we only
    /// need to clear `plan_mode_active` so `ensure_permission_mode` doesn't
    /// defensively re-send a mode that already reverted. On `Decision::Deny`,
    /// the model is expected to revise the plan and call `ExitPlanMode` again
    /// within the same turn — since the slot is single-use (overwritten on
    /// each call), that second call parks here again exactly like the first.
    ///
    /// On the non-streaming path (no channel) there's no UI surface to answer
    /// from, so we reclaim the sender and deny instead of parking forever —
    /// same stance as `answer_ask_user_question` / `answer_manual_permission`.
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
            // Mark unknown until `write_allow` actually succeeds — the CLI's
            // ExitPlanMode handler only reverts out of plan mode once it
            // *receives* our allow, so a write/flush failure here means the
            // approval was never delivered and the live process may still be
            // in plan mode. Recording `Some(false)` before that would claim
            // a confirmed state we don't actually have.
            self.plan_mode_active = None;
            tracing::info!(
                request_id = %request_id,
                "ExitPlanMode auto-allowed (autonomous mode)",
            );
            self.write_allow(request_id, request.input.clone()).await?;
            // Delivered — the CLI's own ExitPlanMode handler reverts out of
            // plan mode internally now that it has received the allow.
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

        // Surface the pending plan to the UI BEFORE parking, mirroring the
        // manual-approval arm's "pending" narration.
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
                // Mark unknown until the write actually succeeds — same
                // reasoning as the autonomous-allow arm above: the CLI only
                // reverts out of plan mode once it receives this allow, so a
                // write/flush failure means the approval was never delivered.
                self.plan_mode_active = None;
                self.write_allow(request_id, request.input.clone()).await?;
                // Delivered — confirmed.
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

    /// Handle an `AskUserQuestion` control request by parking the read loop
    /// until the user answers via `agent_answer_question`.
    ///
    /// Flow:
    /// 1. Parse the structured questions from `request.input`.
    /// 2. Create a oneshot channel; store its `Sender` in `question_slot`
    ///    (shared with `AppState.pending_answers`), where the
    ///    `agent_answer_question` command will find and resolve it.
    /// 3. Emit `ClaudeEvent::AskUserQuestion` so the UI can render the prompt.
    /// 4. Wait for the answer. Budgeted runs can also reach their deadline.
    /// 5. On answer, build `updatedInput = original input + { answers }` and
    ///    write back an `allow`-with-`updatedInput` control_response.
    ///
    /// If the questions array is malformed (zero questions parse), we deny
    /// rather than silently allow with empty input — the model should retry
    /// with a well-formed question.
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
            // Malformed request — don't allow with empty answers; deny so the
            // model can retry with a well-formed AskUserQuestion call.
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

        // Create the oneshot and stash the sender AND the payload in the
        // shared slot. `agent_answer_question` pops the sender to deliver
        // answers; `agent_pending_question` reads the payload (without
        // consuming the sender) so a freshly-mounted frontend can reconcile
        // the card after navigation.
        let (tx, rx) = oneshot::channel::<QuestionAnswers>();
        {
            let mut guard = question_slot.lock().map_err(|_| AppError::LockError)?;
            // There is at most one outstanding request at a time (Claude
            // blocks on each), so any pre-existing entry here would be a
            // dropped/leaked one — overwrite it.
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

        // Surface the question to the UI. On the non-streaming path there's no
        // channel, so the question can't be answered — log and deny.
        if let Some(channel) = channel {
            let _ = channel.send(ClaudeEvent::AskUserQuestion {
                request_id: request_id.to_string(),
                tool_name: request.tool_name.clone(),
                questions: questions.clone(),
            });
        } else {
            // Non-streaming path has no UI surface for an answer. Reclaim the
            // sender and deny so we don't park forever.
            let _ = question_slot.lock().ok().and_then(|mut g| g.take());
            tracing::warn!("AskUserQuestion on non-streaming path — no way to surface; denying");
            return self
                .write_deny(request_id, "AskUserQuestion is not supported on this path")
                .await;
        }

        let answers = match park_until(turn_deadline, rx).await {
            ParkOutcome::Answered(answers) => answers,
            ParkOutcome::Cancelled => {
                // Sender dropped without sending — the turn was cancelled
                // (e.g. session dropped or Stop was hit). Return an error so
                // the caller stops reading.
                return Err(AppError::Agent(
                    "AskUserQuestion cancelled — answer channel closed".into(),
                ));
            }
            ParkOutcome::Expired => {
                // Deadline elapsed with no answer — the prompt was abandoned.
                // Write the graceful interrupt so the live claude process
                // aborts cleanly (it survives — the next send resumes the
                // conversation), then surface an error to release the
                // per-project lock. See `TURN_DEADLINE`.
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

        // Build updatedInput: clone the original input object, then attach the
        // `answers` map. Single-select → string; multi-select → array. Keys are
        // the question text. This is the shape Claude's protocol expects.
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

    /// Handle a `can_use_tool` request for a mutating/executing tool by parking
    /// the read loop until the user picks Allow or Deny.
    ///
    /// Mirrors `answer_ask_user_question`'s structure — same single-slot
    /// oneshot bridge, same park-then-write flow — but carries a `Decision`
    /// instead of structured answers, and writes a plain allow/deny
    /// `control_response` (no `updatedInput`).
    ///
    /// Flow:
    /// 1. Emit `ClaudeEvent::PermissionRequest { decision: "pending" }` so the
    ///    UI renders the Allow/Deny card (and a pending marker in the streaming
    ///    bubble) — this happens BEFORE the control_response is written, unlike
    ///    the auto-allow/deny narration.
    /// 2. Create a oneshot; stash the `Sender` in `permission_slot` (shared
    ///    with `AppState.pending_permissions`), where the
    ///    `agent_answer_permission` command will pop it to deliver the verdict.
    /// 3. Wait for the decision. Budgeted runs can also reach their deadline.
    /// 4. On `Decision::Allow`, write `allow`; on `Decision::Deny(r)`, write
    ///    `deny(r)`. Then emit a second `PermissionRequest` carrying the
    ///    resolved decision so the UI's pending marker becomes ✓/✗.
    ///
    /// On the non-streaming path (no channel) the user has no UI surface to
    /// answer from, so we reclaim the sender and deny instead of parking
    /// forever — same stance as `answer_ask_user_question`.
    async fn answer_manual_permission(
        &mut self,
        request_id: &str,
        request: &ControlRequestBody,
        input_str: &str,
        channel: Option<&Channel<ClaudeEvent>>,
        permission_slot: &PermissionSlot,
        turn_deadline: Option<tokio::time::Instant>,
    ) -> Result<(), AppError> {
        // Surface the pending request to the UI BEFORE parking. The streaming
        // bubble renders a pending marker so the user sees what's being asked.
        if let Some(channel) = channel {
            let _ = channel.send(ClaudeEvent::PermissionRequest {
                request_id: request_id.to_string(),
                tool_name: request.tool_name.clone(),
                input: input_str.to_string(),
                decision: String::from("pending"),
                reason: String::new(),
            });
        }

        // Stash the sender AND the payload for `agent_answer_permission` to
        // resolve (and for `agent_pending_permission` to surface to a
        // freshly-mounted frontend after navigation). Same single-slot
        // invariant as AskUserQuestion: at most one outstanding request at a
        // time (Claude blocks on each).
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

        // Non-streaming path can't surface the prompt — reclaim + deny rather
        // than park forever (matches the question arm).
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
                // Sender dropped without sending — the turn was cancelled.
                // Return an error so the caller stops reading (mirrors the
                // AskUserQuestion cancellation path).
                return Err(AppError::Agent(
                    "manual approval cancelled — answer channel closed".into(),
                ));
            }
            ParkOutcome::Expired => {
                // Deadline elapsed with no decision — the approval was
                // abandoned. Write the graceful interrupt so the live claude
                // process aborts cleanly (it survives — the next send resumes
                // the conversation), then surface an error to release the
                // per-project lock. See `TURN_DEADLINE`.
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

        // Emit the resolved decision so the UI's pending marker becomes ✓/✗.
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

    /// Write an allow-with-updated-input control_response to stdin. Factored
    /// out so the question arm stays readable; mirrors the inline writes used
    /// by the permission arm.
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

    /// Write a deny control_response to stdin. Factored out for the question
    /// arm's error paths (malformed request / unsupported path).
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

    /// Write an allow control_response to stdin, echoing the original tool
    /// input as `updatedInput` (required by the CLI's response schema).
    /// Factored out for the plan-approval arm — mirrors `write_deny`.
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
