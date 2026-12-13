use super::*;
use ruzstd::encoding::{compress_to_vec, CompressionLevel};
use serde_json::json;

struct TestRoot(PathBuf);

impl TestRoot {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("external-sessions-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn directory(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn jsonl(records: &[Value]) -> String {
    records
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

fn write_session(path: &Path, data: impl AsRef<[u8]>, updated_at: DateTime<Utc>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
    File::open(path)
        .unwrap()
        .set_modified(updated_at.into())
        .unwrap();
}

fn claude_prompt(project: &Path, text: &str) -> Value {
    json!({"type":"user", "cwd":project, "message":{"role":"user", "content":text}})
}

fn codex_meta(project: &Path) -> Value {
    json!({"type":"session_meta", "payload":{"cwd":project, "source":"exec"}})
}

fn codex_event(kind: &str, message: &str) -> Value {
    json!({"type":"event_msg", "payload":{"type":kind, "message":message}})
}

#[test]
fn matches_only_the_canonical_project_and_ignores_unreadable_records() {
    let dirs = TestRoot::new();
    let root = dirs.directory("projects");
    let project = dirs.directory("repo");
    let similar_project = dirs.directory("repo-copy");
    let now = Utc::now();
    let data = format!(
        "invalid\n{}",
        jsonl(&[
            claude_prompt(&project.join("..").join("repo"), "Explain this project"),
            json!({"type":"assistant", "message":{"content":[
                {"type":"thinking", "thinking":"hidden"},
                {"type":"text", "text":"First line"},
                {"type":"text", "text":"Second line"},
                {"type":"tool_use", "input": {"path":"ignored"}}
            ]}}),
            json!({"type":"user", "isMeta":true, "message":{"content":"private metadata"}}),
            json!({"type":"assistant", "isSidechain":true, "message":{"content":"subagent"}}),
        ])
    );
    write_session(&root.join("ambiguous-dir/match.jsonl"), &data, now);
    write_session(
        &root.join("ambiguous-dir/wrong.jsonl"),
        jsonl(&[claude_prompt(&similar_project, "Unrelated")]),
        now,
    );
    write_session(
        &root.join("ambiguous-dir/stale.jsonl"),
        &data,
        now - Duration::days(31),
    );
    write_session(
        &root.join("ambiguous-dir/session/subagents/agent.jsonl"),
        &data,
        now,
    );

    let tool = ExternalSessionTool::Claude;
    let results = list_from_root(&root, tool, &project, now);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].title, "Explain this project");
    assert!(results[0].id.ends_with("match.jsonl"));
    let messages = read_from_root(&root, tool, &project, now, &results[0].id).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].role, MessageRole::User);
    assert_eq!(messages[1].role, MessageRole::Assistant);
    assert_eq!(messages[1].text, "First line\nSecond line");
    assert!(read_from_root(&root, tool, &similar_project, now, &results[0].id).is_none());
    assert_eq!(fs::read_to_string(root.join(&results[0].id)).unwrap(), data);
}

#[test]
fn lists_the_freshest_fifty_project_matches_from_each_tool() {
    let dirs = TestRoot::new();
    let claude = dirs.directory("projects");
    let codex = dirs.directory("sessions");
    let project = dirs.directory("repo");
    let other = dirs.directory("other");
    let now = Utc::now();
    for index in 0..52 {
        let updated_at = now - Duration::minutes(index);
        let filename = format!("{index}.jsonl");
        let title = format!("Prompt {index}");
        write_session(
            &claude.join("test-project").join(&filename),
            jsonl(&[claude_prompt(&project, &title)]),
            updated_at,
        );
        write_session(
            &codex.join("2026/12/13").join(filename),
            jsonl(&[codex_meta(&project), codex_event("user_message", &title)]),
            updated_at,
        );
    }
    write_session(
        &codex.join("2026/12/13/outside.jsonl"),
        jsonl(&[codex_meta(&other)]),
        now,
    );
    write_session(
        &codex.join("2026/12/13/managed.jsonl"),
        jsonl(&[
            json!({"type":"session_meta", "payload":{"cwd":project, "originator":"loopdeck"}}),
        ]),
        now,
    );
    let managed_id = Path::new("2026")
        .join("12")
        .join("13")
        .join("managed.jsonl");
    assert!(read_from_root(
        &codex,
        ExternalSessionTool::Codex,
        &project,
        now,
        managed_id.to_str().unwrap()
    )
    .is_none());
    for (root, tool) in [
        (&claude, ExternalSessionTool::Claude),
        (&codex, ExternalSessionTool::Codex),
    ] {
        let results = list_from_root(root, tool, &project, now);
        assert_eq!(results.len(), 50);
        assert_eq!(results[0].title, "Prompt 0");
        assert_eq!(results[49].title, "Prompt 49");
        assert!(results.iter().all(|session| session.tool == tool));
    }
}

