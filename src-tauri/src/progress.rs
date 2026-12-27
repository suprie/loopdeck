//! Stable-ID-derived execution and delivery progress (milestone 0.2.1).
//!
//! This is a read model. Loop IDs remain the identity join. Structured records
//! are authoritative when present; checklist/history completion fills gaps for
//! spec loops that have no execution record yet.

use crate::board_state::{self, BoardState};
use crate::epic::{self, Epic, PrdLoop};
use crate::error::AppError;
use crate::execution::{self, ExecutionState, HistoryLoop, Outcome};
use crate::git::{self, CommitReachability};
use crate::persist;
use crate::pull_requests::{self, LoopPullRequest, PullRequestState, PullRequests};
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionStatus {
    Planned,
    Queued,
    InProgress,
    Completed,
    Abandoned,
    Unmatched,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    Planned,
    Implemented,
    Committed,
    InReview,
    Shipped,
    Closed,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LoopProgress {
    pub execution: ExecutionStatus,
    pub delivery: DeliveryStatus,
    pub complete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_checked_at: Option<DateTime<Utc>>,
    pub commit: Option<String>,
    pub commit_reachability: CommitReachability,
    pub discrepancy: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ProgressCount {
    pub completed: usize,
    pub in_review: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct UnmatchedExecution {
    pub id: String,
    pub title: String,
    pub execution: ExecutionStatus,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ProgressSnapshot {
    pub loops: BTreeMap<String, LoopProgress>,
    /// Keyed by `<epic>/<prd>`.
    pub prds: BTreeMap<String, ProgressCount>,
    /// Keyed by epic slug.
    pub epics: BTreeMap<String, ProgressCount>,
    pub unmatched: Vec<UnmatchedExecution>,
    pub active_loop_id: Option<String>,
    pub execution_file_present: bool,
}

#[derive(Debug, Clone)]
struct IndexedState {
    execution: ExecutionStatus,
    commit: Option<String>,
    pr_url: Option<String>,
    completed_at: Option<DateTime<Utc>>,
    title: String,
}

#[derive(Default)]
struct LocalEvidence {
    pull_requests: PullRequests,
    board: BoardState,
}

impl LocalEvidence {
    async fn load(repo_path: &Path) -> Result<Self, AppError> {
        Ok(Self {
            pull_requests: pull_requests::load_async(repo_path).await,
            board: board_state::load_async(repo_path).await?,
        })
    }
}

#[cfg(test)]
pub fn snapshot(repo_path: &Path) -> Result<ProgressSnapshot, AppError> {
    let epics = epic::parse_epics(repo_path);
    let loaded = execution::load(repo_path)?;
    Ok(snapshot_from_execution(
        repo_path,
        &epics,
        &loaded,
        &LocalEvidence::default(),
    ))
}

pub async fn snapshot_async(repo_path: &Path, refresh: bool) -> Result<ProgressSnapshot, AppError> {
    let epics = epic::parse_epics(repo_path);
    let loaded = execution::load_async(repo_path).await?;
    let evidence = LocalEvidence::load(repo_path).await?;
    let snapshot = snapshot_from_execution(repo_path, &epics, &loaded, &evidence);
    pull_requests::refresh_in_background(
        repo_path,
        &evidence.pull_requests,
        execution_index(&loaded.state)
            .into_values()
            .filter_map(|state| state.pr_url),
        has_open_loops(&epics, &evidence.pull_requests),
        refresh,
    );
    Ok(snapshot)
}

fn has_open_loops(epics: &[Epic], pull_requests: &PullRequests) -> bool {
    epics
        .iter()
        .flat_map(|epic| &epic.prds)
        .flat_map(|prd| &prd.phases)
        .flat_map(|phase| &phase.loops)
        .filter(|item| !item.checked)
        .filter_map(|item| item.id.as_deref())
        .any(|id| {
            pull_requests
                .for_loop(id, None, None)
                .and_then(|link| link.state())
                != Some(PullRequestState::Merged)
        })
}

fn snapshot_from_execution(
    repo_path: &Path,
    epics: &[Epic],
    loaded: &execution::LoadedExecution,
    evidence: &LocalEvidence,
) -> ProgressSnapshot {
    let mut snapshot = derive(repo_path, epics, &loaded.state, evidence);
    snapshot.execution_file_present = loaded.file_present;
    if !loaded.file_present {
        snapshot.loops.retain(|_, item| item.pr_url.is_some());
    }
    snapshot
}

fn delivery_status(
    execution: ExecutionStatus,
    link: Option<LoopPullRequest>,
    commit_reachability: CommitReachability,
) -> DeliveryStatus {
    if let Some(link) = link {
        return match link.state() {
            Some(PullRequestState::Merged) => DeliveryStatus::Shipped,
            Some(PullRequestState::Closed) => DeliveryStatus::Closed,
            Some(PullRequestState::Open) | None => DeliveryStatus::InReview,
        };
    }
    match execution {
        ExecutionStatus::Completed if commit_reachability == CommitReachability::Reachable => {
            DeliveryStatus::Committed
        }
        ExecutionStatus::Completed => DeliveryStatus::Implemented,
        _ => DeliveryStatus::Planned,
    }
}

fn is_running(execution: ExecutionStatus) -> bool {
    matches!(
        execution,
        ExecutionStatus::Queued | ExecutionStatus::InProgress
    )
}

fn loop_pull_request<'a>(
    id: &str,
    indexed: Option<&'a IndexedState>,
    pull_requests: &'a PullRequests,
) -> Option<LoopPullRequest<'a>> {
    match indexed {
        Some(value) if is_running(value.execution) => None,
        Some(value) => pull_requests.for_loop(
            id,
            value
                .pr_url
                .as_deref()
                .filter(|_| value.execution == ExecutionStatus::Completed),
            value.completed_at,
        ),
        None => pull_requests.for_loop(id, None, None),
    }
}

fn is_complete(
    item: &PrdLoop,
    indexed: Option<&IndexedState>,
    link: Option<LoopPullRequest>,
    board: &BoardState,
) -> bool {
    if indexed.is_some_and(|value| is_running(value.execution)) {
        return false;
    }
    let decided_at = indexed.and_then(|value| value.completed_at).max(
        link.filter(|link| !link.saved)
            .and_then(|link| link.record)
            .and_then(|record| record.changed_at),
    );
    if let Some(mark) = item
        .id
        .as_deref()
        .and_then(|id| board.loop_mark(id))
        .filter(|mark| Some(mark.marked_at) >= decided_at)
    {
        return mark.complete;
    }
    match (link, indexed) {
        (Some(link), _) => match link.state() {
            Some(PullRequestState::Merged) => true,
            Some(PullRequestState::Open) => false,
            Some(PullRequestState::Closed) | None => item.checked,
        },
        (None, Some(value)) => value.execution == ExecutionStatus::Completed,
        (None, None) => item.checked || item.done_in_history,
    }
}

fn derive(
    repo_path: &Path,
    epics: &[Epic],
    state: &ExecutionState,
    evidence: &LocalEvidence,
) -> ProgressSnapshot {
    let index = execution_index(state);
    let mut loops = BTreeMap::new();
    let mut prds = BTreeMap::new();
    let mut epic_counts = BTreeMap::new();
    let mut spec_ids = HashSet::new();

    for epic in epics {
        let mut epic_progress = ProgressCount::default();
        for prd in &epic.prds {
            let mut prd_progress = ProgressCount::default();
            for phase in &prd.phases {
                for item in &phase.loops {
                    prd_progress.total += 1;
                    let Some(id) = item.id.as_deref() else {
                        prd_progress.completed += usize::from(item.checked || item.done_in_history);
                        continue;
                    };
                    spec_ids.insert(id.to_string());
                    let indexed = index.get(id);
                    let execution = indexed
                        .map(|value| value.execution)
                        .unwrap_or(ExecutionStatus::Planned);
                    let commit = indexed.and_then(|value| value.commit.clone());
                    let commit_reachability =
                        git::commit_reachability(repo_path, commit.as_deref());
                    let link = loop_pull_request(id, indexed, &evidence.pull_requests);
                    let delivery = delivery_status(execution, link, commit_reachability);
                    let complete = is_complete(item, indexed, link, &evidence.board);
                    prd_progress.completed += usize::from(complete);
                    prd_progress.in_review +=
                        usize::from(!complete && delivery == DeliveryStatus::InReview);
                    let discrepancy = indexed
                        .filter(|_| {
                            item.checked
 && !complete
 && link.is_none()
 && execution != ExecutionStatus::Completed
                        })
                        .map(|_| {
                            "Authored checkbox is checked, but structured execution has not completed"
                                .to_string()
                        });
                    loops.insert(
                        id.to_string(),
                        LoopProgress {
                            execution,
                            delivery,
                            complete,
                            pr_url: link.map(|link| link.url.to_string()),
                            pr_checked_at: link
                                .and_then(|link| link.record)
                                .map(|record| record.checked_at),
                            commit,
                            commit_reachability,
                            discrepancy,
                        },
                    );
                }
            }
            epic_progress.completed += prd_progress.completed;
            epic_progress.in_review += prd_progress.in_review;
            epic_progress.total += prd_progress.total;
            prds.insert(format!("{}/{}", epic.slug, prd.slug), prd_progress);
        }
        epic_counts.insert(epic.slug.clone(), epic_progress);
    }

    let active_loop_id = state.current.as_ref().map(|item| item.id.clone());
    let mut unmatched: Vec<_> = index
        .into_iter()
        .filter(|(id, _)| !spec_ids.contains(id))
        .map(|(id, value)| UnmatchedExecution {
            execution: if active_loop_id.as_ref() == Some(&id) {
                ExecutionStatus::InProgress
            } else {
                ExecutionStatus::Unmatched
            },
            id,
            title: value.title,
        })
        .collect();
    unmatched.sort_by(|a, b| a.id.cmp(&b.id));

    ProgressSnapshot {
        loops,
        prds,
        epics: epic_counts,
        unmatched,
        active_loop_id,
        execution_file_present: true,
    }
}

fn execution_index(state: &ExecutionState) -> HashMap<String, IndexedState> {
    let mut index = HashMap::new();
    let mut history: Vec<&HistoryLoop> = state.history.iter().collect();
    history.sort_by_key(|item| (item.id.as_str(), item.attempt, item.completed_at));
    for item in history {
        index.insert(
            item.id.clone(),
            IndexedState {
                execution: match item.outcome {
                    Outcome::Completed => ExecutionStatus::Completed,
                    Outcome::Abandoned => ExecutionStatus::Abandoned,
                },
                commit: item.git.as_ref().map(|git| git.commit.clone()).or_else(|| {
                    item.delivery
                        .as_ref()
                        .and_then(|links| links.commit.clone())
                }),
                pr_url: item
                    .delivery
                    .as_ref()
                    .and_then(|links| links.pr_url.clone()),
                completed_at: Some(item.completed_at),
                title: item.title.clone(),
            },
        );
    }
    for item in &state.queue {
        let completed = index
            .get(&item.id)
            .is_some_and(|value| value.execution == ExecutionStatus::Completed);
        if !completed {
            index.insert(
                item.id.clone(),
                IndexedState {
                    execution: ExecutionStatus::Queued,
                    commit: None,
                    pr_url: None,
                    completed_at: None,
                    title: item.title.clone(),
                },
            );
        }
    }
    if let Some(item) = &state.current {
        let completed = index
            .get(&item.id)
            .is_some_and(|value| value.execution == ExecutionStatus::Completed);
        if !completed {
            index.insert(
                item.id.clone(),
                IndexedState {
                    execution: ExecutionStatus::InProgress,
                    commit: None,
                    pr_url: None,
                    completed_at: None,
                    title: item.title.clone(),
                },
            );
        }
    }
    index
}

pub async fn export_markdown(repo_path: &Path) -> Result<PathBuf, AppError> {
    let epics = epic::parse_epics(repo_path);
    let loaded = execution::load_async(repo_path).await?;
    let evidence = LocalEvidence::load(repo_path).await?;
    let snapshot = snapshot_from_execution(repo_path, &epics, &loaded, &evidence);
    if !snapshot.execution_file_present {
        return Err(AppError::ExecutionState(
            "execution.yaml does not exist; migrate this project before exporting".to_string(),
        ));
    }
    let markdown = render_markdown(&epics, &snapshot);
    let path = repo_path.join(".loopdeck").join("execution-summary.md");
    persist::atomic_write(&path, &markdown)?;
    Ok(path)
}

fn render_markdown(epics: &[Epic], snapshot: &ProgressSnapshot) -> String {
    let mut out = String::from(
        "<!-- Generated by Selasar. Non-authoritative snapshot; do not use as execution state. -->\n\n# Execution Summary\n\n",
    );
    for epic in epics {
        let count = snapshot.epics.get(&epic.slug).cloned().unwrap_or_default();
        out.push_str(&format!(
            "## {} ({}/{})\n\n",
            epic.title, count.completed, count.total
        ));
        for prd in &epic.prds {
            let key = format!("{}/{}", epic.slug, prd.slug);
            let count = snapshot.prds.get(&key).cloned().unwrap_or_default();
            out.push_str(&format!(
                "### {} ({}/{})\n\n",
                prd.slug, count.completed, count.total
            ));
            for phase in &prd.phases {
                for item in &phase.loops {
                    let Some(id) = item.id.as_deref() else {
                        continue;
                    };
                    let status = snapshot
                        .loops
                        .get(id)
                        .map(|value| format!("{:?}", value.execution).to_lowercase())
                        .unwrap_or_else(|| "planned".to_string());
                    out.push_str(&format!("- `{id}` — {} — {status}\n", item.title));
                }
            }
            out.push('\n');
        }
    }
    if !snapshot.unmatched.is_empty() {
        out.push_str("## Unmatched execution records\n\n");
        for item in &snapshot.unmatched {
            out.push_str(&format!("- `{}` — {}\n", item.id, item.title));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::epic::{Prd, PrdLoop, PrdPhase};
    use crate::execution::{ActiveLoop, LoopOrigin};

    fn epic_with_loop(id: &str, checked: bool) -> Epic {
        Epic {
            slug: "epic".into(),
            title: "Epic".into(),
            milestone: "0.2.1".into(),
            status: "in_progress".into(),
            description: String::new(),
            started: None,
            completed: None,
            owner: None,
            dir: "docs/epics/epic".into(),
            prds: vec![Prd {
                slug: "prd".into(),
                epic: "epic".into(),
                status: "accepted".into(),
                description: String::new(),
                milestone: Some("0.2.1".into()),
                file: "prd.md".into(),
                order: None,
                phases: vec![PrdPhase {
                    name: "Phase 1".into(),
                    loops: vec![PrdLoop {
                        title: "Renamable title".into(),
                        checked,
                        done_in_history: false,
                        id: Some(id.into()),
                    }],
                }],
            }],
        }
    }

    #[test]
    fn stable_id_not_title_drives_in_progress_and_discrepancy() {
        let epics = vec![epic_with_loop("prd/loop", true)];
        let state = ExecutionState {
            current: Some(ActiveLoop {
                id: "prd/loop".into(),
                title: "Old title".into(),
                origin: LoopOrigin {
                    epic: "epic".into(),
                    prd: "prd".into(),
                    phase: "Phase 1".into(),
                },
                started_at: Utc::now(),
                attempt: 1,
                delivery: None,
            }),
            ..ExecutionState::default()
        };
        let result = derive(Path::new("."), &epics, &state, &LocalEvidence::default());
        let progress = &result.loops["prd/loop"];
        assert_eq!(progress.execution, ExecutionStatus::InProgress);
        assert!(progress.discrepancy.is_some());
        assert_eq!(result.prds["epic/prd"].total, 1);
        assert_eq!(result.prds["epic/prd"].completed, 0);
    }

    #[test]
    fn authored_completion_fills_missing_execution_record() {
        let epics = vec![epic_with_loop("prd/legacy-complete", true)];
        let result = derive(
            Path::new("."),
            &epics,
            &ExecutionState::default(),
            &LocalEvidence::default(),
        );

        assert_eq!(result.prds["epic/prd"].total, 1);
        assert_eq!(result.prds["epic/prd"].completed, 1);
        assert_eq!(result.epics["epic"].completed, 1);
        assert_eq!(
            result.loops["prd/legacy-complete"].execution,
            ExecutionStatus::Planned
        );
        assert!(result.loops["prd/legacy-complete"].discrepancy.is_none());
    }

    #[test]
    fn runtime_id_absent_from_spec_is_unmatched() {
        let epics = vec![epic_with_loop("prd/known", false)];
        let state = ExecutionState {
            current: Some(ActiveLoop {
                id: "prd/missing".into(),
                title: "Removed from spec".into(),
                origin: LoopOrigin {
                    epic: "epic".into(),
                    prd: "prd".into(),
                    phase: "Phase 1".into(),
                },
                started_at: Utc::now(),
                attempt: 1,
                delivery: None,
            }),
            ..ExecutionState::default()
        };
        let result = derive(Path::new("."), &epics, &state, &LocalEvidence::default());
        assert_eq!(result.unmatched.len(), 1);
        assert_eq!(result.unmatched[0].id, "prd/missing");
        assert_eq!(result.unmatched[0].execution, ExecutionStatus::InProgress);
        assert_eq!(result.active_loop_id.as_deref(), Some("prd/missing"));
    }

    const PR: &str = "https://github.com/o/r/pull/1";

    fn delivered(pr_url: Option<&str>) -> ExecutionState {
        let now = Utc::now();
        ExecutionState {
            history: vec![HistoryLoop {
                id: "prd/loop".into(),
                title: "Loop".into(),
                origin: LoopOrigin {
                    epic: "epic".into(),
                    prd: "prd".into(),
                    phase: "Phase 1".into(),
                },
                outcome: Outcome::Completed,
                started_at: now,
                completed_at: now,
                attempt: 1,
                git: None,
                delivery: pr_url.map(|url| crate::delivery::DeliveryLinks {
                    pr_url: Some(url.into()),
                    ..Default::default()
                }),
                reason: None,
            }],
            ..ExecutionState::default()
        }
    }

    fn evidence(state: Option<PullRequestState>) -> LocalEvidence {
        let mut evidence = LocalEvidence::default();
        if let Some(state) = state {
            evidence.pull_requests.record(PR, state, Utc::now());
        }
        evidence
    }

    fn progress(checked: bool, pr_url: Option<&str>, evidence: &LocalEvidence) -> ProgressSnapshot {
        derive(
            Path::new("."),
            &[epic_with_loop("prd/loop", checked)],
            &delivered(pr_url),
            evidence,
        )
    }

    #[test]
    fn pull_request_state_decides_completion_without_the_authored_checkbox() {
        for (state, delivery, completed, in_review) in [
            (None, DeliveryStatus::InReview, 0, 1),
            (Some(PullRequestState::Open), DeliveryStatus::InReview, 0, 1),
            (
                Some(PullRequestState::Merged),
                DeliveryStatus::Shipped,
                1,
                0,
            ),
            (Some(PullRequestState::Closed), DeliveryStatus::Closed, 0, 0),
        ] {
            let result = progress(false, Some(PR), &evidence(state));
            let item = &result.loops["prd/loop"];
            assert_eq!(item.delivery, delivery);
            assert_eq!(item.complete, completed == 1);
            assert!(item.discrepancy.is_none());
            for count in [&result.prds["epic/prd"], &result.epics["epic"]] {
                assert_eq!((count.completed, count.in_review), (completed, in_review));
            }
        }
    }

    #[test]
    fn a_checked_prd_counts_until_github_says_the_pull_request_is_open() {
        assert!(progress(true, Some(PR), &evidence(None)).loops["prd/loop"].complete);
        let open = evidence(Some(PullRequestState::Open));
        assert!(!progress(true, Some(PR), &open).loops["prd/loop"].complete);
    }

    #[test]
    fn completed_work_without_a_pull_request_is_done() {
        let result = progress(false, None, &LocalEvidence::default());
        assert!(result.loops["prd/loop"].complete);
        assert!(result.loops["prd/loop"].discrepancy.is_none());
    }

    #[test]
    fn manual_marks_win_only_over_older_execution_records() {
        let mut later = evidence(Some(PullRequestState::Closed));
        later
            .board
            .mark_loop("prd/loop", true, Utc::now() + chrono::Duration::hours(1));
        assert!(progress(false, Some(PR), &later).loops["prd/loop"].complete);

        let mut earlier = evidence(Some(PullRequestState::Merged));
        earlier
            .board
            .mark_loop("prd/loop", false, Utc::now() - chrono::Duration::hours(1));
        assert!(progress(false, Some(PR), &earlier).loops["prd/loop"].complete);
    }

    #[test]
    fn closed_pull_requests_release_the_loop_for_another_run() {
        let state = delivered(Some(PR));
        let open = evidence(Some(PullRequestState::Open));
        let closed = evidence(Some(PullRequestState::Closed));
        assert!(state
            .delivered_ids(&open.pull_requests)
            .contains("prd/loop"));
        assert!(state.delivered_ids(&closed.pull_requests).is_empty());
    }

    fn linked(state: PullRequestState, changed_at: DateTime<Utc>) -> LocalEvidence {
        let mut evidence = LocalEvidence::default();
        evidence
            .pull_requests
            .link(PR, state, changed_at, &["prd/loop"]);
        evidence
    }

    #[test]
    fn marked_pull_requests_decide_status_without_any_local_record() {
        let epics = [epic_with_loop("prd/loop", false)];
        let loaded = execution::LoadedExecution {
            state: ExecutionState::default(),
            source: execution::LoadSource::Default,
            warnings: Vec::new(),
            file_present: false,
        };
        for (state, delivery) in [
            (PullRequestState::Open, DeliveryStatus::InReview),
            (PullRequestState::Merged, DeliveryStatus::Shipped),
            (PullRequestState::Closed, DeliveryStatus::Closed),
        ] {
            let evidence = linked(state, Utc::now());
            let result = snapshot_from_execution(Path::new("."), &epics, &loaded, &evidence);
            let item = &result.loops["prd/loop"];
            assert_eq!(item.delivery, delivery);
            assert_eq!(item.complete, state == PullRequestState::Merged);
            assert_eq!(item.pr_url.as_deref(), Some(PR));
            let delivered = loaded.state.delivered_ids(&evidence.pull_requests);
            assert_eq!(
                delivered.contains("prd/loop"),
                state != PullRequestState::Closed
            );
        }
        let none = LocalEvidence::default();
        assert!(
            snapshot_from_execution(Path::new("."), &epics, &loaded, &none)
                .loops
                .is_empty()
        );
    }

    #[test]
    fn a_marked_pull_request_applies_to_local_work_unless_it_closed_earlier() {
        let hour = chrono::Duration::hours(1);
        let open = linked(PullRequestState::Open, Utc::now() - hour);
        assert!(!progress(false, None, &open).loops["prd/loop"].complete);
        let stale = linked(PullRequestState::Closed, Utc::now() - hour);
        assert!(progress(false, None, &stale).loops["prd/loop"].complete);
        assert!(delivered(None)
            .delivered_ids(&stale.pull_requests)
            .contains("prd/loop"));
    }

    #[test]
    fn a_running_loop_ignores_marked_pull_requests() {
        let mut state = ExecutionState::default();
        state.queue.push(crate::execution::QueuedLoop {
            id: "prd/loop".into(),
            title: "Loop".into(),
            origin: LoopOrigin {
                epic: "epic".into(),
                prd: "prd".into(),
                phase: "Phase 1".into(),
            },
            queued_at: Utc::now(),
        });
        let evidence = linked(PullRequestState::Closed, Utc::now());
        let epics = [epic_with_loop("prd/loop", false)];
        let result = derive(Path::new("."), &epics, &state, &evidence);
        assert_eq!(result.loops["prd/loop"].delivery, DeliveryStatus::Planned);
        assert!(result.loops["prd/loop"].pr_url.is_none());
    }

    #[test]
    fn a_manual_mark_lasts_until_the_marked_pull_request_changes() {
        let hour = chrono::Duration::hours(1);
        let epics = [epic_with_loop("prd/loop", false)];
        let complete = |evidence: &LocalEvidence| {
            let state = ExecutionState::default();
            derive(Path::new("."), &epics, &state, evidence).loops["prd/loop"].complete
        };
        let mut evidence = linked(PullRequestState::Merged, Utc::now());
        evidence
            .board
            .mark_loop("prd/loop", false, Utc::now() - hour);
        assert!(complete(&evidence));
        evidence
            .board
            .mark_loop("prd/loop", false, Utc::now() + hour);
        assert!(!complete(&evidence));
    }
}
