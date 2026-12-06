use super::{
    active_file, append_terminal_if_orphan, append_turn, archive_conversation, last_session_id,
    list_conversations, load_conversation, load_conversation_by_id, promote_to_active,
    reconcile_interrupted, session_id_for_conversation, sessions_dir, ConversationTurn, TaskRecord,
    ToolCallRecord, EXCERPT_MAX,
};
use crate::agents::{ContentBlockRecord, UsageInfo};
use std::path::Path;

use std::path::PathBuf;

fn temp_repo() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("loopdeck-conv-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join(".loopdeck")).unwrap();
    dir
}

fn usage() -> UsageInfo {
    UsageInfo {
        input_tokens: 100,
        output_tokens: 20,
        total_cost_usd: 0.005,
    }
}

#[test]
fn load_missing_file_returns_empty() {
    let dir = temp_repo();
    assert!(load_conversation(&dir).is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_roundtrips_appended_turns() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("hello")).unwrap();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "hi there",
            "sess-1".into(),
            false,
            Some(usage()),
            1500,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();

    let turns = load_conversation(&dir);
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].role, "user");
    assert_eq!(turns[0].text, "hello");
    assert!(turns[0].session_id.is_none());

    assert_eq!(turns[1].role, "assistant");
    assert_eq!(turns[1].text, "hi there");
    assert_eq!(turns[1].session_id.as_deref(), Some("sess-1"));
    assert!(!turns[1].is_error);
    assert_eq!(turns[1].duration_ms, 1500);
    assert!(turns[1].usage.is_some());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_roundtrips_thinking_and_tool_calls() {
    let dir = temp_repo();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "done",
            "sess-9".into(),
            false,
            None,
            42,
            Some("considering the options…".into()),
            vec![
                ToolCallRecord {
                    name: "Read".into(),
                    input: r#"{"file_path":"/a/b.rs"}"#.into(),
                },
                ToolCallRecord {
                    name: "Bash".into(),
                    input: r#"{"command":"cargo test"}"#.into(),
                },
            ],
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();

    let turns = load_conversation(&dir);
    assert_eq!(turns.len(), 1);
    let t = &turns[0];
    assert_eq!(t.thinking.as_deref(), Some("considering the options…"));
    assert_eq!(t.tool_calls.len(), 2);
    assert_eq!(t.tool_calls[0].name, "Read");
    assert!(t.tool_calls[0].input.contains("/a/b.rs"));
    assert_eq!(t.tool_calls[1].name, "Bash");
    assert!(t.tool_calls[1].input.contains("cargo test"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_roundtrips_tasks() {
    let dir = temp_repo();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "done",
            "sess-7".into(),
            false,
            None,
            1,
            None,
            Vec::new(),
            Vec::new(),
            vec![
                TaskRecord {
                    id: "10".into(),
                    subject: "Test truncate helper".into(),
                    status: "created".into(),
                },
                TaskRecord {
                    id: "10".into(),
                    subject: "Test truncate helper".into(),
                    status: "updated".into(),
                },
            ],
        ),
    )
    .unwrap();

    let turns = load_conversation(&dir);
    assert_eq!(turns.len(), 1);
    let tasks = &turns[0].tasks;
    assert_eq!(tasks.len(), 2, "both task records round-trip");
    assert_eq!(tasks[0].id, "10");
    assert_eq!(tasks[0].status, "created");
    assert_eq!(tasks[1].status, "updated");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_old_transcript_without_tasks_still_works() {
    let dir = temp_repo();
    let dir_sessions = dir.join(".loopdeck").join("sessions");
    std::fs::create_dir_all(&dir_sessions).unwrap();
    std::fs::write(
            active_file(&dir),
            r#"{"ts":"2026-07-03T12:00:00Z","role":"assistant","text":"hi","session_id":"s1","is_error":false,"duration_ms":5}
"#,
        )
        .unwrap();

    let turns = load_conversation(&dir);
    assert_eq!(turns.len(), 1);
    assert!(turns[0].tasks.is_empty(), "missing tasks → empty vec");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_roundtrips_blocks_in_arrival_order() {
    let dir = temp_repo();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "let me checkdone",
            "sess-7".into(),
            false,
            None,
            99,
            Some("plannow edit".into()),
            vec![ToolCallRecord {
                name: "Read".into(),
                input: r#"{"file_path":"/a.rs"}"#.into(),
            }],
            vec![
                ContentBlockRecord::Thinking {
                    thinking: "plan".into(),
                },
                ContentBlockRecord::Text {
                    text: "let me check".into(),
                },
                ContentBlockRecord::ToolUse {
                    name: "Read".into(),
                    input: r#"{"file_path":"/a.rs"}"#.into(),
                },
                ContentBlockRecord::Thinking {
                    thinking: "now edit".into(),
                },
                ContentBlockRecord::Text {
                    text: "done".into(),
                },
            ],
            Vec::new(),
        ),
    )
    .unwrap();

    let turns = load_conversation(&dir);
    assert_eq!(turns.len(), 1);
    let blocks = &turns[0].blocks;
    assert_eq!(
        blocks.len(),
        5,
        "all five blocks should round-trip in order"
    );
    assert!(matches!(&blocks[0], ContentBlockRecord::Thinking { thinking } if thinking == "plan"));
    assert!(matches!(&blocks[1], ContentBlockRecord::Text { text } if text == "let me check"));
    assert!(matches!(
        &blocks[2],
        ContentBlockRecord::ToolUse { name, input } if name == "Read" && input.contains("/a.rs")
    ));
    assert!(
        matches!(&blocks[3], ContentBlockRecord::Thinking { thinking } if thinking == "now edit")
    );
    assert!(matches!(&blocks[4], ContentBlockRecord::Text { text } if text == "done"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_old_transcript_without_new_fields_still_works() {
    let dir = temp_repo();
    let dir_sessions = dir.join(".loopdeck").join("sessions");
    std::fs::create_dir_all(&dir_sessions).unwrap();
    std::fs::write(
            active_file(&dir),
            r#"{"ts":"2026-07-03T12:00:00Z","role":"assistant","text":"hi","session_id":"s1","is_error":false,"duration_ms":5}
"#,
        )
        .unwrap();

    let turns = load_conversation(&dir);
    assert_eq!(turns.len(), 1);
    assert!(turns[0].thinking.is_none(), "missing thinking → None");
    assert!(turns[0].tool_calls.is_empty(), "missing tool_calls → empty");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_skips_malformed_lines_keeps_valid() {
    let dir = temp_repo();
    let dir_sessions = dir.join(".loopdeck").join("sessions");
    std::fs::create_dir_all(&dir_sessions).unwrap();
    let valid_user = serde_json::to_string(&ConversationTurn::user("first")).unwrap();
    let valid_asst = serde_json::to_string(&ConversationTurn::assistant(
        "second",
        "s1".into(),
        false,
        None,
        10,
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
    ))
    .unwrap();
    let content = format!("{valid_user}\nNOT JSON\n{valid_asst}\n");
    std::fs::write(active_file(&dir), content).unwrap();

    let turns = load_conversation(&dir);
    assert_eq!(
        turns.len(),
        2,
        "malformed line should be skipped, not fatal"
    );
    assert_eq!(turns[0].text, "first");
    assert_eq!(turns[1].text, "second");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_tolerates_partial_final_line_after_crash() {
    let dir = temp_repo();
    let dir_sessions = dir.join(".loopdeck").join("sessions");
    std::fs::create_dir_all(&dir_sessions).unwrap();

    let valid_user = serde_json::to_string(&ConversationTurn::user("question")).unwrap();
    let valid_asst = serde_json::to_string(&ConversationTurn::assistant(
        "answer",
        "s1".into(),
        false,
        None,
        10,
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
    ))
    .unwrap();
    let partial = r#"{"role":"assistant","text":"partia"#;
    let content = format!("{valid_user}\n{valid_asst}\n{partial}");
    std::fs::write(active_file(&dir), content).unwrap();

    let turns = load_conversation(&dir);
    assert_eq!(
        turns.len(),
        2,
        "valid pair loads; partial final line is skipped, not fatal"
    );
    assert_eq!(turns[0].text, "question");
    assert_eq!(turns[1].text, "answer");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_drops_trailing_orphaned_user_turns() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("answered q")).unwrap();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "a1",
            "s1".into(),
            false,
            None,
            10,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();
    append_turn(&dir, &ConversationTurn::user("orphan q")).unwrap();

    let turns = load_conversation(&dir);
    assert_eq!(
        turns.len(),
        2,
        "trailing orphaned user turn should be dropped"
    );
    assert_eq!(turns[0].text, "answered q");
    assert_eq!(turns[1].text, "a1");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_drops_multiple_trailing_orphans() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("q1")).unwrap();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "a1",
            "s1".into(),
            false,
            None,
            10,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();
    append_turn(&dir, &ConversationTurn::user("orphan1")).unwrap();
    append_turn(&dir, &ConversationTurn::user("orphan2")).unwrap();

    let turns = load_conversation(&dir);
    assert_eq!(turns.len(), 2, "both trailing orphans should be dropped");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_keeps_answered_user_turns_and_drops_only_unanswered() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("q1")).unwrap();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "a1",
            "s1".into(),
            false,
            None,
            10,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();
    append_turn(&dir, &ConversationTurn::user("q2")).unwrap();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "a2",
            "s2".into(),
            false,
            None,
            20,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();
    append_turn(&dir, &ConversationTurn::user("orphan")).unwrap();

    let turns = load_conversation(&dir);
    assert_eq!(turns.len(), 4);
    assert_eq!(turns[0].text, "q1");
    assert_eq!(turns[1].text, "a1");
    assert_eq!(turns[2].text, "q2");
    assert_eq!(turns[3].text, "a2");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_empty_when_only_orphaned_user_turns() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("q1")).unwrap();
    append_turn(&dir, &ConversationTurn::user("q2")).unwrap();

    let turns = load_conversation(&dir);
    assert!(
        turns.is_empty(),
        "unanswered prompts should all be filtered"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn reconcile_appends_marker_for_trailing_orphan() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("orphan q")).unwrap();

    let reconciled = reconcile_interrupted(&dir).unwrap();
    assert!(reconciled, "trailing orphan should be reconciled");

    let turns = load_conversation(&dir);
    assert_eq!(turns.len(), 2, "orphan user turn now has a reply");
    assert_eq!(turns[0].role, "user");
    assert_eq!(turns[0].text, "orphan q");
    assert_eq!(turns[1].role, "assistant");
    assert!(turns[1].is_error, "interrupted marker is an error turn");
    assert!(
        turns[1].session_id.is_none(),
        "no result event → no session id"
    );
    assert!(turns[1].text.contains("Interrupted"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn reconcile_noop_when_already_terminal() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("q")).unwrap();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "a",
            "s1".into(),
            false,
            None,
            1,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();

    let reconciled = reconcile_interrupted(&dir).unwrap();
    assert!(!reconciled, "terminal transcript should not be touched");

    let turns = load_conversation(&dir);
    assert_eq!(turns.len(), 2, "unchanged");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn reconcile_idempotent() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("orphan q")).unwrap();

    assert!(reconcile_interrupted(&dir).unwrap());
    assert!(
        !reconcile_interrupted(&dir).unwrap(),
        "second reconcile is a no-op"
    );

    let turns = load_conversation(&dir);
    assert_eq!(turns.len(), 2, "exactly one interrupted marker");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn reconcile_noop_when_no_active_file() {
    let dir = temp_repo();
    let reconciled = reconcile_interrupted(&dir).unwrap();
    assert!(!reconciled);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn reconcile_noop_when_empty() {
    let dir = temp_repo();
    std::fs::create_dir_all(sessions_dir(&dir)).unwrap();
    std::fs::write(active_file(&dir), "").unwrap();
    assert!(!reconcile_interrupted(&dir).unwrap());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn reconcile_noop_on_partial_corrupt_tail() {
    let dir = temp_repo();
    let valid_user = serde_json::to_string(&ConversationTurn::user("real q")).unwrap();
    let valid_asst = serde_json::to_string(&ConversationTurn::assistant(
        "real a",
        "s1".into(),
        false,
        None,
        1,
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
    ))
    .unwrap();
    let partial = r#"{"role":"user","text":"partia"#;
    std::fs::create_dir_all(sessions_dir(&dir)).unwrap();
    std::fs::write(
        active_file(&dir),
        format!("{valid_user}\n{valid_asst}\n{partial}"),
    )
    .unwrap();

    assert!(
        !reconcile_interrupted(&dir).unwrap(),
        "partial tail should not be reconciled"
    );
    assert_eq!(load_conversation(&dir).len(), 2);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn reconcile_unblocks_new_turn_after_completed_pair_then_orphan() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("q1")).unwrap();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "a1",
            "s1".into(),
            false,
            None,
            1,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();
    append_turn(&dir, &ConversationTurn::user("killed follow-up")).unwrap();

    assert!(reconcile_interrupted(&dir).unwrap());

    let turns = load_conversation(&dir);
    assert_eq!(turns.len(), 4);
    assert_eq!(turns[2].text, "killed follow-up");
    assert_eq!(turns[3].role, "assistant");
    assert!(turns[3].is_error);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn reconcile_marker_has_no_session_id_so_resume_skips_it() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("q1")).unwrap();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "a1",
            "sess-real".into(),
            false,
            None,
            1,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();
    append_turn(&dir, &ConversationTurn::user("killed")).unwrap();
    reconcile_interrupted(&dir).unwrap();

    assert_eq!(
        last_session_id(&dir).as_deref(),
        Some("sess-real"),
        "interrupted marker (no id) must not shadow the last real session id"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn append_terminal_writes_interrupted_kind_when_cause_is_unknown() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("q")).unwrap();
    assert!(append_terminal_if_orphan(&dir, &ConversationTurn::interrupted()).unwrap());

    let turns = load_conversation(&dir);
    assert_eq!(turns[1].interrupt_kind.as_deref(), Some("interrupted"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn legacy_generic_interruption_does_not_speculate_about_a_crash() {
    let dir = temp_repo();
    let mut legacy = ConversationTurn::interrupted();
    legacy.interrupt_kind = Some("process_exited".into());
    legacy.text = "⏹ Interrupted — this turn did not complete. The agent process exited before responding (app restart/crash or a child failure). Send a new message to continue.".into();
    append_turn(&dir, &legacy).unwrap();

    let turns = load_conversation(&dir);
    assert_eq!(turns[0].interrupt_kind.as_deref(), Some("interrupted"));
    assert!(!turns[0].text.contains("crash"));
    assert!(!turns[0].text.contains("stopped"));
    assert!(std::fs::read_to_string(active_file(&dir))
        .unwrap()
        .contains("restart/crash"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn append_terminal_noop_when_already_terminal() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("q")).unwrap();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "a",
            "s1".into(),
            false,
            None,
            1,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();

    assert!(
        !append_terminal_if_orphan(&dir, &ConversationTurn::interrupted()).unwrap(),
        "no orphan to mark"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn interrupt_kind_serializes_and_skips_when_none() {
    let normal = serde_json::to_string(&ConversationTurn::assistant(
        "ok",
        "s1".into(),
        false,
        None,
        1,
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
    ))
    .unwrap();
    assert!(
        !normal.contains("interrupt_kind"),
        "normal turn omits interrupt_kind: {normal}"
    );

    let terminal = serde_json::to_value(ConversationTurn::interrupted()).unwrap();
    assert_eq!(terminal["interrupt_kind"], "interrupted");
}

#[test]
fn legacy_transcript_without_interrupt_kind_loads_as_none() {
    let dir = temp_repo();
    let dir_sessions = dir.join(".loopdeck").join("sessions");
    std::fs::create_dir_all(&dir_sessions).unwrap();
    std::fs::write(
            active_file(&dir),
            r#"{"ts":"2026-07-03T12:00:00Z","role":"assistant","text":"boom","is_error":true,"duration_ms":5}
"#,
        )
        .unwrap();

    let turns = load_conversation(&dir);
    assert_eq!(turns.len(), 1);
    assert!(turns[0].is_error);
    assert!(
        turns[0].interrupt_kind.is_none(),
        "legacy transcript: missing interrupt_kind defaults to None"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn last_session_id_none_when_empty() {
    let dir = temp_repo();
    assert!(last_session_id(&dir).is_none());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn last_session_id_returns_most_recent() {
    let dir = temp_repo();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "a",
            "old".into(),
            false,
            None,
            1,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();
    append_turn(&dir, &ConversationTurn::user("follow up")).unwrap();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "b",
            "new".into(),
            false,
            None,
            2,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();

    assert_eq!(last_session_id(&dir).as_deref(), Some("new"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn last_session_id_ignores_empty_id() {
    let dir = temp_repo();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "a",
            String::new(),
            false,
            None,
            1,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();
    assert!(last_session_id(&dir).is_none());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn append_creates_sessions_dir() {
    let dir = std::env::temp_dir().join(format!("loopdeck-conv-bare-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    append_turn(&dir, &ConversationTurn::user("hi")).unwrap();
    assert!(active_file(&dir).exists());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn archive_noop_when_no_active() {
    let dir = temp_repo();
    archive_conversation(&dir).unwrap();
    assert!(!active_file(&dir).exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn archive_rotates_active_to_archive_file() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("hi")).unwrap();
    assert!(active_file(&dir).exists());

    archive_conversation(&dir).unwrap();

    assert!(!active_file(&dir).exists());
    let archives: Vec<_> = std::fs::read_dir(sessions_dir(&dir))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("archive-"))
        .collect();
    assert_eq!(archives.len(), 1, "expected exactly one archive file");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn archive_then_load_is_empty() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("hi")).unwrap();
    archive_conversation(&dir).unwrap();
    assert!(load_conversation(&dir).is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn archive_twice_same_second_does_not_clobber() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("first")).unwrap();
    archive_conversation(&dir).unwrap();
    append_turn(&dir, &ConversationTurn::user("second")).unwrap();
    archive_conversation(&dir).unwrap();

    let archives: Vec<_> = std::fs::read_dir(sessions_dir(&dir))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("archive-"))
        .collect();
    assert_eq!(archives.len(), 2, "two archives should both survive");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn list_returns_empty_when_no_sessions_dir() {
    let dir = std::env::temp_dir().join(format!("loopdeck-conv-bare-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    assert!(list_conversations(&dir).is_empty());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn list_includes_active_and_archives_sorted_newest_first() {
    let dir = temp_repo();

    write_active_pair_with_ts(&dir, "2026-01-01T00:00:00Z", "old q");
    std::fs::rename(
        active_file(&dir),
        sessions_dir(&dir).join("archive-20260101T000000Z.jsonl"),
    )
    .unwrap();

    write_active_pair_with_ts(&dir, "2026-06-01T00:00:00Z", "mid q");
    std::fs::rename(
        active_file(&dir),
        sessions_dir(&dir).join("archive-20260601T000000Z.jsonl"),
    )
    .unwrap();

    write_active_pair_with_ts(&dir, "2026-07-01T00:00:00Z", "live q");

    let list = list_conversations(&dir);

    assert_eq!(list.len(), 3, "active + both archives should appear");
    assert_eq!(list[0].id, "active");
    assert_eq!(list[0].kind, "active");
    assert_eq!(list[0].last_ts, "2026-07-01T00:00:00Z");
    assert_eq!(list[1].id, "archive-20260601T000000Z");
    assert_eq!(list[1].kind, "archived");
    assert_eq!(list[2].id, "archive-20260101T000000Z");
    assert!(list[1].last_ts > list[2].last_ts, "newest-first ordering");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn list_summarizes_turn_count_and_excerpt() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("hello world prompt")).unwrap();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "hi",
            "s1".into(),
            false,
            None,
            10,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();

    let list = list_conversations(&dir);
    assert_eq!(list.len(), 1);
    let row = &list[0];
    assert_eq!(row.id, "active");
    assert_eq!(row.turn_count, 2, "user + assistant");
    assert_eq!(row.first_user_excerpt, "hello world prompt");
    assert!(!row.started_ts.is_empty());
    assert!(!row.last_ts.is_empty());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn list_excerpt_truncates_long_prompts() {
    let dir = temp_repo();
    let long = "x".repeat(EXCERPT_MAX * 2);
    append_turn(&dir, &ConversationTurn::user(&long)).unwrap();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "ok",
            "s1".into(),
            false,
            None,
            1,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();

    let row = &list_conversations(&dir)[0];
    assert!(row.first_user_excerpt.chars().count() <= EXCERPT_MAX + 1);
    assert!(row.first_user_excerpt.ends_with('…'));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn list_collapse_multiline_prompt_into_one_line_excerpt() {
    let dir = temp_repo();
    append_turn(
        &dir,
        &ConversationTurn::user("line one\nline two\n  spaced"),
    )
    .unwrap();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "ok",
            "s1".into(),
            false,
            None,
            1,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();

    let row = &list_conversations(&dir)[0];
    assert_eq!(row.first_user_excerpt, "line one line two spaced");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_by_id_returns_correct_turns() {
    let dir = temp_repo();
    write_active_pair_with_ts(&dir, "2026-03-01T00:00:00Z", "archived prompt");
    std::fs::rename(
        active_file(&dir),
        sessions_dir(&dir).join("archive-20260301T000000Z.jsonl"),
    )
    .unwrap();
    write_active_pair_with_ts(&dir, "2026-07-01T00:00:00Z", "live prompt");

    let live = load_conversation_by_id(&dir, "active");
    assert_eq!(live.len(), 2, "user + assistant");
    assert_eq!(live[0].text, "live prompt");
    assert_eq!(live[1].role, "assistant");

    let archived = load_conversation_by_id(&dir, "archive-20260301T000000Z");
    assert_eq!(archived.len(), 2, "user + assistant");
    assert_eq!(archived[0].text, "archived prompt");
    assert_eq!(archived[1].role, "assistant");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_by_id_unknown_returns_empty() {
    let dir = temp_repo();
    assert!(load_conversation_by_id(&dir, "archive-doesnotexist").is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_conversation_equivalent_to_load_by_id_active() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("q")).unwrap();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "a",
            "s1".into(),
            false,
            None,
            1,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();

    assert_eq!(
        load_conversation(&dir),
        load_conversation_by_id(&dir, "active")
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn promote_to_active_is_noop_for_active() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("live")).unwrap();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "reply",
            "s1".into(),
            false,
            None,
            1,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();

    promote_to_active(&dir, "active").unwrap();

    assert_eq!(load_conversation(&dir).len(), 2, "active turns unchanged");
    let archives: Vec<_> = std::fs::read_dir(sessions_dir(&dir))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("archive-"))
        .collect();
    assert!(archives.is_empty(), "no archive should be created");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn promote_to_active_noop_for_unknown_or_empty() {
    let dir = temp_repo();
    append_turn(&dir, &ConversationTurn::user("live")).unwrap();
    append_turn(
        &dir,
        &ConversationTurn::assistant(
            "reply",
            "s1".into(),
            false,
            None,
            1,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();

    promote_to_active(&dir, "archive-doesnotexist").unwrap();
    assert_eq!(
        load_conversation(&dir).len(),
        2,
        "active untouched by unknown id"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn promote_to_active_seeds_active_from_archive_and_preserves_old_active() {
    let dir = temp_repo();
    write_active_pair_with_ts(&dir, "2026-07-01T00:00:00Z", "current q");
    let mut user = ConversationTurn::user("old q");
    user.ts = "2026-01-01T00:00:00Z".to_string();
    let mut asst = ConversationTurn::assistant(
        "old a",
        "sess-old".into(),
        false,
        None,
        1,
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    asst.ts = "2026-01-01T00:00:01Z".to_string();
    let old_path = sessions_dir(&dir).join("archive-20260101T000000Z.jsonl");
    std::fs::write(
        &old_path,
        format!(
            "{}\n{}\n",
            serde_json::to_string(&user).unwrap(),
            serde_json::to_string(&asst).unwrap()
        ),
    )
    .unwrap();

    promote_to_active(&dir, "archive-20260101T000000Z").unwrap();

    let active = load_conversation(&dir);
    assert_eq!(active.len(), 2);
    assert_eq!(active[0].text, "old q");
    assert_eq!(active[1].text, "old a");
    assert_eq!(active[1].session_id.as_deref(), Some("sess-old"));

    let archives: Vec<String> = std::fs::read_dir(sessions_dir(&dir))
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with("archive-"))
        .collect();
    assert_eq!(archives.len(), 2, "source archive + rotated active");
    assert!(
        archives
            .iter()
            .any(|n| n == "archive-20260101T000000Z.jsonl"),
        "source archive preserved"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn promote_to_active_appends_into_existing_active_when_no_prior() {
    let dir = temp_repo();
    let mut user = ConversationTurn::user("only q");
    user.ts = "2026-02-01T00:00:00Z".to_string();
    let mut asst = ConversationTurn::assistant(
        "only a",
        "s9".into(),
        false,
        None,
        1,
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    asst.ts = "2026-02-01T00:00:01Z".to_string();
    std::fs::create_dir_all(sessions_dir(&dir)).unwrap();
    std::fs::write(
        sessions_dir(&dir).join("archive-20260201T000000Z.jsonl"),
        format!(
            "{}\n{}\n",
            serde_json::to_string(&user).unwrap(),
            serde_json::to_string(&asst).unwrap()
        ),
    )
    .unwrap();

    promote_to_active(&dir, "archive-20260201T000000Z").unwrap();

    let active = load_conversation(&dir);
    assert_eq!(active.len(), 2);
    assert_eq!(active[0].text, "only q");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn session_id_for_conversation_returns_resume_target() {
    let dir = temp_repo();
    let mut user = ConversationTurn::user("q");
    user.ts = "2026-01-01T00:00:00Z".to_string();
    let mut asst = ConversationTurn::assistant(
        "a",
        "sess-resume".into(),
        false,
        None,
        1,
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    asst.ts = "2026-01-01T00:00:01Z".to_string();
    std::fs::create_dir_all(sessions_dir(&dir)).unwrap();
    std::fs::write(
        sessions_dir(&dir).join("archive-20260101T000000Z.jsonl"),
        format!(
            "{}\n{}\n",
            serde_json::to_string(&user).unwrap(),
            serde_json::to_string(&asst).unwrap()
        ),
    )
    .unwrap();

    assert_eq!(
        session_id_for_conversation(&dir, "archive-20260101T000000Z").as_deref(),
        Some("sess-resume")
    );
    assert!(session_id_for_conversation(&dir, "active").is_none());
    assert!(session_id_for_conversation(&dir, "archive-missing").is_none());

    std::fs::remove_dir_all(&dir).unwrap();
}

fn write_active_pair_with_ts(dir: &Path, ts: &str, user_text: &str) {
    let mut user = ConversationTurn::user(user_text);
    user.ts = ts.to_string();
    let mut asst = ConversationTurn::assistant(
        "ok",
        "s-test".into(),
        false,
        None,
        1,
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    asst.ts = ts.to_string();
    std::fs::create_dir_all(sessions_dir(dir)).unwrap();
    let u = serde_json::to_string(&user).unwrap();
    let a = serde_json::to_string(&asst).unwrap();
    std::fs::write(active_file(dir), format!("{u}\n{a}\n")).unwrap();
}
