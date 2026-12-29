use super::parking::{park_until, turn_deadline_expired_error, ParkOutcome, TURN_DEADLINE};
use super::stream::{read_bounded_line, user_turn_json, BoundedRead};
use super::{ClaudeSession, InterruptSlot, ParkSlots, PermissionSlot, PlanSlot, QuestionSlot};
use crate::config::AgentConfig;
use crate::conversation::Attachment;
use crate::error::AppError;
use crate::permission::PermissionPolicy;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::oneshot;

use std::sync::{Arc, Mutex as StdMutex};

fn png(data: &str) -> Attachment {
    Attachment {
        media_type: String::from("image/png"),
        data: String::from(data),
    }
}

#[test]
fn text_only_turn_keeps_the_single_text_block_shape() {
    let turn = user_turn_json("hello", &[]);

    assert_eq!(turn["type"], "user");
    assert_eq!(turn["message"]["role"], "user");
    let content = turn["message"]["content"].as_array().expect("content");
    assert_eq!(content.len(), 1);
    assert_eq!(content[0]["type"], "text");
    assert_eq!(content[0]["text"], "hello");
}

#[test]
fn attached_image_becomes_an_inline_base64_source_block() {
    let turn = user_turn_json("what colour?", &[png("aGVsbG8=")]);

    let content = turn["message"]["content"].as_array().expect("content");
    assert_eq!(content.len(), 2);
    assert_eq!(content[0]["type"], "image");
    assert_eq!(content[0]["source"]["type"], "base64");
    assert_eq!(content[0]["source"]["media_type"], "image/png");
    assert_eq!(content[0]["source"]["data"], "aGVsbG8=");
}

#[test]
fn images_precede_the_text_block_and_keep_composer_order() {
    let turn = user_turn_json("compare these", &[png("Zmlyc3Q="), png("c2Vjb25k")]);

    let content = turn["message"]["content"].as_array().expect("content");
    assert_eq!(content.len(), 3);
    assert_eq!(content[0]["source"]["data"], "Zmlyc3Q=");
    assert_eq!(content[1]["source"]["data"], "c2Vjb25k");
    assert_eq!(content[2]["type"], "text");
    assert_eq!(content[2]["text"], "compare these");
}

#[test]
fn image_with_no_text_omits_the_empty_text_block() {
    let turn = user_turn_json("", &[png("YWJj")]);

    let content = turn["message"]["content"].as_array().expect("content");
    assert_eq!(content.len(), 1);
    assert_eq!(content[0]["type"], "image");
}

#[test]
fn empty_turn_with_no_images_keeps_a_text_block() {
    let turn = user_turn_json("", &[]);

    let content = turn["message"]["content"].as_array().expect("content");
    assert_eq!(content.len(), 1);
    assert_eq!(content[0]["type"], "text");
}

#[test]
fn serialized_turn_is_a_single_line() {
    let turn = user_turn_json("line one\nline two", &[png("YWJj")]);
    let encoded = turn.to_string();

    assert!(!encoded.contains('\n'), "turn must serialise to one line");
}

fn test_config() -> AgentConfig {
    AgentConfig {
        base_url: std::env::var("LOOPDECK_TEST_BASE_URL")
            .ok()
            .or_else(|| Some(String::from("https://api.deepseek.com/anthropic"))),
        model: std::env::var("LOOPDECK_TEST_MODEL")
            .ok()
            .or_else(|| Some(String::from("deepseek-v4-pro[1m]"))),
        auth_token: std::env::var("LOOPDECK_TEST_AUTH_TOKEN").ok(),
        effort: Some(String::from("low")),
        ..Default::default()
    }
}

fn test_path() -> PathBuf {
    std::env::current_dir().expect("cannot found current directory")
}

fn qslot() -> QuestionSlot {
    Arc::new(StdMutex::new(None))
}

fn pslot() -> PermissionSlot {
    Arc::new(StdMutex::new(None))
}

fn plan_slot() -> PlanSlot {
    Arc::new(StdMutex::new(None))
}

fn islot() -> InterruptSlot {
    Arc::new(StdMutex::new(None))
}

