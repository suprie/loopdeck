//! Publish queued runs to the frontend event streams and OS notifications.

use crate::agents::ClaudeEvent;
use crate::provider_event::{
    Provider, RunEvent, RunEventEnvelope, RunEventPayload, TerminalOutcome,
};
use chrono::Utc;
use serde::Serialize;
use std::path::{Path, PathBuf};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;
use tracing::warn;
use uuid::Uuid;

const RUN_QUEUE_EVENT: &str = "run-queue-event";

/// Additive normalized event topic. The legacy `RUN_QUEUE_EVENT` above keeps
/// its exact `ClaudeEvent` payload; this stream carries the provider-neutral
/// `RunEvent` produced by the same adapter conversion.
const RUN_EVENT_TOPIC: &str = "run-event";

/// A `Channel<RunEvent>` whose sink re-broadcasts on the app-wide topic. The
/// detached executor cannot hold a frontend-owned IPC channel, so this
/// mirrors the legacy channel's re-emit trick.
pub(super) fn normalized_run_channel(
    app: AppHandle,
    project_path: String,
    execution_id: String,
    control_path: String,
    activity_path: Option<PathBuf>,
    on_session_started: impl Fn(String) + Send + Sync + 'static,
) -> Channel<RunEvent> {
    Channel::new(move |event| {
        let event = match event.deserialize::<RunEvent>() {
            Ok(event) => event,
            Err(error) => {
                warn!("failed to decode normalized run activity: {error}");
                return Ok(());
            }
        };
        if let RunEventPayload::Started {
            session_id: Some(id),
            ..
        } = &event.payload
        {
            if !id.is_empty() {
                on_session_started(match event.provider {
                    Provider::Codex if !id.starts_with("codex:") => format!("codex:{id}"),
                    _ => id.clone(),
                });
            }
        }
        if let Some(path) = &activity_path {
            if let Err(error) = crate::phase_activity::append(path, &event) {
                warn!("could not record phase activity: {error}");
            }
        }
        if let Err(error) = app.emit(
            RUN_EVENT_TOPIC,
            RunEventEnvelope {
                project_path: project_path.clone(),
                execution_id: execution_id.clone(),
                control_path: Some(control_path.clone()),
                event,
            },
        ) {
            warn!("failed to emit normalized run activity: {error}");
        }
        Ok(())
    })
}

#[derive(Clone, Serialize)]
struct RunQueueEvent {
    project_path: String,
    execution_id: String,
    event: serde_json::Value,
}
pub(super) fn emit_run_queue_terminal(
    app: &AppHandle,
    root: &Path,
    run_id: &str,
    result: String,
    is_error: bool,
) {
    let _ = app.emit(
        RUN_EVENT_TOPIC,
        RunEventEnvelope {
            project_path: root.to_string_lossy().into_owned(),
            execution_id: String::new(),
            control_path: None,
            event: RunEvent::new(
                run_id,
                Uuid::new_v4().to_string(),
                Utc::now(),
                Provider::Claude,
                RunEventPayload::Terminal {
                    outcome: if is_error {
                        TerminalOutcome::Error
                    } else {
                        TerminalOutcome::Completed
                    },
                    message_redacted: Some(crate::provider_normalize::redact_text(&result)),
                },
            ),
        },
    );
    let event = ClaudeEvent::Result {
        text: String::new(),
        thinking: None,
        result,
        usage: None,
        is_error,
        duration_ms: 0,
        session_id: String::new(),
    };
    let Ok(event) = serde_json::to_value(event) else {
        warn!("failed to encode unattended run terminal activity");
        return;
    };
    if let Err(error) = app.emit(
        RUN_QUEUE_EVENT,
        RunQueueEvent {
            project_path: root.to_string_lossy().into_owned(),
            execution_id: "run-queue".into(),
            event,
        },
    ) {
        warn!("failed to emit unattended run terminal activity: {error}");
    }
}

/// Send an OS notification for a terminal run transition (prd-wake-up Phase 1).
/// Three call sites, per the PRD: run completed, budget kill, all phases parked.
/// On click, the OS activates the app; we focus the main window so the morning
/// report is the first thing the user sees.
pub(super) fn notify_run_terminal(app: &AppHandle, root: &Path, title: &str, body: &str) {
    let project_name = root
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    if let Err(e) = app.notification().builder().title(title).body(body).show() {
        warn!("failed to send OS notification for run \"{project_name}\": {e}");
    }
    // Focus the main window so clicking the notification lands on the report.
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_focus();
    }
}

pub(super) fn legacy_run_channel(
    app: AppHandle,
    project_path: String,
    execution_id: String,
) -> Channel<ClaudeEvent> {
    Channel::new(move |event| {
        let event = match event.deserialize::<serde_json::Value>() {
            Ok(event) => event,
            Err(error) => {
                warn!("failed to decode unattended run activity: {error}");
                return Ok(());
            }
        };
        if let Err(error) = app.emit(
            RUN_QUEUE_EVENT,
            RunQueueEvent {
                project_path: project_path.clone(),
                execution_id: execution_id.clone(),
                event,
            },
        ) {
            warn!("failed to emit unattended run activity: {error}");
        }
        Ok(())
    })
}
