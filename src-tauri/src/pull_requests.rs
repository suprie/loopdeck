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
const FIELDS: &str = "url,state,body,createdAt,closedAt,isCrossRepository";
const LOOP_MARKER: &str = "Selasar-Loop";
const MAX_LOOPS_PER_PULL_REQUEST: usize = 50;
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loops: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct LoopPullRequest<'a> {
    pub url: &'a str,
    pub record: Option<&'a PullRequestRecord>,
    pub saved: bool,
}

impl LoopPullRequest<'_> {
    pub fn state(&self) -> Option<PullRequestState> {
        self.record.map(|record| record.state)
    }

    fn precedence(&self) -> (u8, bool, Option<DateTime<Utc>>) {
        let state = match self.state() {
            Some(PullRequestState::Merged) => 3,
            Some(PullRequestState::Open) => 2,
            None => 1,
            Some(PullRequestState::Closed) => 0,
        };
        (
            state,
            self.saved,
            self.record.and_then(|record| record.changed_at),
        )
    }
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

    pub fn for_loop<'a>(
        &'a self,
        id: &str,
        saved_url: Option<&'a str>,
        recorded_at: Option<DateTime<Utc>>,
    ) -> Option<LoopPullRequest<'a>> {
        let saved = saved_url.map(|url| LoopPullRequest {
            url,
            record: self.get(url),
            saved: true,
        });
        self.0
            .iter()
            .filter(|(_, record)| record.loops.iter().any(|item| item == id))
            .filter(|(_, record)| {
                record.state != PullRequestState::Closed || record.changed_at >= recorded_at
            })
            .map(|(url, record)| LoopPullRequest {
                url,
                record: Some(record),
                saved: false,
            })
            .chain(saved)
            .max_by_key(LoopPullRequest::precedence)
    }

    pub fn linked_loops(&self) -> impl Iterator<Item = &str> {
        self.0
            .values()
            .flat_map(|record| &record.loops)
            .map(String::as_str)
    }

    fn linked_urls(&self) -> impl Iterator<Item = &String> {
        self.0
            .iter()
            .filter(|(_, record)| !record.loops.is_empty())
            .map(|(url, _)| url)
    }

    #[cfg(test)]
    pub fn record(&mut self, url: &str, state: PullRequestState, checked_at: DateTime<Utc>) {
        self.link(url, state, checked_at, &[]);
    }

    #[cfg(test)]
    pub fn link(
        &mut self,
        url: &str,
        state: PullRequestState,
        changed_at: DateTime<Utc>,
        loops: &[&str],
    ) {
        self.0.insert(
            url.to_string(),
            PullRequestRecord {
                state,
                checked_at: changed_at,
                changed_at: Some(changed_at),
                loops: loops.iter().map(ToString::to_string).collect(),
            },
        );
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

    fn unmerged(&self, urls: &HashSet<String>) -> Vec<String> {
        urls.iter()
            .filter(|url| self.state(url) != Some(PullRequestState::Merged))
            .cloned()
            .collect()
    }
}

pub fn loop_markers<'a>(ids: impl IntoIterator<Item = &'a str>) -> String {
    ids.into_iter()
        .map(|id| format!("{LOOP_MARKER}: {id}\n"))
        .collect()
}

fn parse_loop_markers(body: &str) -> Vec<String> {
    let mut loops = Vec::new();
    let mut fence: Option<&str> = None;
    for line in body.lines().map(str::trim) {
        let delimiter = ["```", "~~~"]
            .into_iter()
            .find(|delimiter| line.starts_with(delimiter));
        match (fence, delimiter) {
            (Some(open), Some(found)) if open == found => fence = None,
            (None, Some(found)) => fence = Some(found),
            _ => {}
        }
        if fence.is_some() || delimiter.is_some() {
            continue;
        }
        let line = line.trim_start_matches(['-', '*', ' ']);
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case(LOOP_MARKER) {
            continue;
        }
        for id in value
            .split([',', ' ', '`'])
            .filter(|id| id.contains('/') && !id.contains('<'))
        {
            if loops.len() < MAX_LOOPS_PER_PULL_REQUEST && !loops.iter().any(|item| item == id) {
                loops.push(id.to_string());
            }
        }
    }
    loops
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
    saved_urls: impl IntoIterator<Item = String>,
    has_open_loops: bool,
    requested: bool,
) {
    let tracked: HashSet<String> = known.linked_urls().cloned().chain(saved_urls).collect();
    let pending = known.unmerged(&tracked);
    if pending.is_empty() && !has_open_loops {
        return;
    }
    let root = root.to_path_buf();
    let Some(guard) = RefreshGuard::acquire(root.clone(), requested, Instant::now()) else {
        return;
    };
    tokio::spawn(async move {
        let _guard = guard;
        if let Err(error) = refresh(root, tracked, pending).await {
            tracing::debug!("could not refresh pull request states: {error}");
        }
    });
}

