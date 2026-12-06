use crate::error::AppError;
use crate::provider_event::{ContentKind, RunEvent, RunEventPayload};
use serde::Serialize;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub(crate) fn log_path(
    root: &Path,
    run_id: &str,
    phase: usize,
    attempt: u32,
) -> Result<Option<PathBuf>, AppError> {
    let Some(id) = run_id
        .strip_prefix("run-")
        .and_then(|id| uuid::Uuid::parse_str(id).ok())
    else {
        return Ok(None);
    };
    Ok(Some(
        crate::operational_store::app_database_path(root)?
            .with_file_name("phase-activity")
            .join(id.to_string())
            .join(format!("{phase}-{attempt}.jsonl")),
    ))
}

pub(crate) fn append(path: &Path, event: &RunEvent) -> Result<(), AppError> {
    let mut event = event.clone();
    match &mut event.payload {
        RunEventPayload::Content {
            kind: ContentKind::Thinking,
            ..
        }
        | RunEventPayload::Usage { .. } => return Ok(()),
        RunEventPayload::Content { text, .. } => *text = crate::secret_scan::redact_secrets(text),
        RunEventPayload::Started { session_id, .. } => *session_id = None,
        RunEventPayload::Decision {
            detail_redacted, ..
        } => *detail_redacted = None,
        _ => {}
    }
    event.raw_ref = None;
    let mut line = serde_json::to_vec(&event)
        .map_err(|error| AppError::OperationalStore(error.to_string()))?;
    line.push(b'\n');
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(&line)?;
    Ok(())
}

#[derive(Serialize, Default)]
pub(crate) struct Page {
    events: Vec<RunEvent>,
    next_offset: u64,
    has_more: bool,
}

pub(crate) fn read(path: Option<PathBuf>, offset: u64) -> Result<Page, AppError> {
    let Some(path) = path else {
        return Ok(Page::default());
    };
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Page::default()),
        Err(error) => return Err(error.into()),
    };
    let mut reader = BufReader::new(file);
    reader.seek(SeekFrom::Start(offset))?;
    let mut page = Page {
        next_offset: offset,
        ..Page::default()
    };
    let mut line = Vec::new();
    while page.events.len() < 256 && page.next_offset - offset < 512 * 1024 {
        line.clear();
        let bytes = reader.read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') {
            return Ok(page);
        }
        page.next_offset += bytes as u64;
        match serde_json::from_slice(&line) {
            Ok(event) => page.events.push(event),
            Err(error) => tracing::warn!("could not read phase activity: {error}"),
        }
    }
    page.has_more = !reader.fill_buf()?.is_empty();
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider_event::Provider;
    use chrono::Utc;

    #[test]
    fn replay_reads_only_new_complete_events_for_an_attempt() {
        let root =
            std::env::temp_dir().join(format!("loopdeck-phase-activity-{}", uuid::Uuid::new_v4()));
        let file = root.join("attempt-1.jsonl");
        let event = |id: &str| {
            RunEvent::new(
                "run-test",
                id,
                Utc::now(),
                Provider::Codex,
                RunEventPayload::ToolResult {
                    tool_call_id: Some("command".into()),
                    output_redacted: "check failed".into(),
                    exit_code: Some(1),
                    failed: true,
                },
            )
        };
        let expected = event("first");
        append(&file, &expected).unwrap();
        let first = read(Some(file.clone()), 0).unwrap();
        assert_eq!(first.events, vec![expected]);
        let mut writer = OpenOptions::new().append(true).open(&file).unwrap();
        let second = serde_json::to_vec(&event("second")).unwrap();
        writer.write_all(&second).unwrap();
        let incomplete = read(Some(file.clone()), first.next_offset).unwrap();
        assert!(incomplete.events.is_empty());
        assert_eq!(incomplete.next_offset, first.next_offset);
        writer.write_all(b"\n").unwrap();
        let complete = read(Some(file), incomplete.next_offset).unwrap();
        assert_eq!(complete.events[0].event_id, "second");
        std::fs::remove_dir_all(root).unwrap();
    }
}
