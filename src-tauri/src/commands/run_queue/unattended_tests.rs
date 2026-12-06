use super::executor::{
    append_approved_artifacts, assess_artifact_phase, build_phase_prompt, finalize_worktree,
    handoff_injections, race_with_watchdog, record_handoff_citations, resolved_phase_timeout,
    resolved_phase_token_cap, resolved_run_timeout, terminate_session, ReviewInput, RunClock,
    WatchdogOutcome,
};
use super::interview::{preflight_question_payload, unavailable_codex_questions};
use super::recovery::{
    adopt_verified_delivery, edit_inactive_run_plan, reconcile_inactive_execution_state,
    requeue_all_terminal_phases, requeue_terminal_phase, saved_recovery, PhaseRecovery,
};
use super::worktree::{ensure_phase_worktree, wait_for_bootstrap_child, BootstrapStop};
use super::{apply_handoff_topics, apply_output_types, validate_budgets};
use crate::commands::state::AppState;
use crate::error::AppError;
use crate::execution::{ExecutionState, LoopOrigin};
use crate::runplan::non_code::{apply_phase_pipelines, create_phase_artifact_dir, read_artifact};
use crate::runplan::{InterviewStatus, RunBudgets, RunPhaseStatus, RunPlan, StallPolicy};
use crate::{delivery, delivery_retry, epic, git, handoff, limits, run_recovery};
use crate::{execution, run_executor, runplan};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use uuid::Uuid;

use chrono::Utc;

#[test]
fn unavailable_codex_input_is_preserved_as_a_parked_question() {
    let questions = unavailable_codex_questions(&[crate::runplan::PinnedAnswer {
        question: "Which existing roster entries should the unattended demo use?".into(),
        answer: "(unanswered — native input request unavailable in this mode)".into(),
    }]);

    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].header, "Pre-flight question");
    assert!(questions[0].options.is_empty());
    let payload = preflight_question_payload(&questions).expect("payload");
    assert!(payload.starts_with("__QUESTIONS__["));
    assert!(payload.contains("__END__"));
}

fn plan() -> RunPlan {
    run_executor::build_run_plan(
        "run-budget-test".into(),
        PathBuf::from("/repo"),
        Utc::now(),
        &["phase-1".into()],
        StallPolicy::ContinueIndependent,
        false,
        &[],
    )
}

fn parked_chain() -> RunPlan {
    run_executor::build_run_plan(
        "run-requeue-test".into(),
        PathBuf::from("/repo"),
        Utc::now(),
        &["phase-a".into(), "phase-b".into(), "phase-c".into()],
        StallPolicy::ContinueIndependent,
        false,
        &[],
    )
}

