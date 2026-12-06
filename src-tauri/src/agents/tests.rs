use super::{
    apply_agent_config, extract_task_from_tool_result, extract_task_from_tool_use,
    parse_ask_user_questions, parse_exit_plan, parse_response, parse_stream_line, AssistantMessage,
    ContentBlock, ContentBlockRecord, ControlResponsePayload, ResponseAccumulator, StreamEvent,
    TokenBudget, DEFAULT_MODEL,
};
use crate::config::AgentConfig;

use std::process::Command;

#[test]
fn test_parse_response_extracts_text_blocks() {
    let ndjson = concat!(
        r#"{"type":"system","subtype":"init"}"#,
        "\n",
        r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Hello "}]}, "session_id":"session_id"}"#,
        "\n",
        r#"{"type":"assistant","message":{"content":[{"type":"text","text":"world"}]}, "session_id":"session_id"}"#,
        "\n",
        r#"{"type":"result","result":"Hello world","is_error":false,"duration_ms":1500,"usage":{"input_tokens":100,"output_tokens":20},"total_cost_usd":0.005}"#,
    );

    let response = parse_response(ndjson).expect("should parse");

    assert_eq!(response.text, "Hello world");
    assert_eq!(response.result, "Hello world");
    assert!(!response.is_error);
    assert_eq!(response.duration_ms, 1500);

    let usage = response.usage.expect("should have usage");
    assert_eq!(usage.input_tokens, 100);
    assert_eq!(usage.output_tokens, 20);
    assert_eq!(usage.total_cost_usd, 0.005);
}

#[test]
fn test_deser_single_text_block() {
    let json = r#"{"type":"text","text":"hi"}"#;
    let block: ContentBlock = serde_json::from_str(json).expect("parse text block");
    match block {
        ContentBlock::Text { text } => assert_eq!(text, "hi"),
        other => panic!("expected Text, got {:?}", other),
    }
}

#[test]
fn test_deser_tool_use_block_captures_name_and_input() {
    // Regression guard for the silent-activity bug: tool_use blocks must
    // parse their `name` and `input` so the streaming UI can show live
    // activity during agentic turns. If this regresses to a unit variant,
    // long turns show only a spinner again.
    let json =
        r#"{"type":"tool_use","id":"toolu_01","name":"Read","input":{"file_path":"/a/b.rs"}}"#;
    let block: ContentBlock = serde_json::from_str(json).expect("parse tool_use block");
    match block {
        ContentBlock::ToolUse { name, input } => {
            assert_eq!(name, "Read");
            assert_eq!(input["file_path"], "/a/b.rs");
        }
        other => panic!("expected ToolUse, got {:?}", other),
    }
}

#[test]
fn test_deser_tool_use_block_handles_missing_input() {
    // `input` defaults to an empty object — a tool_use without input must
    // not fail to parse (would drop the whole assistant message).
    let json = r#"{"type":"tool_use","id":"toolu_02","name":"Bash"}"#;
    let block: ContentBlock = serde_json::from_str(json).expect("parse tool_use block");
    match block {
        ContentBlock::ToolUse { name, input } => {
            assert_eq!(name, "Bash");
            assert!(input.is_object());
            assert!(input.as_object().unwrap().is_empty());
        }
        other => panic!("expected ToolUse, got {:?}", other),
    }
}

#[test]
fn test_deser_assistant_with_thinking_and_text() {
    let json = r#"{"type":"assistant","message":{"content":[
        {"type":"thinking","thinking":"I should greet the user"},
        {"type":"text","text":"hi"}
    ]},"session_id":"session_id"}"#;
    let event: StreamEvent = serde_json::from_str(json).expect("parse event");
    match event {
        StreamEvent::Assistant {
            message,
            session_id,
        } => {
            assert_eq!(
                message.content.len(),
                2,
                "expected 2 content blocks, got {:?}",
                message.content
            );
            assert!(!session_id.is_empty());
        }
        other => panic!("expected Assistant, got {:?}", other),
    }
}

