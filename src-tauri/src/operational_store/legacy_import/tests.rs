use super::{import_at, sha256};
use crate::conversation::ConversationTurn;
use crate::delivery::DeliveryLinks;
use crate::delivery_retry::{DeliveryCheckpoint, DeliveryRetryRecord, DeliveryStage};
use crate::execution::{ExecutionState, GitEvidence, HistoryLoop, LoopOrigin, Outcome, QueuedLoop};
use crate::handoff::{HandoffRecord, OutputType};
use crate::project::ProjectMeta;
use crate::runplan::{
    InterviewStatus, PinnedAnswer, Review, RunBudgets, RunConsent, RunEnvironment, RunPhase,
    RunPhaseKind, RunPhaseStatus, RunPlan, StallPolicy,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Row, SqlitePool};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const RUN_ID: &str = "run-ba1cb978-6107-4073-bda2-f15c68357757";
const MULTI_AGENT_RUN_ID: &str = "a4b2a19f-1ba0-4cb2-83ea-a1ba4b391631";
const AGENT_ID: &str = "e0fc4377-6c1c-4404-9347-c41eaa6823bc";
const SECOND_AGENT_ID: &str = "794b0858-8b2b-4985-896d-8922c82cdd44";
const DELIVERED_ID: &str = "books/publish";
const QUEUED_ID: &str = "books/verify";
const PR_URL: &str = "https://github.example.test/reading/books/pull/8";

