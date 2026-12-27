use super::{
    checkpoint, clear_branch, detect_stage, finalize_interactive_pr, finish, load_all, publish,
    retry_record_path, run_retry, save, DeliveryCheckpoint, DeliveryRetryRecord, DeliveryStage,
    RetryOutcome,
};
use crate::delivery::DeliveryLinks;
use crate::error::AppError;
use crate::runplan::RunPhaseStatus;
use crate::{execution, git, runplan};
use chrono::Utc;
use std::path::Path;

use std::path::PathBuf;
use std::sync::Mutex;

static GH_LOCK: Mutex<()> = Mutex::new(());

const LOOP_ID: &str = "test-epic/loop-1";
const BRANCH: &str = "run/loop-1-abc";

#[test]
fn verified_checkpoint_rejects_a_second_resolution() {
    let mut checkpoint = DeliveryCheckpoint {
        run_id: "run-1".into(),
        head: "head".into(),
        tree: "tree".into(),
        base: "base".into(),
        commit: Some("head".into()),
        pr_url: None,
    };
    let original_url = "https://github.com/sample/project/pull/1";
    checkpoint.record_verified_pr(original_url.into()).unwrap();

    let error = checkpoint
        .record_verified_pr("https://github.com/sample/project/pull/2".into())
        .unwrap_err();
    assert!(matches!(
        error,
        AppError::InvalidTransition { entity, from, to, .. }
            if entity == "delivery" && from == "Verified" && to == "Verified"
    ));
    assert_eq!(checkpoint.pr_url.as_deref(), Some(original_url));
}