fn buf_reader(bytes: &'static [u8]) -> tokio::io::BufReader<std::io::Cursor<&'static [u8]>> {
    tokio::io::BufReader::new(std::io::Cursor::new(bytes))
}

#[tokio::test]
async fn read_bounded_line_returns_normal_line() {
    let mut reader = buf_reader(b"{\"type\":\"result\"}\nsecond\n");
    let mut buf = Vec::new();
    let read = read_bounded_line(&mut reader, &mut buf, 1024)
        .await
        .unwrap();
    assert!(matches!(read, BoundedRead::Line));
    assert_eq!(&buf, b"{\"type\":\"result\"}\n");
}

#[tokio::test]
async fn read_bounded_line_eof_on_empty() {
    let mut reader = buf_reader(b"");
    let mut buf = Vec::new();
    let read = read_bounded_line(&mut reader, &mut buf, 1024)
        .await
        .unwrap();
    assert!(matches!(read, BoundedRead::Eof));
    assert!(buf.is_empty());
}

#[tokio::test]
async fn read_bounded_line_discards_oversized_line() {
    let mut payload: Vec<u8> = vec![b'x'; 49];
    payload.push(b'\n');
    let mut stream: Vec<u8> = payload.clone();
    stream.extend_from_slice(b"ok\n");
    let mut cursor = std::io::Cursor::new(stream);
    let mut reader = tokio::io::BufReader::new(&mut cursor);

    let mut buf = Vec::new();
    let read = read_bounded_line(&mut reader, &mut buf, 10).await.unwrap();
    assert!(matches!(read, BoundedRead::Oversized));
    assert!(buf.is_empty(), "oversized line must not be buffered");

    let read = read_bounded_line(&mut reader, &mut buf, 10).await.unwrap();
    assert!(matches!(read, BoundedRead::Line));
    assert_eq!(&buf, b"ok\n");
}

#[tokio::test]
async fn read_bounded_line_allows_line_at_exact_cap() {
    let mut reader = buf_reader(b"abc\n");
    let mut buf = Vec::new();
    let read = read_bounded_line(&mut reader, &mut buf, 4).await.unwrap();
    assert!(matches!(read, BoundedRead::Line));
    assert_eq!(&buf, b"abc\n");
}

#[tokio::test]
async fn read_bounded_line_returns_final_line_without_newline() {
    let mut reader = buf_reader(b"tail-no-newline");
    let mut buf = Vec::new();
    let read = read_bounded_line(&mut reader, &mut buf, 1024)
        .await
        .unwrap();
    assert!(matches!(read, BoundedRead::Line));
    assert_eq!(&buf, b"tail-no-newline");
}

#[test]
fn turn_deadline_is_a_finite_backstop() {
    assert_eq!(TURN_DEADLINE, Duration::from_secs(30 * 60));
}

#[test]
fn turn_deadline_expired_error_describes_lock_release() {
    let msg = match turn_deadline_expired_error("AskUserQuestion — which port?", None) {
        AppError::TurnParked { detail, .. } => detail,
        _ => panic!("expected AppError::TurnParked variant"),
    };
    assert!(msg.contains("turn deadline"), "msg: {msg}");
    assert!(msg.contains("lock was released"), "msg: {msg}");
    assert!(msg.contains("which port?"), "msg: {msg}");
}

#[test]
fn turn_deadline_expired_error_truncates_long_detail() {
    let long_input = "x".repeat(500);
    let msg = match turn_deadline_expired_error(&long_input, None) {
        AppError::TurnParked { detail, .. } => detail,
        _ => panic!("expected AppError::TurnParked variant"),
    };
    assert!(!msg.contains(&long_input), "detail should be truncated");
    assert!(msg.contains('…'), "msg: {msg}");
}

#[cfg(unix)]
#[tokio::test]
async fn stop_interrupts_a_pending_claude_question() {
    use std::process::Stdio;
    use tauri::ipc::Channel;
    use tokio::io::BufReader;
    use tokio::process::Command;

    let script = r#"
IFS= read -r start
printf '%s\n' '{"type":"control_request","request_id":"q1","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Which scope?","header":"Scope","multiSelect":false,"options":[{"label":"Small","description":"Small scope"}]}]}}}'
IFS= read -r stop
case "$stop" in
    *interrupt*) exit 0 ;;
    *) exit 1 ;;