struct Fixture {
    dir: PathBuf,
    root: PathBuf,
    db: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("loopdeck-legacy-import-{}", Uuid::new_v4()));
        let root = dir.join("project");
        fs::create_dir_all(root.join(".loopdeck")).unwrap();
        let root = root.canonicalize().unwrap();
        let db = dir.join("store.sqlite3");
        let fixture = Self { dir, root, db };
        let meta = ProjectMeta {
            name: "Reading list".into(),
            description: "Catalogues books and authors".into(),
            status: "active".into(),
            created_at: "2026-10-14".into(),
        };
        fixture.write(
            ".loopdeck/project.yaml",
            serde_yaml::to_string(&meta).unwrap(),
        );
        fixture.write(
            ".loopdeck/decisions.md",
            "# Authored decisions\n\nKeep this file.\n",
        );
        fixture.write(
            "docs/epics/books/prd.md",
            "# Authored spec\n\n- [ ] Publish\n",
        );
        fixture
    }

    fn write(&self, path: &str, data: impl AsRef<[u8]>) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        walkdir::WalkDir::new(&self.root)
            .into_iter()
            .map(Result::unwrap)
            .filter(|entry| entry.file_type().is_file())
            .map(|entry| {
                let path = entry.path();
                (
                    path.strip_prefix(&self.root).unwrap().to_path_buf(),
                    fs::read(path).unwrap(),
                )
            })
            .collect()
    }

    fn seed_current(&self, kind: &str, payload: &str) {
        let db = self.db.clone();
        let root = self.root.clone();
        let kind = kind.to_owned();
        let payload = payload.to_owned();
        super::super::sync(move || async move {
            let pool = super::super::open(db).await?;
            let result = super::super::save_document_at(&pool, root, kind, payload).await;
            pool.close().await;
            result
        })
        .unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn fixture_time() -> DateTime<Utc> {
    "2026-10-14T18:00:00Z".parse().unwrap()
}

fn run_plan(root: &Path) -> RunPlan {
    let worktree = root.join("retained");
    RunPlan {
        id: RUN_ID.into(),
        project: root.to_owned(),
        created: fixture_time(),
        consent: RunConsent {
            draft_pr_authorized: true,
        },
        budgets: RunBudgets {
            per_phase_token_cap: Some(40_000),
            per_phase_wall_clock_secs: Some(1_800),
            total_run_wall_clock_secs: Some(3_600),
        },
        environment: RunEnvironment {
            worktree_path: Some(worktree.clone()),
            worktree_branch: Some("run/reading".into()),
            worktree_kept: true,
        },
        wall_clock_secs: 300,
        stall_policy: StallPolicy::Halt,
        max_concurrency: 2,
        phases: vec![
            RunPhase {
                execution_id: DELIVERED_ID.into(),
                status: RunPhaseStatus::Delivered,
                worktree_path: Some(worktree.clone()),
                worktree_branch: Some("run/books-publish".into()),
                ..RunPhase::default()
            },
            RunPhase {
                quick_task_prompt: None,
                execution_id: QUEUED_ID.into(),
                status: RunPhaseStatus::Parked,
                phase_kind: RunPhaseKind::ReviewGate,
                review_phase_id: Some(DELIVERED_ID.into()),
                reviews: vec![serde_json::from_value::<Review>(json!({
                    "artifact_topic": "reading-list",
                    "verdict": {"outcome": "needs-changes", "rationale": "Verify the index"}
                }))
                .unwrap()],
                attempt: 2,
                recovery_requested: true,
                allow_fresh_recovery: true,
                recovery_notes: Some("Continue from the retained worktree".into()),
                interview: vec![PinnedAnswer {
                    question: "Which index should the run use?".into(),
                    answer: "Use the library index".into(),
                }],
                interview_status: InterviewStatus::Answered,
                depends_on: vec![DELIVERED_ID.into()],
                assigned_agent: Some("cataloguer".into()),
                park_payload: Some("Review the final index".into()),
                token_usage: 12_345,
                wall_clock_secs: 121,
                assigned_agent_id: Some(AGENT_ID.into()),
                assigned_agent_name: Some("Cataloguer".into()),
                handoff_topic: Some("reading-list".into()),
                output_type: OutputType::Doc,
                worktree_path: Some(worktree),
                worktree_branch: Some("run/books-verify".into()),
                session_id: Some("codex:review-session".into()),
                resume_session_id: Some("codex:review-resume".into()),
            },
        ],
    }
}

fn execution_state() -> ExecutionState {
    let origin = LoopOrigin {
        epic: "reading".into(),
        prd: "prd-books".into(),
        phase: "Publish".into(),
    };
    ExecutionState {
        revision: 50,
        queue: vec![QueuedLoop {
            id: QUEUED_ID.into(),
            title: "Verify the index".into(),
            origin: origin.clone(),
            queued_at: fixture_time(),
        }],
        history: vec![HistoryLoop {
            id: DELIVERED_ID.into(),
            title: "Publish the collection".into(),
            origin,
            outcome: Outcome::Completed,
            started_at: fixture_time(),
            completed_at: fixture_time(),
            attempt: 1,
            git: Some(GitEvidence {
                commit: "abc123".into(),
            }),
            delivery: Some(DeliveryLinks {
                branch: Some("run/books-publish".into()),
                commit: Some("abc123".into()),
                pr_url: Some(PR_URL.into()),
                pr_provider: Some("github".into()),
                rubric: None,
            }),
            reason: None,
        }],
        ..ExecutionState::default()
    }
}

fn conversation(session_id: &str) -> String {
    let mut user = ConversationTurn::user("List the books.");
    user.ts = fixture_time().to_rfc3339();
    let mut assistant = ConversationTurn::assistant(
        "Here is the reading list.",
        session_id.into(),
        false,
        None,
        95,
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    assistant.ts = fixture_time().to_rfc3339();
    format!(
        "{}\n{}\n",
        serde_json::to_string(&user).unwrap(),
        serde_json::to_string(&assistant).unwrap()
    )
}

fn write_multi_agent_sources(fixture: &Fixture) -> [String; 2] {
    let manifest = json!({
        "id": MULTI_AGENT_RUN_ID,
        "path": fixture.root,
        "loop_id": QUEUED_ID,
        "status": "running",
        "started_at": fixture_time(),
        "completed_at": null,
        "prompt": "Check the index in parallel.",
        "title": "Cross-check the index",
        "sub_runs": [{
            "id": "a5fe83a9-28bc-432e-84b2-c48a1b25a0dc",
            "agent_id": AGENT_ID,
            "agent_name": "Cataloguer",
            "harness": "claude",
            "model": "opus",
            "status": "done",
            "branch": "run/books-cross-check",
            "worktree": fixture.root.join("agent-retained"),
            "result": "Index checked",
            "error": null,
            "started_at": fixture_time(),
            "completed_at": fixture_time()
        }, {
            "id": "d4d9be70-39b8-42c8-a706-3ed7dbb34e59",
            "agent_id": SECOND_AGENT_ID,
            "agent_name": "Reviewer",
            "harness": "codex",
            "model": null,
            "status": "waiting",
            "branch": null,
            "worktree": null,
            "result": null,
            "error": null,
            "started_at": fixture_time(),
            "completed_at": null
        }]
    });
    let agent_dir = format!(".loopdeck/agent-runs/{MULTI_AGENT_RUN_ID}");
    fixture.write(
        &format!("{agent_dir}/manifest.json"),
        serde_json::to_string(&manifest).unwrap(),
    );
    let transcript = format!("{agent_dir}/{AGENT_ID}.jsonl");
    let pending = json!({
        "type": "permission_request", "request_id": "reused-provider-id",
        "tool_name": "Write", "input": "{}", "decision": "pending", "reason": "",
    });
    let lines = [
        json!({
            "type": "permission_request", "request_id": "legacy-approved",
            "tool_name": "Read", "input": "{}", "decision": "allow", "reason": "",
        }),
        json!({
            "type": "result", "text": "", "thinking": null, "result": "Index checked",
            "usage": null, "is_error": false, "duration_ms": 95, "session_id": "cross-check",
        }),
        manifest["sub_runs"][0].clone(),
        pending.clone(),
    ];
    let jsonl = lines
        .iter()
        .map(|line| format!("{}\n", serde_json::to_string(line).unwrap()))
        .collect::<String>();
    fixture.write(&transcript, jsonl);
    let second_transcript = format!("{agent_dir}/{SECOND_AGENT_ID}.jsonl");
    fixture.write(
        &second_transcript,
        format!("{}\n", serde_json::to_string(&pending).unwrap()),
    );
    [transcript, second_transcript]
}

fn write_delivery_sources(fixture: &Fixture) {
    let handoff = HandoffRecord {
        delivered_branch: "run/books-publish".into(),
        pr_url: PR_URL.into(),
        worktree: fixture.root.join("retained"),
        next_base: "main".into(),
        delivered_at: fixture_time(),
    };
    let retry = DeliveryRetryRecord {
        quick_task: false,
        execution_ids: vec![QUEUED_ID.into()],
        branch: "run/books-verify".into(),
        worktree: fixture.root.join("verify"),
        stage: DeliveryStage::Pushed,
        reason: "Draft PR creation needs retry".into(),
        rubric: None,
        pr_title: "Verify the index".into(),
        recorded_at: fixture_time(),
        checkpoint: Some(DeliveryCheckpoint {
            run_id: RUN_ID.into(),
            head: "cafe012".into(),
            tree: "abc234".into(),
            base: "ff0123".into(),
            commit: Some("cafe012".into()),
            pr_url: None,
        }),
        prd_file: Some("docs/epics/books/prd.md".into()),
        budget_summary: Some("Review used 12,345 tokens".into()),
    };
    fixture.write(
        ".loopdeck/handoff.yaml",
        serde_yaml::to_string(&handoff).unwrap(),
    );
    fixture.write(
        ".loopdeck/delivery-retry.yaml",
        serde_yaml::to_string(&vec![retry]).unwrap(),
    );
}

#[derive(Debug, PartialEq)]
struct Record {
    kind: String,
    id: String,
    source_kind: String,
    source_path: String,
    source_hash: String,
    mapping_version: i64,
    synthetic: bool,
    payload: Value,
    imported_at: String,
    updated_at: String,
}

async fn connect(path: &Path) -> SqlitePool {
    SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(SqliteConnectOptions::new().filename(path))
        .await
        .unwrap()
}

fn records(path: &Path, project_id: &str) -> Vec<Record> {
    super::super::runtime().unwrap().block_on(async {
        let pool = connect(path).await;
        sqlx::query(
            "SELECT kind, id, source_kind, source_path, source_hash, mapping_version,
                    synthetic, payload, imported_at, updated_at
             FROM legacy_import_records WHERE project_id = ?1 ORDER BY kind, id",
        )
        .bind(project_id)
        .fetch_all(&pool)
        .await
        .unwrap()
        .into_iter()
        .map(|row| Record {
            kind: row.get("kind"),
            id: row.get("id"),
            source_kind: row.get("source_kind"),
            source_path: row.get("source_path"),
            source_hash: row.get("source_hash"),
            mapping_version: row.get("mapping_version"),
            synthetic: row.get("synthetic"),
            payload: serde_json::from_str(row.get("payload")).unwrap(),
            imported_at: row.get("imported_at"),
            updated_at: row.get("updated_at"),
        })
        .collect()
    })
}

fn record<'a>(records: &'a [Record], kind: &str, id: &str) -> &'a Record {
    records
        .iter()
        .find(|record| record.kind == kind && record.id == id)
        .unwrap_or_else(|| panic!("Missing imported {kind} {id}"))
}

