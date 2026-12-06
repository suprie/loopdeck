use crate::agents::AskUserQuestionSpec;
use crate::error::AppError;
use crate::permission::Decision;
use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::sync::oneshot;

#[derive(Debug, Clone)]
pub struct QuestionAnswer {
    pub labels: Vec<String>,
    pub other_text: Option<String>,
}

impl QuestionAnswer {
    pub fn as_single(&self) -> String {
        self.labels
            .first()
            .cloned()
            .or_else(|| self.other_text.clone())
            .unwrap_or_default()
    }

    pub fn as_multi(&self) -> Vec<String> {
        let mut answers = self.labels.clone();
        if let Some(other) = self
            .other_text
            .clone()
            .filter(|text| !text.trim().is_empty())
        {
            answers.push(other);
        }
        answers
    }
}

pub type QuestionAnswers = HashMap<String, QuestionAnswer>;

/// The payload stays with its sender so UI remounts can restore a parked prompt.
pub struct PendingQuestion {
    pub request_id: String,
    pub questions: Vec<AskUserQuestionSpec>,
    pub sender: Option<oneshot::Sender<QuestionAnswers>>,
}

pub type QuestionSlot = Arc<StdMutex<Option<PendingQuestion>>>;

pub struct PendingPermission {
    pub request_id: String,
    pub tool_name: String,
    pub input: String,
    pub sender: Option<oneshot::Sender<Decision>>,
}

pub type PermissionSlot = Arc<StdMutex<Option<PendingPermission>>>;

pub struct PendingPlan {
    pub request_id: String,
    pub plan: String,
    pub sender: Option<oneshot::Sender<Decision>>,
}

pub type PlanSlot = Arc<StdMutex<Option<PendingPlan>>>;

pub struct ParkSlots<'a> {
    pub question: &'a QuestionSlot,
    pub permission: &'a PermissionSlot,
    pub plan: &'a PlanSlot,
}

/// One-shot Stop bridge; locks are never held across an await.
pub type InterruptSlot = Arc<StdMutex<Option<oneshot::Sender<()>>>>;

pub(super) const TURN_DEADLINE: Duration = Duration::from_secs(30 * 60);

#[derive(Debug)]
pub(super) enum ParkOutcome<T> {
    Answered(T),
    Cancelled,
    Expired,
}

pub(super) async fn park_until<T>(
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

/// Preserve a bounded description for unattended callers when a park expires.
pub(super) fn turn_deadline_expired_error(
    pending_detail: &str,
    questions_json: Option<String>,
) -> AppError {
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
