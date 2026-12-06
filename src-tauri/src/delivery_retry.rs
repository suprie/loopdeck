use crate::delivery::{DeliveryLinks, RubricResult};
use crate::error::AppError;
use crate::execution;
use crate::git;
use crate::runplan::{self, RunPhaseStatus};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStage {
    NothingMutated,
    ReadyToCommit,
    /// A commit exists locally but the branch was never pushed.
    Committed,
    /// The branch is on the remote; only the PR (or the bookkeeping) is
    /// missing.
    Pushed,
    Finalizing,
}

impl DeliveryStage {
    /// The next safe action, as the UI states it (PRD: "offers the idempotent
    /// next action" — this is the sentence next to the Retry button).
    pub fn next_action(self) -> &'static str {
        match self {
            Self::NothingMutated => {
                "Retry requeues the phase to continue in the retained worktree."
            }
            Self::ReadyToCommit => "Retry commits the verified changes, then continues delivery.",
            Self::Committed => {
                "Commit exists locally — retry pushes the branch to origin, opens the draft PR, and completes the bookkeeping."
            }
            Self::Pushed => {
                "Branch is already pushed — retry opens the draft PR (or adopts the existing one) and completes the bookkeeping."
            }
            Self::Finalizing => "Retry records completion for the verified draft PR.",
        }
    }
}

impl std::fmt::Display for DeliveryStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NothingMutated => "nothing mutated",
            Self::ReadyToCommit => "ready to commit",
            Self::Committed => "committed",
            Self::Pushed => "pushed",
            Self::Finalizing => "finalizing",
        })
    }
}

