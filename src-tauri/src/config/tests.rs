use super::{
    update_project_status, AgentConfig, AgentHarness, GlobalConfig, ProjectEntry, ProjectStatus,
    RoleCharter, RoleRules, RunState, Settings, UncommittedStats, LEGACY_DEFAULT_AGENT_ID,
};
use chrono::Utc;
use std::path::PathBuf;

fn qa_charter() -> RoleCharter {
    RoleCharter {
        persona_prompt: Some("You are the QA agent.".into()),
        allowed_skills: Some(vec!["loopdeck-prd-verifier".into()]),
        output_contract: Some("End with a Verdict line.".into()),
        rules: Some(RoleRules {
            tools: vec!["Edit".into()],
            bash_allow: vec!["cargo test*".into()],
        }),
    }
}

#[test]
fn charter_renders_as_one_block_persona_first() {
    let rendered = qa_charter().render();
    let persona = rendered.find("## Persona").expect("persona section");
    let skills = rendered.find("## Allowed skills").expect("skills section");
    let contract = rendered
        .find("## Output contract")
        .expect("contract section");
    assert!(rendered.starts_with("# Role charter"));
    assert!(persona < skills && skills < contract);
    assert!(rendered.contains("- loopdeck-prd-verifier"));
}

#[test]
fn blank_charter_is_empty_and_renders_only_the_header() {
    let charter = RoleCharter {
        persona_prompt: Some("   ".into()),
        allowed_skills: Some(vec![]),
        output_contract: Some(String::new()),
        rules: None,
    };
    assert!(charter.is_empty());
    assert_eq!(charter.render(), "# Role charter\n");
}

#[test]
fn charterless_agent_config_round_trips_yaml_unchanged() {
    // Migration (ADR-3): a config written before charters exist must
    // deserialize byte-for-byte into the new model with no charter.
    let yaml =
        "agents:\n  - id: 00000000-0000-4000-8000-000000000001\n    name: Default\n    model: m1\n";
    let parsed: GlobalConfig = serde_yaml::from_str(yaml).expect("legacy config parses");
    let agent = parsed.agents.first().expect("one agent");
    assert!(agent.config.charter.is_none());
    // And saving it back does not grow a charter key.
    let resaved = serde_yaml::to_string(&parsed).expect("resave");
    assert!(!reserialized_charter_key(&resaved));
}

fn reserialized_charter_key(yaml: &str) -> bool {
    yaml.contains("charter")
}

#[test]
fn charter_survives_roster_round_trip() {
    let mut agent = super::NamedAgentConfig::new("QA".into(), super::AgentConfig::default())
        .expect("valid agent");
    // The persisted home of the charter is the flattened
    // `NamedAgentConfig::charter` (Phase 1's YAML shape); the
    // `AgentConfig::charter` carrier is serde-skipped.
    agent.charter = qa_charter();
    let mut config = GlobalConfig::default();
    config.agents.push(agent);
    let yaml = serde_yaml::to_string(&config).expect("serialize");
    assert!(
        yaml.contains("persona_prompt:"),
        "charter must persist:\n{yaml}"
    );
    assert!(
        yaml.contains("bash_allow:"),
        "role rules must persist:\n{yaml}"
    );
    assert!(
        !reserialized_charter_key(&yaml),
        "charter must stay flat, not nest under a `charter:` key:\n{yaml}"
    );
    let parsed: GlobalConfig = serde_yaml::from_str(&yaml).expect("deserialize");
    assert_eq!(
        parsed.agents[0].charter,
        qa_charter(),
        "charter must round-trip losslessly (including rules)"
    );
}

use chrono::Duration;