#[test]
fn test_parse_response_captures_thinking() {
    // NDJSON = each JSON object on a SINGLE line, no pretty-printing
    let ndjson = concat!(
        r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"I should greet the user"},{"type":"text","text":"hi"}]}, "session_id":"session_id"}"#,
        "\n",
        r#"{"type":"result","result":"hi","is_error":false,"duration_ms":42}"#,
    );

    let response = parse_response(ndjson).expect("should parse");

    assert_eq!(response.text, "hi");
    assert_eq!(
        response.thinking.as_deref(),
        Some("I should greet the user")
    );
}

#[test]
fn test_parse_response_empty_input() {
    assert!(parse_response("").is_none());
    assert!(parse_response("garbage\n").is_none());
}

/// Regression guard for the stall: a `control_request` line MUST parse into
/// `StreamEvent::ControlRequest` (with its `request_id`), not fall through
/// to `None`. Before this variant existed, the read loop skipped these lines
/// silently and Claude hung waiting for a response that was never coming.
#[test]
fn test_parse_control_request_from_prd_sample() {
    // Verbatim shape from the PRD's "Sample → Event" block.
    let line = r#"{"type":"control_request","request_id":"4cce7fc0-bcde-4297-9689-ebd53b1ada0e","request":{"subtype":"can_use_tool","tool_name":"Bash","display_name":"Bash","input":{"command":"which golangci-lint 2>/dev/null && golangci-lint --version 2>/dev/null || echo \"golangci-lint not installed locally (will run in CI)\"","description":"Check golangci-lint availability"},"description":"Check golangci-lint availability","permission_suggestions":[{"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"golangci-lint --version"}],"behavior":"allow","destination":"localSettings"}],"decision_reason_type":"subcommandResults","tool_use_id":"call_01_pOZIcY2erlyvGrQqTLMT0680"}}"#;

    let event = parse_stream_line(line).expect("control_request must parse");
    match event {
        StreamEvent::ControlRequest {
            request_id,
            request,
        } => {
            assert_eq!(request_id, "4cce7fc0-bcde-4297-9689-ebd53b1ada0e");
            assert_eq!(request.subtype, "can_use_tool");
            assert_eq!(request.tool_name, "Bash");
            let cmd = request.input["command"].as_str().expect("command field");
            assert!(cmd.contains("golangci-lint"));
            assert_eq!(
                request.tool_use_id.as_deref(),
                Some("call_01_pOZIcY2erlyvGrQqTLMT0680")
            );
        }
        other => panic!("expected ControlRequest, got {other:?}"),
    }
}

#[test]
fn test_parse_control_request_lenient_on_missing_fields() {
    // A minimal request must still parse — serde ignores unknown fields and
    // defaults the optional ones so a malformed/abbreviated request can't
    // take down the read loop.
    let line = r#"{"type":"control_request","request_id":"req-1","request":{"tool_name":"Edit","input":{"file_path":"/a.rs"}}}"#;
    let event = parse_stream_line(line).expect("minimal control_request must parse");
    match event {
        StreamEvent::ControlRequest {
            request_id,
            request,
        } => {
            assert_eq!(request_id, "req-1");
            assert_eq!(request.subtype, "", "missing subtype → empty default");
            assert_eq!(request.tool_name, "Edit");
            assert!(request.tool_use_id.is_none());
        }
        other => panic!("expected ControlRequest, got {other:?}"),
    }
}

#[test]
fn test_parse_control_request_input_defaults_to_empty_object() {
    // No `input` at all → empty object, so downstream `input[...]` lookups
    // are safe (mirrors the tool_use input default).
    let line = r#"{"type":"control_request","request_id":"req-2","request":{"tool_name":"Bash"}}"#;
    let event = parse_stream_line(line).expect("control_request must parse");
    match event {
        StreamEvent::ControlRequest { request, .. } => {
            assert!(request.input.is_object());
            assert!(request.input.as_object().unwrap().is_empty());
        }
        other => panic!("expected ControlRequest, got {other:?}"),
    }
}

