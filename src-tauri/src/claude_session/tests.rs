//! Tests that require a live Claude process are ignored by default.

use super::{
    park_until, read_bounded_line, turn_deadline_expired_error, user_turn_json, BoundedRead,
    ClaudeSession, InterruptSlot, ParkOutcome, ParkSlots, PermissionSlot, PlanSlot, QuestionSlot,
    TURN_DEADLINE,
};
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
    // Text last — see `user_turn_json` for why.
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

/// The turn is written as one NDJSON line, so an embedded newline in the
/// base64 (or the text) would split it into two malformed lines.
#[test]
fn serialized_turn_is_a_single_line() {
    let turn = user_turn_json("line one\nline two", &[png("YWJj")]);
    let encoded = turn.to_string();

    assert!(!encoded.contains('\n'), "turn must serialise to one line");
}

/// Test agent config.
///
/// Centralised here so both integration tests share one source of truth.
/// Lower `effort` (e.g. `"low"`) if the tests feel slow.
///
/// The auth token is read from `LOOPDECK_TEST_AUTH_TOKEN` (never committed).
/// If unset, returns `None` and the ignored integration tests will fail
/// with a clear error rather than running with no credential — set the env
/// var before invoking `cargo test -- --ignored`. The `base_url`/`model`
/// defaults are non-secret and committed for convenience.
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

/// A fresh empty question slot for tests. The ignored integration tests
/// don't trigger AskUserQuestion, but `send_message[_streaming]` now
/// require the parameter — an empty slot stands in for "no question".
fn qslot() -> QuestionSlot {
    Arc::new(StdMutex::new(None))
}

/// A fresh empty permission slot for tests — the manual-approval
/// counterpart of `qslot`. The ignored integration tests below predate the
/// manual-approval arm; an empty slot stands in for "no pending approval".
/// Note the two permission integration tests (handles_permission_request,
/// deny_path_is_graceful) intentionally rely on the synchronous floor /
/// policy path: they spawn allow-/deny-by-default and exercise commands
/// not in `MANUAL_APPROVAL_TOOLS`… except `git status` IS Bash, so those
/// would now park forever on this empty slot. The tests pass a slot whose
/// sender is pre-disconnected so a pending approval immediately errors the
/// turn rather than hanging — see `disconnected_pslot`.
fn pslot() -> PermissionSlot {
    Arc::new(StdMutex::new(None))
}

/// A fresh empty plan-approval slot for tests — the `ExitPlanMode`
/// counterpart of `pslot`. The ignored integration tests below never enter
/// `plan` permission mode, so `ExitPlanMode` is never called and an empty
/// slot stands in for "no pending plan".
fn plan_slot() -> PlanSlot {
    Arc::new(StdMutex::new(None))
}

/// A fresh empty interrupt slot for tests — the graceful-stop counterpart
/// of `qslot`/`pslot`. The ignored integration tests predate the interrupt
/// path; an empty slot stands in for "no interrupt requested".
fn islot() -> InterruptSlot {
    Arc::new(StdMutex::new(None))
}

/// Wrap raw bytes in the same `BufReader<Cursor>` shape `read_bounded_line`
/// is built for, so the unit tests exercise the real async path.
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
    // A 50-byte line (incl. newline) under a 10-byte cap → Oversized, the
    // whole line consumed, buf empty, and the NEXT read resumes at the
    // following line (no data lost across the discarded one).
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
    // A line exactly at the cap (inclusive) is allowed — the bound is `>`.
    let mut reader = buf_reader(b"abc\n");
    let mut buf = Vec::new();
    let read = read_bounded_line(&mut reader, &mut buf, 4).await.unwrap();
    assert!(matches!(read, BoundedRead::Line));
    assert_eq!(&buf, b"abc\n");
}

#[tokio::test]
async fn read_bounded_line_returns_final_line_without_newline() {
    // A trailing line with no newline at EOF is still returned as a Line.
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
    // Lock the backstop value: 30 minutes, finite. A change here should be
    // deliberate (and reflected in the TURN_DEADLINE doc + decisions.md).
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
    drop(tx); // sender dropped without sending — receiver resolves to a RecvError
    let outcome = park_until(Some(deadline), rx).await;
    match outcome {
        ParkOutcome::Cancelled => {}
        other => panic!("expected Cancelled, got {other:?}"),
    }
}

#[tokio::test]
async fn park_until_expired_when_deadline_already_passed() {
    // A deadline in the past must expire immediately — never hang waiting
    // for the (never-coming) answer. Race it against a short wall-clock
    // guard so a regression (e.g. a per-park relative timeout instead of
    // the absolute `timeout_at`) fails loudly instead of stalling the
    // suite for TURN_DEADLINE.
    let past = tokio::time::Instant::now() - Duration::from_secs(60);
    let (_tx, rx) = oneshot::channel::<u32>(); // never answered
    let outcome = tokio::time::timeout(Duration::from_millis(500), park_until(Some(past), rx))
        .await
        .expect("park_until with a past deadline must not hang");
    assert!(matches!(outcome, ParkOutcome::Expired), "got {outcome:?}");
}

/// Smoke test: spawn one session, send one message, get a structured reply.
///
/// Validates the full pipeline end-to-end: spawn (env vars, piped stdio)
/// → write a user-turn JSON line to stdin → read the stream back → stop at
/// the Result event → parse into AgentResponse.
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

    // `session` drops here → Drop closes stdin → claude exits gracefully.
}