esac
"#;
    let mut child = Command::new("/bin/sh")
        .args(["-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut session = ClaudeSession {
        stdin: child.stdin.take(),
        stdout: BufReader::new(child.stdout.take().unwrap()),
        child: Some(child),
        stderr_drain: None,
        policy: PermissionPolicy::confirm_changes(),
        plan_mode_active: Some(false),
        run_event_channel: None,
        run_events: None,
    };
    let question = qslot();
    let slots = ParkSlots {
        question: &question,
        permission: &pslot(),
        plan: &plan_slot(),
    };
    let interrupts = islot();
    let channel = Channel::new(|_| Ok(()));
    let turn = session.send_message_streaming(
        "Ask for a choice",
        &[],
        &channel,
        &slots,
        &interrupts,
        false,
        None,
    );
    let stop = async {
        while question.lock().unwrap().is_none() {
            tokio::task::yield_now().await;
        }
        interrupts.lock().unwrap().take().unwrap().send(()).unwrap();
    };
    let (result, ()) =
        tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(turn, stop) })
            .await
            .expect("Stop should release a parked turn");
    assert!(matches!(result, Err(AppError::TurnStopped)));
    assert!(question.lock().unwrap().is_none());
    let status = tokio::time::timeout(
        Duration::from_secs(3),
        session.child.as_mut().unwrap().wait(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(status.success());
}

#[tokio::test]
async fn interactive_park_waits_for_an_answer_without_a_deadline() {
    use std::future::{poll_fn, Future};
    use std::task::Poll;

    let (tx, rx) = oneshot::channel();
    let mut wait = std::pin::pin!(park_until(None, rx));
    poll_fn(|cx| {
        assert!(wait.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    tx.send("answer").unwrap();
    assert!(matches!(wait.await, ParkOutcome::Answered("answer")));
}

#[tokio::test]
async fn park_until_answered_when_receiver_resolves_before_deadline() {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let (tx, rx) = oneshot::channel::<u32>();
    tx.send(42).unwrap();
    let outcome = park_until(Some(deadline), rx).await;
    match outcome {
        ParkOutcome::Answered(v) => assert_eq!(v, 42),
        other => panic!("expected Answered, got {other:?}"),
    }
}

#[tokio::test]
async fn park_until_cancelled_when_sender_dropped() {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let (tx, rx) = oneshot::channel::<u32>();
    drop(tx);
    let outcome = park_until(Some(deadline), rx).await;
    match outcome {
        ParkOutcome::Cancelled => {}
        other => panic!("expected Cancelled, got {other:?}"),
    }
}

#[tokio::test]
async fn park_until_expired_when_deadline_already_passed() {
    let past = tokio::time::Instant::now() - Duration::from_secs(60);
    let (_tx, rx) = oneshot::channel::<u32>();
    let outcome = tokio::time::timeout(Duration::from_millis(500), park_until(Some(past), rx))
        .await
        .expect("park_until with a past deadline must not hang");
    assert!(matches!(outcome, ParkOutcome::Expired), "got {outcome:?}");
}

#[tokio::test]
#[ignore = "calls a real provider; run with `cargo test -- --ignored`"]
async fn test_session_single_turn() {
    let result = tokio::time::timeout(std::time::Duration::from_secs(120), async {
        let mut session = ClaudeSession::spawn(
            &test_path(),
            &test_config(),
            None,
            PermissionPolicy::confirm_changes(),
        )
        .expect("failed to spawn claude session");

        let response = session
            .send_message(
                "reply with exactly: hello",
                &[],
                &ParkSlots {
                    question: &qslot(),
                    permission: &pslot(),
                    plan: &plan_slot(),
                },
                &islot(),
            )
            .await
            .expect("send_message failed");

        assert!(!response.result.is_empty(), "result should not be empty");
        assert!(
            !response.is_error,
            "turn should not be an error, got: {:?}",
            response
        );
        assert!(
            response.result.to_lowercase().contains("hello"),
            "result should contain 'hello', got: {}",
            response.result
        );
    })
    .await;

    assert!(result.is_ok(), "Test timed out");
}

#[tokio::test]
#[ignore = "calls a real provider; run with `cargo test -- --ignored`"]
async fn test_session_current_directory() {
    let result = tokio::time::timeout(std::time::Duration::from_secs(120), async {

        let mut session = ClaudeSession::spawn(&test_path(), &test_config(), None, PermissionPolicy::confirm_changes())
            .expect("failed to spawn claude session");

        let response = session
            .send_message("is there a Cargo.toml in this directory, response with YES or NO only, No preamble", &[], &ParkSlots { question: &qslot(), permission: &pslot(), plan: &plan_slot() }, &islot())
            .await
            .expect("send_message failed");

        assert!(!response.result.is_empty(), "result should not be empty");
        assert!(
            !response.is_error,
            "turn should not be an error, got: {:?}",
            response
        );
        assert!(
            response.result.to_lowercase().contains("yes"),
            "result should contain 'YES', got: {}",
            response.result
        );
    }).await;
    assert!(result.is_ok(), "Test timed out");
}

#[tokio::test]
#[ignore = "calls a real provider; run with `cargo test -- --ignored`"]
async fn test_session_retains_context_across_turns() {
    let result = tokio::time::timeout(std::time::Duration::from_secs(120), async {
            let mut session = ClaudeSession::spawn(&test_path(), &test_config(), None, PermissionPolicy::confirm_changes())
            .expect("failed to spawn claude session");

        let first = session
            .send_message("I'm telling you a secret codeword. The codeword is: ZUCCHINI. Reply with exactly: understood.", &[], &ParkSlots { question: &qslot(), permission: &pslot(), plan: &plan_slot() }, &islot())
            .await
            .expect("turn 1 (send_message) failed");
        assert!(!first.is_error, "turn 1 should not error, got: {:?}", first);

        let second = session
            .send_message("What is the secret codeword I just told you? Reply with only the codeword, nothing else.", &[], &ParkSlots { question: &qslot(), permission: &pslot(), plan: &plan_slot() }, &islot())
            .await
            .expect("turn 2 (send_message) failed");

        assert!(
            !second.is_error,
            "turn 2 should not error, got: {:?}",
            second
        );

        let lower = second.result.to_lowercase();
        assert!(
            lower.contains("zucchini"),
            "turn 2 should recall the codeword 'zucchini' — if this fails, \
             context is NOT surviving across turns. Got: {}",
            second.result
        );
}).await;

    assert!(result.is_ok(), "Test timed out");
}

#[tokio::test]
#[ignore = "calls a real provider; run with `cargo test -- --ignored`"]
async fn test_session_surfaces_provider_error() {
    let result = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let no_auth = AgentConfig {
            base_url: None,
            model: None,
            auth_token: None,
            effort: None,
            ..Default::default()
        };
        let mut session = ClaudeSession::spawn(
            &test_path(),
            &no_auth,
            None,
            PermissionPolicy::confirm_changes(),
        )
        .expect("failed to spawn claude session");

        let response = session
            .send_message(
                "reply with: hello",
                &[],
                &ParkSlots {
                    question: &qslot(),
                    permission: &pslot(),
                    plan: &plan_slot(),
                },
                &islot(),
            )
            .await
            .expect("send_message should complete even on auth failure");

        assert!(
            response.is_error,
            "an unauthenticated turn must set is_error=true — \
                 if this fails, auth failures will be silently swallowed. \
                 Got: {:?}",
            response
        );
        assert!(
            !response.result.is_empty(),
            "the error turn should carry a human-readable result message"
        );
    })
    .await;

    assert!(result.is_ok(), "Test timed out");
}

#[tokio::test]
#[ignore = "calls a real provider; run with `cargo test -- --ignored`"]
async fn test_session_resume_after_restart() {
    let result = tokio::time::timeout(std::time::Duration::from_secs(180), async {
        let mut session = ClaudeSession::spawn(
            &test_path(),
            &test_config(),
            None,
            PermissionPolicy::confirm_changes(),
        )
        .expect("failed to spawn claude session");
        let first = session
            .send_message(
                "I'm telling you a secret codeword. The codeword is: EGGPLANT. \
                     Reply with exactly: understood.",
                &[],
                &ParkSlots {
                    question: &qslot(),
                    permission: &pslot(),
                    plan: &plan_slot(),
                },
                &islot(),
            )
            .await
            .expect("turn 1 (send_message) failed");
        assert!(!first.is_error, "turn 1 should not error, got: {:?}", first);

        let session_id = first.session_id.clone();
        assert!(
            !session_id.is_empty(),
            "session_id must be present to resume — got empty. \
                 If the provider doesn't emit a session_id, resume is impossible."
        );

        drop(session);

        let mut resumed = ClaudeSession::spawn(
            &test_path(),
            &test_config(),
            Some(&session_id),
            PermissionPolicy::confirm_changes(),
        )
        .expect("failed to re-spawn claude session with --resume");

        let second = resumed
            .send_message(
                "What is the secret codeword I told you earlier? \
                     Reply with only the codeword, nothing else.",
                &[],
                &ParkSlots {
                    question: &qslot(),
                    permission: &pslot(),
                    plan: &plan_slot(),
                },
                &islot(),
            )
            .await
            .expect("turn 2 (send_message on resumed session) failed");

        assert!(
            !second.is_error,
            "resumed turn should not error, got: {:?}",
            second
        );

        let lower = second.result.to_lowercase();
        assert!(
            lower.contains("eggplant"),
            "resumed session should recall the codeword 'eggplant' — if this fails, \
                 --resume + --input-format stream-json does NOT restore context together. \
                 Got: {}",
            second.result
        );
    })
    .await;

    assert!(result.is_ok(), "Test timed out");
}

#[tokio::test]
#[ignore = "calls a real provider; run with `cargo test -- --ignored`"]
async fn test_session_handles_permission_request() {
    let result = tokio::time::timeout(std::time::Duration::from_secs(120), async {
        let mut session = ClaudeSession::spawn(
            &test_path(),
            &test_config(),
            None,
            PermissionPolicy::confirm_changes(),
        )
        .expect("failed to spawn claude session");

        let response = session
            .send_message(
                "Use the Read tool to read the file `Cargo.toml` in the current directory, \
                     then report the package name in one short sentence.",
                &[],
                &ParkSlots {
                    question: &qslot(),
                    permission: &pslot(),
                    plan: &plan_slot(),
                },
                &islot(),
            )
            .await
            .expect("send_message failed — did the permission request go unanswered?");

        assert!(
            !response.is_error,
            "turn should not error once the permission is answered, got: {:?}",
            response
        );
    })
    .await;

    assert!(
        result.is_ok(),
        "Test timed out — permission round-trip likely stalled"
    );
}

#[tokio::test]
#[ignore = "calls a real provider; run with `cargo test -- --ignored`"]
async fn test_session_deny_path_is_graceful() {
    use crate::permission::{PermissionMode, PermissionPolicy};

    let result = tokio::time::timeout(std::time::Duration::from_secs(120), async {
        let mut session = ClaudeSession::spawn(
            &test_path(),
            &test_config(),
            None,
            PermissionPolicy::with_mode(PermissionMode::Deny),
        )
        .expect("failed to spawn claude session");

        let response = session
            .send_message(
                "Try to read the file `Cargo.toml` with the Read tool. \
                     If it's blocked, that's fine — just say so in one sentence.",
                &[],
                &ParkSlots {
                    question: &qslot(),
                    permission: &pslot(),
                    plan: &plan_slot(),
                },
                &islot(),
            )
            .await
            .expect("send_message failed — CLI should recover from a denied tool call");

        assert!(
            !response.result.is_empty(),
            "deny path should still produce a result, got: {:?}",
            response
        );
    })
    .await;

    assert!(
        result.is_ok(),
        "Test timed out — deny path stalled instead of recovering"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn automatic_decisions_reach_the_run_audit() {
    use crate::operational_store::permission_decisions::{audit_for_run, PermissionRecorder};
    use crate::provider_normalize::RunEventChannel;
    use std::process::Stdio;
    use tauri::ipc::Channel;
    use tokio::io::BufReader;
    use tokio::process::Command;

    let script = r#"
IFS= read -r start
printf '%s\n' '{"type":"control_request","request_id":"p1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"sudo rm -rf /"}}}'
IFS= read -r denied
printf '%s\n' '{"type":"control_request","request_id":"p2","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"cargo test"}}}'
IFS= read -r allowed
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"done","session_id":"s","duration_ms":1}'
"#;
    let mut child = Command::new("/bin/sh")
        .args(["-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut session = ClaudeSession {
        stdin: child.stdin.take(),
        stdout: BufReader::new(child.stdout.take().unwrap()),
        child: Some(child),
        stderr_drain: None,
        policy: PermissionPolicy::with_mode(crate::permission::PermissionMode::Autonomous),
        plan_mode_active: Some(false),
        run_event_channel: None,
        run_events: None,
    };
    let project = std::env::temp_dir().join(format!("claude-audit-{}", uuid::Uuid::new_v4()));
    session.attach_run_events(
        RunEventChannel::new("run", Channel::new(|_| Ok(())))
            .with_permissions(PermissionRecorder::new(&project, "run", "spec/a", 1)),
    );
    let channel = Channel::new(|_| Ok(()));
    let slots = ParkSlots {
        question: &qslot(),
        permission: &pslot(),
        plan: &plan_slot(),
    };
    tokio::time::timeout(
        Duration::from_secs(10),
        session.send_message_streaming(
            "Run the checks",
            &[],
            &channel,
            &slots,
            &islot(),
            false,
            None,
        ),
    )
    .await
    .unwrap()
    .unwrap();

    let audit = audit_for_run(&project, "run").await.unwrap();
    assert_eq!((audit.decision_count, audit.auto_allow_count), (2, 1));
    assert_eq!(audit.floor_denials.len(), 1);
    assert!(audit.floor_denials[0].starts_with("Bash: sudo rm -rf / — "));
}