// ── control protocol (control_response — claude's reply to OUR requests) ──

/// Regression guard for the "write succeeded ⇒ assume the mode switch
/// succeeded" gap: a `control_response` with `subtype: "success"` must
/// parse into `StreamEvent::ControlResponse` with the matching
/// `request_id`, so `write_set_permission_mode` can confirm it against
/// the request it just sent.
#[test]
fn test_parse_control_response_success() {
    let line = r#"{"type":"control_response","response":{"subtype":"success","request_id":"set-mode-abc"}}"#;
    let event = parse_stream_line(line).expect("control_response must parse");
    match event {
        StreamEvent::ControlResponse { response } => {
            assert_eq!(response.subtype, "success");
            assert_eq!(response.request_id, "set-mode-abc");
            assert!(response.error.is_none());
        }
        other => panic!("expected ControlResponse, got {other:?}"),
    }
}

/// The installed CLI has explicit `set_permission_mode` rejection paths
/// (e.g. "onSetPermissionMode callback not registered") that reply with
/// `subtype: "error"` + a human-readable `error` string — this must
/// parse so `write_set_permission_mode` can surface the real reason
/// instead of assuming success.
#[test]
fn test_parse_control_response_error_carries_reason() {
    let line = r#"{"type":"control_response","response":{"subtype":"error","request_id":"set-mode-xyz","error":"onSetPermissionMode callback not registered"}}"#;
    let event = parse_stream_line(line).expect("control_response must parse");
    match event {
        StreamEvent::ControlResponse { response } => {
            assert_eq!(response.subtype, "error");
            assert_eq!(response.request_id, "set-mode-xyz");
            assert_eq!(
                response.error.as_deref(),
                Some("onSetPermissionMode callback not registered")
            );
        }
        other => panic!("expected ControlResponse, got {other:?}"),
    }
}

/// A minimal/malformed control_response (missing fields) must still
/// parse — lenient defaults so an unrecognized shape can't panic the
/// read loop, mirroring `test_parse_control_request_lenient_on_missing_fields`.
#[test]
fn test_parse_control_response_lenient_on_missing_fields() {
    let line = r#"{"type":"control_response","response":{}}"#;
    let event = parse_stream_line(line).expect("control_response must parse");
    match event {
        StreamEvent::ControlResponse { response } => {
            assert_eq!(response.subtype, "");
            assert_eq!(response.request_id, "");
            assert!(response.error.is_none());
        }
        other => panic!("expected ControlResponse, got {other:?}"),
    }
}

#[test]
fn test_control_response_allow_shape_matches_protocol() {
    // The exact wire shape Claude expects (PRD "Sample → Response").
    let input = serde_json::json!({ "command": "cargo test" });
    let payload =
        ControlResponsePayload::allow("4cce7fc0-bcde-4297-9689-ebd53b1ada0e", input.clone());
    let json = payload.to_json();
    assert_eq!(json["type"], "control_response");
    assert_eq!(json["response"]["subtype"], "success");
    assert_eq!(
        json["response"]["request_id"],
        "4cce7fc0-bcde-4297-9689-ebd53b1ada0e"
    );
    assert_eq!(json["response"]["response"]["behavior"], "allow");
    assert_eq!(json["response"]["response"]["updatedInput"], input);
    // Allow carries no message.
    assert!(
        json["response"]["response"]["message"].is_null(),
        "allow must not carry a message"
    );
}

#[test]
fn test_control_response_deny_carries_reason() {
    let payload =
        ControlResponsePayload::deny("req-9", "destructive command blocked by policy floor");
    let json = payload.to_json();
    assert_eq!(json["response"]["request_id"], "req-9");
    assert_eq!(json["response"]["response"]["behavior"], "deny");
    assert_eq!(
        json["response"]["response"]["message"],
        "destructive command blocked by policy floor"
    );
}