#[test]
fn test_config_roundtrip() {
    let config = GlobalConfig {
        agent: None,
        agents: vec![],
        default_agent_id: None,
        projects: vec![ProjectEntry {
            path: PathBuf::from("/tmp/test-project"),
            name: "Test Project".into(),
            description: "A test project".into(),
            status: ProjectStatus::Active,
            last_opened: None,
            created_at: Utc::now(),
            last_commit_date: None,
            last_commit_message: None,
            last_modified: None,
            current_loop: None,
            ..Default::default()
        }],
        settings: Settings::default(),
    };

    let yaml = serde_yaml::to_string(&config).unwrap();
    let parsed: GlobalConfig = serde_yaml::from_str(&yaml).unwrap();
    assert_eq!(parsed.projects.len(), 1);
    assert_eq!(parsed.projects[0].name, "Test Project");
}

#[test]
fn test_empty_config_is_default() {
    let config: GlobalConfig = serde_yaml::from_str("").unwrap();
    assert!(config.projects.is_empty());
}

#[test]
fn test_add_and_remove_project() {
    let mut config = GlobalConfig::default();
    let entry = ProjectEntry {
        path: PathBuf::from("/tmp/foo"),
        name: "Foo".into(),
        description: String::new(),
        status: ProjectStatus::Active,
        last_opened: None,
        created_at: Utc::now(),
        last_commit_date: None,
        last_commit_message: None,
        last_modified: None,
        current_loop: None,
        ..Default::default()
    };

    config.add_project(entry).unwrap();
    assert_eq!(config.projects.len(), 1);

    // Duplicate should error
    let dup = ProjectEntry {
        path: PathBuf::from("/tmp/foo"),
        name: "Foo2".into(),
        description: String::new(),
        status: ProjectStatus::Active,
        last_opened: None,
        created_at: Utc::now(),
        last_commit_date: None,
        last_commit_message: None,
        last_modified: None,
        current_loop: None,
        ..Default::default()
    };
    assert!(config.add_project(dup).is_err());

    assert!(config.remove_project(&PathBuf::from("/tmp/foo")));
    assert!(config.projects.is_empty());
    assert!(!config.remove_project(&PathBuf::from("/tmp/foo")));
}