fn legacy_record<'a>(records: &'a [Record], kind: &str, path: &str) -> &'a Record {
    records
        .iter()
        .find(|record| record.kind == kind && Path::new(&record.source_path).ends_with(path))
        .unwrap_or_else(|| panic!("Missing imported {kind} from {path}"))
}

fn stored_snapshot<'a>(records: &'a [Record], id: &str) -> &'a str {
    record(records, "snapshot", id).payload["yaml"]
        .as_str()
        .unwrap()
}

#[test]
fn imports_representative_history_and_repeating_preserves_every_row() {
    let fixture = Fixture::new();
    let plan = run_plan(&fixture.root);
    let initial_plan_yaml = serde_yaml::to_string(&plan).unwrap();
    let execution = execution_state();
    fixture.write(".loopdeck/run-plan.yaml", &initial_plan_yaml);
    fixture.write(
        ".loopdeck/execution.yaml",
        serde_yaml::to_string(&execution).unwrap(),
    );
    fixture.write(
        ".loopdeck/sessions/active.jsonl",
        conversation("claude-current"),
    );
    fixture.write(
        ".loopdeck/sessions/archive-20261014T180000Z.jsonl",
        conversation("codex:archived"),
    );
    let agent_transcripts = write_multi_agent_sources(&fixture);
    write_delivery_sources(&fixture);
    let before = fixture.files();

    let first = import_at(fixture.db.clone(), &fixture.root, false).unwrap();
    assert!(first.project_created);
    assert!(first.divergences.is_empty());
    assert_eq!(
        Uuid::parse_str(&first.project_id)
            .unwrap()
            .get_version_num(),
        5
    );
    let imported = records(&fixture.db, &first.project_id);
    assert_eq!(first.inserted, imported.len());
    assert_eq!(first.updated, 0);
    assert_eq!(first.unchanged, 0);

    assert_eq!(
        serde_yaml::from_str::<RunPlan>(stored_snapshot(&imported, "run_plan")).unwrap(),
        plan
    );
    assert_eq!(
        serde_yaml::from_str::<serde_yaml::Value>(stored_snapshot(&imported, "run_plan")).unwrap(),
        serde_yaml::from_str::<serde_yaml::Value>(&initial_plan_yaml).unwrap()
    );
    assert_eq!(
        serde_yaml::from_str::<ExecutionState>(stored_snapshot(&imported, "execution")).unwrap(),
        execution
    );
    assert_eq!(record(&imported, "run", RUN_ID).payload["kind"], "queued");
    let agent_run = record(&imported, "run", MULTI_AGENT_RUN_ID);
    assert_eq!(
        agent_run.payload["manifest"]["sub_runs"][0]["agent_id"],
        AGENT_ID
    );
    assert_eq!(
        agent_run.payload["manifest"]["sub_runs"][1]["agent_id"],
        SECOND_AGENT_ID
    );
    assert_eq!(agent_run.payload["manifest"]["status"], "running");
    assert_eq!(agent_run.payload["process_status"], "unknown");
    assert_eq!(
        imported
            .iter()
            .filter(|record| record.kind == "run")
            .count(),
        4
    );
    assert_eq!(
        imported
            .iter()
            .filter(|record| record.kind == "phase")
            .count(),
        2
    );
    let delivered = record(&imported, "phase", DELIVERED_ID);
    assert_eq!(delivered.payload["run_plan"]["run_id"], RUN_ID);
    assert_eq!(
        delivered.payload["execution"]["history"][0]["outcome"],
        "completed"
    );
    let queued = record(&imported, "phase", QUEUED_ID);
    assert_eq!(queued.payload["execution"]["queue"][0]["id"], QUEUED_ID);
    record(&imported, "session", "claude:claude-current");
    record(&imported, "session", "codex:archived");
    record(&imported, "session", "claude:cross-check");
    let resolved = imported
        .iter()
        .find(|record| {
            record.kind == "decision" && record.payload["request_id"] == "legacy-approved"
        })
        .unwrap();
    assert!(resolved.id.starts_with("legacy-decision-"));
    assert!(resolved.synthetic);
    assert_eq!(resolved.payload["status"], "resolved");
    let pending: Vec<_> = imported
        .iter()
        .filter(|record| {
            record.kind == "decision" && record.payload["request_id"] == "reused-provider-id"
        })
        .collect();
    assert_eq!(pending.len(), 2);
    assert_ne!(pending[0].id, pending[1].id);
    assert!(pending
        .iter()
        .all(|record| record.payload["status"] == "unknown"));
    for path in [
        ".loopdeck/sessions/active.jsonl",
        ".loopdeck/sessions/archive-20261014T180000Z.jsonl",
        &agent_transcripts[0],
        &agent_transcripts[1],
    ] {
        let stored = legacy_record(&imported, "transcript", path);
        let source = &before[Path::new(path)];
        assert_eq!(stored.payload["jsonl"].as_str().unwrap().as_bytes(), source);
        assert_eq!(stored.source_hash, sha256(source));
        let expected_lines = std::str::from_utf8(source).unwrap().lines().count();
        assert_eq!(stored.payload["line_count"], expected_lines);
        if path.contains("/sessions/") {
            let run_id = stored.payload["run_id"].as_str().unwrap();
            let run = record(&imported, "run", run_id);
            assert!(run.id.starts_with("legacy-interactive-"));
            assert!(run.synthetic);
            assert_eq!(run.payload["status"], "unknown");
        }
    }
    let handoff = legacy_record(&imported, "delivery_evidence", ".loopdeck/handoff.yaml");
    assert_eq!(handoff.payload["handoff"]["pr_url"], PR_URL);
    let retry = legacy_record(
        &imported,
        "delivery_evidence",
        ".loopdeck/delivery-retry.yaml",
    );
    assert_eq!(retry.payload["retry"]["checkpoint"]["commit"], "cafe012");
    let from_history = legacy_record(&imported, "delivery_evidence", ".loopdeck/execution.yaml");
    assert_eq!(from_history.payload["delivery"]["commit"], "abc123");
    assert_eq!(from_history.payload["delivery"]["pr_url"], PR_URL);
    for record in &imported {
        assert!(!record.source_kind.is_empty());
        assert!(!record.source_path.is_empty());
        assert_eq!(record.source_hash.len(), 64);
        assert_eq!(record.mapping_version, 1);
        DateTime::parse_from_rfc3339(&record.imported_at).unwrap();
        DateTime::parse_from_rfc3339(&record.updated_at).unwrap();
    }

    let repeated = import_at(fixture.db.clone(), &fixture.root, false).unwrap();
    assert_eq!(repeated.project_id, first.project_id);
    assert!(!repeated.project_created);
    assert_eq!(repeated.inserted, 0);
    assert_eq!(repeated.updated, 0);
    assert_eq!(repeated.unchanged, imported.len());
    assert_eq!(records(&fixture.db, &first.project_id), imported);
    assert_eq!(fixture.files(), before);
}