#[test]
fn test_control_response_allow_with_updated_input_shape() {
    // The AskUserQuestion response: same envelope as allow(), but the inner
    // `response` carries `behavior: "allow"` + `updatedInput` (the rewritten
    // tool input, here with the user's answers merged in). This is the exact
    // shape Claude expects per the "Handle approvals and user input" docs.
    let updated = serde_json::json!({
        "questions": [{"question": "Repo?", "header": "GitHub", "options": [], "multiSelect": false}],
        "answers": { "Repo?": "suprie/ngopi-yuk" }
    });
    let payload = ControlResponsePayload::allow_with_updated_input("req-q", updated.clone());
    let json = payload.to_json();

    // Envelope unchanged.
    assert_eq!(json["type"], "control_response");
    assert_eq!(json["response"]["subtype"], "success");
    assert_eq!(json["response"]["request_id"], "req-q");

    // Inner response carries both behavior and the rewritten input.
    assert_eq!(json["response"]["response"]["behavior"], "allow");
    assert_eq!(json["response"]["response"]["updatedInput"], updated);
    // Must NOT carry a `message` (that's the deny path).
    assert!(
        json["response"]["response"]["message"].is_null(),
        "allow-with-updatedInput must not carry a message"
    );
}

#[test]
fn test_plain_allow_echoes_original_input() {
    // Regression guard for the CLI's response schema: every allow must
    // carry `updatedInput`, even when the policy made no rewrite. A bare
    // `{"behavior":"allow"}` is rejected before the tool runs.
    let input = serde_json::json!({ "command": "cargo test" });
    let json = ControlResponsePayload::allow("req-a", input.clone()).to_json();
    assert_eq!(json["response"]["response"]["updatedInput"], input);
}

#[test]
fn test_parse_ask_user_questions_extracts_structured_options() {
    // A realistic AskUserQuestion input: the questions array carries
    // question/header/options/multiSelect each. We extract them into
    // structured specs so the UI can render option buttons directly.
    let input = serde_json::json!({
        "questions": [
            {
                "question": "Where should I push this repo?",
                "header": "GitHub Repo",
                "options": [
                    {"label": "suprie/ngopi-yuk", "description": "personal account"},
                    {"label": "Create new org repo", "description": "you provide org/repo"}
                ],
                "multiSelect": false
            }
        ]
    });
    let specs = parse_ask_user_questions(&input);
    assert_eq!(specs.len(), 1);
    let q = &specs[0];
    assert_eq!(q.question, "Where should I push this repo?");
    assert_eq!(q.header, "GitHub Repo");
    assert!(!q.multi_select);
    assert_eq!(q.options.len(), 2);
    assert_eq!(q.options[0].label, "suprie/ngopi-yuk");
    assert_eq!(q.options[1].description, "you provide org/repo");
}

#[test]
fn test_parse_ask_user_questions_lenient_on_bad_shape() {
    // Missing questions array / wrong type / malformed entry: never panic,
    // just return an empty (or partial) vec. The caller falls back to deny.
    assert!(parse_ask_user_questions(&serde_json::json!({})).is_empty());
    assert!(parse_ask_user_questions(&serde_json::json!({"questions": "nope"})).is_empty());
    // A malformed entry is skipped; a well-formed one alongside it survives.
    let mixed = serde_json::json!({
        "questions": [
            {"question": "ok", "header": "h", "options": [], "multiSelect": true},
            {"wrong": "shape"}
        ]
    });
    let specs = parse_ask_user_questions(&mixed);
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].question, "ok");
}

#[test]
fn test_parse_exit_plan_extracts_plan_text() {
    let input = serde_json::json!({ "plan": "1. Read the file\n2. Edit it" });
    assert_eq!(
        parse_exit_plan(&input).as_deref(),
        Some("1. Read the file\n2. Edit it")
    );
}

#[test]
fn test_parse_exit_plan_trims_whitespace() {
    let input = serde_json::json!({ "plan": "  do the thing  \n" });
    assert_eq!(parse_exit_plan(&input).as_deref(), Some("do the thing"));
}