/// Detect the live stage of a delivery from the worktree's Git state. Pure
/// decision over observable facts: dirty tree → nothing was committed; clean
/// tree with HEAD absent from every remote ref → committed; HEAD on a remote
/// ref → pushed.
pub fn detect_stage(worktree: &Path) -> DeliveryStage {
    if !git::worktree_is_pristine(worktree) {
        return DeliveryStage::NothingMutated;
    }
    if git::head_on_remote(worktree) {
        DeliveryStage::Pushed
    } else {
        DeliveryStage::Committed
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DeliveryRetryRecord {
    /// The loops whose delivery stopped (execution IDs, re-resolved fresh at
    /// retry time — never trust a stale PRD location).
    pub execution_ids: Vec<String>,
    /// The run's branch (pushed or about to be).
    pub branch: String,
    /// The retained managed worktree the delivery ran in.
    pub worktree: PathBuf,
    /// Stage detected when the failure was recorded; re-detected live on
    /// every retry.
    pub stage: DeliveryStage,
    /// Why the delivery stopped, as reported to the user.
    pub reason: String,
    /// The rubric result the passing turn produced, retained so the retry's
    /// PR body carries the same evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rubric: Option<RubricResult>,
    /// Human title for the PR (the delivered loop's title).
    pub pr_title: String,
    pub recorded_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<DeliveryCheckpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prd_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_summary: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeliveryCheckpoint {
    pub run_id: String,
    pub head: String,
    pub tree: String,
    pub base: String,
    pub commit: Option<String>,
    pub pr_url: Option<String>,
}

pub(crate) fn checkpoint(
    root: &Path,
    record: &mut DeliveryRetryRecord,
    run_id: &str,
) -> Result<(), AppError> {
    let worktree = &record.worktree;
    let branch = &record.branch;
    if git::current_branch(worktree).as_ref() != Some(branch) {
        return Err(AppError::Conflict(
            "delivery worktree branch changed".into(),
        ));
    }
    let base_ref = git::default_branch(root)
        .or_else(|| git::head_commit(root))
        .ok_or_else(|| AppError::Conflict("cannot locate the delivery base".into()))?;
    let read = |args: &[&str]| {
        git::checked(worktree, args)
            .map(|value| value.trim().to_string())
            .map_err(AppError::Conflict)
    };
    let head = read(&["rev-parse", "HEAD"])?;
    let base = read(&["merge-base", "HEAD", &base_ref])?;
    read(&["add", "-A", "--", "."])?;
    let tree = read(&["write-tree"])?;
    let head_tree = read(&["rev-parse", "HEAD^{tree}"])?;
    let commit = (tree == head_tree).then(|| head.clone());
    if commit.is_some() && head == base {
        return Err(AppError::Conflict(
            "the phase has no changes to deliver".into(),
        ));
    }
    record.stage = if commit.is_some() {
        DeliveryStage::Committed
    } else {
        DeliveryStage::ReadyToCommit
    };
    record.checkpoint = Some(DeliveryCheckpoint {
        run_id: run_id.into(),
        head,
        tree,
        base,
        commit,
        pr_url: None,
    });
    save(root, record)
}

fn checked_tree(
    record: &DeliveryRetryRecord,
    checkpoint: &DeliveryCheckpoint,
) -> Result<String, String> {
    let worktree = &record.worktree;
    if git::current_branch(worktree).as_ref() != Some(&record.branch) {
        return Err("the delivery worktree is missing or its branch changed".into());
    }
    let status = git::checked(
        worktree,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ],
    )?;
    let has_unstaged = status
        .split('\0')
        .filter(|entry| !entry.is_empty())
        .any(|entry| entry.as_bytes().get(1) != Some(&b' '));
    let tree = git::checked(worktree, &["write-tree"])?;
    if has_unstaged || tree.trim() != checkpoint.tree {
        return Err("the verified changes have changed. Continue the phase to verify the current work before delivery.".into());
    }
    git::checked(worktree, &["rev-parse", "HEAD"]).map(|head| head.trim().to_owned())
}

pub(crate) fn awaiting_delivery(record: &DeliveryRetryRecord) -> bool {
    record.checkpoint.as_ref().is_some_and(|checkpoint| {
        checkpoint.pr_url.is_some()
            || checked_tree(record, checkpoint).is_ok_and(|head| match &checkpoint.commit {
                Some(commit) => &head == commit,
                None => {
                    head == checkpoint.head
                        || commit_matches_checkpoint(record, checkpoint, &head).unwrap_or(false)
                }
            })
    })
}

fn commit_matches_checkpoint(
    record: &DeliveryRetryRecord,
    checkpoint: &DeliveryCheckpoint,
    commit: &str,
) -> Result<bool, String> {
    let worktree = &record.worktree;
    let parent = git::checked(worktree, &["rev-list", "--parents", "-n", "1", "HEAD"])?;
    Ok(parent.trim() == format!("{commit} {}", checkpoint.head)
        && git::checked(worktree, &["rev-parse", "HEAD^{tree}"])?.trim() == checkpoint.tree)
}

fn deliver_checkpoint(
    root: &Path,
    record: &mut DeliveryRetryRecord,
    should_stop: impl Fn() -> bool,
) -> Result<String, String> {
    let mut checkpoint = record
        .checkpoint
        .clone()
        .ok_or("missing verification checkpoint")?;
    if let Some(url) = checkpoint.pr_url {
        let commit = checkpoint
            .commit
            .as_deref()
            .ok_or("the verified delivery commit is missing")?;
        let current_url =
            git::verified_pull_request(&record.worktree, &record.branch, commit, None)?;
        if current_url != url {
            return Err("the pull request URL changed since delivery was verified".into());
        }
        return Ok(url);
    }
    for id in &record.execution_ids {
        delivery_location(root, record, id).map_err(|error| error.to_string())?;
        if crate::epic::loop_checked(root, id) == Some(true) {
            return Err(format!("the PRD checklist item {id} is already checked"));
        }
    }
    let check_budget = || {
        if should_stop() {
            Err("delivery paused at the end of the run; use Retry delivery")
        } else {
            Ok(())
        }
    };
    check_budget()?;
    if crate::operational_store::project_root(&record.worktree)
        != crate::operational_store::project_root(root)
    {
        return Err("the delivery worktree does not belong to the original repository".into());
    }
    let rubric = record
        .rubric
        .as_ref()
        .filter(|rubric| rubric.all_pass() && !rubric.criteria.is_empty())
        .ok_or("a full passing rubric is required before delivery")?;
    let worktree = &record.worktree;
    let head = checked_tree(record, &checkpoint)?;
    let diff = git::checked(
        worktree,
        &[
            "diff",
            "--cached",
            "--no-ext-diff",
            "--no-textconv",
            &checkpoint.base,
            "--",
        ],
    )?;
    if let Some((kind, _)) = crate::secret_scan::find_secret(&diff) {
        return Err(format!("delivery blocked by secret scan ({kind})"));
    }
    if let Some(commit) = &checkpoint.commit {
        if &head != commit {
            return Err(
                "the verified commit changed. Continue the phase to verify the current work."
                    .into(),
            );
        }
    } else {
        let commit = if head == checkpoint.head {
            check_budget()?;
            let summary = format!(
                "Rubric: PASS — {}/{} criteria",
                rubric.criteria.len(),
                rubric.criteria.len()
            );
            git::checked(
                worktree,
                &[
                    "commit",
                    "-m",
                    &format!("feat: {}", record.pr_title),
                    "-m",
                    &summary,
                ],
            )?;
            checked_tree(record, &checkpoint)?
        } else {
            head
        };
        if !commit_matches_checkpoint(record, &checkpoint, &commit)? {
            return Err("the commit does not match the verified changes. Continue the phase to verify the current work.".into());
        }
        checkpoint.commit = Some(commit);
        record.stage = DeliveryStage::Committed;
        record.checkpoint = Some(checkpoint.clone());
        save(root, record).map_err(|error| error.to_string())?;
    }
    let commit = checkpoint
        .commit
        .as_deref()
        .ok_or("missing verified commit")?;
    let draft = git::find_delivery_draft(worktree, &record.branch, commit)?;
    let url = if let Some(draft) = draft {
        for id in &record.execution_ids {
            if crate::delivery::rubric_from_phase_draft(&draft.body, id, Utc::now()).is_none() {
                return Err("the existing draft is missing the verified phase evidence".into());
            }
        }
        draft.url
    } else {
        check_budget()?;
        git::push_verified_commit(worktree, &record.branch, commit)?;
        record.stage = DeliveryStage::Pushed;
        check_budget()?;
        let url = create_draft_pr(record)?;
        git::verified_pull_request(worktree, &record.branch, commit, Some(&url))?
    };
    checkpoint.pr_url = Some(url.clone());
    record.checkpoint = Some(checkpoint);
    record.stage = DeliveryStage::Finalizing;
    save(root, record).map_err(|error| error.to_string())?;
    Ok(url)
}

pub fn retry_record_path(repo_path: &Path) -> PathBuf {
    repo_path.join(".loopdeck").join("delivery-retry.yaml")
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredRecords {
    List(Vec<DeliveryRetryRecord>),
    Legacy(Box<DeliveryRetryRecord>),
}

pub fn load_all(repo_path: &Path) -> Result<Vec<DeliveryRetryRecord>, AppError> {
    let contents = crate::operational_store::load_document(
        repo_path,
        "delivery_retry",
        &retry_record_path(repo_path),
    )?;
    parse_records(contents.as_deref())
}

fn parse_records(contents: Option<&str>) -> Result<Vec<DeliveryRetryRecord>, AppError> {
    let Some(contents) = contents else {
        return Ok(Vec::new());
    };
    Ok(match serde_yaml::from_str(contents)? {
        StoredRecords::List(records) => records,
        StoredRecords::Legacy(record) => vec![*record],
    })
}

pub fn save(repo_path: &Path, record: &DeliveryRetryRecord) -> Result<(), AppError> {
    let record = record.clone();
    update_records(repo_path, move |records| {
        records.retain(|existing| existing.branch != record.branch);
        records.push(record);
    })
}

pub(crate) fn clear_branch(repo_path: &Path, branch: &str) -> Result<(), AppError> {
    let branch = branch.to_owned();
    update_records(repo_path, move |records| {
        records.retain(|record| record.branch != branch)
    })
}

fn update_records(
    repo_path: &Path,
    update: impl FnOnce(&mut Vec<DeliveryRetryRecord>) + Send + 'static,
) -> Result<(), AppError> {
    crate::operational_store::update_document(
        repo_path,
        "delivery_retry",
        &retry_record_path(repo_path),
        move |contents| {
            let mut records = parse_records(contents)?;
            update(&mut records);
            Ok(serde_yaml::to_string(&records)?)
        },
    )
}

/// What one retry invocation did — the UI's toast and the report's outcome.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum RetryOutcome {
    /// Stage `nothing_mutated`: the recorded phases were requeued for a fresh
    /// agent turn (same mechanism as the morning report's retry).
    Requeued { execution_ids: Vec<String> },
    /// The delivery finished: PR exists (adopted or freshly created) and the
    /// bookkeeping (checklist, plan phases, delivery links) is complete.
    DeliveryCompleted {
        pr_url: String,
        resumed_from: DeliveryStage,
    },
    /// The retry itself failed; the record is updated (stage refreshed, new
    /// reason) and remains recoverable. Never leaves a half-mutated delivery.
    StillBlocked {
        stage: DeliveryStage,
        reason: String,
    },
}

/// Render the retry PR body from the retained rubric — the same per-criterion
/// evidence the original turn's PR body was required to carry.
fn render_pr_body(record: &DeliveryRetryRecord) -> String {
    let mut body = String::from("## Summary\n\n");
    body.push_str(&record.pr_title);
    body.push('\n');
    if let Some(path) = &record.prd_file {
        body.push_str(&format!("\n## PRD\n\n- `{path}`\n"));
    }
    if let Some(rubric) = &record.rubric {
        body.push_str(&format!(
            "\n## Verify Verdict\n\n**Verdict:** {}\n\n| # | Criterion | Status | Evidence |\n|---|-----------|--------|----------|\n",
            match rubric.verdict {
                crate::delivery::RubricVerdict::Pass => "PASS",
                crate::delivery::RubricVerdict::Warn => "WARN",
                crate::delivery::RubricVerdict::Fail => "BLOCK",
            }
        ));
        for (i, criterion) in rubric.criteria.iter().enumerate() {
            body.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                i + 1,
                criterion.criterion,
                match criterion.status {
                    crate::delivery::CriterionStatus::Pass => "PASS",
                    crate::delivery::CriterionStatus::Partial => "PARTIAL",
                    crate::delivery::CriterionStatus::Fail => "FAIL",
                },
                criterion.note,
            ));
        }
    }
    body.push_str("\n## Run metadata\n\n");
    for id in &record.execution_ids {
        body.push_str(&format!("- Phase: `{id}`\n"));
    }
    if let Some(budgets) = &record.budget_summary {
        body.push_str(&format!("- Budgets: {budgets}\n"));
    }
    crate::secret_scan::redact_secrets(&body)
}