#[test]
fn excludes_claude_sessions_recorded_in_loopdeck_activity() {
    let dirs = TestRoot::new();
    let root = dirs.directory("projects");
    let project = dirs.directory("repo");
    let managed = project.join(".loopdeck/sessions");
    let now = Utc::now();
    write_session(
        &managed.join("active.jsonl"),
        jsonl(&[
            json!({"role":"assistant", "session_id":"managed-active"}),
            json!({"role":"user", "session_id":"external"}),
        ]),
        now,
    );
    write_session(
        &managed.join("archive-history.jsonl"),
        jsonl(&[json!({"role":"assistant", "session_id":"managed-archive"})]),
        now,
    );
    for id in ["managed-active", "managed-archive", "external"] {
        let mut prompt = claude_prompt(&project, id);
        prompt["sessionId"] = json!(id);
        write_session(&root.join(format!("{id}.jsonl")), jsonl(&[prompt]), now);
    }

    let tool = ExternalSessionTool::Claude;
    let results = list_from_root(&root, tool, &project, now);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].id, "external.jsonl");
    assert!(read_from_root(&root, tool, &project, now, &results[0].id).is_some());
    assert!(read_from_root(&root, tool, &project, now, "managed-active.jsonl").is_none());
    assert!(read_from_root(&root, tool, &project, now, "managed-archive.jsonl").is_none());
}

#[test]
fn reads_codex_events_and_messages_once_across_compression() {
    let dirs = TestRoot::new();
    let root = dirs.directory("sessions");
    let project = dirs.directory("repo");
    let created = Utc::now() - Duration::days(8);
    let path = root.join("2026/12/05/rollout-test.jsonl");
    let compressed = path.with_extension("jsonl.zst");
    let data = jsonl(&[
        codex_meta(&project),
        json!({"type":"response_item", "payload":{"type":"message", "role":"user", "content":[{"type":"input_text", "text":"<environment_context>hidden</environment_context>"}]}}),
        json!({"type":"response_item", "payload":{"type":"message", "role":"user", "content":[{"type":"input_text", "text":"# AGENTS.md instructions for /repo\n<INSTRUCTIONS>hidden</INSTRUCTIONS>"}]}}),
        json!({"type":"response_item", "payload":{"type":"message", "role":"user", "content":[{"type":"input_text", "text":"<environment_context>more hidden</environment_context>"}, {"type":"input_text", "text":"Hello"}]}}),
        codex_event("user_message", "Hello"),
        codex_event("agent_message", "Hi"),
        json!({"type":"response_item", "payload":{"type":"message", "role":"assistant", "content":[{"type":"output_text", "text":"Hi"}]}}),
        json!({"type":"event_msg", "payload":{"type":"item_completed", "item":{"type":"AgentMessage", "content":[{"type":"Text", "text":"How can I help?"}]}}}),
    ]);
    write_session(&path, &data, created);
    write_session(
        &compressed,
        compress_to_vec(data.as_bytes(), CompressionLevel::Fastest),
        created,
    );
    let tool = ExternalSessionTool::Codex;
    let now = Utc::now();
    let both = list_from_root(&root, tool, &project, now);
    assert_eq!(both.len(), 1);
    assert_eq!(both[0].title, "Hello");
    fs::remove_file(path).unwrap();

    let result = list_from_root(&root, tool, &project, now);
    assert_eq!(result[0].id, both[0].id);
    assert_eq!(result[0].updated_at, both[0].updated_at);
    let messages = read_from_root(&root, tool, &project, now, &both[0].id).unwrap();
    let text = messages
        .iter()
        .map(|message| message.text.as_str())
        .collect::<Vec<_>>();
    assert_eq!(text, ["Hello", "Hi", "How can I help?"]);
}

#[test]
fn uses_configured_home_before_the_default_and_accepts_missing_active_roots() {
    let dirs = TestRoot::new();
    let config = dirs.0.join("override");
    assert_eq!(
        configured_root(
            Some(config.clone().into_os_string()),
            Some(&dirs.0),
            ".codex"
        ),
        Some(config)
    );
    assert_eq!(
        configured_root(Some(OsString::new()), Some(&dirs.0), ".claude"),
        Some(dirs.0.join(".claude"))
    );
    assert!(list_from_root(
        &dirs.0.join("missing"),
        ExternalSessionTool::Claude,
        &dirs.0,
        Utc::now()
    )
    .is_empty());
}

#[cfg(unix)]
#[test]
fn ignores_symlinked_transcripts_and_directories() {
    use std::os::unix::fs::symlink;

    let dirs = TestRoot::new();
    let project = dirs.directory("repo");
    let root = dirs.directory("projects");
    let outside = dirs.directory("outside");
    let now = Utc::now();
    let outside_session = outside.join("session.jsonl");
    write_session(
        &outside_session,
        jsonl(&[claude_prompt(&project, "Outside")]),
        now,
    );
    symlink(&outside_session, root.join("linked.jsonl")).unwrap();
    symlink(&outside, root.join("linked-dir")).unwrap();

    let tool = ExternalSessionTool::Claude;
    assert!(list_from_root(&root, tool, &project, now).is_empty());
    for id in [
        "linked.jsonl",
        "linked-dir/session.jsonl",
        "../outside/session.jsonl",
    ] {
        assert!(read_from_root(&root, tool, &project, now, id).is_none());
    }
}
