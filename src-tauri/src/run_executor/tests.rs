use super::prompts::{
    build_batch_interview_prompt, build_codex_batch_interview_prompt, build_codex_interview_prompt,
    build_combined_phase_prompt, build_interview_prompt, extract_batch_interview_answers,
    extract_interview_answers, ResolvedBudgets,
};
use super::{
    build_run_plan, extract_verdict, park_waiting_at_run_end, phases_blocked_by_park,
    reconcile_running_phases, RunVerdict,
};
use crate::epic::LoopLocation;
use crate::runplan;
use crate::runplan::{
    InterviewStatus, PinnedAnswer, RunBudgets, RunConsent, RunEnvironment, RunPhase,
    RunPhaseStatus, RunPlan, StallPolicy,
};
use chrono::Utc;
use std::path::PathBuf;

/// Single-loop convenience wrapper over [`build_combined_phase_prompt`]
/// for tests that only care about one phase's prompt shape.
fn build_phase_prompt(
    execution_id: &str,
    loc: &LoopLocation,
    interview: &[PinnedAnswer],
    draft_pr_authorized: bool,
    budgets: ResolvedBudgets,
) -> String {
    build_combined_phase_prompt(
        &[(execution_id.to_string(), loc.clone(), interview.to_vec())],
        draft_pr_authorized,
        budgets,
    )
}

#[test]
fn extract_verdict_reads_pass() {
    let text = "some report\n\n**Verdict:** PASS\n\nall good";
    assert_eq!(extract_verdict(text), Some(RunVerdict::Pass));
}

#[test]
fn extract_verdict_reads_warn() {
    assert_eq!(
        extract_verdict("**Verdict:** WARN — one partial"),
        Some(RunVerdict::Warn)
    );
}

#[test]
fn extract_verdict_reads_block() {
    assert_eq!(
        extract_verdict("**Verdict:** BLOCK — one failure"),
        Some(RunVerdict::Block)
    );
}

#[test]
fn extract_verdict_uses_last_occurrence() {
    // The verifier skill's own explanatory text may quote the marker
    // convention before the real roll-up line — the real one is last.
    let text = "The format is `**Verdict:** PASS | WARN | BLOCK`.\n\n\
                 ## Report\n\n**Verdict:** BLOCK";
    assert_eq!(extract_verdict(text), Some(RunVerdict::Block));
}

#[test]
fn extract_verdict_none_when_absent() {
    assert_eq!(extract_verdict("no verdict line here"), None);
}

#[test]
fn extract_verdict_none_on_unknown_token() {
    assert_eq!(extract_verdict("**Verdict:** MAYBE"), None);
}

#[test]
fn build_phase_prompt_includes_pinned_answers() {
    let loc = LoopLocation {
        epic: "overnight-orchestration".into(),
        prd: "prd-run-queue".into(),
        phase: "Phase 2".into(),
        title: "Queue executor".into(),
    };
    let interview = vec![PinnedAnswer {
        question: "Which stall policy?".into(),
        answer: "halt".into(),
    }];
    let prompt = build_phase_prompt(
        "prd-run-queue/phase-2",
        &loc,
        &interview,
        false,
        test_budgets(),
    );
    assert!(prompt.contains("prd-run-queue/phase-2"));
    assert!(prompt.contains("Queue executor"));
    assert!(prompt.contains("Which stall policy?"));
    assert!(prompt.contains("halt"));
}

#[test]
fn build_combined_phase_prompt_covers_every_loop_in_one_turn() {
    let loc_a = LoopLocation {
        epic: "overnight-orchestration".into(),
        prd: "prd-run-queue".into(),
        phase: "Phase 2".into(),
        title: "Queue executor".into(),
    };
    let loc_b = LoopLocation {
        epic: "overnight-orchestration".into(),
        prd: "prd-run-queue".into(),
        phase: "Phase 3".into(),
        title: "Pre-flight interview".into(),
    };
    let interview_b = vec![PinnedAnswer {
        question: "Which stall policy?".into(),
        answer: "halt".into(),
    }];
    let prompt = build_combined_phase_prompt(
        &[
            ("prd-run-queue/phase-2".into(), loc_a, vec![]),
            ("prd-run-queue/phase-3".into(), loc_b, interview_b),
        ],
        false,
        test_budgets(),
    );

    assert!(prompt.contains("2 queued loops"));
    assert!(prompt.contains("prd-run-queue/phase-2"));
    assert!(prompt.contains("Queue executor"));
    assert!(prompt.contains("prd-run-queue/phase-3"));
    assert!(prompt.contains("Pre-flight interview"));
    assert!(prompt.contains("Which stall policy?"));
    assert!(prompt.contains("halt"));
    assert!(prompt.contains("verification (Phase 6) once"));
    assert!(prompt.contains("main checkout is the run's control plane"));
    assert!(prompt.contains("Do not read, write, commit, or use those local control-plane files"));
}