/// Create a draft PR via `gh`. PATH lookup keeps this stubbable in tests.
/// Returns the new PR's URL, or `None` when `gh` failed or emitted no URL.
fn create_draft_pr(record: &DeliveryRetryRecord) -> Result<String, String> {
    let gh = crate::binary::resolve_command("gh").map_err(|error| error.to_string())?;
    let mut command = std::process::Command::new(gh);
    command
        .args([
            "pr",
            "create",
            "--draft",
            "--title",
            &crate::secret_scan::redact_secrets(&record.pr_title),
            "--body",
            &render_pr_body(record),
            "--head",
            &record.branch,
        ])
        .env_remove("GH_REPO")
        .env("GH_PROMPT_DISABLED", "1")
        .current_dir(&record.worktree);
    let output =
        git::delivery_output(command).map_err(|error| format!("PR creation failed: {error}"))?;
    if !output.status.success() {
        let detail = crate::secret_scan::redact_secrets(&String::from_utf8_lossy(&output.stderr));
        return Err(format!("PR creation failed: {}", detail.trim()));
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("https://") && line.contains("/pull/"))
        .map(str::to_string)
        .ok_or_else(|| "PR creation failed to return a pull request URL".into())
}

pub(crate) fn publish(
    root: &Path,
    record: &mut DeliveryRetryRecord,
    should_stop: impl Fn() -> bool,
) -> Result<String, String> {
    match deliver_checkpoint(root, record, should_stop) {
        Ok(url) => Ok(url),
        Err(reason) => {
            record.reason.clone_from(&reason);
            save(root, record)
                .map_err(|error| format!("{reason}; could not save delivery progress: {error}"))?;
            Err(reason)
        }
    }
}