#[test]
fn dry_run_leaves_version_one_database_unchanged() {
    let fixture = Fixture::new();
    let runtime = super::super::runtime().unwrap();
    runtime.block_on(async {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(&fixture.db)
                    .create_if_missing(true),
            )
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("../0001_documents.sql"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE schema_meta SET version = 1 WHERE id = 1")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    });
    let before = fs::read(&fixture.db).unwrap();

    let report = import_at(fixture.db.clone(), &fixture.root, true).unwrap();

    assert!(report.dry_run);
    assert!(report.project_created);
    assert_eq!(fs::read(&fixture.db).unwrap(), before);
}

#[test]
fn dry_run_and_import_select_sqlite_snapshots_and_report_yaml_differences() {
    let fixture = Fixture::new();
    let old_plan = run_plan(&fixture.root);
    let old_execution = execution_state();
    fixture.write(
        ".loopdeck/run-plan.yaml",
        serde_yaml::to_string(&old_plan).unwrap(),
    );
    fixture.write(
        ".loopdeck/execution.yaml",
        serde_yaml::to_string(&old_execution).unwrap(),
    );
    let before = fixture.files();

    let dry_run = import_at(fixture.db.clone(), &fixture.root, true).unwrap();
    assert!(dry_run.dry_run);
    assert!(dry_run.project_created);
    assert!(dry_run.inserted > 0);
    assert!(dry_run.divergences.is_empty());
    assert!(!fixture.db.exists());

    let mut live_plan = old_plan;
    live_plan.phases[1].status = RunPhaseStatus::Completed;
    live_plan.wall_clock_secs += 70;
    let mut live_execution = old_execution;
    live_execution.revision = 51;
    fixture.seed_current("run_plan", &serde_yaml::to_string(&live_plan).unwrap());
    fixture.seed_current(
        "execution",
        &serde_yaml::to_string(&live_execution).unwrap(),
    );

    let dry_run_live = import_at(fixture.db.clone(), &fixture.root, true).unwrap();
    assert!(dry_run_live.dry_run);
    assert!(!has_import_records(&fixture.db));

    let report = import_at(fixture.db.clone(), &fixture.root, false).unwrap();
    assert_eq!(report.project_id, dry_run.project_id);
    assert_eq!(report.inserted, dry_run_live.inserted);
    assert_eq!(report.divergences.len(), 2);
    assert_eq!(dry_run_live.divergences.len(), report.divergences.len());
    for (kind, filename) in [
        ("run_plan", "run-plan.yaml"),
        ("execution", "execution.yaml"),
    ] {
        let diagnostic = report
            .divergences
            .iter()
            .find(|diagnostic| diagnostic.kind == kind)
            .unwrap();
        assert!(!diagnostic.sqlite_source.is_empty());
        assert!(diagnostic.legacy_path.ends_with(filename));
        if kind == "execution" {
            assert!(diagnostic.detail.contains("/revision"));
            assert_eq!(diagnostic.sqlite_revision, Some(51));
            assert_eq!(diagnostic.legacy_revision, Some(50));
        } else {
            assert!(diagnostic.detail.contains("/wall_clock_secs"));
            assert!(diagnostic.detail.contains("/phases/1/status"));
        }
    }
    let imported = records(&fixture.db, &report.project_id);
    assert_eq!(
        serde_yaml::from_str::<RunPlan>(stored_snapshot(&imported, "run_plan")).unwrap(),
        live_plan
    );
    assert_eq!(
        serde_yaml::from_str::<ExecutionState>(stored_snapshot(&imported, "execution")).unwrap(),
        live_execution
    );
    for id in ["run_plan", "execution"] {
        assert_eq!(record(&imported, "snapshot", id).source_kind, "sqlite");
    }
    assert_eq!(fixture.files(), before);

    fixture.write(".loopdeck/run-plan.yaml", "phases: [malformed\n");
    let malformed_shadow = import_at(fixture.db.clone(), &fixture.root, true).unwrap();
    let diagnostic = malformed_shadow
        .divergences
        .iter()
        .find(|diagnostic| diagnostic.kind == "run_plan")
        .unwrap();
    assert!(diagnostic
        .detail
        .contains("Legacy snapshot could not be read"));
    assert_eq!(malformed_shadow.inserted, 0);
    assert_eq!(malformed_shadow.updated, 0);
    assert_eq!(records(&fixture.db, &report.project_id), imported);
}

fn has_import_records(path: &Path) -> bool {
    super::super::runtime().unwrap().block_on(async {
        let pool = connect(path).await;
        let table_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'table' AND name = 'legacy_import_records'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if table_count == 0 {
            return false;
        }
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM legacy_import_records")
            .fetch_one(&pool)
            .await
            .unwrap();
        count != 0
    })
}

fn current_snapshot(path: &Path, kind: &str) -> String {
    super::super::runtime().unwrap().block_on(async {
        let pool = connect(path).await;
        sqlx::query_scalar("SELECT payload FROM operational_documents WHERE kind = ?1")
            .bind(kind)
            .fetch_one(&pool)
            .await
            .unwrap()
    })
}

#[test]
fn restore_pre_import_backup_recovers_readable_snapshot_and_preserves_authored_files() {
    let fixture = Fixture::new();
    let plan = run_plan(&fixture.root);
    let before_payload = serde_yaml::to_string(&plan).unwrap();
    fixture.write(".loopdeck/run-plan.yaml", &before_payload);
    fixture.seed_current("run_plan", &before_payload);
    let before_files = fixture.files();
    let backup_path = fixture.dir.join("before-import.sqlite3");

    super::super::runtime().unwrap().block_on(async {
        let pool = connect(&fixture.db).await;
        sqlx::query("VACUUM INTO ?1")
            .bind(backup_path.to_str().unwrap())
            .execute(&pool)
            .await
            .unwrap();
    });

    let report = import_at(fixture.db.clone(), &fixture.root, false).unwrap();
    assert!(report.inserted > 0);
    assert!(has_import_records(&fixture.db));
    let mut changed = plan.clone();
    changed.wall_clock_secs += 1;
    fixture.seed_current("run_plan", &serde_yaml::to_string(&changed).unwrap());
    assert_ne!(current_snapshot(&fixture.db, "run_plan"), before_payload);

    let restored_path = fixture.dir.join("restored.sqlite3");
    fs::copy(&backup_path, &restored_path).unwrap();
    super::super::runtime().unwrap().block_on(async {
        let pool = connect(&restored_path).await;
        let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(integrity, "ok");
    });
    assert!(!has_import_records(&restored_path));
    let restored = current_snapshot(&restored_path, "run_plan");
    assert_eq!(restored, before_payload);
    assert_eq!(serde_yaml::from_str::<RunPlan>(&restored).unwrap(), plan);
    assert_eq!(fixture.files(), before_files);
}

#[test]
fn malformed_selected_input_does_not_leave_a_partial_import() {
    let fixture = Fixture::new();
    fixture.write(
        ".loopdeck/run-plan.yaml",
        serde_yaml::to_string(&run_plan(&fixture.root)).unwrap(),
    );
    fixture.write(".loopdeck/sessions/active.jsonl", "{broken\n");
    let before = fixture.files();
    assert!(import_at(fixture.db.clone(), &fixture.root, false).is_err());
    if fixture.db.exists() {
        assert!(!has_import_records(&fixture.db));
    }
    assert_eq!(fixture.files(), before);
}

#[test]
fn sqlite_write_error_rolls_back_earlier_records_in_the_same_import() {
    let fixture = Fixture::new();
    let mut plan = run_plan(&fixture.root);
    fixture.write(
        ".loopdeck/run-plan.yaml",
        serde_yaml::to_string(&plan).unwrap(),
    );
    fixture.write(
        ".loopdeck/sessions/active.jsonl",
        conversation("original-session"),
    );
    let first = import_at(fixture.db.clone(), &fixture.root, false).unwrap();
    let imported = records(&fixture.db, &first.project_id);

    plan.wall_clock_secs = 301;
    fixture.write(
        ".loopdeck/run-plan.yaml",
        serde_yaml::to_string(&plan).unwrap(),
    );
    fixture.write(
        ".loopdeck/sessions/active.jsonl",
        conversation("changed-session"),
    );
    let before = fixture.files();

    super::super::runtime().unwrap().block_on(async {
        let pool = connect(&fixture.db).await;
        sqlx::query(
            "CREATE TRIGGER reject_changed_transcript BEFORE INSERT ON legacy_import_records
             WHEN NEW.kind = 'transcript' AND EXISTS(
                 SELECT 1 FROM legacy_import_records
                 WHERE project_id = NEW.project_id AND kind = 'snapshot' AND id = 'run_plan'
                   AND json_extract(payload, '$.yaml') LIKE '%wall_clock_secs: 301%'
             )
             BEGIN SELECT RAISE(ABORT, 'fixture rejected transcript after snapshot update'); END",
        )
        .execute(&pool)
        .await
        .unwrap();
    });

    let error = import_at(fixture.db.clone(), &fixture.root, false).unwrap_err();
    assert!(error
        .to_string()
        .contains("fixture rejected transcript after snapshot update"));
    assert_eq!(records(&fixture.db, &first.project_id), imported);
    assert_eq!(fixture.files(), before);
}

#[test]
fn divergence_uses_yaml_values_and_keeps_unmapped_selected_fields() {
    let fixture = Fixture::new();
    let plan = run_plan(&fixture.root);
    let yaml = serde_yaml::to_string(&plan).unwrap();
    let selected = format!("{yaml}import_extension: retained\n");
    fixture.seed_current("run_plan", &selected);
    fixture.write(
        ".loopdeck/run-plan.yaml",
        format!("# formatting only\n{selected}"),
    );
    let matched = import_at(fixture.db.clone(), &fixture.root, true).unwrap();
    assert!(matched.divergences.is_empty());

    fixture.write(
        ".loopdeck/run-plan.yaml",
        format!("{yaml}import_extension: legacy\n"),
    );
    let report = import_at(fixture.db.clone(), &fixture.root, false).unwrap();
    assert_eq!(report.divergences.len(), 1);
    assert!(report.divergences[0]
        .detail
        .contains("Source YAML differs outside the typed projection"));
    let imported = records(&fixture.db, &report.project_id);
    let snapshot = record(&imported, "snapshot", "run_plan");
    assert_eq!(snapshot.payload["yaml"], yaml);
    assert_eq!(snapshot.payload["source_yaml"], selected);

    fixture.seed_current("run_plan", "phases: [malformed\n");
    assert!(import_at(fixture.db.clone(), &fixture.root, false).is_err());
    assert_eq!(records(&fixture.db, &report.project_id), imported);
}