#[test]
fn test_parse_exit_plan_none_on_missing_or_blank() {
    assert!(parse_exit_plan(&serde_json::json!({})).is_none());
    assert!(parse_exit_plan(&serde_json::json!({"plan": ""})).is_none());
    assert!(parse_exit_plan(&serde_json::json!({"plan": "   "})).is_none());
    assert!(parse_exit_plan(&serde_json::json!({"plan": 42})).is_none());
}

#[test]
fn test_parse_tool_result_extracts_task_create() {
    // The headline case from the user's sample JSON: a `type: "user"`
    // tool-result carrying `tool_use_result.task`. Must parse into a
    // `StreamEvent::ToolResult` whose extracted `TaskRecord` carries the
    // id + subject + "created" status (mined from the text content).
    let line = r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"call_e944","type":"tool_result","content":"Task #10 created successfully: Test truncate helper (list.go)"}]},"tool_use_result":{"task":{"id":"10","subject":"Test truncate helper (list.go)"}}}"#;
    let event = parse_stream_line(line).expect("tool-result line must parse");
    let task = extract_task_from_tool_result(&event).expect("task must extract");
    assert_eq!(task.id, "10");
    assert_eq!(task.subject, "Test truncate helper (list.go)");
    assert_eq!(task.status, "created");
}

#[test]
fn test_parse_tool_result_mines_update_verb() {
    // An update carries the same task shape but the text says "updated" —
    // the status field must reflect that, not default or mis-classify.
    let line = r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"Task #3 updated"}]},"tool_use_result":{"task":{"id":"3","subject":"Wire up the thing"}}}"#;
    let event = parse_stream_line(line).expect("update line must parse");
    let task = extract_task_from_tool_result(&event).expect("task must extract");
    assert_eq!(task.id, "3");
    assert_eq!(task.status, "updated");
}

#[test]
fn test_parse_tool_result_handles_array_content_shape() {
    // Claude sometimes emits tool_result `content` as an array of text
    // blocks rather than a plain string. The verb mining must handle both.
    let line = r#"{"type":"user","message":{"content":[{"type":"tool_result","content":[{"type":"text","text":"Task #1 completed"}]}]},"tool_use_result":{"task":{"id":"1","subject":"Done thing"}}}"#;
    let event = parse_stream_line(line).expect("array-content line must parse");
    let task = extract_task_from_tool_result(&event).expect("task must extract");
    assert_eq!(task.status, "completed");
}

#[test]
fn test_parse_tool_result_without_task_returns_none() {
    // The common case: a tool result that is NOT a task (file read,
    // command output). It still parses as `StreamEvent::ToolResult` (so
    // the read loop doesn't skip it), but extracts no task — keeping task
    // logic from firing on unrelated tool results.
    let line = r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"(Bash completed with no output)"}]},"tool_use_result":{}}"#;
    let event = parse_stream_line(line).expect("non-task result must still parse");
    assert!(extract_task_from_tool_result(&event).is_none());
}

#[test]
fn test_accumulator_collects_tasks_in_arrival_order() {
    // Two task events in one turn must both land on the accumulated
    // `AgentResponse.tasks`, in arrival order — this is what gets persisted
    // on the `ConversationTurn`.
    let mut acc = ResponseAccumulator::new();
    let create = parse_stream_line(
        r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"Task #1 created: A"}]},"tool_use_result":{"task":{"id":"1","subject":"A"}}}"#,
    ).unwrap();
    let update = parse_stream_line(
        r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"Task #1 updated"}]},"tool_use_result":{"task":{"id":"1","subject":"A"}}}"#,
    ).unwrap();
    let _ = acc.ingest_event(create);
    let _ = acc.ingest_event(update);
    // Drive a Result so finish() returns Some.
    let _ = acc.ingest_event(StreamEvent::Result {
        result: "done".into(),
        is_error: false,
        duration_ms: 1,
        total_cost_usd: None,
        usage: None,
    });
    let resp = acc.finish().expect("finish must produce a response");
    assert_eq!(resp.tasks.len(), 2);
    assert_eq!(resp.tasks[0].status, "created");
    assert_eq!(resp.tasks[1].status, "updated");
}