pub fn run_retry(root: &Path, branch: Option<&str>) -> Result<RetryOutcome, AppError> {
    let records = load_all(root)?;
    let branch = branch.or_else(|| (records.len() == 1).then(|| records[0].branch.as_str()));
    let Some(mut record) = records
        .iter()
        .find(|record| Some(record.branch.as_str()) == branch)
        .cloned()
    else {
        return Err(AppError::Conflict(
            "select a branch with a recoverable delivery".into(),
        ));
    };
    if record.checkpoint.is_some() {
        let resumed_from = record.stage;
        let url = match publish(root, &mut record, || false) {
            Ok(url) => url,
            Err(reason) => {
                return Ok(RetryOutcome::StillBlocked {
                    stage: record.stage,
                    reason,
                })
            }
        };
        let mut plan = runplan::load(root)?;
        finish(root, &record, &url, plan.as_mut())?;
        return Ok(RetryOutcome::DeliveryCompleted {
            pr_url: url,
            resumed_from,
        });
    }
    if git::current_branch(&record.worktree).as_ref() != Some(&record.branch) {
        return Ok(RetryOutcome::StillBlocked {
            stage: record.stage,
            reason: "the original delivery worktree or its branch is missing; its retry record was retained".into(),
        });
    }
    let live_stage = detect_stage(&record.worktree);
    record.stage = live_stage;

    // Stage `nothing_mutated`: nothing in Git to deliver. The safe resume is
    // a fresh agent turn — requeue the recorded phases, same as the morning
    // report's phase retry.
    if live_stage == DeliveryStage::NothingMutated {
        let mut requeued = Vec::new();
        if let Some(mut plan) = runplan::load(root)? {
            for execution_id in &record.execution_ids {
                if crate::commands::run_queue::requeue_terminal_phase(&mut plan, execution_id)
                    .is_ok()
                {
                    requeued.push(execution_id.clone());
                }
            }
            runplan::save(root, &plan)?;
        }
        if requeued.is_empty() {
            return Ok(RetryOutcome::StillBlocked {
                stage: live_stage,
                reason:
                    "the original phase could not be requeued; its delivery record was retained"
                        .into(),
            });
        }
        clear_branch(root, &record.branch)?;
        return Ok(RetryOutcome::Requeued {
            execution_ids: requeued,
        });
    }

    let published = (|| {
        if !record
            .rubric
            .as_ref()
            .is_some_and(|rubric| rubric.all_pass() && !rubric.criteria.is_empty())
        {
            return Err("This delivery has no passing rubric. Continue the phase in Run Queue to verify the retained worktree.".into());
        }
        for id in &record.execution_ids {
            delivery_location(root, &record, id).map_err(|error| error.to_string())?;
        }
        let commit = git::head_commit(&record.worktree).ok_or("the delivery commit is missing")?;
        if let Some(pr) = git::find_delivery_draft(&record.worktree, &record.branch, &commit)? {
            return Ok((pr.url, commit));
        }
        git::push_verified_commit(&record.worktree, &record.branch, &commit)
            .map_err(|error| format!("push failed: {error}"))?;
        record.stage = DeliveryStage::Pushed;
        let url = create_draft_pr(&record)?;
        let url =
            git::verified_pull_request(&record.worktree, &record.branch, &commit, Some(&url))?;
        Ok((url, commit))
    })();
    let (url, commit) = match published {
        Ok(published) => published,
        Err(reason) => {
            record.reason = reason;
            save(root, &record)?;
            return Ok(RetryOutcome::StillBlocked {
                stage: record.stage,
                reason: record.reason.clone(),
            });
        }
    };

    let mut plan = runplan::load(root)?;
    record.stage = DeliveryStage::Finalizing;
    record.checkpoint = Some(DeliveryCheckpoint {
        run_id: plan
            .as_ref()
            .map(|plan| plan.id.clone())
            .unwrap_or_default(),
        head: commit.clone(),
        tree: String::new(),
        base: String::new(),
        commit: Some(commit),
        pr_url: Some(url.clone()),
    });
    save(root, &record)?;
    finish(root, &record, &url, plan.as_mut())?;
    Ok(RetryOutcome::DeliveryCompleted {
        pr_url: url,
        resumed_from: live_stage,
    })
}

