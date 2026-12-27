use crate::error::AppError;
use crate::operational_store;
use crate::run_status_events::{self, ChangeKind};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const DOCUMENT_KIND: &str = "pull_requests";
const REFRESH_INTERVAL: Duration = Duration::from_secs(60);
const REQUESTED_REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const LIST_LIMIT: &str = "200";
const MAX_LOOKUPS_PER_REFRESH: usize = 20;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestState {
    #[serde(alias = "OPEN")]
    Open,
    #[serde(alias = "MERGED")]
    Merged,
    #[serde(alias = "CLOSED")]
    Closed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PullRequestRecord {
    pub state: PullRequestState,
    pub checked_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct PullRequests(BTreeMap<String, PullRequestRecord>);

impl PullRequests {
    pub fn get(&self, url: &str) -> Option<&PullRequestRecord> {
        self.0.get(url)
    }

    pub fn state(&self, url: &str) -> Option<PullRequestState> {
        self.get(url).map(|record| record.state)
    }

    pub fn record(&mut self, url: &str, state: PullRequestState, checked_at: DateTime<Utc>) {
        self.0
            .insert(url.to_string(), PullRequestRecord { state, checked_at });
    }

    fn parse(payload: Option<&str>) -> Self {
        payload
            .and_then(|payload| {
                serde_yaml::from_str(payload)
                    .map_err(|error| tracing::warn!("ignoring saved pull request states: {error}"))
                    .ok()
            })
            .unwrap_or_default()
    }

    fn unmerged(&self, urls: impl IntoIterator<Item = String>) -> Vec<String> {
        urls.into_iter()
            .filter(|url| self.state(url) != Some(PullRequestState::Merged))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect()
    }
}

pub async fn load_async(root: &Path) -> PullRequests {
    match operational_store::load_current_document_async(root, DOCUMENT_KIND).await {
        Ok(payload) => PullRequests::parse(payload.as_deref()),
        Err(error) => {
            tracing::warn!("could not load saved pull request states: {error}");
            PullRequests::default()
        }
    }
}

#[derive(Default)]
struct RefreshSlot {
    running: bool,
    started: Option<Instant>,
}

fn refresh_slots() -> &'static Mutex<HashMap<PathBuf, RefreshSlot>> {
    static SLOTS: OnceLock<Mutex<HashMap<PathBuf, RefreshSlot>>> = OnceLock::new();
    SLOTS.get_or_init(Mutex::default)
}

struct RefreshGuard(PathBuf);

impl RefreshGuard {
    fn acquire(root: PathBuf, requested: bool, now: Instant) -> Option<Self> {
        let interval = if requested {
            REQUESTED_REFRESH_INTERVAL
        } else {
            REFRESH_INTERVAL
        };
        let mut slots = refresh_slots().lock().ok()?;
        let slot = slots.entry(root.clone()).or_default();
        if slot.running
            || slot
                .started
                .is_some_and(|started| now.duration_since(started) < interval)
        {
            return None;
        }
        *slot = RefreshSlot {
            running: true,
            started: Some(now),
        };
        Some(Self(root))
    }
}

impl Drop for RefreshGuard {
    fn drop(&mut self) {
        if let Ok(mut slots) = refresh_slots().lock() {
            if let Some(slot) = slots.get_mut(&self.0) {
                slot.running = false;
            }
        }
    }
}

pub fn refresh_in_background(
    root: &Path,
    known: &PullRequests,
    urls: impl IntoIterator<Item = String>,
    requested: bool,
) {
    let pending = known.unmerged(urls);
    if pending.is_empty() {
        return;
    }
    let root = root.to_path_buf();
    let Some(guard) = RefreshGuard::acquire(root.clone(), requested, Instant::now()) else {
        return;
    };
    tokio::spawn(async move {
        let _guard = guard;
        if let Err(error) = refresh(root, pending).await {
            tracing::debug!("could not refresh pull request states: {error}");
        }
    });
}

async fn refresh(root: PathBuf, urls: Vec<String>) -> Result<(), AppError> {
    let directory = root.clone();
    let found = tokio::task::spawn_blocking(move || fetch(&directory, &urls))
        .await
        .map_err(|error| AppError::OperationalStore(error.to_string()))?
        .map_err(AppError::OperationalStore)?;
    if save_states(&root, found, Utc::now()).await? {
        run_status_events::notify(&root, ChangeKind::Delivery);
    }
    Ok(())
}

async fn save_states(
    root: &Path,
    found: HashMap<String, PullRequestState>,
    checked_at: DateTime<Utc>,
) -> Result<bool, AppError> {
    if found.is_empty() {
        return Ok(false);
    }
    let before = load_async(root).await;
    let changed = found
        .iter()
        .any(|(url, state)| before.state(url) != Some(*state));
    operational_store::update_current_document_async(root, DOCUMENT_KIND, move |payload| {
        let mut saved = PullRequests::parse(payload);
        for (url, state) in found {
            saved.record(&url, state, checked_at);
        }
        Ok(serde_yaml::to_string(&saved)?)
    })
    .await?;
    Ok(changed)
}

#[derive(Deserialize)]
struct ListedPullRequest {
    url: String,
    state: PullRequestState,
}

fn fetch(root: &Path, urls: &[String]) -> Result<HashMap<String, PullRequestState>, String> {
    let listed = gh(
        root,
        &[
            "pr",
            "list",
            "--state",
            "all",
            "--limit",
            LIST_LIMIT,
            "--json",
            "url,state",
        ],
    )
    .and_then(|output| {
        serde_json::from_slice::<Vec<ListedPullRequest>>(&output).map_err(|error| error.to_string())
    })?;
    Ok(match_states(listed, urls, |url| {
        gh(root, &["pr", "view", url, "--json", "url,state"])
            .and_then(|output| {
                serde_json::from_slice::<ListedPullRequest>(&output)
                    .map_err(|error| error.to_string())
            })
            .map(|found| found.state)
            .map_err(|error| tracing::debug!("could not read pull request {url}: {error}"))
            .ok()
    }))
}

fn match_states(
    listed: Vec<ListedPullRequest>,
    urls: &[String],
    look_up: impl Fn(&str) -> Option<PullRequestState>,
) -> HashMap<String, PullRequestState> {
    let listed: HashMap<_, _> = listed.into_iter().map(|pr| (pr.url, pr.state)).collect();
    let mut found = HashMap::new();
    let mut missing = Vec::new();
    for url in urls {
        match listed.get(url) {
            Some(state) => {
                found.insert(url.clone(), *state);
            }
            None if url.starts_with("https://") => missing.push(url),
            None => {}
        }
    }
    for url in missing.into_iter().take(MAX_LOOKUPS_PER_REFRESH) {
        if let Some(state) = look_up(url) {
            found.insert(url.clone(), state);
        }
    }
    found
}

fn gh(root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let binary = crate::binary::resolve_command("gh").map_err(|error| error.to_string())?;
    let mut command = Command::new(binary);
    command
        .args(args)
        .env_remove("GH_REPO")
        .env("GH_PROMPT_DISABLED", "1")
        .current_dir(root);
    let output = crate::git::delivery_output(command).map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MERGED: &str = "https://github.com/o/r/pull/1";
    const OLD: &str = "https://github.com/o/r/pull/2";

    #[test]
    fn reads_github_states_and_looks_up_only_pull_requests_missing_from_the_list() {
        let listed: Vec<ListedPullRequest> =
            serde_json::from_str(&format!(r#"[{{"url":"{MERGED}","state":"MERGED"}}]"#)).unwrap();
        let urls = [MERGED, OLD, "--web"].map(String::from);
        let found = match_states(listed, &urls, |url| {
            assert_eq!(url, OLD);
            Some(PullRequestState::Closed)
        });
        assert_eq!(
            found,
            HashMap::from([
                (MERGED.into(), PullRequestState::Merged),
                (OLD.into(), PullRequestState::Closed),
            ])
        );
    }

    #[test]
    fn merged_pull_requests_are_never_checked_again() {
        let mut known = PullRequests::default();
        known.record(MERGED, PullRequestState::Merged, Utc::now());
        known.record(OLD, PullRequestState::Closed, Utc::now());
        assert_eq!(
            known.unmerged([MERGED.into(), OLD.into(), OLD.into()]),
            vec![OLD.to_string()]
        );
    }

    #[test]
    fn refreshes_wait_for_the_interval_and_never_overlap() {
        let root = PathBuf::from(format!("/refresh/{}", uuid::Uuid::new_v4()));
        let start = Instant::now();
        let first = RefreshGuard::acquire(root.clone(), false, start).unwrap();
        let later = start + REFRESH_INTERVAL;
        assert!(RefreshGuard::acquire(root.clone(), true, later).is_none());
        drop(first);
        let soon = start + REQUESTED_REFRESH_INTERVAL;
        assert!(RefreshGuard::acquire(root.clone(), false, soon).is_none());
        assert!(RefreshGuard::acquire(root.clone(), true, soon).is_some());
        assert!(RefreshGuard::acquire(root, false, soon + REFRESH_INTERVAL).is_some());
    }

    #[tokio::test]
    async fn saved_states_report_only_real_changes_and_keep_other_records() {
        let root = std::env::temp_dir().join(format!("loopdeck-prs-{}", uuid::Uuid::new_v4()));
        let now = Utc::now();
        let one = |url: &str, state| HashMap::from([(url.to_string(), state)]);
        assert!(save_states(&root, one(MERGED, PullRequestState::Open), now)
            .await
            .unwrap());
        assert!(
            !save_states(&root, one(MERGED, PullRequestState::Open), now)
                .await
                .unwrap()
        );
        assert!(save_states(&root, one(OLD, PullRequestState::Merged), now)
            .await
            .unwrap());
        let saved = load_async(&root).await;
        assert_eq!(saved.state(MERGED), Some(PullRequestState::Open));
        assert_eq!(saved.state(OLD), Some(PullRequestState::Merged));
    }
}
