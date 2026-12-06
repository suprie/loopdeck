use super::attachments::{agent_read_image_attachment, base64_encode, validate_attachments};
use super::pending::collect_pending_questions;
use super::{build_next_loop_prompt, mark_turn_terminal, next_unchecked_loop_step};
use crate::conversation::{self, Attachment, ConversationTurn};
use crate::error::AppError;
use crate::limits;
use std::collections::HashMap;
use std::path::PathBuf;

#[test]
fn transcript_preserves_the_difference_between_stop_and_failure() {
    let dir = std::env::temp_dir().join(format!("loopdeck-terminal-{}", uuid::Uuid::new_v4()));
    conversation::append_turn(&dir, &ConversationTurn::user("a stopped run")).unwrap();
    mark_turn_terminal(&dir, &AppError::TurnStopped);
    conversation::append_turn(&dir, &ConversationTurn::user("a failed run")).unwrap();
    mark_turn_terminal(
        &dir,
        &AppError::Agent("Claude closed stdout before sending a result event".into()),
    );

    let turns = conversation::load_conversation(&dir);
    assert_eq!(turns[1].interrupt_kind.as_deref(), Some("stopped"));
    assert!(!turns[1].is_error);
    assert!(turns[1].text.starts_with("You stopped this run."));
    assert!(turns[3].is_error);
    assert!(turns[3].text.contains("Claude closed stdout"));
    assert_ne!(turns[3].interrupt_kind.as_deref(), Some("stopped"));

    std::fs::remove_dir_all(&dir).unwrap();
}

fn attachment(data: &str) -> Attachment {
    Attachment {
        media_type: String::from("image/png"),
        data: String::from(data),
    }
}

/// Vectors from RFC 4648 §10, which exercise all three padding cases.
#[test]
fn base64_encode_matches_rfc4648_vectors() {
    assert_eq!(base64_encode(b""), "");
    assert_eq!(base64_encode(b"f"), "Zg==");
    assert_eq!(base64_encode(b"fo"), "Zm8=");
    assert_eq!(base64_encode(b"foo"), "Zm9v");
    assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
    assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
    assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
}

/// Exercises the `+` and `/` end of the alphabet, which the ASCII-only
/// vectors above never reach.
#[test]
fn base64_encode_covers_the_high_alphabet() {
    assert_eq!(base64_encode(&[0xfb, 0xff, 0xfe]), "+//+");
    assert_eq!(base64_encode(&[0x00, 0x00, 0x00]), "AAAA");
}