pub(crate) fn finish(
    root: &Path,
    record: &DeliveryRetryRecord,
    url: &str,
    plan: Option<&mut runplan::RunPlan>,
) -> Result<(), AppError> {
    if let Err(error) = apply_completion(root, record, url, plan) {
        let mut pending = record.clone();
        pending.stage = DeliveryStage::Finalizing;
        pending.reason = error.to_string();
        save(root, &pending)?;
        return Err(error);
    }
    clear_branch(root, &record.branch)
}

pub(crate) fn finalize_interactive_pr(
    worktree: &Path,
    id: &str,
    rubric: Option<RubricResult>,
) -> Result<String, AppError> {
    let worktree = worktree.canonicalize()?;
    let root = crate::operational_store::project_root(&worktree);
    let branch = git::current_branch(&worktree)
        .ok_or_else(|| AppError::Conflict("a checked-out branch is required".into()))?;
    let commit = git::head_commit(&worktree)
        .ok_or_else(|| AppError::Conflict("a local commit is required".into()))?;
    let state = execution::load(&root)?.state;
    let active = state.current.as_ref().filter(|active| active.id == id);
    let prior = state.history.iter().rev().find_map(|item| {
        (item.id == id)
            .then_some(item.delivery.as_ref())
            .flatten()
            .filter(|links| links.commit.as_ref() == Some(&commit))
    });
    let same_completed_commit = state.history.iter().any(|entry| {
        entry.id == id
            && entry.outcome == execution::Outcome::Completed
            && entry.git.as_ref().is_some_and(|git| git.commit == commit)
    });
    if active.is_none() && prior.is_none() && !same_completed_commit {
        return Err(AppError::Conflict(format!(
            "{id} is not the active loop for this delivery"
        )));
    }
    if active
        .and_then(|active| active.delivery.as_ref())
        .and_then(|links| links.branch.as_ref())
        .is_some_and(|expected| expected != &branch)
    {
        return Err(AppError::Conflict(
            "the loop is linked to a different branch".into(),
        ));
    }
    let (prd_file, location) = crate::epic::unique_loop_location(&root, id)?;
    if active.is_some_and(|active| {
        active.origin.epic != location.epic || active.origin.prd != location.prd
    }) {
        return Err(AppError::Conflict(format!(
            "{id} now resolves to {prd_file}, which differs from the active loop's PRD"
        )));
    }
    if load_all(&root)?.iter().any(|record| {
        record.branch == branch
            && record
                .checkpoint
                .as_ref()
                .is_some_and(|checkpoint| !checkpoint.run_id.is_empty())
    }) {
        return Err(AppError::Conflict(
            "this branch belongs to a queued delivery; use Retry delivery".into(),
        ));
    }
    let rubric = rubric
        .or_else(|| {
            active
                .and_then(|active| active.delivery.as_ref())
                .or(prior)
                .and_then(|links| links.rubric.clone())
        })
        .filter(|rubric| rubric.all_pass() && !rubric.criteria.is_empty())
        .ok_or_else(|| {
            AppError::Conflict("record a full passing rubric or pass --rubric <file>".into())
        })?;
    let url = git::verified_pull_request(&worktree, &branch, &commit, None)
        .map_err(AppError::Conflict)?;
    let record = DeliveryRetryRecord {
        execution_ids: vec![id.into()],
        branch,
        worktree,
        stage: DeliveryStage::Finalizing,
        reason: "verified pull request is pending local bookkeeping".into(),
        rubric: Some(rubric),
        pr_title: active
            .map(|active| active.title.clone())
            .unwrap_or_else(|| id.into()),
        recorded_at: Utc::now(),
        prd_file: Some(format!("docs/epics/{prd_file}")),
        budget_summary: None,
        checkpoint: Some(DeliveryCheckpoint {
            run_id: String::new(),
            head: commit.clone(),
            tree: String::new(),
            base: String::new(),
            commit: Some(commit),
            pr_url: Some(url.clone()),
        }),
    };
    save(&root, &record)?;
    finish(&root, &record, &url, None)?;
    Ok(url)
}

