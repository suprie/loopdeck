use super::{block_on, project_key, run, schema::store_error, STORE};
use crate::error::AppError;
use crate::provider_event::{DecisionState, Provider};
use crate::provider_normalize::redact_text;
use crate::runplan::AuditSlice;
use serde_json::Value;
use std::path::Path;

const MAX_INPUT_CHARS: usize = 200;
const MAX_REASON_CHARS: usize = 500;

#[derive(Clone, Debug)]
pub(crate) struct PermissionRecorder {
    project_key: String,
    run_id: String,
    phase_id: String,
    phase_attempt: u32,
}

pub(crate) struct PermissionDecision<'a> {
    pub request_id: &'a str,
    pub provider: Provider,
    pub tool_name: &'a str,
    pub input: &'a Value,
    pub state: &'a DecisionState,
    pub reason: &'a str,
    pub automatic: bool,
}

impl PermissionRecorder {
    pub(crate) fn new(project: &Path, run_id: &str, phase_id: &str, phase_attempt: u32) -> Self {
        Self {
            project_key: project_key(project),
            run_id: run_id.to_owned(),
            phase_id: phase_id.to_owned(),
            phase_attempt,
        }
    }

    pub(crate) fn record(&self, decision: PermissionDecision<'_>) -> Result<(), AppError> {
        let outcome = match decision.state {
            DecisionState::Allowed => "allowed",
            DecisionState::Denied => "denied",
            _ => return Ok(()),
        };
        let provider = match decision.provider {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
        };
        let decided_by = if decision.automatic { "policy" } else { "user" };
        let recorder = self.clone();
        let request_id = decision.request_id.to_owned();
        let tool_name = decision.tool_name.to_owned();
        let input = shorten(&redact_text(&input_text(decision.input)), MAX_INPUT_CHARS);
        let reason = shorten(&redact_text(decision.reason), MAX_REASON_CHARS);
        block_on(async move {
            let pool = STORE.pool().await?;
            sqlx::query(
                "INSERT INTO permission_decisions
                 (project_key, run_id, phase_id, phase_attempt, request_id, provider,
                  tool_name, input_redacted, outcome, decided_by, reason_redacted, decided_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(recorder.project_key)
            .bind(recorder.run_id)
            .bind(recorder.phase_id)
            .bind(recorder.phase_attempt)
            .bind(request_id)
            .bind(provider)
            .bind(tool_name)
            .bind(input)
            .bind(outcome)
            .bind(decided_by)
            .bind(reason)
            .bind(chrono::Utc::now().to_rfc3339())
            .execute(pool)
            .await
            .map_err(store_error)?;
            Ok(())
        })
    }
}

pub(crate) async fn audit_for_run(project: &Path, run_id: &str) -> Result<AuditSlice, AppError> {
    let project = project.to_path_buf();
    let run_id = run_id.to_owned();
    run(async move {
        let key = project_key(&project);
        let pool = STORE.pool().await?;
        let mut transaction = pool.begin().await.map_err(store_error)?;
        let (decision_count, auto_allow_count): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*),
                    COUNT(CASE WHEN outcome = 'allowed' AND decided_by = 'policy' THEN 1 END)
             FROM permission_decisions WHERE project_key = ? AND run_id = ?",
        )
        .bind(&key)
        .bind(&run_id)
        .fetch_one(&mut *transaction)
        .await
        .map_err(store_error)?;
        let denials: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT tool_name, input_redacted, reason_redacted FROM permission_decisions
             WHERE project_key = ? AND run_id = ? AND outcome = 'denied' AND decided_by = 'policy'
             ORDER BY id",
        )
        .bind(&key)
        .bind(&run_id)
        .fetch_all(&mut *transaction)
        .await
        .map_err(store_error)?;
        Ok(AuditSlice {
            decision_count: decision_count as u64,
            auto_allow_count: auto_allow_count as u64,
            floor_denials: denials
                .into_iter()
                .map(|(tool, input, reason)| {
                    if reason.is_empty() {
                        format!("{tool}: {input}")
                    } else {
                        format!("{tool}: {input} — {reason}")
                    }
                })
                .collect(),
        })
    })
    .await
}

fn input_text(input: &Value) -> String {
    input
        .get("command")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| input.to_string())
}

fn shorten(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests;
