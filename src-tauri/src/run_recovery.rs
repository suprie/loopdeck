//! Inspect the latest run's linked checkouts and adopt already verified delivery.

use crate::delivery::{self, RubricResult};
use crate::error::AppError;
use crate::git::{self, WorktreeEntry};
use crate::runplan::{RunPhase, RunPhaseStatus, RunPlan};
use chrono::Utc;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Serialize)]
pub(crate) struct WorktreeReview {
    path: PathBuf,
    execution_ids: Vec<String>,
    #[serde(flatten)]
    state: WorktreeState,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum WorktreeState {
    Available {
        branch: Option<String>,
        changes: Vec<git::WorktreeChange>,
    },
    Missing,
    Unavailable,
}

pub(crate) struct VerifiedDelivery {
    pub url: String,
    pub commit: String,
    pub rubric: RubricResult,
}

pub(crate) fn phase_checkout<'a>(
    plan: &'a RunPlan,
    phase: &'a RunPhase,
) -> (Option<&'a Path>, Option<&'a str>) {
    if !phase.phase_kind.is_code() {
        return (None, None);
    }
    if phase.worktree_path.is_some() || phase.worktree_branch.is_some() {
        (
            phase.worktree_path.as_deref(),
            phase.worktree_branch.as_deref(),
        )
    } else {
        (
            plan.environment.worktree_path.as_deref(),
            plan.environment.worktree_branch.as_deref(),
        )
    }
}

fn linked_entry<'a>(
    root: &Path,
    entries: &'a [WorktreeEntry],
    path: &Path,
) -> Option<&'a WorktreeEntry> {
    let path = path.canonicalize().ok()?;
    let root = root.canonicalize().ok()?;
    entries.iter().find(|entry| {
        !entry.bare
            && path != root
            && entry.path.canonicalize().ok().as_ref() == Some(&path)
            && git::linked_main_checkout(&path).as_ref() == Some(&root)
    })
}

pub(crate) fn inspect_worktrees(root: &Path, plan: &RunPlan) -> Vec<WorktreeReview> {
    let groups = plan.phases.iter().fold(
        BTreeMap::<&Path, Vec<String>>::new(),
        |mut groups, phase| {
            if let (Some(path), _) = phase_checkout(plan, phase) {
                groups
                    .entry(path)
                    .or_default()
                    .push(phase.execution_id.clone());
            }
            groups
        },
    );
    if groups.is_empty() {
        return Vec::new();
    }
    let entries = git::worktree_inventory(root);
    groups
        .into_iter()
        .map(|(path, execution_ids)| {
            let state = match &entries {
                Ok(entries) => match linked_entry(root, entries, path) {
                    Some(entry) => match git::worktree_changes(&entry.path) {
                        Ok(changes) => WorktreeState::Available {
                            branch: entry
                                .branch
                                .as_deref()
                                .and_then(|branch| branch.strip_prefix("refs/heads/"))
                                .map(str::to_owned),
                            changes,
                        },
                        Err(_) => WorktreeState::Unavailable,
                    },
                    None => WorktreeState::Missing,
                },
                Err(_) => WorktreeState::Unavailable,
            };
            WorktreeReview {
                path: path.to_path_buf(),
                execution_ids,
                state,
            }
        })
        .collect()
}

pub(crate) fn review_diff(
    root: &Path,
    plan: &RunPlan,
    path: &Path,
) -> Result<git::WorktreeDiff, AppError> {
    if !plan
        .phases
        .iter()
        .any(|phase| phase_checkout(plan, phase).0 == Some(path))
    {
        return Err(AppError::Conflict(
            "This worktree does not belong to the latest run.".into(),
        ));
    }
    let entries = git::worktree_inventory(root).map_err(AppError::RunPlan)?;
    let entry = linked_entry(root, &entries, path)
        .ok_or_else(|| AppError::Conflict("The recorded worktree is no longer linked.".into()))?;
    git::worktree_diff(&entry.path).map_err(AppError::RunPlan)
}

pub(crate) async fn find_verified_deliveries(
    root: &Path,
    plan: &RunPlan,
) -> Vec<(usize, VerifiedDelivery)> {
    if !plan.consent.draft_pr_authorized {
        return Vec::new();
    }
    let Ok(entries) = git::worktree_inventory(root) else {
        return Vec::new();
    };
    let mut candidates = plan.phases.iter().enumerate().filter_map(|(index, phase)| {
        if phase.attempt == 0
            && phase.status == RunPhaseStatus::Queued
            && phase.resume_session_id.is_none()
        {
            return None;
        }
        let (path, branch) = phase_checkout(plan, phase);
        let entry = linked_entry(root, &entries, path?)?;
        let branch = branch?;
        if entry.branch.as_deref() != Some(format!("refs/heads/{branch}").as_str()) {
            return None;
        }
        Some((
            index,
            phase.execution_id.clone(),
            entry.path.clone(),
            branch.to_owned(),
        ))
    });

    let mut tasks = tokio::task::JoinSet::new();
    let mut verified = Vec::new();
    // Bound the whole pass, including slow or unavailable GitHub credentials.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        while tasks.len() < 4 {
            let Some((index, execution_id, path, branch)) = candidates.next() else {
                break;
            };
            tasks.spawn(async move {
                let draft = git::lookup_phase_pull_request(&path, &branch, false).await?;
                let rubric =
                    delivery::rubric_from_phase_draft(&draft.body, &execution_id, Utc::now())?;
                Some((
                    index,
                    VerifiedDelivery {
                        url: draft.url,
                        commit: draft.head_ref_oid,
                        rubric,
                    },
                ))
            });
        }
        match tokio::time::timeout_at(deadline, tasks.join_next()).await {
            Ok(Some(Ok(Some(draft)))) => verified.push(draft),
            Ok(Some(_)) => (),
            _ => break,
        }
    }
    verified.sort_by_key(|(index, _)| *index);
    verified
}