fn apply_completion(
    root: &Path,
    record: &DeliveryRetryRecord,
    url: &str,
    plan: Option<&mut runplan::RunPlan>,
) -> Result<(), AppError> {
    let links = DeliveryLinks {
        branch: Some(record.branch.clone()),
        commit: record
            .checkpoint
            .as_ref()
            .and_then(|checkpoint| checkpoint.commit.clone()),
        pr_url: Some(url.to_string()),
        pr_provider: url.contains("github.com").then(|| "github".to_string()),
        rubric: record.rubric.clone(),
    };
    let loaded = execution::load(root)?;
    let mut next = loaded.state.clone();
    for id in &record.execution_ids {
        let location = delivery_location(root, record, id)?;
        next = next.record_verified_delivery(id, location, links.clone(), Utc::now())?;
    }
    if next.revision != loaded.state.revision {
        execution::save(root, &next, loaded.state.revision)?;
    }
    if let Some(plan) = plan.filter(|plan| {
        record
            .checkpoint
            .as_ref()
            .is_none_or(|checkpoint| plan.id == checkpoint.run_id)
    }) {
        for id in &record.execution_ids {
            if plan.phases.iter().any(|phase| {
                &phase.execution_id == id
                    && phase
                        .worktree_branch
                        .as_ref()
                        .is_none_or(|branch| branch == &record.branch)
            }) {
                let _ = crate::commands::run_queue::requeue_terminal_phase(plan, id);
            }
        }
        let mut changed = false;
        let payload = format!("draft PR: {url}");
        for phase in &mut plan.phases {
            if record.execution_ids.contains(&phase.execution_id)
                && phase
                    .worktree_branch
                    .as_ref()
                    .is_none_or(|branch| branch == &record.branch)
                && (phase.status != RunPhaseStatus::Completed
                    || phase.resume_session_id.is_some()
                    || phase.recovery_requested
                    || phase.park_payload.as_ref() != Some(&payload))
            {
                phase.status = RunPhaseStatus::Completed;
                phase.resume_session_id = None;
                phase.recovery_requested = false;
                phase.park_payload = Some(payload.clone());
                changed = true;
            }
        }
        if changed {
            runplan::save(root, plan)?;
        }
    }
    crate::handoff::record_delivery(root, &record.branch, &record.worktree, url)?;
    Ok(())
}

