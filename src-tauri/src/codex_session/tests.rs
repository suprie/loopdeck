use super::app_server_protocol::{
    app_server_args, approval_tool_context, automatic_permission_decision, codex_questions,
    display_request_id, first_turn_prompt, initialize_params, missing_resume_thread,
    tool_from_item, turn_start_params, CODEX_INTERACTION_GUIDANCE,
};
use super::app_server_protocol::{TurnSandbox, TurnStart};
use super::code_mode_host::{code_mode_host_binary, is_safe_code_mode_endpoint};
use super::stream::{append_text_block, append_thinking_block};
use super::CodexSession;
use crate::agents::ContentBlockRecord;
use crate::claude_session::{InterruptSlot, PermissionSlot, QuestionSlot};
use crate::conversation::Attachment;
use crate::error::AppError;
use crate::permission::{Decision, PermissionPolicy};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::BufReader;
use tokio::process::Command;

#[cfg(unix)]
#[tokio::test]
async fn missing_saved_thread_requires_confirmation_in_run_queue() {
    let mut strict = expired_thread_session(true);
    let result = tokio::time::timeout(Duration::from_secs(3), strict.ensure_initialized())
        .await
        .unwrap();
    assert!(matches!(result, Err(AppError::RunSessionUnavailable)));
    assert!(strict.thread_id.is_none());
    assert_eq!(strict.next_request_id, 5);

    let mut session = expired_thread_session(false);
    tokio::time::timeout(Duration::from_secs(3), session.ensure_initialized())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(session.thread_id.as_deref(), Some("recovery-thread"));
    assert_eq!(session.next_request_id, 6);
    assert!(!missing_resume_thread(&AppError::Agent(
        "connection timed out".into()
    )));
    assert!(!missing_resume_thread(&AppError::Agent(
        "authentication failed".into()
    )));
}

#[cfg(unix)]
fn expired_thread_session(require_native_resume: bool) -> CodexSession {
    let script = r#"
while IFS= read -r request; do
  case "$request" in
    *'"method":"initialize"'*) printf '%s\n' '{"id":1,"result":{}}' ;;
    *'"method":"initialized"'*) ;;
    *'"method":"collaborationMode/list"'*) printf '%s\n' '{"id":2,"result":{"data":[]}}' ;;
    *'"method":"model/list"'*) printf '%s\n' '{"id":3,"result":{"data":[]}}' ;;
    *'"method":"thread/resume"'*) printf '%s\n' '{"id":4,"error":{"code":-32602,"message":"thread not found"}}' ;;
    *'"method":"thread/start"'*) printf '%s\n' '{"id":5,"result":{"thread":{"id":"recovery-thread"}}}' ;;
    *) exit 19 ;;
  esac
done
"#;
    let mut child = Command::new("/bin/sh")
        .args(["-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let stdin = child.stdin.take();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    CodexSession {
        child: Some(child),
        code_mode_host: None,
        stdin,
        stdout,
        stderr_drain: None,
        stderr_tail: Default::default(),
        cwd: std::env::temp_dir(),
        model: None,
        effort: None,
        resume_thread_id: Some("expired-thread".into()),
        require_native_resume,
        thread_id: None,
        next_request_id: 1,
        initialized: false,
        plan_collaboration_mode: None,
        policy: PermissionPolicy::confirm_changes(),
        charter_prompt: None,
        run_event_channel: None,
        run_events: None,
    }
}

