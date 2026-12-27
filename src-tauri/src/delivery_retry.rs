use crate::delivery::{DeliveryLinks, RubricResult};
use crate::error::AppError;
use crate::run_status_events::{self, ChangeKind};
use crate::runplan::RunPhaseStatus;
use crate::transition::{
    recover_verified_phase, retry_phase, transition_delivery, transition_phase, DeliveryStatus,
};
use crate::{execution, git, runplan};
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
    pub branch: String,
    pub worktree: PathBuf,
    /// Stage detected when the failure was recorded; re-detected live on
    /// every retry.
    pub stage: DeliveryStage,
    pub reason: String,
    /// The rubric result the passing turn produced, retained so the retry's
    /// PR body carries the same evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rubric: Option<RubricResult>,
    pub pr_title: String,
    pub recorded_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<DeliveryCheckpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prd_file: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) quick_task: bool,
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

impl DeliveryCheckpoint {
    fn record_verified_pr(&mut self, url: String) -> Result<(), AppError> {
        let status = if self.pr_url.is_some() {
            DeliveryStatus::Verified
        } else {
            DeliveryStatus::Pending
        };
        transition_delivery(status, DeliveryStatus::Verified)?;
        self.pr_url = Some(url);
        Ok(())
    }
}

pub(crate) fn checkpoint(
    root: &Path,
    record: &mut DeliveryRetryRecord,
    run_id: &str,
) -> Result<(), AppError> {
    if record.quick_task {
        let authorized = runplan::load(root)?.is_some_and(|plan| {
            plan.id == run_id
                && plan.consent.draft_pr_authorized
                && plan.phases.iter().any(|phase| {
                    record.execution_ids.as_slice() == [phase.execution_id.as_str()]
                        && phase.quick_task_prompt.is_some()
                        && phase.worktree_branch.as_ref() == Some(&record.branch)
                        && phase.worktree_path.as_ref() == Some(&record.worktree)
                })
        });
        if !authorized {
            return Err(AppError::Conflict(
                "draft PR delivery requires consent for this quick task".into(),
            ));
        }
    }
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
) -> Result<String, AppError> {
    let mut checkpoint = record
        .checkpoint
        .clone()
        .ok_or_else(|| AppError::RunPlan("missing verification checkpoint".into()))?;
    if let Some(url) = &checkpoint.pr_url {
        let commit = checkpoint
            .commit
            .as_deref()
            .ok_or_else(|| AppError::RunPlan("the verified delivery commit is missing".into()))?;
        let current_url =
            git::verified_pull_request(&record.worktree, &record.branch, commit, None)
                .map_err(AppError::RunPlan)?;
        if &current_url != url {
            return Err(AppError::Conflict(
                "the pull request URL changed since delivery was verified".into(),
            ));
        }
        return Ok(current_url);
    }
    let url = publish_pending_delivery(root, record, &mut checkpoint, should_stop)
        .map_err(AppError::RunPlan)?;
    checkpoint.record_verified_pr(url.clone())?;
    record.checkpoint = Some(checkpoint);
    record.stage = DeliveryStage::Finalizing;
    save(root, record)?;
    Ok(url)
}