fn git(root: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .args(["-C"])
        .arg(root)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git spawns");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

struct Fixture {
    root: PathBuf,
    origin: PathBuf,
    worktree: PathBuf,
}

fn fixture(name: &str) -> Fixture {
    let base = std::env::temp_dir().join(format!(
        "loopdeck-retry-{name}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let root = base.join("repo");
    let origin = base.join("origin.git");
    let worktree = root.join(".loopdeck").join("runs").join(BRANCH);
    std::fs::create_dir_all(&root).unwrap();

    git(&root, &["init", "-b", "main"]);
    git(&root, &["config", "user.email", "test@loopdeck.dev"]);
    git(&root, &["config", "user.name", "LoopDeck Test"]);
    std::fs::write(root.join("README.md"), "# test\n").unwrap();
    std::fs::create_dir_all(root.join("docs/epics/test-epic")).unwrap();
    std::fs::write(
        root.join("docs/epics/test-epic/README.md"),
        "---\ntitle: Test Epic\nslug: test-epic\nmilestone: \"unassigned\"\n\
         status: proposed\ndescription: test\n---\n\n# Test Epic\n",
    )
    .unwrap();
    std::fs::write(
        root.join("docs/epics/test-epic/prd-test.md"),
        "---\nprd: prd-test\nepic: test-epic\nstatus: proposed\ndescription: d\n---\n\n\
         # Test\n\n## Phases\n\n### Phase 1 — Build\n\
         - [ ] `test-epic/loop-1` Do the thing\n",
    )
    .unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-m", "initial"]);

    std::process::Command::new("git")
        .args(["init", "--bare", "-b", "main"])
        .arg(&origin)
        .output()
        .expect("bare init");
    git(
        &root,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&root, &["push", "-u", "origin", "main"]);

    git(
        &root,
        &[
            "worktree",
            "add",
            "-b",
            BRANCH,
            worktree.to_str().unwrap(),
            "main",
        ],
    );
    std::fs::write(worktree.join("README.md"), "# delivered\n").unwrap();
    git(&worktree, &["add", "."]);
    git(
        &worktree,
        &[
            "commit",
            "-m",
            "delivered work\n\nRubric: PASS — 1/1 criteria",
        ],
    );

    Fixture {
        root,
        origin,
        worktree,
    }
}

impl Fixture {
    fn record_failure(&self, stage: DeliveryStage, pushed: bool) -> DeliveryRetryRecord {
        if pushed {
            git(&self.worktree, &["push", "-u", "origin", BRANCH]);
        }
        let mut plan = crate::run_executor::build_run_plan(
            format!("run-{}", uuid::Uuid::new_v4()),
            self.root.clone(),
            Utc::now(),
            &[LOOP_ID.to_string()],
            crate::runplan::StallPolicy::Halt,
            true,
            &[],
        );
        plan.phases[0].status = RunPhaseStatus::Parked;
        plan.phases[0].park_payload = Some("no draft PR URL".into());
        runplan::save(&self.root, &plan).unwrap();

        let state = execution::ExecutionState::default()
            .promote_loop_into_current(
                LOOP_ID,
                "Do the thing",
                crate::execution::LoopOrigin {
                    epic: "test-epic".into(),
                    prd: "prd-test".into(),
                    phase: "Phase 1 — Build".into(),
                },
                Utc::now(),
            )
            .unwrap()
            .abandon_current("no draft PR URL", Utc::now(), false)
            .unwrap();
        let prior_revision = execution::ExecutionState::default().revision;
        execution::save(&self.root, &state, prior_revision).unwrap();

        let record = DeliveryRetryRecord {
            execution_ids: vec![LOOP_ID.to_string()],
            branch: BRANCH.to_string(),
            worktree: self.worktree.clone(),
            stage,
            reason: "no draft PR URL was recorded".into(),
            rubric: crate::delivery::extract_rubric_result(
                "| 1 | Matches spec | PASS | local test |\n**Verdict:** PASS",
                Utc::now(),
            ),
            pr_title: "Do the thing".into(),
            recorded_at: Utc::now(),
            checkpoint: None,
            prd_file: None,
            quick_task: false,
            budget_summary: None,
        };
        save(&self.root, &record).unwrap();
        record
    }

    fn prd_checked(&self) -> Option<bool> {
        crate::epic::loop_checked(&self.root, LOOP_ID)
    }

    fn phase_status(&self) -> RunPhaseStatus {
        runplan::load(&self.root).unwrap().unwrap().phases[0].status
    }

    fn history_outcome(&self) -> Option<(crate::execution::Outcome, Option<DeliveryLinks>)> {
        execution::load(&self.root)
            .unwrap()
            .state
            .history
            .last()
            .map(|record| (record.outcome.clone(), record.delivery.clone()))
    }
}

fn stub_gh_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("loopdeck-gh-stub-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("gh");
    std::fs::write(
        &script,
        "#!/bin/sh\n\
         case \"$2\" in\n\
           list)\n\
             printf '%s' \"${GH_STUB_LIST:-[]}\"\n\
             exit 0\n\
             ;;\n\
           view)\n\
             if [ -n \"$GH_STUB_CREATE_URL\" ]; then\n\
               printf '{\"url\":\"%s\",\"state\":\"OPEN\",\"isDraft\":true,\"isCrossRepository\":false,\"headRefName\":\"%s\",\"headRefOid\":\"%s\"}' \"$GH_STUB_CREATE_URL\" \"$(git branch --show-current)\" \"$(git rev-parse HEAD)\"\n\
             else\n\
               printf '%s' \"$GH_STUB_LIST\"\n\
             fi\n\
             exit 0\n\
             ;;\n\
           create)\n\
             if [ -n \"$GH_STUB_CREATE_URL\" ]; then echo \"$GH_STUB_CREATE_URL\"; exit 0; fi\n\
             echo 'gh: simulated create failure' >&2\n\
             exit 1\n\
             ;;\n\
         esac\n\
         exit 0\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    dir
}

fn with_stub_gh(body: impl FnOnce() + std::panic::UnwindSafe) {
    let _guard = GH_LOCK.lock().unwrap();
    let stub_dir = stub_gh_dir();
    let old_path = std::env::var("PATH").unwrap_or_default();
    let old_list = std::env::var("GH_STUB_LIST").ok();
    let old_url = std::env::var("GH_STUB_CREATE_URL").ok();
    std::env::set_var("PATH", format!("{}:{}", stub_dir.display(), old_path));
    std::env::remove_var("GH_STUB_LIST");
    std::env::remove_var("GH_STUB_CREATE_URL");

    let result = std::panic::catch_unwind(body);

    std::env::set_var("PATH", old_path);
    match old_list {
        Some(value) => std::env::set_var("GH_STUB_LIST", value),
        None => std::env::remove_var("GH_STUB_LIST"),
    }
    match old_url {
        Some(value) => std::env::set_var("GH_STUB_CREATE_URL", value),
        None => std::env::remove_var("GH_STUB_CREATE_URL"),
    }
    std::fs::remove_dir_all(&stub_dir).ok();
    drop(_guard);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn detect_stage_reads_the_three_delivery_stages() {
    let f = fixture("stages");

    assert_eq!(detect_stage(&f.worktree), DeliveryStage::Committed);

    git(&f.worktree, &["push", "-u", "origin", BRANCH]);
    assert_eq!(detect_stage(&f.worktree), DeliveryStage::Pushed);

    std::fs::write(f.worktree.join("notes.md"), "uncommitted\n").unwrap();
    assert_eq!(detect_stage(&f.worktree), DeliveryStage::NothingMutated);

    std::fs::remove_dir_all(f.root.parent().unwrap()).ok();
}

#[test]
fn retry_without_a_record_is_a_conflict() {
    let f = fixture("no-record");
    assert!(run_retry(&f.root, None).is_err());
    std::fs::remove_dir_all(f.root.parent().unwrap()).ok();
}

#[test]
fn retry_record_roundtrips_through_yaml() {
    let dir = std::env::temp_dir().join(format!("loopdeck-retry-yaml-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    assert!(load_all(&dir).unwrap().is_empty());

    let record = DeliveryRetryRecord {
        execution_ids: vec![LOOP_ID.to_string()],
        branch: BRANCH.to_string(),
        worktree: dir.join(".loopdeck").join("runs").join(BRANCH),
        stage: DeliveryStage::Pushed,
        reason: "gh failed".into(),
        rubric: None,
        pr_title: "Do the thing".into(),
        recorded_at: Utc::now(),
        checkpoint: None,
        prd_file: None,
        quick_task: false,
        budget_summary: None,
    };
    crate::persist::atomic_write(
        &retry_record_path(&dir),
        &serde_yaml::to_string(&record).unwrap(),
    )
    .unwrap();
    assert_eq!(load_all(&dir).unwrap(), vec![record.clone()]);

    let sibling = DeliveryRetryRecord {
        branch: "run/independent".into(),
        execution_ids: vec!["other/phase".into()],
        ..record.clone()
    };
    save(&dir, &sibling).unwrap();
    assert_eq!(
        load_all(&dir).unwrap(),
        vec![record.clone(), sibling.clone()]
    );
    assert!(matches!(run_retry(&dir, None), Err(AppError::Conflict(_))));
    assert!(matches!(
        run_retry(&dir, Some(&record.branch)).unwrap(),
        RetryOutcome::StillBlocked { .. }
    ));
    assert_eq!(
        load_all(&dir).unwrap(),
        vec![record.clone(), sibling.clone()]
    );
    clear_branch(&dir, &record.branch).unwrap();
    clear_branch(&dir, &sibling.branch).unwrap();
    assert!(load_all(&dir).unwrap().is_empty());

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn retry_adopts_an_existing_pr_and_completes_the_bookkeeping() {
    with_stub_gh(|| {
        let f = fixture("adopt");
        f.record_failure(DeliveryStage::Pushed, true);
        let mut prs = serde_json::json!([{
            "url": "https://github.com/o/r/pull/7",
            "body": "",
            "isDraft": true,
            "isCrossRepository": false,
            "headRefName": BRANCH,
            "headRefOid": "wrong",
        }]);
        std::env::set_var("GH_STUB_LIST", prs.to_string());
        assert!(matches!(
            run_retry(&f.root, None).unwrap(),
            RetryOutcome::StillBlocked { reason, .. } if reason.contains("does not match")
        ));
        assert_eq!(f.prd_checked(), Some(false));
        prs[0]["headRefOid"] = git::head_commit(&f.worktree).unwrap().into();
        std::env::set_var("GH_STUB_LIST", prs.to_string());
        std::env::set_var("GH_STUB_CREATE_URL", "https://github.com/o/r/pull/7");

        let outcome = run_retry(&f.root, None).unwrap();
        assert_eq!(
            outcome,
            RetryOutcome::DeliveryCompleted {
                pr_url: "https://github.com/o/r/pull/7".into(),
                resumed_from: DeliveryStage::Pushed,
            }
        );

        assert_eq!(f.prd_checked(), Some(false));
        assert_eq!(f.phase_status(), RunPhaseStatus::Completed);
        let (outcome, links) = f.history_outcome().unwrap();
        assert_eq!(outcome, crate::execution::Outcome::Completed);
        let links = links.expect("delivery links recorded");
        assert_eq!(links.branch.as_deref(), Some(BRANCH));
        assert_eq!(
            links.pr_url.as_deref(),
            Some("https://github.com/o/r/pull/7")
        );

        assert!(load_all(&f.root).unwrap().is_empty());
        assert!(matches!(
            run_retry(&f.root, None),
            Err(AppError::Conflict(_))
        ));

        std::fs::remove_dir_all(f.root.parent().unwrap()).ok();
    });
}

#[cfg(unix)]
#[test]
fn verified_commit_failure_retries_delivery_without_requeuing_the_phase() {
    with_stub_gh(|| {
        use std::os::unix::fs::PermissionsExt;
        let f = fixture("verified-commit");
        let mut record = f.record_failure(DeliveryStage::NothingMutated, false);
        record.prd_file = Some("docs/epics/test-epic/prd-test.md".into());
        let original = git::head_commit(&f.worktree).unwrap();
        let marker = f.worktree.join("verified.md");
        std::fs::write(&marker, "verified work\n").unwrap();
        let hooks = f.root.join(".git/hooks");
        let pre_commit = hooks.join("pre-commit");
        std::fs::write(
            &pre_commit,
            "#!/bin/sh\necho 'simulated commit failure' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&pre_commit, std::fs::Permissions::from_mode(0o755)).unwrap();
        record.rubric = crate::delivery::extract_rubric_result(
            "| 1 | Matches spec | PASS | local test |\n**Verdict:** PASS",
            Utc::now(),
        );
        let run_id = runplan::load(&f.root).unwrap().unwrap().id;
        checkpoint(&f.root, &mut record, &run_id).unwrap();
        assert!(publish(&f.root, &mut record, || false)
            .unwrap_err()
            .to_string()
            .contains("simulated commit failure"));
        assert_eq!(
            git::head_commit(&f.worktree).as_deref(),
            Some(original.as_str())
        );
        assert_eq!(f.phase_status(), RunPhaseStatus::Parked);
        assert_eq!(f.prd_checked(), Some(false));

        std::fs::remove_file(pre_commit).unwrap();
        let prd = f.root.join(record.prd_file.as_ref().unwrap());
        let moved_prd = prd.with_file_name("prd-moved.md");
        std::fs::rename(&prd, &moved_prd).unwrap();
        assert!(matches!(
            run_retry(&f.root, Some(BRANCH)).unwrap(),
            RetryOutcome::StillBlocked { reason, .. } if reason.contains("prd-moved.md")
        ));
        std::fs::rename(&moved_prd, &prd).unwrap();
        std::fs::write(&marker, "edited after verification\n").unwrap();
        assert!(matches!(
            run_retry(&f.root, Some(BRANCH)).unwrap(),
            RetryOutcome::StillBlocked { .. }
        ));
        assert_eq!(
            git::head_commit(&f.worktree).as_deref(),
            Some(original.as_str())
        );
        std::fs::write(&marker, "verified work\n").unwrap();
        std::env::set_var("GH_STUB_CREATE_URL", "https://github.com/o/r/pull/61");
        assert!(matches!(
            run_retry(&f.root, Some(BRANCH)).unwrap(),
            RetryOutcome::DeliveryCompleted {
                resumed_from: DeliveryStage::ReadyToCommit,
                ..
            }
        ));
        let head = git::head_commit(&f.worktree).unwrap();
        assert_ne!(head, original);
        assert_eq!(
            git::checked(&f.worktree, &["rev-parse", "HEAD^"])
                .unwrap()
                .trim(),
            original
        );
        assert_eq!(f.phase_status(), RunPhaseStatus::Completed);
        assert_eq!(f.prd_checked(), Some(false));
        let progress = crate::progress::snapshot(&f.root).unwrap();
        assert_eq!(
            progress.loops[LOOP_ID].execution,
            crate::progress::ExecutionStatus::Completed
        );
        assert_eq!(
            progress.loops[LOOP_ID].delivery,
            crate::progress::DeliveryStatus::InReview
        );
        assert!(load_all(&f.root).unwrap().is_empty());
        std::fs::remove_dir_all(f.root.parent().unwrap()).unwrap();
    });
}

#[test]
fn pull_request_body_names_every_delivered_loop() {
    let f = fixture("loop-markers");
    let mut record = f.record_failure(DeliveryStage::Pushed, false);
    record.execution_ids.push("test-epic/loop-2".into());
    let body = super::render_pr_body(&record);
    assert!(body.ends_with("\n\nSelasar-Loop: test-epic/loop-1\nSelasar-Loop: test-epic/loop-2\n"));
    std::fs::remove_dir_all(f.root.parent().unwrap()).unwrap();
}

#[test]
fn quick_task_delivery_requires_consent_and_finishes_without_a_prd_loop() {
    with_stub_gh(|| {
        let f = fixture("quick-task");
        let mut record = f.record_failure(DeliveryStage::ReadyToCommit, false);
        let mut plan = runplan::load(&f.root).unwrap().unwrap();
        let task_id = format!("quick-task/{}", uuid::Uuid::new_v4());
        let phase = &mut plan.phases[0];
        phase.execution_id.clone_from(&task_id);
        phase.quick_task_prompt = Some("Update the README".into());
        phase.worktree_branch = Some(BRANCH.into());
        phase.worktree_path = Some(f.worktree.clone());
        record.execution_ids = vec![task_id];
        record.quick_task = true;
        let original_head = git::head_commit(&f.worktree).unwrap();
        std::fs::write(f.worktree.join("README.md"), "# verified quick task\n").unwrap();
        plan.consent.draft_pr_authorized = false;
        runplan::save(&f.root, &plan).unwrap();
        assert!(checkpoint(&f.root, &mut record, &plan.id)
            .unwrap_err()
            .to_string()
            .contains("requires consent"));
        assert!(record.checkpoint.is_none());
        assert!(
            git::checked(&f.worktree, &["diff", "--cached", "--name-only"])
                .unwrap()
                .is_empty()
        );

        let prior_execution = execution::load(&f.root).unwrap().state;
        plan.consent.draft_pr_authorized = true;
        runplan::save(&f.root, &plan).unwrap();
        checkpoint(&f.root, &mut record, &plan.id).unwrap();
        let url = "https://github.com/o/r/pull/65";
        std::env::set_var("GH_STUB_CREATE_URL", url);
        assert!(matches!(
            run_retry(&f.root, Some(BRANCH)).unwrap(),
            RetryOutcome::DeliveryCompleted { pr_url, .. } if pr_url == url
        ));
        let phase = &runplan::load(&f.root).unwrap().unwrap().phases[0];
        assert_eq!(phase.status, RunPhaseStatus::Completed);
        assert_eq!(phase.park_payload, Some(format!("draft PR: {url}")));
        assert_eq!(
            git::checked(&f.worktree, &["rev-parse", "HEAD^"])
                .unwrap()
                .trim(),
            original_head
        );
        let execution = execution::load(&f.root).unwrap().state;
        assert_eq!(execution.revision, prior_execution.revision);
        assert_eq!(execution.history.len(), prior_execution.history.len());
        assert!(load_all(&f.root).unwrap().is_empty());
        std::fs::remove_dir_all(f.root.parent().unwrap()).unwrap();
    });
}

#[test]
fn confirmed_pr_bookkeeping_replays_without_republishing_or_completing_a_sibling() {
    with_stub_gh(|| {
        let f = fixture("finalizing");
        let mut record = f.record_failure(DeliveryStage::Pushed, false);
        let mut plan = runplan::load(&f.root).unwrap().unwrap();
        let loaded = execution::load(&f.root).unwrap();
        let sibling = loaded
            .state
            .promote_loop_into_current(
                "test-epic/sibling",
                "Sibling",
                loaded.state.history[0].origin.clone(),
                Utc::now(),
            )
            .unwrap();
        execution::save(&f.root, &sibling, loaded.state.revision).unwrap();
        let commit = git::head_commit(&f.worktree).unwrap();
        let url = "https://github.com/o/r/pull/62";
        std::env::set_var("GH_STUB_CREATE_URL", url);
        record.checkpoint = Some(DeliveryCheckpoint {
            run_id: plan.id.clone(),
            head: commit.clone(),
            tree: String::new(),
            base: String::new(),
            commit: Some(commit),
            pr_url: Some(url.into()),
        });
        record.stage = DeliveryStage::Finalizing;
        let (file, _) = crate::epic::unique_loop_location(&f.root, LOOP_ID).unwrap();
        let prd = f.root.join("docs/epics").join(file);
        let spec = std::fs::read_to_string(&prd).unwrap();
        std::fs::write(&prd, spec.replace(LOOP_ID, "test-epic/renamed")).unwrap();
        assert!(finish(&f.root, &record, url, Some(&mut plan)).is_err());
        assert_eq!(f.phase_status(), RunPhaseStatus::Parked);
        std::fs::write(&prd, &spec).unwrap();
        assert!(matches!(
            run_retry(&f.root, Some(BRANCH)).unwrap(),
            RetryOutcome::DeliveryCompleted { .. }
        ));
        finish(&f.root, &record, url, None).unwrap();
        let state = execution::load(&f.root).unwrap().state;
        assert_eq!(state.current.unwrap().id, "test-epic/sibling");
        assert_eq!(
            state
                .history
                .iter()
                .filter(|entry| entry.outcome == execution::Outcome::Completed)
                .count(),
            1
        );
        assert_eq!(std::fs::read_to_string(prd).unwrap(), spec);
        std::fs::remove_dir_all(f.root.parent().unwrap()).unwrap();
    });
}

#[test]
fn retry_rejects_a_saved_pr_whose_head_changed() {
    with_stub_gh(|| {
        let f = fixture("stale-pr-head");
        let mut record = f.record_failure(DeliveryStage::Pushed, false);
        let commit = git::head_commit(&f.worktree).unwrap();
        let url = "https://github.com/o/r/pull/64";
        record.stage = DeliveryStage::Finalizing;
        record.checkpoint = Some(DeliveryCheckpoint {
            run_id: runplan::load(&f.root).unwrap().unwrap().id,
            head: commit.clone(),
            tree: String::new(),
            base: String::new(),
            commit: Some(commit.clone()),
            pr_url: Some(url.into()),
        });
        save(&f.root, &record).unwrap();
        let mut evidence = serde_json::json!({
            "url": url, "state": "OPEN", "isDraft": true,
            "isCrossRepository": false, "headRefName": BRANCH,
            "headRefOid": "different-head",
        });
        std::env::set_var("GH_STUB_LIST", evidence.to_string());
        assert!(matches!(
            run_retry(&f.root, Some(BRANCH)).unwrap(),
            RetryOutcome::StillBlocked { reason, .. }
                if reason.contains("does not match")
        ));
        assert_eq!(f.prd_checked(), Some(false));
        assert_eq!(f.phase_status(), RunPhaseStatus::Parked);
        assert_eq!(
            load_all(&f.root).unwrap()[0].stage,
            DeliveryStage::Finalizing
        );

        evidence["headRefOid"] = commit.into();
        std::env::set_var("GH_STUB_LIST", evidence.to_string());
        assert!(matches!(
            run_retry(&f.root, Some(BRANCH)).unwrap(),
            RetryOutcome::DeliveryCompleted { .. }
        ));
        assert!(load_all(&f.root).unwrap().is_empty());
        std::fs::remove_dir_all(f.root.parent().unwrap()).unwrap();
    });
}

#[test]
fn interactive_completion_requires_a_real_pr_for_the_exact_commit() {
    with_stub_gh(|| {
        let f = fixture("interactive-pr");
        f.record_failure(DeliveryStage::NothingMutated, false);
        let loaded = execution::load(&f.root).unwrap();
        let next = loaded
            .state
            .promote_loop_into_current(
                LOOP_ID,
                "Do the thing",
                loaded.state.history[0].origin.clone(),
                Utc::now(),
            )
            .unwrap();
        execution::save(&f.root, &next, loaded.state.revision).unwrap();
        let url = "https://github.com/o/r/pull/63";
        let mut evidence = serde_json::json!({
            "url": url, "state": "OPEN", "isCrossRepository": false,
            "headRefName": BRANCH, "headRefOid": "wrong"
        });
        let rubric = crate::delivery::extract_rubric_result(
            "| 1 | Matches spec | PASS | local test |\n**Verdict:** PASS",
            Utc::now(),
        );
        std::env::set_var("GH_STUB_LIST", evidence.to_string());
        assert!(finalize_interactive_pr(&f.worktree, LOOP_ID, rubric.clone()).is_err());
        assert_eq!(
            execution::load(&f.root).unwrap().state.current.unwrap().id,
            LOOP_ID
        );

        evidence["headRefOid"] = git::head_commit(&f.worktree).unwrap().into();
        std::env::set_var("GH_STUB_LIST", evidence.to_string());
        assert_eq!(
            finalize_interactive_pr(&f.worktree, LOOP_ID, rubric).unwrap(),
            url
        );
        assert!(execution::load(&f.root).unwrap().state.current.is_none());
        assert_eq!(f.prd_checked(), Some(false));
        std::fs::remove_dir_all(f.root.parent().unwrap()).unwrap();
    });
}

#[test]
fn retry_creates_the_draft_pr_when_none_exists() {
    with_stub_gh(|| {
        let f = fixture("create");
        f.record_failure(DeliveryStage::Pushed, true);
        std::env::set_var("GH_STUB_CREATE_URL", "https://github.com/o/r/pull/9");

        let outcome = run_retry(&f.root, None).unwrap();
        assert_eq!(
            outcome,
            RetryOutcome::DeliveryCompleted {
                pr_url: "https://github.com/o/r/pull/9".into(),
                resumed_from: DeliveryStage::Pushed,
            }
        );
        assert_eq!(f.prd_checked(), Some(false));
        assert!(load_all(&f.root).unwrap().is_empty());

        std::fs::remove_dir_all(f.root.parent().unwrap()).ok();
    });
}

#[test]
fn retry_pushes_a_committed_branch_then_completes() {
    with_stub_gh(|| {
        let f = fixture("push");
        f.record_failure(DeliveryStage::Committed, false);
        std::env::set_var("GH_STUB_CREATE_URL", "https://github.com/o/r/pull/11");

        let outcome = run_retry(&f.root, None).unwrap();
        assert_eq!(
            outcome,
            RetryOutcome::DeliveryCompleted {
                pr_url: "https://github.com/o/r/pull/11".into(),
                resumed_from: DeliveryStage::Committed,
            }
        );

        let output = std::process::Command::new("git")
            .args(["--git-dir"])
            .arg(&f.origin)
            .args(["branch", "--list", BRANCH])
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(BRANCH),
            "branch must exist on the remote after retry"
        );
        assert_eq!(detect_stage(&f.worktree), DeliveryStage::Pushed);

        std::fs::remove_dir_all(f.root.parent().unwrap()).ok();
    });
}

#[test]
fn retry_keeps_the_record_when_pr_creation_fails() {
    with_stub_gh(|| {
        let f = fixture("gh-fails");
        f.record_failure(DeliveryStage::Pushed, true);

        let outcome = run_retry(&f.root, None).unwrap();
        let RetryOutcome::StillBlocked { stage, reason } = outcome else {
            panic!("expected StillBlocked, got {outcome:?}");
        };
        assert_eq!(stage, DeliveryStage::Pushed);
        assert!(reason.contains("PR creation failed"));

        assert_eq!(f.prd_checked(), Some(false));
        assert_eq!(f.phase_status(), RunPhaseStatus::Parked);
        let record = load_all(&f.root).unwrap().pop().expect("record retained");
        assert_eq!(record.stage, DeliveryStage::Pushed);

        std::fs::remove_dir_all(f.root.parent().unwrap()).ok();
    });
}

#[test]
fn retry_keeps_the_record_when_push_fails() {
    with_stub_gh(|| {
        let f = fixture("push-fails");
        f.record_failure(DeliveryStage::Committed, false);
        std::fs::remove_dir_all(&f.origin).unwrap();

        let outcome = run_retry(&f.root, None).unwrap();
        let RetryOutcome::StillBlocked { stage, reason } = outcome else {
            panic!("expected StillBlocked, got {outcome:?}");
        };
        assert_eq!(stage, DeliveryStage::Committed);
        assert!(reason.contains("push failed"));

        let record = load_all(&f.root).unwrap().pop().expect("record retained");
        assert_eq!(record.stage, DeliveryStage::Committed);
        assert_eq!(f.prd_checked(), Some(false));

        std::fs::remove_dir_all(f.root.parent().unwrap()).ok();
    });
}

#[test]
fn retry_requeues_phases_when_nothing_was_mutated() {
    let f = fixture("requeue");
    f.record_failure(DeliveryStage::NothingMutated, false);
    std::fs::write(f.worktree.join("wip.md"), "uncommitted\n").unwrap();

    let outcome = run_retry(&f.root, None).unwrap();
    assert_eq!(
        outcome,
        RetryOutcome::Requeued {
            execution_ids: vec![LOOP_ID.to_string()],
        }
    );
    assert_eq!(f.phase_status(), RunPhaseStatus::Queued);
    assert!(load_all(&f.root).unwrap().is_empty(), "record consumed");
    assert_eq!(detect_stage(&f.worktree), DeliveryStage::NothingMutated);

    std::fs::remove_dir_all(f.root.parent().unwrap()).ok();
}

#[test]
fn retry_rejects_requeue_of_a_completed_phase_and_retains_delivery_record() {
    let f = fixture("reject-completed-requeue");
    let record = f.record_failure(DeliveryStage::NothingMutated, false);
    std::fs::write(f.worktree.join("wip.md"), "uncommitted\n").unwrap();
    let mut plan = runplan::load(&f.root).unwrap().unwrap();
    plan.phases[0].status = RunPhaseStatus::Completed;
    runplan::save(&f.root, &plan).unwrap();

    let error = run_retry(&f.root, None).unwrap_err();
    assert!(matches!(error, AppError::InvalidTransition { from, to, .. }
        if from == "Completed" && to == "Queued"));
    assert_eq!(runplan::load(&f.root).unwrap(), Some(plan));
    assert_eq!(load_all(&f.root).unwrap(), vec![record]);

    std::fs::remove_dir_all(f.root.parent().unwrap()).ok();
}

#[test]
fn a_failing_rubric_report_blocks_the_delivery_gates() {
    let report = "## PRD Verification — prd-test\n\n\
                  **Verdict:** BLOCK\n\n\
                  | # | Criterion | Status | Evidence |\n\
                  |---|-----------|--------|----------|\n\
                  | 1 | Do the thing | FAIL | no code found |\n";
    let rubric = crate::delivery::extract_rubric_result(report, Utc::now()).expect("parses");
    assert!(!rubric.all_pass());
    let blocks = crate::delivery::evaluate_delivery_gates(Some(true), true, true, Some(&rubric));
    assert_eq!(blocks, vec![crate::delivery::GateBlock::RubricNotPassing]);
}

#[test]
fn a_pushed_fix_on_a_different_branch_does_not_read_as_pushed() {
    let f = fixture("cross-branch");
    git(&f.root, &["push", "origin", "main:other-fix"]);

    assert_eq!(
        detect_stage(&f.worktree),
        DeliveryStage::Committed,
        "a remote ref that does not contain the run branch's HEAD must not read as pushed"
    );

    std::fs::remove_dir_all(f.root.parent().unwrap()).ok();
}