#[cfg(unix)]
#[tokio::test]
async fn child_completion_does_not_finish_parent_turn() {
    let script = r#"
IFS= read -r request
printf '%s\n' \
  '{"id":1,"result":{"turn":{"id":"parent-turn"}}}' \
  '{"method":"turn/started","params":{"threadId":"child","turn":{"id":"child-turn"}}}' \
  '{"method":"item/agentMessage/delta","params":{"threadId":"child","turnId":"child-turn","delta":"Child summary"}}' \
  '{"method":"item/completed","params":{"threadId":"child","turnId":"child-turn","item":{"type":"agentMessage","phase":"final_answer","text":"Child summary"}}}' \
  '{"method":"turn/completed","params":{"threadId":"child","turn":{"id":"child-turn","status":"completed"}}}' \
  '{"method":"turn/completed","params":{"threadId":"parent","turn":{"id":"previous-turn","status":"completed"}}}' \
  '{"method":"item/agentMessage/delta","params":{"threadId":"parent","turnId":"parent-turn","delta":"Parent evidence"}}' \
  '{"method":"item/completed","params":{"threadId":"parent","turnId":"parent-turn","item":{"type":"agentMessage","phase":"final_answer","text":"Parent evidence\n**Verdict:** PASS"}}}' \
  '{"method":"turn/completed","params":{"threadId":"parent","turn":{"id":"parent-turn","status":"completed"}}}'
"#;
    let mut session = initialized_session(script);
    let question_slot = QuestionSlot::default();
    let permission_slot = PermissionSlot::default();
    let interrupt_slot = InterruptSlot::default();
    let response = tokio::time::timeout(
        Duration::from_secs(3),
        session.send_turn(
            "Verify the phase",
            &[],
            None,
            &question_slot,
            &permission_slot,
            &interrupt_slot,
            None,
            false,
        ),
    )
    .await
    .unwrap()
    .unwrap();

    assert_eq!(response.text, "Parent evidence");
    assert_eq!(response.result, "Parent evidence\n**Verdict:** PASS");
    assert_eq!(
        crate::run_executor::extract_verdict(&response.result),
        Some(crate::run_executor::RunVerdict::Pass)
    );
}

#[cfg(unix)]
fn initialized_session(script: &str) -> CodexSession {
    let mut child = Command::new("/bin/sh")
        .args(["-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    CodexSession {
        stdin: child.stdin.take(),
        stdout: BufReader::new(child.stdout.take().unwrap()),
        child: Some(child),
        code_mode_host: None,
        stderr_drain: None,
        stderr_tail: Default::default(),
        cwd: std::env::temp_dir(),
        model: None,
        effort: None,
        resume_thread_id: None,
        thread_id: Some("parent".into()),
        next_request_id: 1,
        initialized: true,
        require_native_resume: false,
        plan_collaboration_mode: None,
        policy: PermissionPolicy::confirm_changes(),
        charter_prompt: None,
        run_event_channel: None,
        run_events: None,
    }
}

#[cfg(unix)]
#[tokio::test]
async fn stop_interrupts_a_pending_codex_question() {
    let script = r#"
IFS= read -r start
printf '%s\n' \
  '{"id":1,"result":{"turn":{"id":"parent-turn"}}}' \
  '{"id":7,"method":"item/tool/requestUserInput","params":{"questions":[{"id":"scope","question":"Which scope?","options":[{"label":"Small"}]}]}}'
IFS= read -r stop
case "$stop" in
    *turn/interrupt*)
        printf '%s\n' '{"method":"turn/completed","params":{"threadId":"parent","turn":{"id":"parent-turn","status":"interrupted"}}}' ;;
    *) exit 1 ;;
esac
"#;
    let mut session = initialized_session(script);
    let questions = QuestionSlot::default();
    let permissions = PermissionSlot::default();
    let interrupts = InterruptSlot::default();

    let turn = session.send_turn(
        "Ask for a choice",
        &[],
        None,
        &questions,
        &permissions,
        &interrupts,
        None,
        false,
    );
    let stop = async {
        while questions.lock().unwrap().is_none() {
            tokio::task::yield_now().await;
        }
        interrupts.lock().unwrap().take().unwrap().send(()).unwrap();
    };
    let (result, ()) =
        tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(turn, stop) })
            .await
            .expect("Stop should release a parked turn");
    assert!(matches!(result, Err(AppError::TurnStopped)));
    assert!(questions.lock().unwrap().is_none());
}