/// Smoke test: spawn one session, send one message, get a structured reply.
///
/// Validates the full pipeline end-to-end: spawn (env vars, piped stdio)
/// → write a user-turn JSON line to stdin → read the stream back → stop at
/// the Result event → parse into AgentResponse.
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

    // `session` drops here → Drop closes stdin → claude exits gracefully.
}

/// The thesis test: prove the conversation context survives across turns
/// on the SAME process, WITHOUT `--resume`.
///
/// This is the whole reason `ClaudeSession` exists (see
/// docs/researchs/agent-spawn.md). If this passes, the persistent-process
/// approach is validated; if only single-turn passes but this fails,
/// context is being lost somewhere.
#[tokio::test]
#[ignore = "calls a real provider; run with `cargo test -- --ignored`"]
async fn test_session_retains_context_across_turns() {
    let result = tokio::time::timeout(std::time::Duration::from_secs(120), async {
            let mut session = ClaudeSession::spawn(&test_path(), &test_config(), None, PermissionPolicy::confirm_changes())
            .expect("failed to spawn claude session");

        // Turn 1 — plant a distinctive fact the model could only repeat by
        // remembering it (not by guessing from turn 2's question alone).
        let first = session
            .send_message("I'm telling you a secret codeword. The codeword is: ZUCCHINI. Reply with exactly: understood.", &[], &ParkSlots { question: &qslot(), permission: &pslot(), plan: &plan_slot() }, &islot())
            .await
            .expect("turn 1 (send_message) failed");
        assert!(!first.is_error, "turn 1 should not error, got: {:?}", first);

        // Turn 2 — recall it. Same process, same session, no --resume.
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
    // `session` drops here → Drop closes stdin → claude exits gracefully.
}

/// Regression test for the silent-failure bug.
///
/// When claude can't reach a provider (no auth / wrong base URL / etc.), it
/// does NOT crash or hang — it completes the stream normally with a
/// `result` event carrying `is_error: true` and a human-readable message
/// (e.g. "Not logged in · Please run /login"). `send_message` must surface
/// that faithfully as `Ok(AgentResponse { is_error: true, ... })` so the
/// command layer can convert it to an `Err`. If this flag ever gets lost,
/// auth failures look like "nothing happened" in the UI.
///
/// Uses an empty `AgentConfig` (no token, no base_url) to force the auth
/// failure without depending on the user's environment.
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

        // The turn must be flagged as an error — this is the contract the
        // command layer relies on to convert Ok → Err.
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

/// The cross-restart thesis test (SPIKE for the resume architecture).
///
/// Validates the ONE composition that was never proven in research:
/// `--resume <id>` together with `--input-format stream-json`. If this
/// passes, the whole resume-on-restart architecture is sound; if it fails,
/// we ship persistence-for-display + in-process retention and drop resume.
///
/// Flow: plant a codeword → capture `session_id` → DROP the session
/// (process dies, simulating an app restart) → re-spawn with
/// `--resume <session_id>` → ask for the codeword back → assert recall.
#[tokio::test]
#[ignore = "calls a real provider; run with `cargo test -- --ignored`"]
async fn test_session_resume_after_restart() {
    let result = tokio::time::timeout(std::time::Duration::from_secs(180), async {
        // Phase 1 — plant a distinctive codeword in a fresh session.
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

        // Phase 2 — DROP the session. This kills the claude process and
        // simulates an app restart: no live process retains context now.
        drop(session);

        // Phase 3 — re-spawn a NEW process with --resume <session_id>.
        // If the composition works, claude restores the prior conversation
        // from its own session store and remembers the codeword.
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

/// PRD Test Plan #1 — control-protocol round-trip via a read-only tool.
///
/// Forces a `Read` tool call (which, under `default` mode and not on any
/// allow list, emits a `control_request`). `Read` is NOT in
/// `MANUAL_APPROVAL_TOOLS`, so under allow-by-default the synchronous
/// policy auto-allows it — proving the control-protocol round-trip works
/// without parking on the manual-approval slot. Before the original fix,
/// this would stall until READ_LINE_TIMEOUT (180s).
///
/// (The earlier version of this test used `git status` via Bash, but Bash
/// is now in the manual-approval set, so it would park on `permission_slot`
/// with no UI to resolve it. The manual-approval path itself is exercised
/// at the unit level in `permission.rs` and will get a dedicated
/// integration test once a test harness can drive `agent_answer_permission`.)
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

        // Read is a safe tool not in MANUAL_APPROVAL_TOOLS; under default
        // mode it routes through the control protocol and is auto-allowed
        // by the synchronous policy. If the response is written, claude
        // completes the turn normally.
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

/// PRD Test Plan #2 — deny path is graceful.
///
/// With a deny-by-default policy, every un-ruled tool request is denied
/// immediately by the synchronous policy (no manual-approval parking —
/// manual approval only runs when the floor AND the policy would allow).
/// The CLI must recover from the deny and continue the turn (emit a result)
/// rather than hanging or crashing. This is the key safety property: the
/// agent can be told "no" and still finish gracefully.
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

        // Read is denied under deny-by-default; the model should recover
        // and report that it couldn't read the file.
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

        // The turn completes (no hang). It may or may not be an error
        // depending on how the model reacts to the denial — what matters
        // is that we GET a result event at all.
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