#[test]
fn test_extract_task_from_tool_use_status_transitions() {
    // `TaskUpdate` carries its state change in the call input, not the
    // result. The helper must parse `taskId` + `status` (+ optional subject)
    // off the structured input. This is the path that was previously dropped
    // entirely — the regression this test guards.
    let inp = serde_json::json!({"taskId": "1", "status": "in_progress"});
    let task = extract_task_from_tool_use("TaskUpdate", &inp)
        .expect("TaskUpdate input must extract a task");
    assert_eq!(task.id, "1");
    assert_eq!(task.status, "in_progress");
    // subject is absent on a status-only update — empty here, merged in the UI
    assert_eq!(task.subject, "");

    // Completed transition.
    let inp = serde_json::json!({"taskId": "2", "status": "completed"});
    let task = extract_task_from_tool_use("TaskUpdate", &inp).unwrap();
    assert_eq!(task.status, "completed");

    let inp = serde_json::json!({"taskId": "3", "status": "in_progress", "subject": "New title"});
    let task = extract_task_from_tool_use("TaskUpdate", &inp).unwrap();
    assert_eq!(task.subject, "New title");

    // Non-TaskUpdate tools (incl. TaskCreate, whose input has no id) → None.
    assert!(extract_task_from_tool_use("TaskCreate", &serde_json::json!({})).is_none());
    assert!(extract_task_from_tool_use("Read", &serde_json::json!({"file_path": "/a"})).is_none());
    // Missing taskId → None.
    assert!(
        extract_task_from_tool_use("TaskUpdate", &serde_json::json!({"status": "completed"}))
            .is_none()
    );
}

#[test]
fn test_accumulator_collects_task_update_from_tool_use_input() {
    // The realistic wire shape: a `TaskCreate` lands via a tool RESULT
    // (carrying id+subject), then a `TaskUpdate` lands via a tool_use INPUT
    // (carrying the new status). Before the fix, the update was silently
    // dropped because its result carried no task payload — so both must now
    // land on `AgentResponse.tasks` in arrival order.
    let mut acc = ResponseAccumulator::new();
    // Create: tool_use_result.task (id + subject), status mined as "created".
    let create = parse_stream_line(
        r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"Task #1 created: A"}]},"tool_use_result":{"task":{"id":"1","subject":"A"}}}"#,
    ).unwrap();
    let update = parse_stream_line(
        r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_1","name":"TaskUpdate","input":{"taskId":"1","status":"completed"}}]},"session_id":"s"}"#,
    ).unwrap();
    let _ = acc.ingest_event(create);
    let _ = acc.ingest_event(update);
    let _ = acc.ingest_event(StreamEvent::Result {
        result: "done".into(),
        is_error: false,
        duration_ms: 1,
        total_cost_usd: None,
        usage: None,
    });
    let resp = acc.finish().expect("finish must produce a response");
    assert_eq!(resp.tasks.len(), 2);
    assert_eq!(resp.tasks[0].id, "1");
    assert_eq!(resp.tasks[0].status, "created");
    // The update landed — status from the call input, subject empty (merged in UI).
    assert_eq!(resp.tasks[1].id, "1");
    assert_eq!(resp.tasks[1].status, "completed");
    assert_eq!(resp.tasks[1].subject, "");
}