#[test]
fn streamed_deltas_coalesce_without_crossing_content_boundaries() {
    let mut blocks = Vec::new();

    append_text_block(&mut blocks, "I");
    append_text_block(&mut blocks, "'ll check");
    blocks.push(ContentBlockRecord::ToolUse {
        name: "Bash".into(),
        input: r#"{"command":"pwd"}"#.into(),
    });
    append_text_block(&mut blocks, "Done");
    append_text_block(&mut blocks, ".");
    append_thinking_block(&mut blocks, "Need");
    append_thinking_block(&mut blocks, " verify");

    assert_eq!(blocks.len(), 4);
    assert!(matches!(
        &blocks[0],
        ContentBlockRecord::Text { text } if text == "I'll check"
    ));
    assert!(matches!(
        &blocks[1],
        ContentBlockRecord::ToolUse { name, .. } if name == "Bash"
    ));
    assert!(matches!(
        &blocks[2],
        ContentBlockRecord::Text { text } if text == "Done."
    ));
    assert!(matches!(
        &blocks[3],
        ContentBlockRecord::Thinking { thinking } if thinking == "Need verify"
    ));
}

#[test]
fn maps_codex_command_item_to_loopdeck_bash_tool() {
    let (name, input) = tool_from_item(&json!({
        "type": "commandExecution",
        "id": "item-1",
        "command": "cargo test",
        "cwd": "/repo"
    }))
    .expect("tool");
    assert_eq!(name, "Bash");
    assert_eq!(input["command"], "cargo test");
    assert_eq!(input["cwd"], "/repo");
}

#[test]
fn maps_codex_questions_to_existing_ui_shape() {
    let questions = codex_questions(&json!({
        "questions": [{
            "id": "scope",
            "header": "Scope",
            "question": "Which scope?",
            "options": [{"label": "Small", "description": "Minimal change"}]
        }]
    }));
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].question, "Which scope?");
    assert_eq!(questions[0].options[0].label, "Small");
}

#[test]
fn first_turn_prompt_requires_structured_user_questions() {
    let prompt = first_turn_prompt(None, "Inspect the repository.");

    assert!(prompt.contains(CODEX_INTERACTION_GUIDANCE));
    assert!(prompt.ends_with("Inspect the repository."));
}

#[test]
fn first_turn_prompt_keeps_charter_before_interaction_guidance() {
    let prompt = first_turn_prompt(Some("You are the planning agent.".into()), "Plan the work.");

    assert!(prompt.starts_with("You are the planning agent."));
    assert!(
        prompt.find(CODEX_INTERACTION_GUIDANCE).unwrap() < prompt.find("Plan the work.").unwrap()
    );
}

#[test]
fn request_ids_preserve_strings_and_numbers() {
    assert_eq!(display_request_id(&json!("req-1")), "req-1");
    assert_eq!(display_request_id(&json!(42)), "42");
}

#[test]
fn initialize_opts_into_experimental_api_for_collaboration_discovery() {
    let params = initialize_params();

    assert_eq!(params["clientInfo"]["name"], "loopdeck");
    assert_eq!(params["capabilities"]["experimentalApi"], true);
}

#[test]
fn app_server_enables_default_mode_user_questions() {
    let args = app_server_args(Some("http://127.0.0.1:1234"));

    assert_eq!(
        args,
        vec![
            "app-server",
            "--enable",
            "default_mode_request_user_input",
            "--enable",
            "code_mode_host",
            "--code-mode-host",
            "http://127.0.0.1:1234",
            "--listen",
            "stdio://",
        ]
    );

    assert_eq!(
        app_server_args(None),
        vec![
            "app-server",
            "--enable",
            "default_mode_request_user_input",
            "--listen",
            "stdio://",
        ]
    );
}