fn delivery_location(
    root: &Path,
    record: &DeliveryRetryRecord,
    id: &str,
) -> Result<crate::epic::LoopLocation, AppError> {
    let (file, location) = crate::epic::unique_loop_location(root, id)?;
    if let Some(expected) = &record.prd_file {
        let current = format!("docs/epics/{file}");
        if current != *expected {
            return Err(AppError::Conflict(format!(
                "verified delivery for {id} expected {expected}, but the checklist item is now in {current}"
            )));
        }
    }
    Ok(location)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Mutex;

    /// `gh` is stubbed by prepending a script dir to `PATH`; the script's
    /// behavior is selected by process env vars. Both are process-global, so
    /// every stub-using test holds this lock for its duration.
    static GH_LOCK: Mutex<()> = Mutex::new(());

    const LOOP_ID: &str = "test-epic/loop-1";
    const BRANCH: &str = "run/loop-1-abc";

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

    /// A repo with a `main` branch, a PRD checklist loop, a bare `origin`
    /// with `main` pushed, and a run worktree on `BRANCH` holding one commit.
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
        // The PRD checklist item the delivery bookkeeping must check. The
        // epic needs a README (parse_epics skips a directory without one).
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
        /// Persist the failed-delivery state exactly as the executor leaves
        /// it: plan phase `Parked`, execution loop abandoned, retry record on
        /// disk.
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
            // Save against the pre-transition revision, exactly as the
            // executor does (load → transition → save with loaded revision).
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

    /// Write the stub `gh` script and return its directory.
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

    /// Run `body` with the stub `gh` first on `PATH`. Serialized by GH_LOCK —
    /// env and PATH are process-global.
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
        // Drop the lock *before* resuming the panic so one failing test does
        // not poison the lock for the others.
        drop(_guard);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    #[test]
    fn detect_stage_reads_the_three_delivery_stages() {
        let f = fixture("stages");

        // Committed: clean tree, nothing on a remote.
        assert_eq!(detect_stage(&f.worktree), DeliveryStage::Committed);

        // Pushed: same commit now on a remote-tracking ref.
        git(&f.worktree, &["push", "-u", "origin", BRANCH]);
        assert_eq!(detect_stage(&f.worktree), DeliveryStage::Pushed);

        // Nothing mutated: uncommitted work in the tree wins over everything.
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
        let dir =
            std::env::temp_dir().join(format!("loopdeck-retry-yaml-{}", uuid::Uuid::new_v4()));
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

            // Idempotent end state: the record is gone, so a second click has
            // nothing to retry.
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
            // `pr list` empty; `pr create` succeeds and prints the URL.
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

            // The branch really landed on the bare remote.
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
            // No GH_STUB_LIST / GH_STUB_CREATE_URL: list → empty, create →
            // non-zero exit.

            let outcome = run_retry(&f.root, None).unwrap();
            let RetryOutcome::StillBlocked { stage, reason } = outcome else {
                panic!("expected StillBlocked, got {outcome:?}");
            };
            assert_eq!(stage, DeliveryStage::Pushed);
            assert!(reason.contains("PR creation failed"));

            // Nothing was completed and the record stays recoverable, now
            // describing the live (pushed) stage.
            assert_eq!(f.prd_checked(), Some(false));
            assert_eq!(f.phase_status(), RunPhaseStatus::Parked);
            let record = load_all(&f.root).unwrap().pop().expect("record retained");
            assert_eq!(record.stage, DeliveryStage::Pushed);

            std::fs::remove_dir_all(f.root.parent().unwrap()).ok();
        });
    }

    // ── push failure: record survives at the committed stage ─────────

    #[test]
    fn retry_keeps_the_record_when_push_fails() {
        with_stub_gh(|| {
            let f = fixture("push-fails");
            f.record_failure(DeliveryStage::Committed, false);
            // Break the remote: push must fail without mutating anything.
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

    // ── nothing mutated: requeue for a fresh agent turn ──────────────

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
        // The worktree is untouched — still dirty, nothing lost.
        assert_eq!(detect_stage(&f.worktree), DeliveryStage::NothingMutated);

        std::fs::remove_dir_all(f.root.parent().unwrap()).ok();
    }

    // ── failing rubric: a non-passing verifier report blocks delivery ─

    #[test]
    fn a_failing_rubric_report_blocks_the_delivery_gates() {
        // The exact shape of a `loopdeck-prd-verifier` final report whose
        // rubric did not pass, fed through the same extract → gate pipeline
        // the executor runs on a turn's final response.
        let report = "## PRD Verification — prd-test\n\n\
                      **Verdict:** BLOCK\n\n\
                      | # | Criterion | Status | Evidence |\n\
                      |---|-----------|--------|----------|\n\
                      | 1 | Do the thing | FAIL | no code found |\n";
        let rubric = crate::delivery::extract_rubric_result(report, Utc::now()).expect("parses");
        assert!(!rubric.all_pass());
        let blocks =
            crate::delivery::evaluate_delivery_gates(Some(true), true, true, Some(&rubric));
        assert_eq!(blocks, vec![crate::delivery::GateBlock::RubricNotPassing]);
    }

    // ── cross-branch: a fix on another branch is not this delivery ────

    #[test]
    fn a_pushed_fix_on_a_different_branch_does_not_read_as_pushed() {
        let f = fixture("cross-branch");
        // Push main (a "fix" landed elsewhere); the run branch stays local.
        git(&f.root, &["push", "origin", "main:other-fix"]);

        assert_eq!(
            detect_stage(&f.worktree),
            DeliveryStage::Committed,
            "a remote ref that does not contain the run branch's HEAD must not read as pushed"
        );

        std::fs::remove_dir_all(f.root.parent().unwrap()).ok();
    }
}