#[test]
fn test_parse_response_blocks_preserve_arrival_order() {
    // The headline reason `blocks` exists: a turn that interleaves
    // thinking → text → tool_use → thinking → text must keep that exact
    // sequence. Flattening into separate fields would lose the interleaving
    // and the UI would fall back to a fixed thinking→tools→text grouping.
    // Two assistant messages on separate lines model the real stream, where
    // each tool round-trip comes back as its own assistant message.
    let ndjson = concat!(
        r#"{"type":"assistant","message":{"content":["#,
        r#"{"type":"thinking","thinking":"plan"},"#,
        r#"{"type":"text","text":"let me check"},"#,
        r#"{"type":"tool_use","name":"Read","input":{"file_path":"/a.rs"}}"#,
        r#"]},"session_id":"session_id"}"#,
        "\n",
        r#"{"type":"assistant","message":{"content":["#,
        r#"{"type":"thinking","thinking":"now edit"},"#,
        r#"{"type":"text","text":"done"}"#,
        r#"]},"session_id":"session_id"}"#,
        "\n",
        r#"{"type":"result","result":"done","is_error":false,"duration_ms":99}"#,
    );

    let response = parse_response(ndjson).expect("should parse");
    let blocks = &response.blocks;
    assert_eq!(
        blocks.len(),
        5,
        "all five blocks should be recorded in order"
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

    // The flattened fields are still populated (back-compat / fallback).
    assert_eq!(response.text, "let me checkdone");
    assert_eq!(response.thinking.as_deref(), Some("plannow edit"));
    assert_eq!(response.tool_calls.len(), 1);
}

#[test]
fn accumulator_caps_blocks_and_marks_truncation() {
    // Push well over the block cap (one tiny text block per assistant
    // message), then a terminal Result. The accumulator must stop ingesting
    // at the cap and stamp the truncation marker onto the visible result.
    let mut acc = ResponseAccumulator::new();
    for _ in 0..(crate::limits::ACCUMULATOR_MAX_BLOCKS + 1000) {
        let _ = acc.ingest_event(StreamEvent::Assistant {
            message: AssistantMessage {
                content: vec![ContentBlock::Text { text: "x".into() }],
                usage: None,
            },
            session_id: "s".into(),
        });
    }
    let _ = acc.ingest_event(StreamEvent::Result {
        result: "done".into(),
        is_error: false,
        duration_ms: 1,
        total_cost_usd: None,
        usage: None,
    });
    let resp = acc.finish().expect("finish must produce a response");
    assert!(
        resp.blocks.len() <= crate::limits::ACCUMULATOR_MAX_BLOCKS,
        "blocks should be capped at ACCUMULATOR_MAX_BLOCKS, got {}",
        resp.blocks.len()
    );
    assert!(
        resp.result.contains("truncated"),
        "result should carry the truncation marker: {}",
        resp.result
    );
}

#[test]
fn accumulator_clone_partial_stamps_truncation_when_over_limit() {
    // An interrupted turn that already breached the budget must still
    // surface the marker via clone_partial (the synthesized Result path).
    let mut acc = ResponseAccumulator::new();
    for _ in 0..(crate::limits::ACCUMULATOR_MAX_BLOCKS + 100) {
        let _ = acc.ingest_event(StreamEvent::Assistant {
            message: AssistantMessage {
                content: vec![ContentBlock::Text { text: "y".into() }],
                usage: None,
            },
            session_id: "s".into(),
        });
    }
    let partial = acc.clone_partial();
    assert!(partial.result.contains("truncated"));
}

/// Helper: collect env vars from a Command as Vec<(String, String)>.
fn get_envs(cmd: &Command) -> Vec<(String, String)> {
    cmd.get_envs()
        .filter_map(|(k, v)| {
            Some((
                k.to_string_lossy().into_owned(),
                v?.to_string_lossy().into_owned(),
            ))
        })
        .collect()
}

#[test]
fn test_apply_agent_config_all_fields() {
    let config = AgentConfig {
        auth_token: Some("sk-test-token".into()),
        base_url: Some("https://api.example.com".into()),
        model: Some("claude-opus-4-8".into()),
        effort: Some("max".into()),
        ..Default::default()
    };

    let mut cmd = Command::new("claude");
    apply_agent_config(&mut cmd, &config);

    let envs = get_envs(&cmd);
    assert!(envs.contains(&("ANTHROPIC_AUTH_TOKEN".into(), "sk-test-token".into())));
    assert!(envs.contains(&(
        "ANTHROPIC_BASE_URL".into(),
        "https://api.example.com".into()
    )));
    assert!(envs.contains(&("ANTHROPIC_MODEL".into(), "claude-opus-4-8".into())));
    assert!(envs.contains(&("CLAUDE_CODE_EFFORT_LEVEL".into(), "max".into())));
}

#[test]
fn test_apply_agent_config_empty_fields_set_default_model() {
    let config = AgentConfig {
        auth_token: None,
        base_url: None,
        model: None,
        effort: None,
        ..Default::default()
    };

    let mut cmd = Command::new("claude");

    // Record env vars that *already exist* after construction (inherited from
    // the test process). Then apply config and verify only the default model
    // was added — everything else stays unset.
    let before: Vec<String> = cmd
        .get_envs()
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .collect();

    apply_agent_config(&mut cmd, &config);

    let envs: Vec<(String, String)> = cmd
        .get_envs()
        .filter_map(|(k, v)| {
            v.map(|val| {
                (
                    k.to_string_lossy().into_owned(),
                    val.to_string_lossy().into_owned(),
                )
            })
        })
        .collect();

    // The default model IS set (no silent CLI fallback).
    assert!(
        envs.contains(&("ANTHROPIC_MODEL".into(), DEFAULT_MODEL.into())),
        "expected ANTHROPIC_MODEL={DEFAULT_MODEL}, got: {envs:?}"
    );

    // The other three were NOT added (they're still None in the config).
    for var in [
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "CLAUDE_CODE_EFFORT_LEVEL",
    ] {
        let was_present_before = before.contains(&var.to_string());
        let is_present_after = envs.iter().any(|(k, _)| k == var);
        assert_eq!(
            was_present_before, is_present_after,
            "{var} should not have been added"
        );
    }
}

#[test]
fn test_apply_agent_config_partial_fields() {
    // Only set base_url and model — auth_token and effort remain None
    let config = AgentConfig {
        auth_token: None,
        base_url: Some("https://api.deepseek.com/anthropic".into()),
        model: Some("deepseek-v4-pro[1m]".into()),
        effort: None,
        ..Default::default()
    };

    let mut cmd = Command::new("claude");
    apply_agent_config(&mut cmd, &config);

    let envs = get_envs(&cmd);

    assert!(envs.contains(&(
        "ANTHROPIC_BASE_URL".into(),
        "https://api.deepseek.com/anthropic".into()
    )));
    assert!(envs.contains(&("ANTHROPIC_MODEL".into(), "deepseek-v4-pro[1m]".into())));

    // Should NOT contain auth_token or effort
    let env_keys: Vec<&str> = envs.iter().map(|(k, _)| k.as_str()).collect();
    assert!(!env_keys.contains(&"ANTHROPIC_AUTH_TOKEN"));
    assert!(!env_keys.contains(&"CLAUDE_CODE_EFFORT_LEVEL"));
}

#[test]
fn token_budget_accumulates_claude_deltas_across_calls() {
    let budget = TokenBudget::new(100);
    assert!(!budget.add(40));
    assert!(!budget.add(60));
    assert!(budget.add(1));
    assert_eq!(budget.used(), 101);
}

#[test]
fn token_budget_observes_codex_totals_without_double_counting() {
    let budget = TokenBudget::new(100);
    assert!(!budget.observe_total(80));
    assert!(!budget.observe_total(60));
    assert!(budget.observe_total(101));
    assert_eq!(budget.used(), 101);
}

#[test]
fn assistant_stream_event_exposes_usage_before_terminal_result() {
    let event = parse_stream_line(
        r#"{"type":"assistant","session_id":"s","message":{"content":[],"usage":{"input_tokens":80,"output_tokens":21}}}"#,
    )
    .expect("assistant event should parse");
    let StreamEvent::Assistant { message, .. } = event else {
        panic!("expected assistant event");
    };
    let usage = message.usage.expect("assistant usage should be retained");
    assert_eq!(usage.input_tokens + usage.output_tokens, 101);
}