fn publish_pending_delivery(
    root: &Path,
    record: &mut DeliveryRetryRecord,
    checkpoint: &mut DeliveryCheckpoint,
    should_stop: impl Fn() -> bool,
) -> Result<String, String> {
    if !record.quick_task {
        for id in &record.execution_ids {
            delivery_location(root, record, id).map_err(|error| error.to_string())?;
            if crate::epic::loop_checked(root, id) == Some(true) {
                return Err(format!("the PRD checklist item {id} is already checked"));
            }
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
    let head = checked_tree(record, checkpoint)?;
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
            checked_tree(record, checkpoint)?
        } else {
            head
        };
        if !commit_matches_checkpoint(record, checkpoint, &commit)? {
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
    if let Some(draft) = draft {
        for id in &record.execution_ids {
            if crate::delivery::rubric_from_phase_draft(&draft.body, id, Utc::now()).is_none() {
                return Err("the existing draft is missing the verified phase evidence".into());
            }
        }
        Ok(draft.url)
    } else {
        check_budget()?;
        git::push_verified_commit(worktree, &record.branch, commit)?;
        record.stage = DeliveryStage::Pushed;
        check_budget()?;
        let url = create_draft_pr(record)?;
        git::verified_pull_request(worktree, &record.branch, commit, Some(&url))
    }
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

pub async fn load_all_async(repo_path: &Path) -> Result<Vec<DeliveryRetryRecord>, AppError> {
    let contents = crate::operational_store::load_document_async(
        repo_path,
        "delivery_retry",
        &retry_record_path(repo_path),
    )
    .await?;
    parse_records(contents.as_deref())
}

pub(crate) fn parse_records(contents: Option<&str>) -> Result<Vec<DeliveryRetryRecord>, AppError> {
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
    )?;
    run_status_events::notify(repo_path, ChangeKind::Delivery);
    Ok(())
}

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
    body.push('\n');
    body.push_str(&crate::pull_requests::loop_markers(
        record.execution_ids.iter().map(String::as_str),
    ));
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
) -> Result<String, AppError> {
    match deliver_checkpoint(root, record, should_stop) {
        Ok(url) => Ok(url),
        Err(error @ AppError::InvalidTransition { .. }) => Err(error),
        Err(error) => {
            record.reason = match &error {
                AppError::RunPlan(reason) => reason.clone(),
                _ => error.to_string(),
            };
            save(root, record).map_err(|error| {
                AppError::RunPlan(format!(
                    "{}; could not save delivery progress: {error}",
                    record.reason
                ))
            })?;
            Err(error)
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
            Err(error @ AppError::InvalidTransition { .. }) => return Err(error),
            Err(error) => {
                return Ok(RetryOutcome::StillBlocked {
                    stage: record.stage,
                    reason: match error {
                        AppError::RunPlan(reason) => reason,
                        _ => error.to_string(),
                    },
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
    if record.quick_task {
        return Ok(RetryOutcome::StillBlocked {
            stage: record.stage,
            reason: "Quick task delivery requires a verified checkpoint. Continue the phase in Run Queue.".into(),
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

    if live_stage == DeliveryStage::NothingMutated {
        let mut requeued = Vec::new();
        let mut invalid_transition = None;
        if let Some(mut plan) = runplan::load(root)? {
            for execution_id in &record.execution_ids {
                match crate::commands::run_queue::requeue_terminal_phase(&mut plan, execution_id) {
                    Ok(()) => requeued.push(execution_id.clone()),
                    Err(error @ AppError::InvalidTransition { .. }) => {
                        invalid_transition.get_or_insert(error);
                    }
                    Err(_) => {}
                }
            }
            if !requeued.is_empty() {
                runplan::save(root, &plan)?;
            }
        }
        if requeued.is_empty() {
            if let Some(error) = invalid_transition {
                return Err(error);
            }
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
        quick_task: false,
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
    let updated_plan = plan
        .as_deref()
        .filter(|plan| {
            record
                .checkpoint
                .as_ref()
                .is_none_or(|checkpoint| plan.id == checkpoint.run_id)
        })
        .map(|plan| completed_run_plan(plan, record, url))
        .transpose()?
        .flatten();
    if !record.quick_task {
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
            run_status_events::notify(root, ChangeKind::Delivery);
        }
    }
    if let (Some(plan), Some(updated)) = (plan, updated_plan) {
        runplan::save(root, &updated)?;
        *plan = updated;
    }
    crate::handoff::record_delivery(root, &record.branch, &record.worktree, url)?;
    Ok(())
}

fn completed_run_plan(
    plan: &runplan::RunPlan,
    record: &DeliveryRetryRecord,
    url: &str,
) -> Result<Option<runplan::RunPlan>, AppError> {
    let mut next = plan.clone();
    let payload = format!("draft PR: {url}");
    let mut unblocked_by_delivery = Vec::new();
    for phase in &mut next.phases {
        if !record.execution_ids.contains(&phase.execution_id)
            || phase
                .worktree_branch
                .as_ref()
                .is_some_and(|branch| branch != &record.branch)
        {
            continue;
        }
        if retry_phase(phase.status).is_ok() {
            unblocked_by_delivery.push(phase.execution_id.clone());
            phase.allow_fresh_recovery = false;
        }
        phase.status = match phase.status {
            RunPhaseStatus::Completed => RunPhaseStatus::Completed,
            RunPhaseStatus::Running | RunPhaseStatus::Delivered => {
                transition_phase(phase.status, RunPhaseStatus::Completed)?
            }
            status => {
                let delivered = recover_verified_phase(status)?;
                transition_phase(delivered, RunPhaseStatus::Completed)?
            }
        };
        phase.resume_session_id = None;
        phase.recovery_requested = false;
        phase.park_payload = Some(payload.clone());
    }
    for id in unblocked_by_delivery {
        crate::run_executor::recovery::requeue_blocked_dependents(&mut next, &id)?;
    }
    Ok((next != *plan).then_some(next))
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
mod tests;