#[test]
fn finds_code_mode_host_beside_native_codex_binary() {
    let dir = std::env::temp_dir().join(format!("loopdeck-codex-host-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create test directory");
    let codex = dir.join("codex");
    let host = dir.join(if cfg!(windows) {
        "codex-code-mode-host.exe"
    } else {
        "codex-code-mode-host"
    });
    std::fs::write(&codex, "codex").expect("create codex fixture");
    std::fs::write(&host, "host").expect("create host fixture");

    assert_eq!(
        code_mode_host_binary(&codex).expect("find sibling host"),
        std::fs::canonicalize(&host).expect("canonicalize sibling host")
    );

    std::fs::remove_dir_all(dir).expect("remove test directory");
}

#[cfg(unix)]
#[test]
fn finds_code_mode_host_from_npm_launcher_symlink() {
    use std::os::unix::fs::symlink;

    let dir = std::env::temp_dir().join(format!("loopdeck-codex-npm-{}", uuid::Uuid::new_v4()));
    let package = dir.join("package");
    let launcher = package.join("bin/codex.js");
    let host =
        package.join("node_modules/@openai/codex-fixture/vendor/native/bin/codex-code-mode-host");
    let path_entry = dir.join("path/codex");
    std::fs::create_dir_all(launcher.parent().expect("launcher parent"))
        .expect("create launcher directory");
    std::fs::create_dir_all(host.parent().expect("host parent")).expect("create host directory");
    std::fs::create_dir_all(path_entry.parent().expect("path-entry parent"))
        .expect("create path-entry directory");
    std::fs::write(&launcher, "launcher").expect("create launcher fixture");
    std::fs::write(&host, "host").expect("create host fixture");
    symlink(&launcher, &path_entry).expect("link launcher into PATH");

    assert_eq!(
        code_mode_host_binary(&path_entry).expect("find npm host"),
        std::fs::canonicalize(&host).expect("canonicalize npm host")
    );

    std::fs::remove_dir_all(dir).expect("remove test directory");
}

#[test]
fn accepts_only_local_code_mode_endpoints() {
    assert!(is_safe_code_mode_endpoint("grpc://127.0.0.1:43127"));
    assert!(is_safe_code_mode_endpoint("http://127.0.0.1:43127"));
    assert!(!is_safe_code_mode_endpoint("ws://127.0.0.1:43127"));
    assert!(!is_safe_code_mode_endpoint("grpc://localhost:43127"));
    assert!(!is_safe_code_mode_endpoint("grpc://192.168.1.10:43127"));
}

#[test]
fn turn_start_routes_commands_and_edits_through_loopdeck_approval() {
    let params = turn_start_params(TurnStart {
        thread_id: "thread-1",
        text: "Make the change",
        attachments: &[],
        cwd: Path::new("/repo"),
        model: Some("gpt-test"),
        effort: Some("high"),
        collaboration_mode: None,
        sandbox: TurnSandbox::ReadOnly,
    });

    assert_eq!(params["approvalPolicy"], "on-request");
    assert_eq!(params["sandboxPolicy"]["type"], "readOnly");
    assert_eq!(params["model"], "gpt-test");
    assert_eq!(params["effort"], "high");
}

#[test]
fn autonomous_turn_uses_worktree_write_without_host_approval() {
    let params = turn_start_params(TurnStart {
        thread_id: "thread-1",
        text: "Run the unattended loop",
        attachments: &[],
        cwd: Path::new("/repo"),
        model: None,
        effort: None,
        collaboration_mode: None,
        sandbox: TurnSandbox::WorkspaceWrite,
    });

    assert_eq!(params["approvalPolicy"], "on-request");
    assert_eq!(params["sandboxPolicy"]["type"], "workspaceWrite");
}

#[test]
fn turn_start_omits_empty_model_and_effort_overrides() {
    let params = turn_start_params(TurnStart {
        thread_id: "thread-1",
        text: "Inspect",
        attachments: &[],
        cwd: Path::new("/repo"),
        model: Some(""),
        effort: Some(""),
        collaboration_mode: None,
        sandbox: TurnSandbox::ReadOnly,
    });

    assert!(params.get("model").is_none());
    assert!(params.get("effort").is_none());
}

#[test]
fn turn_start_input_is_text_only_without_attachments() {
    let params = turn_start_params(TurnStart {
        thread_id: "thread-1",
        text: "Inspect",
        attachments: &[],
        cwd: Path::new("/repo"),
        model: None,
        effort: None,
        collaboration_mode: None,
        sandbox: TurnSandbox::ReadOnly,
    });

    assert_eq!(
        params["input"],
        json!([{ "type": "text", "text": "Inspect" }])
    );
}

#[test]
fn turn_start_appends_image_input_items_as_data_urls() {
    let attachments = [Attachment {
        media_type: "image/png".to_owned(),
        data: "Zm9v".to_owned(),
    }];
    let params = turn_start_params(TurnStart {
        thread_id: "thread-1",
        text: "What is this?",
        attachments: &attachments,
        cwd: Path::new("/repo"),
        model: None,
        effort: None,
        collaboration_mode: None,
        sandbox: TurnSandbox::ReadOnly,
    });

    assert_eq!(
        params["input"],
        json!([
            { "type": "text", "text": "What is this?" },
            { "type": "image", "url": "data:image/png;base64,Zm9v" }
        ])
    );
}

#[test]
fn file_approval_uses_proposed_changes_from_started_item() {
    let mut item_tools = HashMap::new();
    item_tools.insert(
        "item-1".to_owned(),
        (
            "Edit".to_owned(),
            json!({ "changes": [{ "path": "src/main.rs", "kind": "update" }] }),
        ),
    );

    let (name, input) = approval_tool_context(
        "item/fileChange/requestApproval",
        &json!({
            "itemId": "item-1",
            "reason": "Apply the requested fix"
        }),
        &item_tools,
    );

    assert_eq!(name, "Edit");
    assert_eq!(input["changes"][0]["path"], "src/main.rs");
}

#[test]
fn file_approval_fallback_preserves_request_context() {
    let (name, input) = approval_tool_context(
        "item/fileChange/requestApproval",
        &json!({
            "itemId": "item-1",
            "reason": "Write outside the current root",
            "grantRoot": "/other"
        }),
        &HashMap::new(),
    );

    assert_eq!(name, "Edit");
    assert_eq!(input["reason"], "Write outside the current root");
    assert_eq!(input["grantRoot"], "/other");
}

#[test]
fn confirm_changes_parks_safe_codex_requests_for_the_user() {
    let decision = automatic_permission_decision(
        &PermissionPolicy::confirm_changes(),
        "Bash",
        &json!({ "command": "cargo test" }),
    );

    assert!(decision.is_none());
}

#[test]
fn autonomous_mode_auto_allows_safe_codex_requests() {
    let policy = PermissionPolicy::with_mode(crate::permission::PermissionMode::Autonomous);
    let decision =
        automatic_permission_decision(&policy, "Bash", &json!({ "command": "cargo test" }));

    assert_eq!(decision, Some(Decision::Allow));
}

#[test]
fn autonomous_mode_cannot_bypass_destructive_floor() {
    let policy = PermissionPolicy::with_mode(crate::permission::PermissionMode::Autonomous);
    let decision =
        automatic_permission_decision(&policy, "Bash", &json!({ "command": "rm -rf /" }));

    assert!(matches!(decision, Some(Decision::Deny(_))));
}

#[cfg(unix)]
#[tokio::test]
async fn automatic_decisions_reach_the_run_audit() {
    use crate::operational_store::permission_decisions::{audit_for_run, PermissionRecorder};
    use crate::provider_normalize::RunEventChannel;

    let script = r#"
IFS= read -r start
printf '%s\n' \
  '{"id":1,"result":{"turn":{"id":"parent-turn"}}}' \
  '{"id":7,"method":"item/commandExecution/requestApproval","params":{"itemId":"a","command":"sudo rm -rf /"}}'
IFS= read -r denied
printf '%s\n' '{"id":8,"method":"item/commandExecution/requestApproval","params":{"itemId":"b","command":"cargo test"}}'
IFS= read -r allowed
printf '%s\n' '{"method":"turn/completed","params":{"threadId":"parent","turn":{"id":"parent-turn","status":"completed"}}}'
"#;
    let project = std::env::temp_dir().join(format!("codex-audit-{}", uuid::Uuid::new_v4()));
    let mut session = initialized_session(script);
    session.policy = PermissionPolicy::with_mode(crate::permission::PermissionMode::Autonomous);
    session.attach_run_events(
        RunEventChannel::new("run", tauri::ipc::Channel::new(|_| Ok(())))
            .with_permissions(PermissionRecorder::new(&project, "run", "spec/a", 1)),
    );
    let events = tauri::ipc::Channel::new(|_| Ok(()));
    tokio::time::timeout(
        Duration::from_secs(10),
        session.send_message_streaming(
            "Run the checks",
            &[],
            &events,
            &crate::claude_session::ParkSlots {
                question: &QuestionSlot::default(),
                permission: &PermissionSlot::default(),
                plan: &Default::default(),
            },
            &InterruptSlot::default(),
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