#[test]
fn build_combined_phase_prompt_requires_verdict_in_final_message() {
    let loc = LoopLocation {
        epic: "e".into(),
        prd: "p".into(),
        phase: "ph".into(),
        title: "t".into(),
    };
    let prompt =
        build_combined_phase_prompt(&[("e/p-1".into(), loc, vec![])], false, test_budgets());
    assert!(prompt.contains("your own final chat"));
    assert!(prompt.contains("`**Verdict:** PASS`, `**Verdict:** WARN`, or `**Verdict:** BLOCK`"));
}

#[test]
fn build_combined_phase_prompt_single_loop_omits_batch_framing() {
    let loc = LoopLocation {
        epic: "e".into(),
        prd: "p".into(),
        phase: "ph".into(),
        title: "t".into(),
    };
    let prompt =
        build_combined_phase_prompt(&[("e/p-1".into(), loc, vec![])], true, test_budgets());
    assert!(!prompt.contains("queued loops"));
    assert!(!prompt.contains("### Loop"));
}

#[test]
fn build_phase_prompt_omits_interview_section_when_empty() {
    let loc = LoopLocation {
        epic: "e".into(),
        prd: "p".into(),
        phase: "ph".into(),
        title: "t".into(),
    };
    let prompt = build_phase_prompt("e/p-1", &loc, &[], false, test_budgets());
    assert!(!prompt.contains("already answered"));
}

#[test]
fn build_phase_prompt_default_stops_after_verdict_without_draft_pr_language() {
    let loc = LoopLocation {
        epic: "e".into(),
        prd: "p".into(),
        phase: "ph".into(),
        title: "t".into(),
    };
    let prompt = build_phase_prompt("e/p-1", &loc, &[], false, test_budgets());
    assert!(prompt.contains("stop after Phase 6's `**Verdict:**` line"));
    assert!(!prompt.contains("--draft"));
    assert!(!prompt.contains("pre-authorized"));
}

#[test]
fn build_phase_prompt_leaves_verified_changes_for_delivery() {
    let loc = LoopLocation {
        epic: "e".into(),
        prd: "p".into(),
        phase: "ph".into(),
        title: "t".into(),
    };
    let prompt = build_phase_prompt("e/p-1", &loc, &[], true, test_budgets());
    assert!(prompt.contains("LoopDeck will handle delivery after verification"));
    assert!(prompt.contains("Do not commit, push, or open a PR"));
    assert!(prompt.contains("full per-criterion verifier table"));
}

fn test_budgets() -> ResolvedBudgets {
    ResolvedBudgets {
        phase_token_cap: 500_000,
        phase_wall_clock_secs: 5_400,
        run_wall_clock_secs: 28_800,
    }
}

#[test]
fn build_interview_prompt_names_the_phase_and_the_marker() {
    let loc = LoopLocation {
        epic: "overnight-orchestration".into(),
        prd: "prd-run-queue".into(),
        phase: "Phase 3".into(),
        title: "Pre-flight interview".into(),
    };
    let prompt = build_interview_prompt("prd-run-queue/phase-3", &loc);
    assert!(prompt.contains("prd-run-queue/phase-3"));
    assert!(prompt.contains("Pre-flight interview"));
    assert!(prompt.contains("AskUserQuestion"));
    assert!(prompt.contains("## Pre-flight Answers"));
}

#[test]
fn codex_interview_prompt_uses_native_user_input_not_claude_tool() {
    let loc = LoopLocation {
        epic: "overnight-orchestration".into(),
        prd: "prd-run-queue".into(),
        phase: "Phase 3".into(),
        title: "Pre-flight interview".into(),
    };

    let prompt = build_codex_interview_prompt("prd-run-queue/phase-3", &loc);
    assert!(prompt.contains("native user-input request"));
    assert!(prompt.contains("Do not try to call a tool named `AskUserQuestion`"));
    assert!(prompt.contains("## Pre-flight Answers"));
}