#[test]
fn artifact_recovery_uses_the_saved_directory_without_git() {
    let root = std::env::temp_dir().join(format!("loopdeck-recovery-{}", Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let mut plan = parked_chain();
    plan.phases[0].phase_kind = runplan::RunPhaseKind::Content;

    assert_eq!(
        saved_recovery(&root, &plan, 0).unwrap(),
        PhaseRecovery::Start
    );

    plan.phases[0].attempt = 1;
    assert_eq!(
        saved_recovery(&root, &plan, 0).unwrap(),
        PhaseRecovery::Missing
    );

    create_phase_artifact_dir(&root, &plan, 0).unwrap();
    assert_eq!(
        saved_recovery(&root, &plan, 0).unwrap(),
        PhaseRecovery::SavedFiles
    );

    plan.phases[0].session_id = Some("saved-session".into());
    assert_eq!(
        saved_recovery(&root, &plan, 0).unwrap(),
        PhaseRecovery::Resume
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn artifacts_without_git_are_released_only_after_approval() {
    let root = std::env::temp_dir().join(format!("loopdeck-artifact-{}", Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let mut plan = parked_chain();
    apply_phase_pipelines(
        &mut plan,
        vec![
            runplan::PhasePipeline {
                execution_id: "phase-a".into(),
                phase_kind: runplan::RunPhaseKind::Content,
                review_phase_id: None,
            },
            runplan::PhasePipeline {
                execution_id: "phase-b".into(),
                phase_kind: runplan::RunPhaseKind::ReviewGate,
                review_phase_id: Some("phase-a".into()),
            },
        ],
    )
    .unwrap();
    let draft_dir = create_phase_artifact_dir(&root, &plan, 0).unwrap();
    let review_dir = create_phase_artifact_dir(&root, &plan, 1).unwrap();
    assert_ne!(draft_dir, review_dir);
    assert!(assess_artifact_phase(&root, &plan, 0, None, "**Verdict:** PASS").is_err());

    let draft = draft_dir.join("artifact.md");
    std::fs::write(&draft, "# Reviewed draft\n").unwrap();
    assert!(
        assess_artifact_phase(&root, &plan, 0, None, "Draft is ready.")
            .unwrap()
            .is_none()
    );
    let (path, contents) = read_artifact(&root, &plan, 0).unwrap();
    let input = ReviewInput {
        source: 0,
        path,
        contents,
    };
    let review = assess_artifact_phase(
        &root,
        &plan,
        1,
        Some(&input),
        "**Review:** revise\n**Rationale:** Add an example.",
    )
    .unwrap()
    .unwrap();
    plan.phases[1].reviews.push(review);
    let mut prompt = String::new();
    assert!(append_approved_artifacts(&root, &plan, 2, &mut prompt).is_err());
    assert!(!review_dir.join("approved.md").exists());

    let approval = "**Review:** approve\n**Rationale:** Meets the brief.";
    std::fs::write(&draft, "# Changed during review\n").unwrap();
    assert!(assess_artifact_phase(&root, &plan, 1, Some(&input), approval).is_err());
    std::fs::write(&draft, &input.contents).unwrap();
    let review = assess_artifact_phase(&root, &plan, 1, Some(&input), approval)
        .unwrap()
        .unwrap();
    plan.phases[1].reviews.push(review);
    append_approved_artifacts(&root, &plan, 2, &mut prompt).unwrap();
    let approved = review_dir.join("approved.md");
    assert!(prompt.contains(approved.to_str().unwrap()));
    std::fs::write(draft, "# Changed after approval\n").unwrap();
    assert_eq!(std::fs::read_to_string(approved).unwrap(), input.contents);
    assert!(!root.join(".git").exists());
    assert!(plan
        .phases
        .iter()
        .all(|phase| phase.worktree_path.is_none()));
    std::fs::remove_dir_all(root).unwrap();
}

fn active_execution(id: &str) -> ExecutionState {
    ExecutionState::default()
        .promote_loop_into_current(
            id,
            "Test phase",
            LoopOrigin {
                epic: "test-epic".into(),
                prd: "test-prd".into(),
                phase: "Phase 1".into(),
            },
            Utc::now(),
        )
        .expect("test phase should promote")
}

#[test]
fn inactive_parked_queue_phase_clears_matching_execution_current() {
    let mut plan = parked_chain();
    plan.phases[0].status = RunPhaseStatus::Parked;
    let state = active_execution("phase-a");

    let reconciled = reconcile_inactive_execution_state(&state, &plan, Utc::now())
        .expect("reconciliation should succeed")
        .expect("terminal queue phase should reconcile");

    assert!(reconciled.current.is_none());
    let history = reconciled.history.last().expect("abandon record");
    assert_eq!(history.id, "phase-a");
    assert_eq!(history.outcome, crate::execution::Outcome::Abandoned);
}

#[test]
fn inactive_completed_queue_phase_completes_matching_execution_current() {
    let mut plan = parked_chain();
    plan.phases[0].status = RunPhaseStatus::Completed;
    let state = active_execution("phase-a");

    let reconciled = reconcile_inactive_execution_state(&state, &plan, Utc::now())
        .expect("reconciliation should succeed")
        .expect("completed queue phase should reconcile");

    assert!(reconciled.current.is_none());
    assert_eq!(
        reconciled
            .history
            .last()
            .expect("completion record")
            .outcome,
        crate::execution::Outcome::Completed
    );
}

#[test]
fn inactive_queue_reconciliation_never_clears_an_unrelated_manual_loop() {
    let plan = parked_chain();
    let state = active_execution("manual-loop");

    let reconciled = reconcile_inactive_execution_state(&state, &plan, Utc::now())
        .expect("reconciliation should succeed");

    assert!(reconciled.is_none());
    assert_eq!(state.current.as_ref().unwrap().id, "manual-loop");
}

#[test]
fn inactive_queue_reconciliation_keeps_a_queued_current_phase() {
    let plan = parked_chain();
    let state = active_execution("phase-a");

    let reconciled = reconcile_inactive_execution_state(&state, &plan, Utc::now())
        .expect("reconciliation should succeed");

    assert!(reconciled.is_none());
    assert_eq!(state.current.as_ref().unwrap().id, "phase-a");
}

#[test]
fn retrying_a_parked_phase_requeues_dependents_blocked_only_by_it() {
    let mut plan = parked_chain();
    plan.phases[0].status = RunPhaseStatus::Parked;
    plan.phases[0].park_payload = Some("approval required".into());
    for phase in &mut plan.phases[1..] {
        phase.status = RunPhaseStatus::Parked;
        phase.park_payload = Some("blocked: depends on parked phase phase-a".into());
    }

    requeue_terminal_phase(&mut plan, "phase-a").expect("parked phase should be retryable");

    assert!(plan
        .phases
        .iter()
        .all(|phase| phase.status == RunPhaseStatus::Queued));
    assert_eq!(
        plan.phases[0].park_payload.as_deref(),
        Some("approval required")
    );
    assert!(plan.phases[1..]
        .iter()
        .all(|phase| phase.park_payload.is_none()));
}

#[test]
fn retrying_a_parked_phase_preserves_independent_parks() {
    let mut plan = parked_chain();
    plan.phases[2].depends_on.clear();
    plan.phases[0].status = RunPhaseStatus::Parked;
    plan.phases[0].park_payload = Some("approval required".into());
    plan.phases[1].status = RunPhaseStatus::Parked;
    plan.phases[1].park_payload = Some("blocked: depends on parked phase phase-a".into());
    plan.phases[2].status = RunPhaseStatus::Parked;
    plan.phases[2].park_payload = Some("independent failure".into());

    requeue_terminal_phase(&mut plan, "phase-a").expect("parked phase should be retryable");

    assert_eq!(plan.phases[0].status, RunPhaseStatus::Queued);
    assert_eq!(plan.phases[1].status, RunPhaseStatus::Queued);
    assert_eq!(plan.phases[2].status, RunPhaseStatus::Parked);
    assert_eq!(
        plan.phases[2].park_payload.as_deref(),
        Some("independent failure")
    );
}

#[test]
fn retry_rejects_a_phase_that_is_not_retryable() {
    let mut plan = parked_chain();
    let error = requeue_terminal_phase(&mut plan, "phase-a")
        .expect_err("queued phase must not be silently restarted");
    assert!(error.to_string().contains("is not retryable"));
}

#[test]
fn retry_accepts_a_failed_or_interrupted_phase() {
    for status in [RunPhaseStatus::Failed, RunPhaseStatus::Interrupted] {
        let mut plan = parked_chain();
        plan.phases[0].status = status;
        plan.phases[0].park_payload = Some("turn interrupted".into());

        requeue_terminal_phase(&mut plan, "phase-a")
            .expect("failed and interrupted phases should be retryable");

        assert_eq!(plan.phases[0].status, RunPhaseStatus::Queued);
        assert_eq!(
            plan.phases[0].park_payload.as_deref(),
            Some("turn interrupted")
        );
        assert!(plan.phases[0].recovery_requested);
    }
}

#[test]
fn delivered_phase_is_never_retryable() {
    let mut plan = parked_chain();
    plan.phases[0].status = RunPhaseStatus::Delivered;
    plan.phases[0].park_payload = Some("draft PR: https://github.com/acme/repo/pull/42".into());

    let error = requeue_terminal_phase(&mut plan, "phase-a")
        .expect_err("delivered work must be relinked, never rerun");
    assert!(error.to_string().contains("not retryable"));
    assert_eq!(plan.phases[0].status, RunPhaseStatus::Delivered);
    assert_eq!(requeue_all_terminal_phases(&mut plan), 0);
}

#[test]
fn requeue_all_terminal_phases_requeues_every_retryable_status() {
    let mut plan = parked_chain();
    plan.phases[0].status = RunPhaseStatus::Failed;
    plan.phases[0].park_payload = Some("harness spawn failed".into());
    plan.phases[1].status = RunPhaseStatus::Killed;
    plan.phases[1].park_payload = Some("total run wall-clock budget exceeded".into());
    plan.phases[2].status = RunPhaseStatus::Parked;
    plan.phases[2].park_payload = Some("verify verdict: BLOCK".into());

    let requeued = requeue_all_terminal_phases(&mut plan);

    assert_eq!(requeued, 3);
    assert!(plan
        .phases
        .iter()
        .all(|phase| phase.status == RunPhaseStatus::Queued));
    assert_eq!(
        plan.phases
            .iter()
            .map(|phase| phase.park_payload.as_deref())
            .collect::<Vec<_>>(),
        vec![
            Some("harness spawn failed"),
            Some("total run wall-clock budget exceeded"),
            Some("verify verdict: BLOCK")
        ]
    );
    assert!(plan.phases.iter().all(|phase| phase.recovery_requested));
}

#[test]
fn requeue_all_terminal_phases_leaves_active_and_completed_phases_alone() {
    let mut plan = parked_chain();
    plan.phases[0].status = RunPhaseStatus::Completed;
    plan.phases[1].status = RunPhaseStatus::Running;
    plan.phases[2].status = RunPhaseStatus::Interrupted;
    plan.phases[2].park_payload = Some("turn interrupted".into());

    let requeued = requeue_all_terminal_phases(&mut plan);

    assert_eq!(requeued, 1);
    assert_eq!(plan.phases[0].status, RunPhaseStatus::Completed);
    assert_eq!(plan.phases[1].status, RunPhaseStatus::Running);
    assert_eq!(plan.phases[2].status, RunPhaseStatus::Queued);
    assert_eq!(
        plan.phases[2].park_payload.as_deref(),
        Some("turn interrupted")
    );
    assert!(plan.phases[2].recovery_requested);
}

#[test]
fn requeue_all_terminal_phases_counts_zero_when_nothing_is_retryable() {
    let mut plan = parked_chain();
    for phase in &mut plan.phases {
        phase.status = RunPhaseStatus::Completed;
    }

    assert_eq!(requeue_all_terminal_phases(&mut plan), 0);
}

#[test]
fn handoff_injections_preserve_the_publishers_snapshot_for_attribution() {
    let dir = std::env::temp_dir().join(format!("loopdeck-inject-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join(".loopdeck/handoffs")).unwrap();
    let mut plan = parked_chain();
    plan.phases[0].handoff_topic = Some("phase-a-plan".into());
    let upstream = handoff::Artifact {
        record: handoff::ArtifactRecord {
            artifact: "phase-a-plan".into(),
            author_role: "planner".into(),
            phase: "phase-a".into(),
            artifact_type: handoff::ArtifactType::Plan,
            output_type: handoff::OutputType::CodeBranch,
            created: chrono::NaiveDate::from_ymd_opt(2026, 10, 30).unwrap(),
            summary: "Upstream plan.".into(),
            cites: vec![],
            path: PathBuf::new(),
        },
        body: "## Summary\nUpstream plan.\n\n## Requirements\n1. R1 do the thing.\n\n## Non-Goals\nNothing.".into(),
    };
    handoff::save_artifact(&dir, &upstream).unwrap();

    let loc = epic::LoopLocation {
        epic: "e".into(),
        prd: "p".into(),
        phase: "ph".into(),
        title: "t".into(),
    };
    let locs = vec![("phase-b".into(), loc, vec![])];
    let injections =
        handoff_injections(&dir, &plan, &locs).expect("consumer receives its publisher artifact");

    let artifacts = &injections["phase-b"];
    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0].topic, "phase-a-plan");
    assert!(artifacts[0].artifact.body.contains("R1 do the thing"));
    let rendered = handoff::render_injection("phase-b", artifacts);
    assert!(rendered.contains("R1 do the thing"));
    assert!(rendered.contains("Handoff citations"));

    // The shared store may change while a consumer turn is running.
    // Attribution must use the exact snapshot injected into that turn.
    std::fs::remove_file(dir.join(handoff::store_relative_path("phase-a-plan"))).unwrap();
    plan.phases[1].assigned_agent_name = Some("reviewer".into());
    record_handoff_citations(&dir, &plan, &locs, &injections, "No citations.");
    let entries = handoff::handoffs_for_run(&dir, &plan.id).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].from_role, "planner");
    assert_eq!(entries[0].to_role, "reviewer");
    assert_eq!(entries[0].citation, handoff::CitationResult::Missing);
    assert!(handoff::handoffs_for_run(&dir, "another-run")
        .unwrap()
        .is_empty());
    assert!(handoff_injections(&dir, &plan, &locs).is_err());

    std::fs::remove_dir_all(dir).ok();
}

fn topic(execution_id: &str, topic: &str) -> runplan::PhaseHandoffTopic {
    runplan::PhaseHandoffTopic {
        execution_id: execution_id.into(),
        topic: topic.into(),
    }
}

#[test]
fn apply_handoff_topics_configures_only_the_listed_phases() {
    let mut plan = parked_chain();
    apply_handoff_topics(
        &mut plan,
        &["phase-a".into(), "phase-b".into(), "phase-c".into()],
        vec![topic("phase-a", "phase-a-notes")],
    )
    .expect("valid topic applies");

    assert_eq!(
        plan.phases[0].handoff_topic.as_deref(),
        Some("phase-a-notes")
    );
    assert!(plan.phases[1].handoff_topic.is_none());
    assert!(plan.phases[2].handoff_topic.is_none());
}

#[test]
fn apply_handoff_topics_rejects_a_duplicate_topic_across_phases() {
    let mut plan = parked_chain();
    let error = apply_handoff_topics(
        &mut plan,
        &["phase-a".into(), "phase-b".into()],
        vec![topic("phase-a", "shared"), topic("phase-b", "shared")],
    )
    .expect_err("one topic maps to one file");

    assert!(error.to_string().contains("unique kebab-case slugs"));
}

#[test]
fn apply_handoff_topics_rejects_a_non_kebab_slug_or_unknown_phase() {
    let mut plan = parked_chain();
    let ids = ["phase-a".into(), "phase-b".into()];
    assert!(
        apply_handoff_topics(&mut plan, &ids, vec![topic("phase-a", "Phase A Notes")],).is_err()
    );
    assert!(apply_handoff_topics(&mut plan, &ids, vec![topic("not-in-plan", "topic")],).is_err());
    // A rejected topic leaves the plan untouched.
    assert!(plan
        .phases
        .iter()
        .all(|phase| phase.handoff_topic.is_none()));
}

#[test]
fn phase_prompt_uses_the_configured_output_contract() {
    use handoff::OutputType;

    let mut plan = parked_chain();
    plan.phases[0].handoff_topic = Some("project-brief".into());
    plan.phases[1].handoff_topic = Some("project-draft".into());
    plan.phases[2].handoff_topic = Some("delivery-report".into());
    apply_output_types(
        &mut plan,
        HashMap::from([
            ("phase-a".into(), OutputType::Doc),
            ("phase-b".into(), OutputType::Content),
        ]),
    )
    .unwrap();

    let loc = epic::LoopLocation {
        epic: "test-epic".into(),
        prd: "test-prd".into(),
        phase: "Phase 1".into(),
        title: "Test phase".into(),
    };
    for (index, topic, output_type, section) in [
        (0, "project-brief", "doc", "Document"),
        (1, "project-draft", "content", "Draft"),
    ] {
        let prompt = build_phase_prompt(&plan, index, &loc, "test-branch");
        assert!(prompt.contains(&format!(".loopdeck/handoff-artifacts/{topic}.md")));
        assert!(prompt.contains(&format!("`output_type: {output_type}`")));
        assert!(prompt.contains(&format!("a nonempty `## {section}` section")));
        assert!(prompt.contains("`type: report`"));
    }

    assert_eq!(plan.phases[2].output_type, OutputType::CodeBranch);
    let legacy = build_phase_prompt(&plan, 2, &loc, "test-branch");
    assert!(legacy.contains(".loopdeck/handoff-artifacts/delivery-report.md"));
    assert!(!legacy.contains("output_type:"));
}

#[test]
fn output_type_requires_a_known_phase_and_topic_for_non_code() {
    use handoff::OutputType;

    let mut plan = parked_chain();
    let unknown = apply_output_types(
        &mut plan,
        HashMap::from([("not-in-plan".into(), OutputType::Doc)]),
    )
    .unwrap_err();
    assert!(unknown.to_string().contains("not part of this plan"));

    let missing_topic = apply_output_types(
        &mut plan,
        HashMap::from([("phase-a".into(), OutputType::Content)]),
    )
    .unwrap_err();
    assert!(missing_topic
        .to_string()
        .contains("requires a handoff topic"));
    assert_eq!(plan.phases[0].output_type, OutputType::CodeBranch);
    apply_output_types(
        &mut plan,
        HashMap::from([("phase-a".into(), OutputType::CodeBranch)]),
    )
    .unwrap();
}

#[test]
fn edited_budgets_reject_zero_for_every_limit() {
    for budgets in [
        RunBudgets {
            per_phase_token_cap: Some(0),
            ..Default::default()
        },
        RunBudgets {
            per_phase_wall_clock_secs: Some(0),
            ..Default::default()
        },
        RunBudgets {
            total_run_wall_clock_secs: Some(0),
            ..Default::default()
        },
    ] {
        assert!(validate_budgets(&budgets).is_err());
    }
    assert!(validate_budgets(&RunBudgets {
        per_phase_token_cap: Some(5_000_000),
        ..Default::default()
    })
    .is_ok());
    assert!(validate_budgets(&RunBudgets::default()).is_ok());
}

#[test]
fn continuation_counts_saved_elapsed_time_against_total_cap() {
    let clock = RunClock::new(Duration::from_secs(50 * 60));
    let cap = Duration::from_secs(60 * 60);
    assert!(clock.elapsed() >= Duration::from_secs(50 * 60));
    assert!(clock.remaining(cap) <= Duration::from_secs(10 * 60));
    assert!(clock.remaining(cap) > Duration::ZERO);
    assert_eq!(
        clock.remaining(Duration::from_secs(45 * 60)),
        Duration::ZERO
    );
}

#[test]
fn requeue_and_budget_edits_preserve_both_updates() {
    let directory = std::env::temp_dir().join(format!("loopdeck-budget-edit-{}", Uuid::new_v4()));
    std::fs::create_dir(&directory).unwrap();
    let root = directory.as_path();
    let state = empty_app_state();
    let mut initial = parked_chain();
    initial.phases[0].status = RunPhaseStatus::Interrupted;
    let execution_id = &initial.phases[0].execution_id;
    runplan::save(root, &initial).unwrap();

    let (requeue_loaded, wait_for_requeue) = std::sync::mpsc::channel();
    let (budget_started, wait_for_budget) = std::sync::mpsc::channel();
    let state = &state;
    std::thread::scope(|threads| {
        let requeue = threads.spawn(move || {
            edit_inactive_run_plan(state, root, "active", |plan| {
                requeue_loaded.send(()).unwrap();
                wait_for_budget.recv().unwrap();
                assert!(matches!(
                    state.run_handles.try_lock(),
                    Err(std::sync::TryLockError::WouldBlock)
                ));
                requeue_terminal_phase(plan, execution_id)
            })
            .unwrap();
        });
        wait_for_requeue.recv().unwrap();
        let budget = threads.spawn(move || {
            budget_started.send(()).unwrap();
            edit_inactive_run_plan(state, root, "active", |plan| {
                plan.budgets.total_run_wall_clock_secs = Some(3600);
                Ok(())
            })
            .unwrap();
        });
        requeue.join().unwrap();
        budget.join().unwrap();
    });

    let saved = runplan::load(root).unwrap().unwrap();
    assert_eq!(saved.phases[0].status, RunPhaseStatus::Queued);
    assert!(saved.phases[0].recovery_requested);
    assert_eq!(saved.budgets.total_run_wall_clock_secs, Some(3600));
    std::fs::remove_dir(directory).unwrap();
}

#[test]
fn budget_defaults_are_hard_and_named() {
    let plan = plan();
    assert_eq!(
        resolved_phase_token_cap(&plan),
        limits::DEFAULT_RUN_PHASE_TOKEN_CAP
    );
    assert_eq!(
        resolved_phase_timeout(&plan),
        Duration::from_secs(limits::DEFAULT_RUN_PHASE_WALL_CLOCK_SECS)
    );
    assert_eq!(
        resolved_run_timeout(&plan),
        Duration::from_secs(limits::DEFAULT_RUN_TOTAL_WALL_CLOCK_SECS)
    );
}

#[test]
fn plan_overrides_replace_every_default_budget() {
    let mut plan = plan();
    plan.budgets = RunBudgets {
        per_phase_token_cap: Some(123),
        per_phase_wall_clock_secs: Some(45),
        total_run_wall_clock_secs: Some(67),
    };
    assert_eq!(resolved_phase_token_cap(&plan), 123);
    assert_eq!(resolved_phase_timeout(&plan), Duration::from_secs(45));
    assert_eq!(resolved_run_timeout(&plan), Duration::from_secs(67));
}

#[tokio::test]
async fn stuck_bootstrap_child_is_killed_by_timeout() {
    let mut child = tokio::process::Command::new("/bin/sh")
        .args(["-c", "sleep 30"])
        .kill_on_drop(true)
        .spawn()
        .expect("spawn stuck fixture");
    let cancel = AtomicBool::new(false);
    let outcome = wait_for_bootstrap_child(&mut child, Duration::from_millis(20), &cancel)
        .await
        .expect("watchdog should return a stop reason");
    assert_eq!(outcome, BootstrapStop::TimedOut);
    child.kill().await.expect("kill stuck fixture");
    child.wait().await.expect("reap stuck fixture");
}

/// The epic's top risk (`docs/postmortem-runaway-token-usage.md`): a
/// phase turn that never finishes must not burn the night unnoticed. This
/// races `race_with_watchdog` — the exact mechanism `execute_run` uses to
/// decide "kill this phase" — against a deliberately stuck fixture future
/// standing in for a wedged `claude_session` turn (no mockable seam for a
/// real one exists in this codebase; see `run_executor.rs`'s test module
/// docs for the same limitation on `execute_run` itself).
#[tokio::test]
async fn stuck_phase_turn_is_caught_by_the_watchdog() {
    let stuck = async {
        tokio::time::sleep(Duration::from_secs(30)).await;
        Ok::<u32, AppError>(0)
    };
    let outcome = race_with_watchdog(Duration::from_millis(20), stuck).await;
    assert!(matches!(outcome, WatchdogOutcome::TimedOut));
}

/// The non-stuck path: a turn that finishes well inside its budget is
/// reported as `Completed` with its own result, not mistaken for a stall.
#[tokio::test]
async fn fast_phase_turn_completes_before_the_watchdog_fires() {
    let fast = async { Ok::<u32, AppError>(42) };
    let outcome = race_with_watchdog(Duration::from_secs(5), fast).await;
    match outcome {
        WatchdogOutcome::Completed(Ok(value)) => assert_eq!(value, 42),
        other => panic!("expected Completed(Ok(42)), got {other:?}"),
    }
}

/// A turn-level error (not a stall) still surfaces through `Completed`,
/// not `TimedOut` — the watchdog and turn-failure paths must stay
/// distinguishable so `execute_run` reports the right phase status
/// (`Failed` vs `Killed`).
#[tokio::test]
async fn turn_error_within_budget_is_not_mistaken_for_a_timeout() {
    let erroring = async { Err::<u32, AppError>(AppError::RunPlan("boom".into())) };
    let outcome = race_with_watchdog(Duration::from_secs(5), erroring).await;
    match outcome {
        WatchdogOutcome::Completed(Err(AppError::RunPlan(msg))) => assert_eq!(msg, "boom"),
        other => panic!("expected Completed(Err(RunPlan(\"boom\"))), got {other:?}"),
    }
}

fn empty_app_state() -> AppState {
    AppState {
        config: std::sync::Mutex::new(crate::config::GlobalConfig::default()),
        claude_sessions: std::sync::Mutex::new(std::collections::HashMap::new()),
        pending_answers: std::sync::Mutex::new(std::collections::HashMap::new()),
        pending_permissions: std::sync::Mutex::new(std::collections::HashMap::new()),
        pending_plans: std::sync::Mutex::new(std::collections::HashMap::new()),
        interrupt_slots: std::sync::Mutex::new(std::collections::HashMap::new()),
        run_handles: std::sync::Mutex::new(std::collections::HashMap::new()),
        multi_agent_active_runs: std::sync::Mutex::new(std::collections::HashSet::new()),
        multi_agent_manifest_locks: std::sync::Mutex::new(std::collections::HashMap::new()),
    }
}

fn init_test_repo(dir: &Path) {
    for args in [
        vec!["init"],
        vec!["config", "user.email", "test@loopdeck.dev"],
        vec!["config", "user.name", "LoopDeck Test"],
    ] {
        std::process::Command::new("git")
            .args(["-C"])
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
    }
    std::fs::write(dir.join("README.md"), "# test\n").unwrap();
    for args in [vec!["add", "."], vec!["commit", "-m", "initial"]] {
        std::process::Command::new("git")
            .args(["-C"])
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
    }
}

/// A fresh temp git repo (with one commit) for worktree lifecycle tests.
/// Distinct from `plan()` above, which targets a fake `/repo` path — these
/// tests spawn real `git worktree` commands, so they need a real repo.
fn temp_git_repo(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "loopdeck-runqueue-worktree-{name}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    init_test_repo(&dir);
    dir
}

fn plan_with_phases(project: &Path, phases: Vec<runplan::RunPhase>) -> RunPlan {
    let mut p = plan();
    // `run_worktree_path` derives the destination from the branch name,
    // whose unique run-id suffix keeps lifecycle tests isolated even when
    // they share a parent directory.
    p.id = format!("run-{}", uuid::Uuid::new_v4());
    p.project = project.to_path_buf();
    p.phases = phases;
    p
}

#[test]
fn verified_existing_delivery_closes_run_once_and_preserves_worktree_edits() {
    let dir = temp_git_repo("adopt-delivery").canonicalize().unwrap();
    let execution_id = "sample/recovered";
    let mut plan = plan_with_phases(&dir, vec![failed_phase(execution_id)]);
    let (worktree, branch, _) = ensure_phase_worktree(&dir, &plan, 0).unwrap();
    plan.phases[0].worktree_path = Some(worktree.clone());
    plan.phases[0].worktree_branch = Some(branch.clone());
    plan.phases[0].status = RunPhaseStatus::Queued;
    plan.phases[0].resume_session_id = Some("codex:saved".into());
    plan.phases[0].handoff_topic = Some("recovered-doc".into());
    plan.phases[0].output_type = handoff::OutputType::Doc;
    runplan::save(&dir, &plan).unwrap();
    std::fs::write(worktree.join("local.txt"), "keep me").unwrap();
    let artifact_dir = worktree.join(".loopdeck/handoff-artifacts");
    std::fs::create_dir_all(&artifact_dir).unwrap();
    std::fs::write(
        artifact_dir.join("recovered-doc.md"),
        "---\nartifact: recovered-doc\nauthor_role: planner\nphase: sample/recovered\n\
         type: report\noutput_type: doc\ncreated: 2026-11-28\nsummary: Recovered document\n\
         ---\n## Summary\nRecovered document.\n\n## Document\nRecovered output.\n",
    )
    .unwrap();

    let make_evidence = |commit: String| {
        let rubric = delivery::rubric_from_phase_draft(
            "## Verify Verdict\n**Verdict:** PASS\n| 1 | Check | PASS | README.md |\n## Run metadata\n- `sample/recovered` — Recovered",
            execution_id,
            Utc::now(),
        ).unwrap();
        run_recovery::VerifiedDelivery {
            url: "https://github.com/sample/project/pull/42".into(),
            commit,
            rubric,
        }
    };
    assert!(!adopt_verified_delivery(&dir, &plan, 0, make_evidence("stale-head".into())).unwrap());
    let mut retry = delivery_retry::DeliveryRetryRecord {
        execution_ids: vec![execution_id.into()],
        branch,
        worktree: worktree.clone(),
        stage: delivery_retry::DeliveryStage::Pushed,
        reason: "delivery stopped before bookkeeping".into(),
        rubric: None,
        pr_title: "Recovered".into(),
        recorded_at: Utc::now(),
        prd_file: None,
        budget_summary: None,
        checkpoint: None,
    };
    delivery_retry::save(&dir, &retry).unwrap();
    retry.branch = "run/unrelated".into();
    delivery_retry::save(&dir, &retry).unwrap();

    let commit = git::head_commit(&worktree).unwrap();
    assert!(adopt_verified_delivery(&dir, &plan, 0, make_evidence(commit.clone())).unwrap());
    assert_eq!(delivery_retry::load_all(&dir).unwrap(), vec![retry]);
    let artifact = handoff::load_artifact(&dir, "recovered-doc")
        .unwrap()
        .unwrap();
    assert_eq!(artifact.record.output_type, handoff::OutputType::Doc);
    assert!(artifact.body.contains("## Document\nRecovered output."));
    let updated = runplan::load(&dir).unwrap().unwrap();
    assert_eq!(updated.phases[0].status, RunPhaseStatus::Delivered);
    assert!(updated.phases[0].resume_session_id.is_none());
    assert!(!adopt_verified_delivery(&dir, &updated, 0, make_evidence(commit.clone())).unwrap());
    let prd_dir = dir.join("docs/epics/sample");
    std::fs::create_dir_all(&prd_dir).unwrap();
    std::fs::write(
        prd_dir.join("README.md"),
        "---\ntitle: Sample\nslug: sample\nmilestone: unassigned\nstatus: proposed\ndescription: Sample\n---\n\n# Sample\n",
    )
    .unwrap();
    std::fs::write(
        prd_dir.join("prd-recovered.md"),
        "---\nprd: prd-recovered\nepic: sample\nstatus: proposed\ndescription: Recovery\n---\n\n# Recovery\n\n## Phases\n\n### Phase 1 — Recover\n\n- [ ] `sample/recovered` Recovered\n",
    )
    .unwrap();
    assert!(adopt_verified_delivery(&dir, &updated, 0, make_evidence(commit.clone())).unwrap());
    let completed = runplan::load(&dir).unwrap().unwrap();
    assert_eq!(completed.phases[0].status, RunPhaseStatus::Completed);
    assert_eq!(epic::loop_checked(&dir, execution_id), Some(false));
    let history = execution::load(&dir).unwrap().state.history;
    let links = history.last().unwrap().delivery.as_ref().unwrap();
    assert_eq!(links.commit.as_ref(), Some(&commit));
    assert!(!adopt_verified_delivery(&dir, &completed, 0, make_evidence(commit)).unwrap());
    assert_eq!(
        std::fs::read_to_string(worktree.join("local.txt")).unwrap(),
        "keep me"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

fn completed_phase(id: &str) -> runplan::RunPhase {
    runplan::RunPhase {
        execution_id: id.into(),
        status: RunPhaseStatus::Completed,
        interview: vec![],
        interview_status: InterviewStatus::Answered,
        depends_on: vec![],
        assigned_agent: None,
        park_payload: None,
        token_usage: 0,
        wall_clock_secs: 0,
        ..Default::default()
    }
}

fn failed_phase(id: &str) -> runplan::RunPhase {
    runplan::RunPhase {
        status: RunPhaseStatus::Failed,
        ..completed_phase(id)
    }
}

/// Create: `ensure_phase_worktree` on a fresh plan creates a real linked
/// worktree, cuts it from the default branch, and returns the identity the
/// caller persists on the phase.
#[test]
fn ensure_phase_worktree_creates_a_phase_scoped_worktree() {
    let dir = temp_git_repo("create");
    let plan = plan_with_phases(&dir, vec![completed_phase("phase-1")]);

    let (worktree, branch, created) =
        ensure_phase_worktree(&dir, &plan, 0).expect("create worktree");

    assert!(created);
    assert!(branch.starts_with("run/phase-1-p1-"), "{branch}");
    assert!(git::worktree_list(&dir).unwrap().contains(&worktree));

    git::worktree_remove(&dir, &worktree).ok();
    std::fs::remove_dir_all(&dir).ok();
}

/// Clean handoff (`prd-verified-delivery-reconciliation` Phase 4): a new
/// phase branch is cut from the default branch, not from whatever the main
/// worktree has checked out. A fix committed to a stray branch must not
/// ride into the next phase's base.
#[test]
fn ensure_phase_worktree_bases_new_branch_on_default_branch_not_head() {
    let dir = temp_git_repo("base");
    let run_git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(args)
            .output()
            .unwrap()
    };
    run_git(&["branch", "-m", "main"]);
    let main_tip = String::from_utf8(run_git(&["rev-parse", "main"]).stdout).unwrap();
    // Stray branch with a commit the main worktree now sits on.
    run_git(&["checkout", "-q", "-b", "stray-fix"]);
    std::fs::write(dir.join("stray.txt"), "not for the next run\n").unwrap();
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "stray fix"]);
    let stray_tip = String::from_utf8(run_git(&["rev-parse", "HEAD"]).stdout).unwrap();

    let plan = plan_with_phases(&dir, vec![completed_phase("phase-1")]);
    let (worktree, _, _) = ensure_phase_worktree(&dir, &plan, 0).expect("create worktree");

    let tip = String::from_utf8(
        std::process::Command::new("git")
            .args(["-C"])
            .arg(&worktree)
            .arg("rev-parse")
            .arg("HEAD")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(
        tip.trim(),
        main_tip.trim(),
        "phase branch must start at main"
    );
    assert_ne!(tip.trim(), stray_tip.trim());
    assert!(!worktree.join("stray.txt").exists());

    run_git(&["worktree", "remove", "--force", worktree.to_str().unwrap()]);
    std::fs::remove_dir_all(&dir).ok();
}

/// Clean handoff record persists at delivery and reloads with the
/// delivered branch, PR URL, retained worktree, and next base.
#[test]
fn record_handoff_persists_a_loadable_handoff_record() {
    let dir = temp_git_repo("handoff");
    let plan = plan_with_phases(&dir, vec![completed_phase("phase-1")]);
    let (worktree, branch, _) = ensure_phase_worktree(&dir, &plan, 0).expect("create worktree");

    handoff::record_delivery(&dir, &branch, &worktree, "https://github.com/o/r/pull/42").unwrap();

    let record = handoff::load(&dir)
        .unwrap()
        .expect("handoff record written");
    assert_eq!(record.delivered_branch, branch);
    assert_eq!(record.pr_url, "https://github.com/o/r/pull/42");
    assert_eq!(record.worktree, worktree);
    assert_eq!(record.next_base, git::default_branch(&dir).unwrap());

    std::process::Command::new("git")
        .args(["-C"])
        .arg(&dir)
        .args(["worktree", "remove", "--force"])
        .arg(&worktree)
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).ok();
}

/// Resume: calling `ensure_phase_worktree` again for a phase whose
/// recorded worktree still exists is idempotent — no second worktree or
/// branch.
#[test]
fn ensure_phase_worktree_resumes_without_duplicating() {
    let dir = temp_git_repo("resume");
    let mut plan = plan_with_phases(&dir, vec![completed_phase("phase-1")]);
    let (first, first_branch, _) = ensure_phase_worktree(&dir, &plan, 0).expect("create worktree");
    plan.phases[0].worktree_path = Some(first.clone());
    plan.phases[0].worktree_branch = Some(first_branch.clone());

    std::fs::write(first.join("existing.txt"), "unfinished changes").unwrap();
    plan.phases[0].attempt = 1;
    plan.phases[0].recovery_requested = true;
    assert_eq!(
        saved_recovery(&dir, &plan, 0).unwrap(),
        PhaseRecovery::SavedFiles
    );
    plan.phases[0].session_id = Some("saved-session".into());
    assert_eq!(
        saved_recovery(&dir, &plan, 0).unwrap(),
        PhaseRecovery::Resume
    );
    let (second, second_branch, created) =
        ensure_phase_worktree(&dir, &plan, 0).expect("resume worktree");

    assert_eq!(first, second);
    assert_eq!(first_branch, second_branch);
    assert!(!created);
    assert_eq!(
        std::fs::read_to_string(second.join("existing.txt")).unwrap(),
        "unfinished changes"
    );
    assert_eq!(
        git::worktree_list(&dir)
            .unwrap()
            .iter()
            .filter(|p| **p == first)
            .count(),
        1,
        "resuming must not create a second linked worktree"
    );

    std::fs::remove_file(first.join("existing.txt")).unwrap();
    git::worktree_remove(&dir, &first).ok();
    std::fs::remove_dir_all(&dir).ok();
}

/// Resume-from-branch (`prd-verified-delivery-reconciliation` Phase 2):
/// a recorded worktree removed from Git's inventory while its branch
/// survived is recreated at the same path from that branch — no second
/// branch, no hard stop.
#[test]
fn ensure_phase_worktree_recreates_from_surviving_branch() {
    let dir = temp_git_repo("recreate");
    let mut plan = plan_with_phases(&dir, vec![completed_phase("phase-1")]);
    let (first, branch, _) = ensure_phase_worktree(&dir, &plan, 0).expect("create worktree");
    plan.phases[0].worktree_path = Some(first.clone());
    plan.phases[0].worktree_branch = Some(branch.clone());

    git::worktree_remove(&dir, &first).expect("remove worktree, keep branch");
    assert!(!first.exists());
    assert!(git::branch_exists(&dir, &branch));

    let (second, second_branch, created) =
        ensure_phase_worktree(&dir, &plan, 0).expect("recreate from branch");

    assert_eq!(first, second, "recreated at the same recorded path");
    assert_eq!(branch, second_branch);
    assert!(created);
    assert!(second.exists());

    git::worktree_remove(&dir, &second).ok();
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn phase_retry_parks_if_the_previous_checkout_is_missing() {
    let dir = temp_git_repo("retry-missing-worktree");
    let mut plan = plan_with_phases(&dir, vec![failed_phase("phase-1")]);
    let (path, branch, _) = ensure_phase_worktree(&dir, &plan, 0).unwrap();
    plan.phases[0].worktree_path = Some(path.clone());
    plan.phases[0].worktree_branch = Some(branch.clone());
    plan.phases[0].attempt = 1;
    git::worktree_remove(&dir, &path).unwrap();
    requeue_terminal_phase(&mut plan, "phase-1").unwrap();
    assert_eq!(
        saved_recovery(&dir, &plan, 0).unwrap(),
        PhaseRecovery::Missing
    );
    let error = ensure_phase_worktree(&dir, &plan, 0)
        .unwrap_err()
        .to_string();
    assert!(error.contains("still has its commits"));
    assert!(!path.exists());
    assert!(git::branch_exists(&dir, &branch));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Every phase worktree lives under `.loopdeck/runs/`, and the ignore
/// rule keeping managed worktrees out of the main checkout's untracked
/// view is appended exactly once.
#[test]
fn ensure_phase_worktree_ignores_managed_runs_dir_once() {
    let dir = temp_git_repo("ignore");
    let plan = plan_with_phases(&dir, vec![completed_phase("phase-1")]);

    let (worktree, _, _) = ensure_phase_worktree(&dir, &plan, 0).expect("create worktree");

    // Git canonicalizes the worktree path (`/var` → `/private/var` on
    // macOS); compare against the canonical repo dir.
    let canonical_dir = std::fs::canonicalize(&dir).unwrap();
    assert!(worktree.starts_with(canonical_dir.join(".loopdeck").join("runs")));
    let gitignore = std::fs::read_to_string(dir.join(".gitignore")).unwrap();
    assert_eq!(
        gitignore
            .lines()
            .filter(|l| l.trim() == ".loopdeck/runs/")
            .count(),
        1,
        "ignore rule appended exactly once"
    );

    git::worktree_remove(&dir, &worktree).ok();
    std::fs::remove_dir_all(&dir).ok();
}

/// Parallel scheduling: two phases get two disjoint worktrees on two
/// branches cut from the same default tip. This is the cleanup-race
/// guard: removing one phase's worktree must never touch its sibling.
#[test]
fn phase_worktrees_are_disjoint_and_cleanup_is_isolated() {
    let dir = temp_git_repo("parallel");
    let plan = plan_with_phases(
        &dir,
        vec![completed_phase("phase-a"), completed_phase("phase-b")],
    );

    let (first, first_branch, _) = ensure_phase_worktree(&dir, &plan, 0).expect("a");
    let (second, second_branch, _) = ensure_phase_worktree(&dir, &plan, 1).expect("b");

    assert_ne!(first, second);
    assert_ne!(first_branch, second_branch);
    // Git canonicalizes the worktree path (`/var` → `/private/var` on
    // macOS), so compare against the canonical repo root.
    let canonical_dir = std::fs::canonicalize(&dir).unwrap();
    assert!(first.starts_with(canonical_dir.join(".loopdeck")));
    assert!(second.starts_with(canonical_dir.join(".loopdeck")));

    git::worktree_remove(&dir, &first).expect("remove a");
    assert!(!first.exists());
    assert!(second.exists(), "sibling worktree must survive cleanup");

    git::worktree_remove(&dir, &second).ok();
    std::fs::remove_dir_all(&dir).ok();
}

/// Retain-on-delivery (`clean-handoff`, superseding the old prune-on-
/// success): every phase delivered → each phase worktree stays on disk
/// under `.loopdeck/runs/`, flagged kept, with its recorded path/branch
/// intact so the branch + PR stay reviewable.
#[test]
fn finalize_worktree_retains_every_delivered_phase_worktree() {
    let dir = temp_git_repo("retain");
    let plan = plan_with_phases(&dir, vec![completed_phase("phase-1")]);
    let (worktree, branch, _) = ensure_phase_worktree(&dir, &plan, 0).expect("create worktree");

    let mut plan = plan;
    finalize_worktree(&mut plan);

    assert!(plan.environment.worktree_kept);
    assert!(
        worktree.exists(),
        "the delivered worktree must remain on disk"
    );
    assert!(git::branch_exists(&dir, &branch));

    git::worktree_remove(&dir, &worktree).ok();
    std::fs::remove_dir_all(&dir).ok();
}

/// Keep-on-failure: any phase not delivered → the same retention, so a
/// failed run stays inspectable.
#[test]
fn finalize_worktree_keeps_on_any_non_completed_phase() {
    let dir = temp_git_repo("keep-failed");
    let plan = plan_with_phases(
        &dir,
        vec![completed_phase("phase-1"), failed_phase("phase-2")],
    );
    let (worktree, _, _) = ensure_phase_worktree(&dir, &plan, 0).expect("create worktree");

    let mut plan = plan;
    finalize_worktree(&mut plan);

    assert!(plan.environment.worktree_kept);
    assert!(worktree.exists(), "a kept worktree must remain on disk");

    git::worktree_remove(&dir, &worktree).ok();
    std::fs::remove_dir_all(&dir).ok();
}

/// `terminate_session` is the side effect a caught stall relies on to
/// actually free the stuck process (its removal drops the last `Arc`,
/// which invokes the harness's graceful-EOF-then-SIGKILL `Drop`). Without
/// a mockable `claude_session`, this only proves the map-eviction half —
/// removing an absent entry is a safe no-op, which is what every timeout
/// on a project with no cached session (the common unattended-run case:
/// each phase spawns fresh) actually exercises.
#[test]
fn terminate_session_on_an_absent_entry_is_a_safe_no_op() {
    let state = empty_app_state();
    assert!(terminate_session(&state, Path::new("/does/not/matter")).is_ok());
}