async fn refresh(
    root: PathBuf,
    tracked: HashSet<String>,
    pending: Vec<String>,
) -> Result<(), AppError> {
    let directory = root.clone();
    let found = tokio::task::spawn_blocking(move || fetch(&directory, &tracked, &pending))
        .await
        .map_err(|error| AppError::OperationalStore(error.to_string()))?
        .map_err(AppError::OperationalStore)?;
    if save(&root, found).await? {
        run_status_events::notify(&root, ChangeKind::Delivery);
    }
    Ok(())
}

type Found = HashMap<String, PullRequestRecord>;

async fn save(root: &Path, found: Found) -> Result<bool, AppError> {
    if found.is_empty() {
        return Ok(false);
    }
    let before = load_async(root).await;
    let changed = found.iter().any(|(url, record)| {
        before
            .get(url)
            .is_none_or(|prior| prior.state != record.state || prior.loops != record.loops)
    });
    operational_store::update_current_document_async(root, DOCUMENT_KIND, move |payload| {
        let mut saved = PullRequests::parse(payload);
        saved.0.extend(found);
        Ok(serde_yaml::to_string(&saved)?)
    })
    .await?;
    Ok(changed)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListedPullRequest {
    url: String,
    state: PullRequestState,
    #[serde(default)]
    body: String,
    created_at: DateTime<Utc>,
    closed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    is_cross_repository: bool,
}

impl ListedPullRequest {
    fn into_record(self, checked_at: DateTime<Utc>) -> (String, PullRequestRecord) {
        let trusted = !self.is_cross_repository || self.state == PullRequestState::Merged;
        let record = PullRequestRecord {
            state: self.state,
            checked_at,
            changed_at: Some(self.closed_at.unwrap_or(self.created_at)),
            loops: if trusted {
                parse_loop_markers(&self.body)
            } else {
                Vec::new()
            },
        };
        (self.url, record)
    }
}

fn fetch(root: &Path, tracked: &HashSet<String>, pending: &[String]) -> Result<Found, String> {
    let output = gh(
        root,
        &[
            "pr", "list", "--state", "all", "--limit", LIST_LIMIT, "--json", FIELDS,
        ],
    )?;
    let listed = serde_json::from_slice(&output).map_err(|error| error.to_string())?;
    Ok(collect(listed, tracked, pending, Utc::now(), |url| {
        gh(root, &["pr", "view", url, "--json", FIELDS])
            .and_then(|output| serde_json::from_slice(&output).map_err(|error| error.to_string()))
            .map_err(|error| tracing::debug!("could not read pull request {url}: {error}"))
            .ok()
    }))
}

fn collect(
    listed: Vec<ListedPullRequest>,
    tracked: &HashSet<String>,
    pending: &[String],
    checked_at: DateTime<Utc>,
    look_up: impl Fn(&str) -> Option<ListedPullRequest>,
) -> Found {
    let mut found: Found = listed
        .into_iter()
        .map(|item| item.into_record(checked_at))
        .filter(|(url, record)| tracked.contains(url) || !record.loops.is_empty())
        .collect();
    let missing: Vec<_> = pending
        .iter()
        .filter(|url| url.starts_with("https://") && !found.contains_key(*url))
        .take(MAX_LOOKUPS_PER_REFRESH)
        .collect();
    for url in missing {
        if let Some(item) = look_up(url) {
            found.insert(url.clone(), item.into_record(checked_at).1);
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

    fn listed(url: &str, state: &str, body: &str, fork: bool) -> ListedPullRequest {
        serde_json::from_value(serde_json::json!({
            "url": url,
            "state": state,
            "body": body,
            "createdAt": "2026-01-01T00:00:00Z",
            "closedAt": (state != "OPEN").then_some("2026-01-02T00:00:00Z"),
            "isCrossRepository": fork,
        }))
        .unwrap()
    }

    #[test]
    fn collects_tracked_and_marked_pull_requests_and_looks_up_only_missing_ones() {
        let marked = "https://github.com/o/r/pull/3";
        let found = collect(
            vec![
                listed(MERGED, "MERGED", "", false),
                listed(marked, "OPEN", "Selasar-Loop: app/one", false),
                listed("https://github.com/o/r/pull/4", "OPEN", "Unrelated", false),
            ],
            &HashSet::from([MERGED, OLD, "--web"].map(String::from)),
            &[OLD.into(), "--web".into()],
            Utc::now(),
            |url| {
                assert_eq!(url, OLD);
                Some(listed(OLD, "CLOSED", "", false))
            },
        );
        assert_eq!(found.len(), 3);
        assert_eq!(found[MERGED].state, PullRequestState::Merged);
        assert_eq!(found[OLD].state, PullRequestState::Closed);
        assert_eq!(found[marked].loops, ["app/one"]);
    }

    #[test]
    fn reads_loop_markers_but_ignores_examples_and_quotes() {
        let body = "## Loops\r\n\r\nSelasar-Loop: app/one\r\n- selasar-loop: `app/two`, app/three\n\
            Selasar-Loop: app/one\n> Selasar-Loop: app/quoted\n```\nSelasar-Loop: app/example\n```\n\
            Selasar-Loop: <namespace>/<loop>\nSelasar-Loop: none\nWe added Selasar-Loop: app/prose";
        assert_eq!(
            parse_loop_markers(body),
            ["app/one", "app/two", "app/three"]
        );
        assert_eq!(
            parse_loop_markers(&loop_markers(["app/one", "app/two"])),
            ["app/one", "app/two"]
        );
    }

    #[test]
    fn forks_can_claim_loops_only_after_a_merge() {
        let claims = |state| {
            listed(OLD, state, "Selasar-Loop: app/one", true)
                .into_record(Utc::now())
                .1
                .loops
        };
        assert!(claims("OPEN").is_empty());
        assert!(claims("CLOSED").is_empty());
        assert_eq!(claims("MERGED"), ["app/one"]);
    }

    #[test]
    fn the_furthest_pull_request_wins_and_old_closures_are_ignored() {
        let now = Utc::now();
        let earlier = now - chrono::Duration::hours(1);
        let mut known = PullRequests::default();
        known.link(OLD, PullRequestState::Closed, earlier, &["app/one"]);
        assert_eq!(known.for_loop("app/one", None, None).unwrap().url, OLD);
        assert!(known.for_loop("app/one", None, Some(now)).is_none());
        assert!(known.for_loop("app/two", None, None).is_none());

        let saved = "https://github.com/o/r/pull/5";
        assert_eq!(
            known.for_loop("app/one", Some(saved), None).unwrap().url,
            saved
        );
        known.link(MERGED, PullRequestState::Merged, earlier, &["app/one"]);
        assert_eq!(
            known
                .for_loop("app/one", Some(saved), Some(now))
                .unwrap()
                .url,
            MERGED
        );
    }

    #[test]
    fn merged_pull_requests_are_never_looked_up_again() {
        let mut known = PullRequests::default();
        known.record(MERGED, PullRequestState::Merged, Utc::now());
        known.record(OLD, PullRequestState::Closed, Utc::now());
        assert_eq!(
            known.unmerged(&HashSet::from([MERGED, OLD].map(String::from))),
            [OLD]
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
    async fn saving_reports_only_real_changes_and_keeps_other_records() {
        let root = std::env::temp_dir().join(format!("loopdeck-prs-{}", uuid::Uuid::new_v4()));
        let one = |url: &str, state: &str, body: &str| {
            Found::from([listed(url, state, body, false).into_record(Utc::now())])
        };
        assert!(save(&root, one(MERGED, "OPEN", "")).await.unwrap());
        assert!(!save(&root, one(MERGED, "OPEN", "")).await.unwrap());
        let marker = "Selasar-Loop: app/one";
        assert!(save(&root, one(MERGED, "OPEN", marker)).await.unwrap());
        assert!(save(&root, one(OLD, "MERGED", "")).await.unwrap());
        let saved = load_async(&root).await;
        assert_eq!(saved.state(MERGED), Some(PullRequestState::Open));
        assert_eq!(saved.get(MERGED).unwrap().loops, ["app/one"]);
        assert_eq!(saved.state(OLD), Some(PullRequestState::Merged));
    }

    #[test]
    fn reads_states_saved_before_loop_markers_existed() {
        let saved = PullRequests::parse(Some(&format!(
            "{MERGED}:\n  state: merged\n  checked_at: 2026-01-01T00:00:00Z\n"
        )));
        assert_eq!(saved.state(MERGED), Some(PullRequestState::Merged));
    }
}