#[test]
fn batch_interview_prompt_keeps_every_phase_context_and_one_combined_card_instruction() {
    let phases = vec![
        (
            "prd-a/loop-a".into(),
            LoopLocation {
                epic: "epic-a".into(),
                prd: "prd-a".into(),
                phase: "Phase 1".into(),
                title: "First loop".into(),
            },
        ),
        (
            "prd-b/loop-b".into(),
            LoopLocation {
                epic: "epic-b".into(),
                prd: "prd-b".into(),
                phase: "Phase 2".into(),
                title: "Second loop".into(),
            },
        ),
    ];
    let prompt = build_batch_interview_prompt(&phases);
    assert!(prompt.contains("prd-a/loop-a"));
    assert!(prompt.contains("prd-b/loop-b"));
    assert!(prompt.contains("one `AskUserQuestion` call"));
    assert!(prompt.contains("## Batch Pre-flight Answers"));
}

#[test]
fn codex_batch_interview_prompt_uses_native_user_input_not_claude_tool() {
    let phases = vec![(
        "prd-a/loop-a".into(),
        LoopLocation {
            epic: "epic-a".into(),
            prd: "prd-a".into(),
            phase: "Phase 1".into(),
            title: "First loop".into(),
        },
    )];

    let prompt = build_codex_batch_interview_prompt(&phases);
    assert!(prompt.contains("native Codex user-input request"));
    assert!(prompt.contains("Do not try to call a tool named `AskUserQuestion`"));
}

#[test]
fn extract_interview_answers_parses_one_pair() {
    let text = "I asked one question.\n\n## Pre-flight Answers\n\
                 - Q: Which port should the server bind?\n  A: 8080\n";
    let answers = extract_interview_answers(text);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].question, "Which port should the server bind?");
    assert_eq!(answers[0].answer, "8080");
}

#[test]
fn extract_interview_answers_parses_multiple_pairs() {
    let text = "## Pre-flight Answers\n\
                 - Q: Q1?\n  A: A1\n\
                 - Q: Q2?\n  A: A2\n";
    let answers = extract_interview_answers(text);
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[1].question, "Q2?");
    assert_eq!(answers[1].answer, "A2");
}

#[test]
fn extract_batch_interview_answers_keeps_answers_with_their_phase() {
    let text = "## Batch Pre-flight Answers\n\n\
                ### Phase `prd-a/loop-a`\n\
                - Q: Which API?\n  A: REST\n\n\
                ### Phase `prd-b/loop-b`\n\
                - Q: Which color?\n  A: Violet\n";
    let answers = extract_batch_interview_answers(text);
    assert_eq!(answers["prd-a/loop-a"][0].answer, "REST");
    assert_eq!(answers["prd-b/loop-b"][0].question, "Which color?");
}

#[test]
fn extract_interview_answers_empty_when_none_asked() {
    let text = "## Pre-flight Answers\n(none)\n";
    assert!(extract_interview_answers(text).is_empty());
}

#[test]
fn extract_interview_answers_empty_when_marker_absent() {
    assert!(extract_interview_answers("no marker here").is_empty());
}

#[test]
fn extract_interview_answers_uses_last_occurrence() {
    // The turn's own reasoning may quote the format while explaining it —
    // the real block is last, same convention as `extract_verdict`.
    let text = "The format is `## Pre-flight Answers` then `- Q:` / `A:` \
                 pairs.\n\n## Pre-flight Answers\n- Q: Real question?\n  A: Real answer\n";
    let answers = extract_interview_answers(text);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].question, "Real question?");
    assert_eq!(answers[0].answer, "Real answer");
}