#[test]
fn test_serialize_deserialize_tempfile() {
    let dir = std::env::temp_dir().join("loopdeck-test-config");
    let _ = std::fs::remove_dir_all(&dir);

    // We override the config path for this test by saving/loading manually
    let config_path = dir.join("config.yaml");
    std::fs::create_dir_all(&dir).unwrap();

    let config = GlobalConfig {
        agent: None,
        agents: vec![],
        default_agent_id: None,
        projects: vec![],
        settings: Settings::default(),
    };

    let yaml = serde_yaml::to_string(&config).unwrap();
    std::fs::write(&config_path, yaml).unwrap();

    let read = std::fs::read_to_string(&config_path).unwrap();
    let parsed: GlobalConfig = serde_yaml::from_str(&read).unwrap();
    assert!(parsed.projects.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

fn make_entry(last_commit_date: Option<String>, last_modified: Option<String>) -> ProjectEntry {
    ProjectEntry {
        path: PathBuf::from("/tmp/test-status"),
        name: "Test".into(),
        description: String::new(),
        status: ProjectStatus::Active,
        last_opened: None,
        created_at: Utc::now(),
        last_commit_date,
        last_commit_message: None,
        last_modified,
        current_loop: None,
        ..Default::default()
    }
}

fn rfc3339_days_ago(days: i64) -> String {
    (Utc::now() - Duration::days(days))
        .format("%Y-%m-%dT%H:%M:%S%:z")
        .to_string()
}

#[test]
fn test_status_active_today() {
    let mut entry = make_entry(Some(rfc3339_days_ago(0)), None);
    update_project_status(&mut entry);
    assert_eq!(entry.status, ProjectStatus::Active);
}

#[test]
fn test_status_active_6_days() {
    let mut entry = make_entry(Some(rfc3339_days_ago(6)), None);
    update_project_status(&mut entry);
    assert_eq!(entry.status, ProjectStatus::Active);
}

#[test]
fn test_status_warning_7_days() {
    let mut entry = make_entry(Some(rfc3339_days_ago(7)), None);
    update_project_status(&mut entry);
    assert_eq!(entry.status, ProjectStatus::Warning);
}

#[test]
fn test_status_warning_30_days() {
    let mut entry = make_entry(Some(rfc3339_days_ago(30)), None);
    update_project_status(&mut entry);
    assert_eq!(entry.status, ProjectStatus::Warning);
}

#[test]
fn test_status_nonactive_31_days() {
    let mut entry = make_entry(Some(rfc3339_days_ago(31)), None);
    update_project_status(&mut entry);
    assert_eq!(entry.status, ProjectStatus::NonActive);
}

#[test]
fn test_status_falls_back_to_last_modified() {
    let mut entry = make_entry(None, Some(rfc3339_days_ago(10)));
    update_project_status(&mut entry);
    assert_eq!(entry.status, ProjectStatus::Warning);
}

#[test]
fn test_status_prefers_last_commit_over_modified() {
    // last_commit = 3 days (Active), last_modified = 20 days (Warning)
    let mut entry = make_entry(Some(rfc3339_days_ago(3)), Some(rfc3339_days_ago(20)));
    update_project_status(&mut entry);
    // Should use last_commit (3 days → Active), not last_modified
    assert_eq!(entry.status, ProjectStatus::Active);
}

#[test]
fn test_status_no_dates_unchanged() {
    let mut entry = make_entry(None, None);
    entry.status = ProjectStatus::Archived;
    update_project_status(&mut entry);
    assert_eq!(entry.status, ProjectStatus::Archived);
}

#[test]
fn test_status_invalid_date_unchanged() {
    let mut entry = make_entry(Some("not-a-date".into()), None);
    entry.status = ProjectStatus::Active;
    update_project_status(&mut entry);
    assert_eq!(entry.status, ProjectStatus::Active);
}

#[test]
fn test_status_nonactive_365_days() {
    let mut entry = make_entry(Some(rfc3339_days_ago(365)), None);
    update_project_status(&mut entry);
    assert_eq!(entry.status, ProjectStatus::NonActive);
}

#[test]
fn test_config_with_agent_block() {
    let yaml = r#"
settings:
  scan_depth: 3
agent:
  auth_token: sk-test-123
  base_url: https://api.anthropic.com
  model: claude-sonnet-4-6
  effort: high
projects: []
"#;
    let config: GlobalConfig = serde_yaml::from_str(yaml).unwrap();
    let agent = config.agent.expect("agent block should be present");
    assert_eq!(agent.auth_token.as_deref(), Some("sk-test-123"));
    assert_eq!(agent.base_url.as_deref(), Some("https://api.anthropic.com"));
    assert_eq!(agent.model.as_deref(), Some("claude-sonnet-4-6"));
    assert_eq!(agent.effort.as_deref(), Some("high"));
}

#[test]
fn test_config_without_agent_block_is_none() {
    let yaml = r#"
settings:
  scan_depth: 2
projects:
  - path: /tmp/foo
    name: Foo
    description: ""
    status: Active
    last_opened: null
    created_at: "2025-01-01T00:00:00Z"
"#;
    let config: GlobalConfig = serde_yaml::from_str(yaml).unwrap();
    assert!(config.agent.is_none(), "agent should be None when missing");
    assert_eq!(config.settings.scan_depth, 2);
    assert_eq!(config.projects.len(), 1);
}

#[test]
fn test_config_empty_is_default() {
    let config: GlobalConfig = serde_yaml::from_str("").unwrap();
    assert!(config.agent.is_none());
    assert!(config.projects.is_empty());
    assert_eq!(config.settings.scan_depth, 5); // default
}

#[test]
fn test_agent_config_roundtrip() {
    let agent = AgentConfig {
        auth_token: Some("sk-round-trip-test".into()),
        base_url: Some("https://api.example.com/v1".into()),
        model: Some("claude-opus-4-8".into()),
        effort: Some("max".into()),
        ..Default::default()
    };

    let config = GlobalConfig {
        agent: Some(agent.clone()),
        agents: vec![],
        default_agent_id: None,
        projects: vec![],
        settings: Settings::default(),
    };

    let yaml = serde_yaml::to_string(&config).unwrap();
    let parsed: GlobalConfig = serde_yaml::from_str(&yaml).unwrap();

    let round_tripped = parsed.agent.expect("agent should survive round-trip");
    assert_eq!(round_tripped.auth_token, agent.auth_token);
    assert_eq!(round_tripped.base_url, agent.base_url);
    assert_eq!(round_tripped.model, agent.model);
    assert_eq!(round_tripped.effort, agent.effort);
}

#[test]
fn agent_config_defaults_legacy_files_to_claude_harness() {
    let agent: AgentConfig = serde_yaml::from_str(
        "model: claude-sonnet-4-6\n\
             effort: high\n",
    )
    .unwrap();
    assert_eq!(agent.harness, AgentHarness::Claude);
}

#[test]
fn agent_config_persists_codex_harness() {
    let agent = AgentConfig {
        harness: AgentHarness::Codex,
        model: Some("gpt-test".into()),
        ..Default::default()
    };
    let yaml = serde_yaml::to_string(&agent).unwrap();
    assert!(yaml.contains("harness: codex"));
    let decoded: AgentConfig = serde_yaml::from_str(&yaml).unwrap();
    assert_eq!(decoded.harness, AgentHarness::Codex);
}

#[test]
fn test_agent_config_serialize_skips_none() {
    // Only set model — other fields should be absent from YAML output
    let agent = AgentConfig {
        harness: AgentHarness::Claude,
        auth_token: None,
        base_url: None,
        model: Some("claude-haiku-4-5".into()),
        effort: None,
        ..Default::default()
    };

    let config = GlobalConfig {
        agent: Some(agent),
        agents: vec![],
        default_agent_id: None,
        projects: vec![],
        settings: Settings::default(),
    };

    let yaml = serde_yaml::to_string(&config).unwrap();

    // These keys should NOT appear in the output
    assert!(!yaml.contains("auth_token"));
    assert!(!yaml.contains("base_url"));
    assert!(!yaml.contains("effort"));
    // Model SHOULD appear
    assert!(yaml.contains("model"));
    assert!(yaml.contains("claude-haiku-4-5"));
}

#[test]
fn test_agent_config_debug_redacts_auth_token() {
    let agent = AgentConfig {
        auth_token: Some("sk-super-secret".into()),
        base_url: Some("https://api.anthropic.com".into()),
        model: None,
        effort: None,
        ..Default::default()
    };

    let debug_str = format!("{:?}", agent);

    // Must NOT leak the real token
    assert!(!debug_str.contains("sk-super-secret"));
    // Must show that a token IS set (redacted)
    assert!(debug_str.contains("***REDACTED***"));

    // Without a token
    let agent_no_token = AgentConfig {
        auth_token: None,
        base_url: None,
        model: None,
        effort: None,
        ..Default::default()
    };
    let debug_no_token = format!("{:?}", agent_no_token);
    assert!(debug_no_token.contains("None"));
}

#[test]
fn test_has_auth_token_not_persisted_to_yaml() {
    // The presence flag must never reach config.yaml. With `skip_serializing_if
    // = "is_false"` it is omitted when false — and every save path leaves it
    // false. Verify a saved config carries no `has_auth_token` key.
    let agent = AgentConfig {
        harness: AgentHarness::Claude,
        auth_token: None,
        base_url: Some("https://api.anthropic.com".into()),
        model: Some("claude-sonnet-4-5".into()),
        effort: None,
        has_auth_token: false,
        charter: None,
    };
    let config = GlobalConfig {
        agent: Some(agent),
        agents: vec![],
        default_agent_id: None,
        projects: vec![],
        settings: Settings::default(),
    };
    let yaml = serde_yaml::to_string(&config).unwrap();
    assert!(!yaml.contains("has_auth_token"));
}

#[test]
fn test_has_auth_token_round_trips_on_wire_but_not_from_yaml() {
    // On the IPC wire (serde_json) the flag CAN be true so the frontend
    // learns a token is stored. It deserializes back faithfully here.
    let agent = AgentConfig {
        harness: AgentHarness::Claude,
        auth_token: None,
        base_url: None,
        model: Some("claude-sonnet-4-5".into()),
        effort: None,
        has_auth_token: true,
        charter: None,
    };
    let json = serde_json::to_string(&agent).unwrap();
    assert!(json.contains("has_auth_token"));
    let back: AgentConfig = serde_json::from_str(&json).unwrap();
    assert!(back.has_auth_token);

    // But a YAML config file that never wrote the flag deserializes to
    // the default (false) — old configs keep working.
    let yaml = r#"
agent:
  model: claude-sonnet-4-5
"#;
    let cfg: GlobalConfig = serde_yaml::from_str(yaml).unwrap();
    assert!(!cfg.agent.unwrap().has_auth_token);
}

// ── Legacy singleton → roster migration (offline paths) ──────────────
//
// The "token present" branch writes to the real secrets file
// (`<config_dir>/agent_token`), so it is not exercised here. The
// underlying store/load round-trip is covered hermetically by
// `secrets::tests::file_backend_roundtrip`. These tests exercise only the
// early-return paths that never touch the secrets file.

#[test]
fn migrate_legacy_agent_noop_when_no_agent_block() {
    let mut config = GlobalConfig::default();
    assert!(!config.migrate_legacy_agent_to_roster().unwrap());
    assert!(config.agent.is_none());
}

#[test]
fn migrates_legacy_agent_without_token_to_default_roster_entry() {
    let mut config = GlobalConfig {
        agent: Some(AgentConfig {
            harness: AgentHarness::Claude,
            auth_token: None,
            base_url: Some("https://api.anthropic.com".into()),
            model: Some("claude-sonnet-4-5".into()),
            effort: None,
            has_auth_token: false,
            charter: None,
        }),
        ..Default::default()
    };
    assert!(config.migrate_legacy_agent_to_roster().unwrap());
    assert!(config.agent.is_none());
    let default = config.default_named_agent_config().unwrap();
    assert_eq!(default.name, "Default");
    assert_eq!(default.id, LEGACY_DEFAULT_AGENT_ID);
    assert!(default.config.auth_token.is_none());
    assert!(!config.migrate_legacy_agent_to_roster().unwrap());
}

#[test]
fn legacy_agent_empty_token_is_scrubbed_from_roster() {
    let mut config = GlobalConfig {
        agent: Some(AgentConfig {
            harness: AgentHarness::Claude,
            auth_token: Some(String::new()),
            base_url: None,
            model: None,
            effort: None,
            has_auth_token: false,
            charter: None,
        }),
        ..Default::default()
    };
    assert!(config.migrate_legacy_agent_to_roster().unwrap());
    assert_eq!(
        config
            .default_named_agent_config()
            .unwrap()
            .config
            .auth_token
            .as_deref(),
        None
    );
}

#[test]
fn named_roster_persists_ids_default_and_flat_config() {
    let mut config = GlobalConfig::default();
    let first = config
        .create_agent_config(
            "Claude — primary".into(),
            AgentConfig {
                model: Some("claude-opus".into()),
                auth_token: Some("must-not-persist".into()),
                has_auth_token: true,
                charter: None,
                ..Default::default()
            },
        )
        .unwrap();
    let second = config
        .create_agent_config("Codex".into(), AgentConfig::default())
        .unwrap();
    config.set_default_agent_config(&second.id).unwrap();

    let yaml = serde_yaml::to_string(&config).unwrap();
    assert!(yaml.contains("agents:"));
    assert!(yaml.contains(&first.id));
    assert!(yaml.contains("default_agent_id"));
    assert!(!yaml.contains("must-not-persist"));
    assert!(!yaml.contains("has_auth_token"));

    let parsed: GlobalConfig = serde_yaml::from_str(&yaml).unwrap();
    assert_eq!(parsed.agents.len(), 2);
    assert_eq!(parsed.default_agent_id.as_deref(), Some(second.id.as_str()));
    assert_eq!(
        parsed.find_agent_config(&first.id).unwrap().name,
        "Claude — primary"
    );
}

#[test]
fn roster_rejects_case_insensitive_duplicate_names_and_keeps_ids_immutable() {
    let mut config = GlobalConfig::default();
    let created = config
        .create_agent_config("Codex".into(), AgentConfig::default())
        .unwrap();
    assert!(config
        .create_agent_config("  codex  ".into(), AgentConfig::default())
        .is_err());

    let updated = config
        .update_agent_config(
            &created.id,
            "Codex — fast".into(),
            AgentConfig {
                model: Some("gpt-fast".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(updated.id, created.id);
    assert_eq!(updated.name, "Codex — fast");
}

#[test]
fn deleting_default_selects_remaining_agent() {
    let mut config = GlobalConfig::default();
    let first = config
        .create_agent_config("First".into(), AgentConfig::default())
        .unwrap();
    let second = config
        .create_agent_config("Second".into(), AgentConfig::default())
        .unwrap();
    config.set_default_agent_config(&second.id).unwrap();
    config.delete_agent_config(&second.id).unwrap();
    assert_eq!(config.default_agent_id.as_deref(), Some(first.id.as_str()));
}

#[test]
fn legacy_roster_without_charter_keys_loads_with_empty_charter() {
    // A config.yaml written before charters existed must load unchanged:
    // the missing keys default to an empty charter (plain connection
    // profile, ADR-3) instead of erroring.
    let yaml = "\
default_agent_id: 00000000-0000-4000-8000-000000000001
agents:
  - id: 00000000-0000-4000-8000-000000000001
    name: Default
    harness: claude
    model: claude-opus
";
    let parsed: GlobalConfig = serde_yaml::from_str(yaml).unwrap();
    let agent = &parsed.agents[0];
    assert_eq!(agent.charter, RoleCharter::default());
    assert_eq!(agent.config.model.as_deref(), Some("claude-opus"));
}

#[test]
fn charter_round_trips_through_yaml_and_normalizes_input() {
    let mut config = GlobalConfig::default();
    let created = config
        .create_agent_config("QA".into(), AgentConfig::default())
        .unwrap();
    let charter = RoleCharter {
        persona_prompt: Some("  You are the QA agent. ".into()),
        allowed_skills: Some(vec![" loopdeck-prd-verifier ".into(), "".into()]),
        output_contract: Some("".into()),
        rules: None,
    }
    .normalized();
    assert_eq!(
        charter.persona_prompt.as_deref(),
        Some("You are the QA agent.")
    );
    assert_eq!(
        charter.allowed_skills,
        Some(vec!["loopdeck-prd-verifier".to_string()])
    );
    assert_eq!(charter.output_contract, None);

    config
        .update_agent_charter(&created.id, charter.clone())
        .unwrap();
    let yaml = serde_yaml::to_string(&config).unwrap();
    assert!(yaml.contains("persona_prompt: You are the QA agent."));
    assert!(yaml.contains("allowed_skills:"));
    assert!(!yaml.contains("output_contract:"));

    let parsed: GlobalConfig = serde_yaml::from_str(&yaml).unwrap();
    assert_eq!(
        parsed.find_agent_config(&created.id).unwrap().charter,
        charter
    );
}

#[test]
fn update_agent_charter_replaces_clears_and_survives_connection_edits() {
    let mut config = GlobalConfig::default();
    let created = config
        .create_agent_config("Dev".into(), AgentConfig::default())
        .unwrap();
    let charter = RoleCharter {
        persona_prompt: Some("You are the dev agent.".into()),
        allowed_skills: Some(vec!["loopdeck-loop-runner".into()]),
        output_contract: Some("Ship a green build.".into()),
        rules: None,
    };
    config
        .update_agent_charter(&created.id, charter.clone())
        .unwrap();

    // Connection-only edits must not wipe the charter.
    config
        .update_agent_config(
            &created.id,
            "Dev — fast".into(),
            AgentConfig {
                model: Some("claude-sonnet".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        config.find_agent_config(&created.id).unwrap().charter,
        charter
    );

    // An all-empty normalized charter clears the role identity.
    config
        .update_agent_charter(&created.id, RoleCharter::default().normalized())
        .unwrap();
    assert_eq!(
        config.find_agent_config(&created.id).unwrap().charter,
        RoleCharter::default()
    );

    // Unknown and malformed ids are rejected like the other roster mutations.
    assert!(config
        .update_agent_charter("00000000-0000-4000-8000-00000000dead", charter.clone())
        .is_err());
    assert!(config.update_agent_charter("not-a-uuid", charter).is_err());
}

#[test]
fn test_run_state_idle_not_serialized() {
    // Idle run_state should be skipped in YAML so ephemeral state never
    // pollutes the persisted config.
    let entry = ProjectEntry {
        path: PathBuf::from("/tmp/x"),
        name: "X".into(),
        ..Default::default()
    };
    let yaml = serde_yaml::to_string(&entry).unwrap();
    assert!(!yaml.contains("run_state"));
}

#[test]
fn test_run_state_working_serializes_lowercase() {
    let mut entry = ProjectEntry {
        path: PathBuf::from("/tmp/x"),
        name: "X".into(),
        ..Default::default()
    };
    entry.run_state = RunState::Working;
    let yaml = serde_yaml::to_string(&entry).unwrap();
    assert!(yaml.contains("run_state: working"));
}

#[test]
fn test_next_steps_zero_is_still_serialized() {
    // Unlike `run_state`/`autonomous`, `next_steps_total`/`next_steps_done`
    // must always be present on the wire — including `0` — because the
    // frontend interpolates `next_steps_done` directly (e.g. "0 of 3 steps
    // complete"). Omitting it when zero previously produced "undefined of
    // 3 steps complete" for a waiting project with no steps checked yet.
    let entry = ProjectEntry {
        path: PathBuf::from("/tmp/x"),
        name: "X".into(),
        ..Default::default()
    };
    let yaml = serde_yaml::to_string(&entry).unwrap();
    assert!(yaml.contains("next_steps_total: 0"));
    assert!(yaml.contains("next_steps_done: 0"));
}

#[test]
fn test_uncommitted_stats_default_round_trip() {
    // Old configs without `uncommitted` / `run_state` should still parse.
    let yaml = r#"
path: /tmp/legacy
name: Legacy
description: ""
status: Active
last_opened: null
created_at: "2025-01-01T00:00:00Z"
"#;
    let entry: ProjectEntry = serde_yaml::from_str(yaml).unwrap();
    assert_eq!(entry.uncommitted, UncommittedStats::default());
    assert_eq!(entry.run_state, RunState::Idle);
}

/// Unique test dir keyed by name + PID + nanos so parallel tests can't
/// race on shared parents.
fn phase2_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "loopdeck-config-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn load_returns_default_when_primary_missing() {
    let dir = phase2_dir("missing_primary");
    let primary = dir.join("config.yaml");
    let config = GlobalConfig::load_from_path(&primary).unwrap();
    assert!(config.projects.is_empty());
    assert!(config.agent.is_none());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_recovers_from_backup_when_primary_malformed() {
    // PRD FR2: a malformed primary MUST NOT be silently overwritten. The
    // backup is loaded instead, and the malformed primary is preserved
    // on disk for manual inspection.
    let dir = phase2_dir("recover_from_bak");
    let primary = dir.join("config.yaml");
    let backup = dir.join("config.yaml.bak");

    // Seed a valid backup carrying an identifiable model value, then a
    // genuinely malformed primary (an unclosed flow sequence —
    // `:::not yaml:::` parses as an empty document under serde_yaml's
    // lenient scalar rules, so use something it actually rejects).
    std::fs::write(&backup, "agent:\n  model: backup-model\n").unwrap();
    std::fs::write(&primary, "agent: [unclosed").unwrap();

    let config = GlobalConfig::load_from_path(&primary).unwrap();
    assert_eq!(
        config.agent.and_then(|a| a.model),
        Some("backup-model".into()),
        "should recover the backup's contents"
    );

    // The malformed primary must still be on disk, unchanged — not
    // overwritten by the recovery.
    assert_eq!(
        std::fs::read_to_string(&primary).unwrap(),
        "agent: [unclosed",
        "malformed primary must be preserved for manual recovery"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_errors_when_both_primary_and_backup_malformed() {
    // If neither primary nor backup parses, surface an error rather than
    // silently defaulting. lib.rs startup turns this into a visible exit.
    let dir = phase2_dir("both_bad");
    let primary = dir.join("config.yaml");
    let backup = dir.join("config.yaml.bak");

    std::fs::write(&primary, "agent: [unclosed").unwrap();
    std::fs::write(&backup, "{ invalid: ").unwrap();

    let result = GlobalConfig::load_from_path(&primary);
    assert!(
        result.is_err(),
        "should error when neither primary nor backup parses"
    );

    // Both files must still be on disk, unchanged.
    assert_eq!(
        std::fs::read_to_string(&primary).unwrap(),
        "agent: [unclosed"
    );
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), "{ invalid: ");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn save_creates_backup_before_overwriting() {
    // Every save must preserve the previous primary as .bak, so a future
    // malformed primary can be recovered.
    let dir = phase2_dir("save_makes_bak");
    let primary = dir.join("config.yaml");
    let backup = dir.join("config.yaml.bak");

    // Initial state: a primary with an identifiable model, no backup.
    std::fs::write(&primary, "agent:\n  model: old-model\n").unwrap();

    let mut config = GlobalConfig::load_from_path(&primary).unwrap();
    // Mutate + save.
    config.agent = Some(AgentConfig {
        harness: AgentHarness::Claude,
        base_url: None,
        model: Some("new-model".into()),
        auth_token: None,
        effort: None,
        has_auth_token: false,
        charter: None,
    });
    config.save_to_path(&primary).unwrap();

    assert!(backup.exists(), "save must create a .bak sibling");
    let backup_contents = std::fs::read_to_string(&backup).unwrap();
    assert!(
        backup_contents.contains("old-model"),
        "backup should hold the pre-save primary, got: {backup_contents}"
    );

    // The primary should hold the NEW contents.
    let primary_contents = std::fs::read_to_string(&primary).unwrap();
    assert!(
        primary_contents.contains("new-model"),
        "primary should hold the new save, got: {primary_contents}"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn save_is_atomic_no_truncated_primary_on_temp_left_behind() {
    // If a prior crashed write left a stale temp in the target's dir, a
    // subsequent save must still produce a complete primary. (Reassoc
    // check: the temp-suffix includes the PID, so a stale temp from a
    // different PID never conflicts.)
    let dir = phase2_dir("stale_temp");
    let primary = dir.join("config.yaml");
    let stale_temp = dir.join("config.yaml.999999.tmp");

    std::fs::write(&primary, "agent:\n  model: original\n").unwrap();
    std::fs::write(&stale_temp, "stale temp from a crashed prior run").unwrap();

    let config = GlobalConfig::default();
    config.save_to_path(&primary).unwrap();

    // Primary must be valid YAML (the save succeeded atomically) — and
    // the stale temp from the other PID must be untouched (not renamed
    // over by mistake).
    GlobalConfig::load_from_path(&primary)
        .unwrap_or_else(|e| panic!("primary should parse after save despite stale temp: {e}"));
    assert_eq!(
        std::fs::read_to_string(&stale_temp).unwrap(),
        "stale temp from a crashed prior run",
        "stale temp from another PID must not be touched"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}