/// The drag-and-drop path end to end on the backend side: a real file on
/// disk in, a validated attachment out.
#[tokio::test]
async fn read_image_attachment_encodes_a_file_from_disk() {
    let dir = std::env::temp_dir().join(format!("loopdeck-attach-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("shot.png");
    std::fs::write(&file, b"foobar").unwrap();

    let attachment = agent_read_image_attachment(file.to_string_lossy().into_owned())
        .await
        .unwrap();

    assert_eq!(attachment.media_type, "image/png");
    assert_eq!(attachment.data, "Zm9vYmFy");
    // The result must survive the same boundary a pasted image crosses.
    validate_attachments(vec![attachment]).unwrap();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn read_image_attachment_rejects_a_non_image_extension() {
    let dir = std::env::temp_dir().join(format!("loopdeck-attach-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("notes.txt");
    std::fs::write(&file, b"hello").unwrap();

    let err = agent_read_image_attachment(file.to_string_lossy().into_owned())
        .await
        .unwrap_err();

    assert!(matches!(err, AppError::Agent(_)), "got {err:?}");
    std::fs::remove_dir_all(&dir).ok();
}

/// Extension casing comes from the OS, not from us.
#[tokio::test]
async fn read_image_attachment_accepts_uppercase_extensions() {
    let dir = std::env::temp_dir().join(format!("loopdeck-attach-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("PHOTO.JPG");
    std::fs::write(&file, b"foo").unwrap();

    let attachment = agent_read_image_attachment(file.to_string_lossy().into_owned())
        .await
        .unwrap();

    assert_eq!(attachment.media_type, "image/jpeg");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn validate_accepts_ordinary_attachments() {
    let ok = validate_attachments(vec![attachment("Zm9vYmFy")]).unwrap();
    assert_eq!(ok.len(), 1);
}

#[test]
fn validate_rejects_unsupported_media_type() {
    let err = validate_attachments(vec![Attachment {
        media_type: String::from("image/svg+xml"),
        data: String::from("Zm9v"),
    }])
    .unwrap_err();
    assert!(matches!(err, AppError::Limit(_)), "got {err:?}");
}

/// A `data:` prefix or line-wrapped base64 would corrupt the single-line
/// NDJSON turn, so it must not reach the session layer.
#[test]
fn validate_rejects_non_bare_base64() {
    let wrapped = validate_attachments(vec![attachment("Zm9v\nYmFy")]).unwrap_err();
    assert!(matches!(wrapped, AppError::Limit(_)), "got {wrapped:?}");

    let prefixed =
        validate_attachments(vec![attachment("data:image/png;base64,Zm9v")]).unwrap_err();
    assert!(matches!(prefixed, AppError::Limit(_)), "got {prefixed:?}");
}

#[test]
fn validate_rejects_too_many_attachments() {
    let many = vec![attachment("Zm9v"); limits::ATTACHMENTS_MAX_COUNT + 1];
    let err = validate_attachments(many).unwrap_err();
    assert!(matches!(err, AppError::Limit(_)), "got {err:?}");
}

#[test]
fn validate_rejects_an_oversized_single_attachment() {
    let huge = attachment(&"A".repeat(limits::ATTACHMENT_MAX_BYTES + 1));
    let err = validate_attachments(vec![huge]).unwrap_err();
    assert!(matches!(err, AppError::Limit(_)), "got {err:?}");
}

/// Each image can be under the per-image cap while the turn as a whole
/// still writes an unreasonable NDJSON line.
#[test]
fn validate_rejects_an_oversized_total_across_attachments() {
    let each = attachment(&"A".repeat(limits::ATTACHMENT_MAX_BYTES));
    let err = validate_attachments(vec![each; 4]).unwrap_err();
    assert!(matches!(err, AppError::Limit(_)), "got {err:?}");
}

#[test]
fn next_unchecked_step_finds_first_unchecked() {
    let dir = std::env::temp_dir().join(format!("loopdeck-prompt-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join(".loopdeck")).unwrap();
    std::fs::write(
        dir.join(".loopdeck").join("loops.md"),
        "# Loops\n\n## Current\n\n_No active loop._\n\n## Next Steps\n\
         - [x] Done thing\n\
         - [ ] First open step\n\
         - [ ] Second open step\n\n## History\n",
    )
    .unwrap();

    let step = next_unchecked_loop_step(&dir);
    assert_eq!(step.as_deref(), Some("First open step"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn next_unchecked_step_none_when_all_done() {
    let dir = std::env::temp_dir().join(format!("loopdeck-prompt-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join(".loopdeck")).unwrap();
    std::fs::write(
        dir.join(".loopdeck").join("loops.md"),
        "# Loops\n\n## Next Steps\n- [x] one\n- [x] two\n",
    )
    .unwrap();

    assert!(next_unchecked_loop_step(&dir).is_none());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn next_unchecked_step_skips_review_and_merge_reminders() {
    let dir = std::env::temp_dir().join(format!("loopdeck-prompt-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join(".loopdeck")).unwrap();
    std::fs::write(
        dir.join(".loopdeck").join("loops.md"),
        "# Loops\n\n## Next Steps\n\
         - [ ] Review & merge: https://github.com/foo/bar/pull/1\n\
         - [ ] Actually implement the thing\n\n## History\n",
    )
    .unwrap();

    let step = next_unchecked_loop_step(&dir);
    assert_eq!(step.as_deref(), Some("Actually implement the thing"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn next_unchecked_step_none_when_only_review_reminders_left() {
    let dir = std::env::temp_dir().join(format!("loopdeck-prompt-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join(".loopdeck")).unwrap();
    std::fs::write(
        dir.join(".loopdeck").join("loops.md"),
        "# Loops\n\n## Next Steps\n\
         - [ ] Review & merge: https://github.com/foo/bar/pull/1\n\
         - [ ] Review & merge: https://github.com/foo/bar/pull/2\n",
    )
    .unwrap();

    assert!(next_unchecked_loop_step(&dir).is_none());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn next_unchecked_step_none_when_no_file() {
    let dir = std::env::temp_dir().join(format!("loopdeck-prompt-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    assert!(next_unchecked_loop_step(&dir).is_none());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn build_prompt_uses_step_when_present() {
    let dir = std::env::temp_dir().join(format!("loopdeck-prompt-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join(".loopdeck")).unwrap();
    std::fs::write(
        dir.join(".loopdeck").join("loops.md"),
        "## Next Steps\n- [ ] Wire up the thing\n",
    )
    .unwrap();

    let (prompt, title) = build_next_loop_prompt(&dir);
    assert!(prompt.contains("Wire up the thing"));
    assert!(prompt.contains("loopdeck-orchestrator"));
    assert_eq!(title.as_deref(), Some("Wire up the thing"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn build_prompt_falls_back_when_no_step() {
    let dir = std::env::temp_dir().join(format!("loopdeck-prompt-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    let (prompt, title) = build_next_loop_prompt(&dir);
    assert!(prompt.contains("propose and start"));
    assert!(!prompt.contains("next unchecked step is"));
    assert!(title.is_none());

    std::fs::remove_dir_all(&dir).unwrap();
}

/// `collect_pending_questions` is the pure core of the
/// `list_pending_questions` command. Plant a slot directly into a fresh
/// map (no AppState needed) and assert it round-trips path + payload, and
/// that an empty slot is skipped.
#[test]
fn collect_pending_questions_reports_planted_and_skips_empty() {
    use crate::agents::{AskUserQuestionOption, AskUserQuestionSpec};
    use crate::claude_session::{PendingQuestion, QuestionSlot};
    use std::sync::{Arc, Mutex};

    let path_a = PathBuf::from("/repo/a");
    let path_b = PathBuf::from("/repo/b");
    let slot_a: QuestionSlot = Arc::new(Mutex::new(Some(PendingQuestion {
        request_id: "req-a".into(),
        questions: vec![AskUserQuestionSpec {
            question: "Which frontend?".into(),
            header: "Frontend".into(),
            options: vec![AskUserQuestionOption {
                label: "HTMX".into(),
                description: "Go-native".into(),
            }],
            multi_select: false,
        }],
        sender: None,
    })));
    // path_b's slot exists but is empty (no question parked) — must be skipped.
    let slot_b: QuestionSlot = Arc::new(Mutex::new(None));

    let mut map: HashMap<PathBuf, QuestionSlot> = HashMap::new();
    map.insert(path_a.clone(), slot_a);
    map.insert(path_b, slot_b);
    let pending = Mutex::new(map);

    let mut entries = collect_pending_questions(&pending).unwrap();
    assert_eq!(entries.len(), 1, "only the planted slot should be reported");
    let entry = entries.remove(0);
    assert_eq!(entry.path, path_a.to_string_lossy());
    assert_eq!(entry.request_id, "req-a");
    assert_eq!(entry.questions.len(), 1);
    assert_eq!(entry.questions[0].header, "Frontend");

    // Clearing the planted slot yields an empty list.
    {
        let m = pending.lock().unwrap();
        m.get(&path_a).unwrap().lock().unwrap().take();
    }
    let entries = collect_pending_questions(&pending).unwrap();
    assert!(entries.is_empty(), "empty slots must not be reported");
}