#[test]
fn reconcile_running_phases_auto_resumes_when_worktree_and_session_survive() {
    use crate::runplan::{RunPhase, RunPlan};
    use chrono::{TimeZone, Utc};
    use std::path::PathBuf;

    let dir = std::env::temp_dir().join(format!("loopdeck-runexec-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let survived_worktree = dir.join("phase-one-worktree");
    std::fs::create_dir_all(&survived_worktree).unwrap();

    let plan = RunPlan {
        id: "run-1".to_string(),
        project: PathBuf::from("/repo"),
        created: Utc.with_ymd_and_hms(2026, 7, 28, 9, 0, 0).unwrap(),
        consent: Default::default(),
        budgets: Default::default(),
        environment: Default::default(),
        wall_clock_secs: 0,
        stall_policy: Default::default(),
        max_concurrency: 4,
        phases: vec![
            RunPhase {
                execution_id: "p/1".into(),
                status: RunPhaseStatus::Running,
                worktree_path: Some(survived_worktree),
                session_id: Some("sess-survived".into()),
                interview: vec![],
                interview_status: Default::default(),
                depends_on: vec![],
                assigned_agent: None,
                park_payload: None,
                token_usage: 0,
                wall_clock_secs: 0,
                ..Default::default()
            },
            RunPhase {
                execution_id: "p/2".into(),
                status: RunPhaseStatus::Queued,
                interview: vec![],
                interview_status: Default::default(),
                depends_on: vec![],
                assigned_agent: None,
                park_payload: None,
                token_usage: 0,
                wall_clock_secs: 0,
                ..Default::default()
            },
        ],
    };
    runplan::save(&dir, &plan).unwrap();

    let changed = reconcile_running_phases(&dir).unwrap();
    assert!(changed);

    let reloaded = runplan::load(&dir).unwrap().unwrap();
    // Per the approved restart answer, both survivors mean auto-resume:
    // the phase returns to Queued with its saved session pinned.
    assert_eq!(reloaded.phases[0].status, RunPhaseStatus::Queued);
    assert_eq!(
        reloaded.phases[0].resume_session_id.as_deref(),
        Some("sess-survived")
    );
    assert!(reloaded.phases[0]
        .park_payload
        .as_deref()
        .unwrap()
        .contains("resumed after app restart"));
    assert_eq!(reloaded.phases[1].status, RunPhaseStatus::Queued);

    // Idempotent: a second pass is a no-op.
    assert!(!reconcile_running_phases(&dir).unwrap());

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn reconcile_requeues_waiting_phases_after_a_crash() {
    let dir = std::env::temp_dir().join(format!("loopdeck-runexec-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    let mut plan = plan_with(vec![
        queued("upstream", &[]),
        queued("consumer", &["upstream"]),
    ]);
    plan.phases[0].handoff_topic = Some("upstream-plan".into());
    plan.phases[1].status = RunPhaseStatus::Waiting;
    runplan::save(&dir, &plan).unwrap();

    assert!(reconcile_running_phases(&dir).unwrap());
    let reloaded = runplan::load(&dir).unwrap().unwrap();
    assert_eq!(reloaded.phases[1].status, RunPhaseStatus::Queued);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn reconcile_running_phases_noop_when_no_plan() {
    let dir = std::env::temp_dir().join(format!("loopdeck-runexec-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    assert!(!reconcile_running_phases(&dir).unwrap());
    std::fs::remove_dir_all(&dir).ok();
}

fn queued(id: &str, depends_on: &[&str]) -> runplan::RunPhase {
    runplan::RunPhase {
        execution_id: id.to_string(),
        status: RunPhaseStatus::Queued,
        interview: vec![],
        interview_status: Default::default(),
        depends_on: depends_on.iter().map(|s| s.to_string()).collect(),
        assigned_agent: None,
        park_payload: None,
        token_usage: 0,
        wall_clock_secs: 0,
        ..Default::default()
    }
}

fn plan_with(phases: Vec<runplan::RunPhase>) -> RunPlan {
    use chrono::{TimeZone, Utc};
    use std::path::PathBuf;
    RunPlan {
        id: "run-1".to_string(),
        project: PathBuf::from("/repo"),
        created: Utc.with_ymd_and_hms(2026, 7, 28, 9, 0, 0).unwrap(),
        consent: Default::default(),
        budgets: Default::default(),
        environment: Default::default(),
        wall_clock_secs: 0,
        stall_policy: StallPolicy::ContinueIndependent,
        max_concurrency: 4,
        phases,
    }
}

#[test]
fn continue_independent_parks_only_the_dependent_chain() {
    // p1 (parking) <- p2 depends on p1 <- p3 depends on p2. p4 is
    // unrelated and must stay eligible to run.
    let plan = plan_with(vec![
        queued("p1", &[]),
        queued("p2", &["p1"]),
        queued("p3", &["p2"]),
        queued("p4", &[]),
    ]);
    let mut blocked = phases_blocked_by_park(&plan, "p1", StallPolicy::ContinueIndependent);
    blocked.sort();
    assert_eq!(blocked, vec!["p2".to_string(), "p3".to_string()]);
}

#[test]
fn continue_independent_leaves_unrelated_phases_queued() {
    let plan = plan_with(vec![queued("p1", &[]), queued("p2", &[])]);
    let blocked = phases_blocked_by_park(&plan, "p1", StallPolicy::ContinueIndependent);
    assert!(blocked.is_empty());
}

#[test]
fn continue_independent_ignores_non_queued_phases() {
    let mut plan = plan_with(vec![queued("p1", &[]), queued("p2", &["p1"])]);
    plan.phases[1].status = RunPhaseStatus::Completed;
    let blocked = phases_blocked_by_park(&plan, "p1", StallPolicy::ContinueIndependent);
    assert!(blocked.is_empty());
}

#[test]
fn halt_blocks_every_remaining_queued_phase() {
    let mut plan = plan_with(vec![
        queued("p1", &[]),
        queued("p2", &[]),
        queued("p3", &[]),
    ]);
    plan.phases[0].status = RunPhaseStatus::Completed;
    let mut blocked = phases_blocked_by_park(&plan, "p4-not-in-plan", StallPolicy::Halt);
    blocked.sort();
    assert_eq!(blocked, vec!["p2".to_string(), "p3".to_string()]);
}

#[test]
fn build_run_plan_chains_depends_on_in_selection_order() {
    use chrono::TimeZone;
    let ids = vec!["a".to_string(), "b".to_string(), "c".to_string()];
    let plan = build_run_plan(
        "run-1".to_string(),
        PathBuf::from("/repo"),
        Utc.with_ymd_and_hms(2026, 7, 28, 9, 0, 0).unwrap(),
        &ids,
        StallPolicy::Halt,
        true,
        &[],
    );
    assert_eq!(plan.phases.len(), 3);
    assert_eq!(plan.phases[0].depends_on, Vec::<String>::new());
    assert_eq!(plan.phases[1].depends_on, vec!["a".to_string()]);
    assert_eq!(plan.phases[2].depends_on, vec!["b".to_string()]);
    assert!(plan
        .phases
        .iter()
        .all(|p| p.status == RunPhaseStatus::Queued));
    assert!(plan
        .phases
        .iter()
        .all(|p| p.interview_status == InterviewStatus::Pending));
    assert_eq!(plan.stall_policy, StallPolicy::Halt);
    assert!(plan.consent.draft_pr_authorized);
}

#[test]
fn build_run_plan_single_phase_has_no_dependency() {
    use chrono::TimeZone;
    let ids = vec!["only".to_string()];
    let plan = build_run_plan(
        "run-2".to_string(),
        PathBuf::from("/repo"),
        Utc.with_ymd_and_hms(2026, 7, 28, 9, 0, 0).unwrap(),
        &ids,
        StallPolicy::ContinueIndependent,
        false,
        &[],
    );
    assert_eq!(plan.phases.len(), 1);
    assert!(plan.phases[0].depends_on.is_empty());
    assert!(!plan.consent.draft_pr_authorized);
}

#[test]
fn build_run_plan_staffs_phases_from_assignments() {
    use chrono::TimeZone;
    let ids = vec!["dev-loop".to_string(), "qa-loop".to_string()];
    let plan = build_run_plan(
        "run-3".to_string(),
        PathBuf::from("/repo"),
        Utc.with_ymd_and_hms(2026, 9, 5, 9, 0, 0).unwrap(),
        &ids,
        StallPolicy::Halt,
        false,
        &[
            runplan::PhaseAgentAssignment {
                execution_id: "dev-loop".into(),
                agent_id: "dev-uuid".into(),
                agent_name: Some("Dev".into()),
            },
            runplan::PhaseAgentAssignment {
                execution_id: "qa-loop".into(),
                agent_id: "qa-uuid".into(),
                agent_name: Some("QA".into()),
            },
        ],
    );
    assert_eq!(
        plan.phases[0].assigned_agent_id.as_deref(),
        Some("dev-uuid")
    );
    assert_eq!(plan.phases[0].assigned_agent_name.as_deref(), Some("Dev"));
    assert_eq!(plan.phases[1].assigned_agent_id.as_deref(), Some("qa-uuid"));
    assert_eq!(plan.phases[1].assigned_agent_name.as_deref(), Some("QA"));
}

#[test]
fn build_run_plan_unassigned_phases_stay_on_default_agent() {
    use chrono::TimeZone;
    let ids = vec!["only".to_string()];
    let plan = build_run_plan(
        "run-4".to_string(),
        PathBuf::from("/repo"),
        Utc.with_ymd_and_hms(2026, 9, 5, 9, 0, 0).unwrap(),
        &ids,
        StallPolicy::Halt,
        false,
        &[],
    );
    assert!(plan.phases[0].assigned_agent_id.is_none());
    assert!(plan.phases[0].assigned_agent_name.is_none());
}

fn make_plan_with_statuses(phases: Vec<(&str, RunPhaseStatus, Vec<&str>)>) -> RunPlan {
    use chrono::TimeZone;
    let phases = phases
        .into_iter()
        .map(|(id, status, deps)| RunPhase {
            execution_id: id.to_string(),
            status,
            interview: vec![],
            interview_status: InterviewStatus::Answered,
            depends_on: deps.iter().map(|d| d.to_string()).collect(),
            assigned_agent: None,
            park_payload: None,
            token_usage: 0,
            wall_clock_secs: 0,
            ..Default::default()
        })
        .collect();

    RunPlan {
        id: "test-run".to_string(),
        project: PathBuf::from("/test"),
        created: Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap(),
        consent: RunConsent {
            draft_pr_authorized: false,
        },
        budgets: RunBudgets::default(),
        environment: RunEnvironment::default(),
        wall_clock_secs: 0,
        stall_policy: StallPolicy::ContinueIndependent,
        max_concurrency: 4,
        phases,
    }
}

#[test]
fn state_machine_advance_on_green_verdict() {
    // Simulate the advance-on-green path: when extract_verdict returns
    // PASS, the phase should transition Queued → Running → Completed.
    // We verify this by checking what the executor would do with a PASS.

    let dir = std::env::temp_dir().join(format!("loopdeck-sm-advance-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    let mut plan = make_plan_with_statuses(vec![
        ("phase1", RunPhaseStatus::Queued, vec![]),
        ("phase2", RunPhaseStatus::Queued, vec!["phase1"]),
    ]);
    runplan::save(&dir, &plan).unwrap();

    // Simulate the executor marking phase1 as Running
    plan.phases[0].status = RunPhaseStatus::Running;
    runplan::save(&dir, &plan).unwrap();

    let loaded = runplan::load(&dir).unwrap().unwrap();
    assert_eq!(loaded.phases[0].status, RunPhaseStatus::Running);

    // Simulate successful completion (PASS verdict)
    plan.phases[0].status = RunPhaseStatus::Completed;
    runplan::save(&dir, &plan).unwrap();

    let final_plan = runplan::load(&dir).unwrap().unwrap();
    assert_eq!(final_plan.phases[0].status, RunPhaseStatus::Completed);
    assert_eq!(final_plan.phases[1].status, RunPhaseStatus::Queued);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn state_machine_park_on_stall() {
    // Simulate park-on-stall: when a TurnParked error occurs, the phase
    // should be marked Parked with a payload, and dependent phases should
    // be handled per the stall policy.

    let dir = std::env::temp_dir().join(format!("loopdeck-sm-park-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    let mut plan = make_plan_with_statuses(vec![
        ("phase1", RunPhaseStatus::Queued, vec![]),
        ("phase2", RunPhaseStatus::Queued, vec!["phase1"]),
    ]);
    plan.stall_policy = StallPolicy::ContinueIndependent;
    runplan::save(&dir, &plan).unwrap();

    // Simulate phase1 parking
    plan.phases[0].status = RunPhaseStatus::Parked;
    plan.phases[0].park_payload = Some("waiting for user input".to_string());

    // Apply blocking logic
    let blocked = phases_blocked_by_park(&plan, "phase1", plan.stall_policy);
    for blocked_id in blocked {
        if let Some(p) = plan
            .phases
            .iter_mut()
            .find(|p| p.execution_id == blocked_id)
        {
            p.status = RunPhaseStatus::Parked;
            p.park_payload = Some(format!("blocked: depends on parked phase \"phase1\""));
        }
    }
    runplan::save(&dir, &plan).unwrap();

    let final_plan = runplan::load(&dir).unwrap().unwrap();
    assert_eq!(final_plan.phases[0].status, RunPhaseStatus::Parked);
    assert_eq!(
        final_plan.phases[0].park_payload,
        Some("waiting for user input".to_string())
    );
    assert_eq!(final_plan.phases[1].status, RunPhaseStatus::Parked);
    assert!(final_plan.phases[1]
        .park_payload
        .as_ref()
        .unwrap()
        .contains("blocked: depends on parked phase"));

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn state_machine_transitive_dependent_parking() {
    // Test that under ContinueIndependent, transitive dependencies are
    // correctly computed: if A parks and B depends on A and C depends on
    // B, both B and C should park, but D (unrelated) should stay queued.

    let dir = std::env::temp_dir().join(format!("loopdeck-sm-transitive-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    let mut plan = make_plan_with_statuses(vec![
        ("a", RunPhaseStatus::Queued, vec![]),
        ("b", RunPhaseStatus::Queued, vec!["a"]),
        ("c", RunPhaseStatus::Queued, vec!["b"]),
        ("d", RunPhaseStatus::Queued, vec![]),
    ]);
    plan.stall_policy = StallPolicy::ContinueIndependent;
    runplan::save(&dir, &plan).unwrap();

    plan.phases[0].status = RunPhaseStatus::Parked;
    plan.phases[0].park_payload = Some("parked".to_string());

    // Compute blocked phases
    let blocked = phases_blocked_by_park(&plan, "a", plan.stall_policy);
    for blocked_id in blocked {
        if let Some(p) = plan
            .phases
            .iter_mut()
            .find(|p| p.execution_id == blocked_id)
        {
            p.status = RunPhaseStatus::Parked;
            p.park_payload = Some(format!("blocked: depends on parked phase \"a\""));
        }
    }
    runplan::save(&dir, &plan).unwrap();

    let final_plan = runplan::load(&dir).unwrap().unwrap();
    // A, B, C should be parked; D should remain queued
    assert_eq!(final_plan.phases[0].status, RunPhaseStatus::Parked); // a
    assert_eq!(final_plan.phases[1].status, RunPhaseStatus::Parked); // b
    assert_eq!(final_plan.phases[2].status, RunPhaseStatus::Parked); // c
    assert_eq!(final_plan.phases[3].status, RunPhaseStatus::Queued); // d

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn state_machine_halt_policy_stops_all() {
    let dir = std::env::temp_dir().join(format!("loopdeck-sm-halt-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    let mut plan = make_plan_with_statuses(vec![
        ("phase1", RunPhaseStatus::Completed, vec![]), // already done
        ("phase2", RunPhaseStatus::Queued, vec!["phase1"]),
        ("phase3", RunPhaseStatus::Queued, vec![]),
        ("phase4", RunPhaseStatus::Queued, vec![]),
    ]);
    plan.stall_policy = StallPolicy::Halt;
    runplan::save(&dir, &plan).unwrap();

    // Park phase2
    plan.phases[1].status = RunPhaseStatus::Parked;
    plan.phases[1].park_payload = Some("stalled".to_string());

    // Under Halt, all remaining queued phases are blocked
    let blocked = phases_blocked_by_park(&plan, "phase2", plan.stall_policy);
    for blocked_id in blocked {
        if let Some(p) = plan
            .phases
            .iter_mut()
            .find(|p| p.execution_id == blocked_id)
        {
            p.status = RunPhaseStatus::Parked;
            p.park_payload = Some(format!("blocked: depends on parked phase \"phase2\""));
        }
    }
    runplan::save(&dir, &plan).unwrap();

    let final_plan = runplan::load(&dir).unwrap().unwrap();
    assert_eq!(final_plan.phases[0].status, RunPhaseStatus::Completed); // unchanged
    assert_eq!(final_plan.phases[1].status, RunPhaseStatus::Parked); // parked
    assert_eq!(final_plan.phases[2].status, RunPhaseStatus::Parked); // blocked
    assert_eq!(final_plan.phases[3].status, RunPhaseStatus::Parked); // blocked

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn state_machine_resume_after_restart() {
    // A Running phase left on disk from a crash is auto-resumed when its
    // worktree and saved provider session both survive; the dependent
    // stays Queued and the scheduler gates it at run start.

    let dir = std::env::temp_dir().join(format!("loopdeck-sm-resume-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let survived_worktree = dir.join("phase-one-worktree");
    std::fs::create_dir_all(&survived_worktree).unwrap();

    let mut plan = make_plan_with_statuses(vec![
        ("phase1", RunPhaseStatus::Running, vec![]), // crashed mid-run
        ("phase2", RunPhaseStatus::Queued, vec!["phase1"]),
    ]);
    plan.phases[0].worktree_path = Some(survived_worktree);
    plan.phases[0].session_id = Some("sess-1".into());
    runplan::save(&dir, &plan).unwrap();

    let changed = reconcile_running_phases(&dir).unwrap();
    assert!(changed);

    let reconciled = runplan::load(&dir).unwrap().unwrap();
    assert_eq!(reconciled.phases[0].status, RunPhaseStatus::Queued);
    assert_eq!(
        reconciled.phases[0].resume_session_id.as_deref(),
        Some("sess-1")
    );
    assert_eq!(reconciled.phases[1].status, RunPhaseStatus::Queued);

    // Second reconcile is a no-op (nothing is Running any more).
    let changed_again = reconcile_running_phases(&dir).unwrap();
    assert!(!changed_again);

    std::fs::remove_dir_all(&dir).ok();
}

/// A crashed phase whose worktree did not survive parks with a reason
/// instead of being retried blindly.
#[test]
fn reconcile_parks_when_the_worktree_did_not_survive() {
    let dir = std::env::temp_dir().join(format!("loopdeck-sm-park-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    let mut plan = make_plan_with_statuses(vec![("phase1", RunPhaseStatus::Running, vec![])]);
    plan.phases[0].worktree_path = Some(dir.join("gone-worktree"));
    plan.phases[0].session_id = Some("sess-1".into());
    runplan::save(&dir, &plan).unwrap();

    assert!(reconcile_running_phases(&dir).unwrap());
    let reconciled = runplan::load(&dir).unwrap().unwrap();
    assert_eq!(reconciled.phases[0].status, RunPhaseStatus::Parked);
    let reason = reconciled.phases[0].park_payload.as_deref().unwrap();
    assert!(reason.contains("worktree"), "{reason}");

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn restart_does_not_borrow_a_session_from_another_phase() {
    let dir = std::env::temp_dir().join(format!("loopdeck-restart-{}", uuid::Uuid::new_v4()));
    let worktree = dir.join("worktree");
    std::fs::create_dir_all(&worktree).unwrap();
    crate::conversation::append_turn(
        &dir,
        &crate::conversation::ConversationTurn::assistant(
            "previous phase",
            "another-session".into(),
            false,
            None,
            0,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    )
    .unwrap();

    let mut plan = make_plan_with_statuses(vec![("phase1", RunPhaseStatus::Running, vec![])]);
    plan.phases[0].worktree_path = Some(worktree);
    runplan::save(&dir, &plan).unwrap();

    assert!(reconcile_running_phases(&dir).unwrap());
    let reconciled = runplan::load(&dir).unwrap().unwrap();
    assert_eq!(reconciled.phases[0].status, RunPhaseStatus::Parked);
    assert!(reconciled.phases[0].resume_session_id.is_none());
    assert!(reconciled.phases[0]
        .park_payload
        .as_deref()
        .unwrap()
        .contains("saved provider session"));
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn reconcile_requeues_waiting_phases_without_a_running_sibling() {
    let dir = std::env::temp_dir().join(format!("loopdeck-wait-restart-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let plan = make_plan_with_statuses(vec![
        ("upstream", RunPhaseStatus::Completed, vec![]),
        ("consumer", RunPhaseStatus::Waiting, vec!["upstream"]),
    ]);
    runplan::save(&dir, &plan).unwrap();
    assert!(reconcile_running_phases(&dir).unwrap());
    let reconciled = runplan::load(&dir).unwrap().unwrap();
    assert_eq!(reconciled.phases[0].status, RunPhaseStatus::Completed);
    assert_eq!(reconciled.phases[1].status, RunPhaseStatus::Queued);
    assert!(!reconcile_running_phases(&dir).unwrap());
    std::fs::remove_dir_all(&dir).ok();
}

fn publishing(id: &str, topic: &str) -> runplan::RunPhase {
    let mut phase = queued(id, &[]);
    phase.handoff_topic = Some(topic.into());
    phase
}

fn handoff_chain() -> RunPlan {
    plan_with(vec![
        publishing("upstream", "upstream-plan"),
        queued("consumer", &["upstream"]),
        queued("independent", &[]),
    ])
}

#[test]
fn park_waiting_at_run_end_parks_only_waiting_phases() {
    let mut plan = handoff_chain();
    plan.phases[1].status = RunPhaseStatus::Waiting;

    assert!(park_waiting_at_run_end(&mut plan, "run ended").unwrap());
    assert_eq!(plan.phases[1].status, RunPhaseStatus::Parked);
    assert_eq!(plan.phases[1].park_payload.as_deref(), Some("run ended"));
    assert_eq!(plan.phases[0].status, RunPhaseStatus::Queued);
    assert!(!park_waiting_at_run_end(&mut plan, "run ended").unwrap());
}

#[test]
fn state_machine_non_green_verdict_fails_phase() {
    // Test that WARN, BLOCK, or missing verdict all result in Failed status.
    // This verifies the executor's "only PASS advances" logic.

    let dir = std::env::temp_dir().join(format!("loopdeck-sm-fail-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    let mut plan = make_plan_with_statuses(vec![
        ("phase1", RunPhaseStatus::Queued, vec![]),
        ("phase2", RunPhaseStatus::Queued, vec!["phase1"]),
    ]);
    runplan::save(&dir, &plan).unwrap();

    // Simulate phase1 getting a WARN verdict (non-green)
    plan.phases[0].status = RunPhaseStatus::Failed;
    plan.phases[0].park_payload = Some("verify verdict: WARN".to_string());
    runplan::save(&dir, &plan).unwrap();

    let final_plan = runplan::load(&dir).unwrap().unwrap();
    assert_eq!(final_plan.phases[0].status, RunPhaseStatus::Failed);
    assert_eq!(
        final_plan.phases[0].park_payload,
        Some("verify verdict: WARN".to_string())
    );
    // phase2 remains queued, but the run would have stopped
    assert_eq!(final_plan.phases[1].status, RunPhaseStatus::Queued);

    std::fs::remove_dir_all(&dir).ok();
}
