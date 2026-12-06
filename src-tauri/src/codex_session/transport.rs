use super::{app_server_protocol, CodexSession};
use crate::error::AppError;
use serde_json::Value;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

/// Bound app-server setup handshakes so a broken child cannot hold the first
/// turn forever. Once a turn has been accepted, protocol silence is valid:
/// Codex may spend longer than this inside a tool without emitting JSONL.
pub(super) const HANDSHAKE_READ_TIMEOUT: Duration = Duration::from_secs(300);

impl CodexSession {
    pub(super) fn next_id(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        id
    }

    pub(super) async fn write_message(&mut self, message: Value) -> Result<(), AppError> {
        tracing::debug!(target: "loopdeck::codex_wire", "→ codex: {message}");
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| AppError::Agent("Codex app-server stdin already closed".into()))?;
        let mut bytes = serde_json::to_vec(&message)
            .map_err(|e| AppError::Agent(format!("encode Codex request failed: {e}")))?;
        bytes.push(b'\n');
        stdin
            .write_all(&bytes)
            .await
            .map_err(|e| AppError::Agent(format!("write to Codex failed: {e}")))?;
        stdin
            .flush()
            .await
            .map_err(|e| AppError::Agent(format!("flush Codex request failed: {e}")))
    }

    pub(super) async fn read_message(&mut self) -> Result<Value, AppError> {
        self.read_message_with_timeout(None).await
    }

    pub(super) async fn read_message_with_timeout(
        &mut self,
        timeout: Option<Duration>,
    ) -> Result<Value, AppError> {
        let mut line = String::new();
        let bytes = match timeout {
            Some(timeout) => tokio::time::timeout(timeout, self.stdout.read_line(&mut line))
                .await
                .map_err(|_| {
                    AppError::Agent(format!(
                        "Codex app-server did not respond to a handshake within {}s",
                        timeout.as_secs()
                    ))
                })?
                .map_err(|e| AppError::Agent(format!("read from Codex failed: {e}")))?,
            None => self
                .stdout
                .read_line(&mut line)
                .await
                .map_err(|e| AppError::Agent(format!("read from Codex failed: {e}")))?,
        };
        if bytes == 0 {
            tracing::warn!(
                target: "loopdeck::codex_lifecycle",
                "Codex app-server closed stdout unexpectedly"
            );
            return Err(AppError::Agent(
                "Codex app-server closed stdout unexpectedly".into(),
            ));
        }
        if bytes > crate::limits::STREAM_LINE_MAX_BYTES {
            return Err(AppError::Limit(format!(
                "Codex stream line exceeded {} bytes",
                crate::limits::STREAM_LINE_MAX_BYTES
            )));
        }
        let trimmed = line.trim();
        tracing::debug!(target: "loopdeck::codex_wire", "← codex: {trimmed}");
        serde_json::from_str(trimmed)
            .map_err(|e| AppError::Agent(format!("invalid Codex JSON message: {e}")))
    }

    pub(super) async fn wait_for_response(&mut self, id: u64) -> Result<Value, AppError> {
        loop {
            let message = self
                .read_message_with_timeout(Some(HANDSHAKE_READ_TIMEOUT))
                .await?;
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = message.get("error") {
                return Err(AppError::Agent(app_server_protocol::format_rpc_error(
                    error,
                )));
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}
