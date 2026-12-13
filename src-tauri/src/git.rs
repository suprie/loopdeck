use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

mod activity;
pub(crate) use activity::{project_git_activity, ProjectGitActivity};

/// A linked worktree created for an unattended run.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Worktree {
    pub path: std::path::PathBuf,
    pub branch: String,
}

/// Whether optional local commit evidence can be proved from the current
/// repository without network access.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CommitReachability {
    Missing,
    Reachable,
    Unreachable,
}

/// Build a `git` command pinned to the vetted, resolved binary and aimed at
/// `repo_path` via `-C`. Returns `None` when the `git` binary can't be resolved
/// (see `binary::git`) — callers treat that as "no git info", matching the
/// prior behavior of a failed spawn.
///
/// Resolving here (instead of `Command::new("git")`) defeats the cwd-hijack
/// vector: a bare name would let a `.`/empty `$PATH` entry resolve against
/// `repo_path` (a scanned, untrusted directory), running a planted `git`
/// script. The resolved path is also pinned for the process lifetime.
fn git_command(repo_path: &Path) -> Option<Command> {
    let git = crate::binary::git().ok()?;
    let mut cmd = Command::new(git);
    cmd.args(["-C"]).arg(repo_path);
    Some(cmd)
}

fn read_only_git_command(repo_path: &Path) -> Option<Command> {
    let mut command = git_command(repo_path)?;
    command
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
        .env("GIT_NO_LAZY_FETCH", "1");
    Some(command)
}

pub(crate) fn checked(repo_path: &Path, args: &[&str]) -> Result<String, String> {
    let operation = args.first().ok_or("missing Git operation")?;
    let mut command = git_command(repo_path).ok_or_else(|| "Git is unavailable".to_string())?;
    command.env("GIT_TERMINAL_PROMPT", "0").args(args);
    let output = if matches!(*operation, "commit" | "push") {
        delivery_output(command)
    } else {
        command.output()
    }
    .map_err(|error| format!("git {operation}: {error}"))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail = crate::secret_scan::redact_secrets(&detail);
        let detail = detail.trim().chars().take(4000).collect::<String>();
        return Err(format!("git {operation}: {detail}"));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub(crate) fn delivery_output(command: Command) -> std::io::Result<std::process::Output> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut child = tokio::process::Command::from(command);
        child.kill_on_drop(true);
        tokio::time::timeout(std::time::Duration::from_secs(60), child.output())
            .await
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "delivery command timed out")
            })?
    })
}

/// Return the main checkout for a linked worktree root.
pub(crate) fn linked_main_checkout(repo_path: &Path) -> Option<PathBuf> {
    // Git also discovers repositories from their subdirectories. Only roots
    // with a Git indirection file can be linked worktrees.
    if !repo_path.join(".git").is_file() {
        return None;
    }
    let output = git_command(repo_path)?
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let paths = std::str::from_utf8(&output.stdout).ok()?;
    let mut paths = paths.lines();
    let git_dir = Path::new(paths.next()?).canonicalize().ok()?;
    let common_dir = Path::new(paths.next()?).canonicalize().ok()?;
    if common_dir.file_name()? != ".git" || git_dir.parent()? != common_dir.join("worktrees") {
        return None;
    }
    Some(common_dir.parent()?.to_path_buf())
}

/// Best-effort `git init` for a fresh project directory. Never fails the
/// caller: a missing git binary or failed spawn returns `false`, and a
/// project without git simply degrades (epics stay authorable; promote-with-
/// evidence and PR flows need a real repo).
pub fn git_init(repo_path: &Path) -> bool {
    let Some(mut cmd) = git_command(repo_path) else {
        return false;
    };
    cmd.arg("init")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Create a new branch-backed linked worktree from `repo_path`'s `HEAD`.
///
/// The caller chooses a path outside the main worktree and a run-scoped branch
/// name. Git refuses an already checked-out branch, which is the desired
/// protection against two runs sharing one mutable tree.
pub fn worktree_add(repo_path: &Path, path: &Path, branch: &str) -> Result<Worktree, String> {
    worktree_add_from(repo_path, path, branch, "HEAD")
}

/// Create a new branch-backed linked worktree based on an explicit start point
/// (`prd-verified-delivery-reconciliation` Phase 4 `clean-handoff`): new run
/// branches are cut from the repo's **default branch**, never from whatever
/// the main worktree happens to have checked out — a delivered or stray
/// checkout must not leak into the next run's base.
pub fn worktree_add_from(
    repo_path: &Path,
    path: &Path,
    branch: &str,
    base: &str,
) -> Result<Worktree, String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("worktree path {} has no parent", path.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("failed to create worktree parent {}: {e}", parent.display()))?;
    let mut command = git_command(repo_path)
        .ok_or_else(|| "git is unavailable; cannot create isolated run worktree".to_string())?;
    let output = command
        .args(["worktree", "add", "-b", branch])
        .arg(path)
        .arg(base)
        .output()
        .map_err(|e| format!("failed to spawn git worktree add: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "git worktree add failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    // Git canonicalizes linked-worktree paths in `worktree list` (notably
    // `/var` → `/private/var` on macOS). Persist that same canonical form so a
    // restarted unattended run can match its saved path to Git's inventory.
    let canonical_path = std::fs::canonicalize(path)
        .map_err(|e| format!("failed to canonicalize worktree {}: {e}", path.display()))?;
    Ok(Worktree {
        path: canonical_path,
        branch: branch.to_string(),
    })
}

/// Remove a linked worktree after a successful unattended draft-PR run.
///
/// Forced: a successful run leaves the worktree dirty with incidental
/// post-push writes (e.g. `.loopdeck/loops.md` loop-state updates), and git
/// refuses to remove a dirty worktree without `--force`. The branch was
/// already pushed for the draft PR, so the worktree holds no work worth
/// preserving; anything still on disk is a run artifact.
pub fn worktree_remove(repo_path: &Path, path: &Path) -> Result<(), String> {
    let mut command = git_command(repo_path)
        .ok_or_else(|| "git is unavailable; cannot prune isolated run worktree".to_string())?;
    let output = command
        .args(["worktree", "remove", "--force"])
        .arg(path)
        .output()
        .map_err(|e| format!("failed to spawn git worktree remove: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "git worktree remove failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}

pub fn worktree_list(repo_path: &Path) -> Result<Vec<std::path::PathBuf>, String> {
    Ok(worktree_inventory(repo_path)?
        .into_iter()
        .map(|entry| entry.path)
        .collect())
}

/// One linked worktree in Git's inventory, with the branch context the plain
/// path list drops (`prd-verified-delivery-reconciliation` Phase 2).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub path: std::path::PathBuf,
    /// `refs/heads/...` for a branch-backed worktree; `None` for detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default)]
    pub detached: bool,
    #[serde(default)]
    pub bare: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default)]
    pub prunable: bool,
}

pub(crate) fn is_managed_worktree(root: &Path, path: &Path) -> bool {
    path.starts_with(root.join(".loopdeck").join("runs"))
}

/// Full worktree inventory from `git worktree list --porcelain`.
pub fn worktree_inventory(repo_path: &Path) -> Result<Vec<WorktreeEntry>, String> {
    let list = |extra: &[&str]| {
        read_only_git_command(repo_path)
            .ok_or_else(|| "git is unavailable; cannot list worktrees".to_string())?
            .args(["worktree", "list", "--porcelain"])
            .args(extra)
            .output()
            .map_err(|e| format!("failed to spawn git worktree list: {e}"))
    };
    let output = list(&["-z"])?;
    let (output, delimiter) = if output.status.code() == Some(129) {
        // Older Git releases support porcelain output without -z.
        (list(&[])?, b'\n')
    } else {
        (output, 0)
    };
    if !output.status.success() {
        return Err(format!(
            "git worktree list failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let mut entries = Vec::new();
    let mut current: Option<WorktreeEntry> = None;
    for field in output.stdout.split(|&byte| byte == delimiter) {
        if let Some(path) = field.strip_prefix(b"worktree ") {
            if let Some(done) = current.take() {
                entries.push(done);
            }
            #[cfg(unix)]
            let path = {
                use std::os::unix::ffi::OsStrExt;
                PathBuf::from(std::ffi::OsStr::from_bytes(path))
            };
            #[cfg(not(unix))]
            let path = PathBuf::from(String::from_utf8_lossy(path).into_owned());
            current = Some(WorktreeEntry {
                path,
                branch: None,
                detached: false,
                bare: false,
                head: None,
                prunable: false,
            });
        } else if let Some(entry) = current.as_mut() {
            if let Some(branch) = field.strip_prefix(b"branch ") {
                entry.branch = Some(String::from_utf8_lossy(branch).into_owned());
            } else if let Some(head) = field.strip_prefix(b"HEAD ") {
                if matches!(head.len(), 40 | 64)
                    && head.iter().all(u8::is_ascii_hexdigit)
                    && head.iter().any(|&byte| byte != b'0')
                {
                    entry.head = Some(String::from_utf8_lossy(head).into_owned());
                }
            } else if field == b"detached" {
                entry.detached = true;
            } else if field == b"bare" {
                entry.bare = true;
            } else if field == b"prunable" || field.starts_with(b"prunable ") {
                entry.prunable = true;
            }
        }
    }
    if let Some(done) = current {
        entries.push(done);
    }
    Ok(entries)
}

/// Check out an **existing** branch into a linked worktree — the resume path
/// for a run whose worktree vanished while its branch survived (`git worktree
/// prune` or manual deletion). Mirrors [`worktree_add`]'s canonicalization.
pub fn worktree_add_existing(
    repo_path: &Path,
    path: &Path,
    branch: &str,
) -> Result<Worktree, String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("worktree path {} has no parent", path.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("failed to create worktree parent {}: {e}", parent.display()))?;
    let mut command = git_command(repo_path)
        .ok_or_else(|| "git is unavailable; cannot restore isolated run worktree".to_string())?;
    let output = command
        .args(["worktree", "add"])
        .arg(path)
        .arg(branch)
        .output()
        .map_err(|e| format!("failed to spawn git worktree add: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "git worktree add failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let canonical_path = std::fs::canonicalize(path)
        .map_err(|e| format!("failed to canonicalize worktree {}: {e}", path.display()))?;
    Ok(Worktree {
        path: canonical_path,
        branch: branch.to_string(),
    })
}

/// Whether a local branch exists.
pub fn branch_exists(repo_path: &Path, branch: &str) -> bool {
    let Some(mut command) = git_command(repo_path) else {
        return false;
    };
    command
        .args(["show-ref", "--verify", "--quiet"])
        .arg(format!("refs/heads/{branch}"))
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// The branch currently checked out in `repo_path`, if any.
pub fn current_branch(repo_path: &Path) -> Option<String> {
    let mut command = git_command(repo_path)?;
    let output = command
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (branch != "HEAD").then_some(branch)
}

/// The repo's default branch, if one of the conventional names exists.
/// `clean-handoff` cuts every new run branch from here so deliveries never
/// stack on each other; `None` falls the caller back to `HEAD`.
pub fn default_branch(repo_path: &Path) -> Option<String> {
    ["main", "master"]
        .into_iter()
        .find(|name| branch_exists(repo_path, name))
        .map(str::to_string)
}

/// Whether HEAD's commit is present on any remote-tracking ref — the cheap
/// local proof that the branch was pushed (`retry-recovery` stage detection;
/// no network, mirrors what `git status` shows as ahead/behind).
pub fn head_on_remote(repo_path: &Path) -> bool {
    let Some(mut command) = git_command(repo_path) else {
        return false;
    };
    match command
        .args(["branch", "-r", "--contains", "HEAD"])
        .output()
    {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout)
            .lines()
            .any(|line| !line.trim().is_empty()),
        _ => false,
    }
}

pub(crate) fn push_verified_commit(
    repo_path: &Path,
    branch: &str,
    commit: &str,
) -> Result<(), String> {
    let refspec = format!("{commit}:refs/heads/{branch}");
    checked(repo_path, &["push", "origin", &refspec]).map(|_| ())
}

/// The commit currently checked out in `repo_path`, if any.
pub fn head_commit(repo_path: &Path) -> Option<String> {
    let mut command = git_command(repo_path)?;
    let output = command.args(["rev-parse", "HEAD"]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Whether `commit` resolves and is reachable from `branch`'s tip — the
/// delivery-flavored sibling of [`commit_reachability`] (which anchors on the
/// *current* HEAD; reconciliation must anchor on the recorded branch).
pub fn commit_on_branch(repo_path: &Path, branch: &str, commit: &str) -> bool {
    let commit = commit.trim();
    if commit.is_empty() || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }
    let Some(mut resolve) = git_command(repo_path) else {
        return false;
    };
    let revision = format!("{commit}^{{commit}}");
    let Ok(resolved) = resolve
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(&revision)
        .output()
    else {
        return false;
    };
    if !resolved.status.success() {
        return false;
    }
    let canonical = String::from_utf8_lossy(&resolved.stdout).trim().to_string();
    let Some(mut ancestor) = git_command(repo_path) else {
        return false;
    };
    ancestor
        .args(["merge-base", "--is-ancestor"])
        .arg(&canonical)
        .arg(format!("refs/heads/{branch}"))
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PhaseDraft {
    pub url: String,
    pub body: String,
    is_draft: bool,
    #[serde(default)]
    state: String,
    is_cross_repository: bool,
    head_ref_name: String,
    pub(crate) head_ref_oid: String,
}

fn matching_pull_request(
    output: &[u8],
    branch: &str,
    commit: &str,
    draft_only: bool,
) -> Option<PhaseDraft> {
    let drafts: Vec<PhaseDraft> = serde_json::from_slice(output).ok()?;
    let mut matches = drafts.into_iter().filter(|draft| {
        let state_matches = if draft_only {
            draft.is_draft
        } else {
            matches!(draft.state.as_str(), "OPEN" | "MERGED")
        };
        state_matches
            && !draft.is_cross_repository
            && draft.head_ref_name == branch
            && draft.head_ref_oid == commit
            && draft.url.starts_with("https://github.com/")
            && draft.url.contains("/pull/")
    });
    let draft = matches.next()?;
    matches.next().is_none().then_some(draft)
}

pub(crate) fn find_delivery_draft(
    worktree: &Path,
    branch: &str,
    commit: &str,
) -> Result<Option<PhaseDraft>, String> {
    let gh = crate::binary::resolve_command("gh").map_err(|error| error.to_string())?;
    let mut command = Command::new(gh);
    command
        .args([
            "pr",
            "list",
            "--head",
            branch,
            "--state",
            "open",
            "--json",
            "url,body,isDraft,isCrossRepository,headRefName,headRefOid",
            "--limit",
            "2",
        ])
        .env_remove("GH_REPO")
        .env("GH_PROMPT_DISABLED", "1")
        .current_dir(worktree);
    let output = delivery_output(command)
        .map_err(|error| format!("could not inspect existing pull requests: {error}"))?;
    if !output.status.success() {
        return Err("could not inspect existing pull requests with gh".into());
    }
    let drafts: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("could not read existing pull requests: {error}"))?;
    if drafts.is_empty() {
        return Ok(None);
    }
    matching_pull_request(&output.stdout, branch, commit, true)
        .map(Some)
        .ok_or_else(|| {
            "an existing pull request does not match the verified draft branch and commit".into()
        })
}

pub(crate) fn verified_pull_request(
    worktree: &Path,
    branch: &str,
    commit: &str,
    draft_url: Option<&str>,
) -> Result<String, String> {
    let gh = crate::binary::resolve_command("gh").map_err(|error| error.to_string())?;
    let mut command = Command::new(gh);
    command.args(["pr", "view"]);
    if let Some(url) = draft_url {
        command.arg(url);
    }
    command
        .args([
            "--json",
            "url,state,isDraft,isCrossRepository,headRefName,headRefOid",
        ])
        .env_remove("GH_REPO")
        .env("GH_PROMPT_DISABLED", "1")
        .current_dir(worktree);
    let output = delivery_output(command)
        .map_err(|error| format!("cannot inspect the pull request: {error}"))?;
    if !output.status.success() {
        return Err("no confirmed pull request found for this checkout".into());
    }
    let pr: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("cannot read pull request evidence: {error}"))?;
    if pr["headRefName"].as_str() == Some(branch)
        && pr["headRefOid"].as_str() == Some(commit)
        && matches!(pr["state"].as_str(), Some("OPEN" | "MERGED"))
        && pr["isCrossRepository"].as_bool() == Some(false)
        && draft_url.is_none_or(|url| {
            pr["isDraft"].as_bool() == Some(true) && pr["url"].as_str() == Some(url)
        })
    {
        if let Some(url) = pr["url"]
            .as_str()
            .filter(|url| url.starts_with("https://") && url.contains("/pull/"))
        {
            return Ok(url.into());
        }
    }
    Err("the pull request does not match the current branch and commit".into())
}

/// Inspect an already-published draft. The caller bounds the lookup; dropping
/// this future kills the CLI even if GitHub or credential lookup stalls.
pub(crate) async fn lookup_phase_draft(worktree: &Path, branch: &str) -> Option<PhaseDraft> {
    lookup_phase_pull_request(worktree, branch, true).await
}

pub(crate) async fn lookup_phase_pull_request(
    worktree: &Path,
    branch: &str,
    draft_only: bool,
) -> Option<PhaseDraft> {
    if current_branch(worktree).as_deref() != Some(branch) {
        return None;
    }
    let commit = head_commit(worktree)?;
    let gh = crate::binary::resolve_command("gh").ok()?;
    let output = tokio::process::Command::new(gh)
        .args([
            "pr",
            "list",
            "--head",
            branch,
            "--state",
            if draft_only { "open" } else { "all" },
            "--json",
            "url,body,isDraft,isCrossRepository,headRefName,headRefOid,state",
            "--limit",
            if draft_only { "2" } else { "20" },
        ])
        .env_remove("GH_REPO")
        .env("GH_PROMPT_DISABLED", "1")
        .current_dir(worktree)
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    matching_pull_request(&output.stdout, branch, &commit, draft_only)
}

/// Classify recorded commit evidence. A commit is reachable only when it
/// resolves to a commit object and is an ancestor of the current `HEAD`.
pub fn commit_reachability(repo_path: &Path, commit: Option<&str>) -> CommitReachability {
    let Some(commit) = commit.map(str::trim).filter(|value| !value.is_empty()) else {
        return CommitReachability::Missing;
    };
    if !commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return CommitReachability::Unreachable;
    }

    let Some(mut resolve) = git_command(repo_path) else {
        return CommitReachability::Unreachable;
    };
    let revision = format!("{commit}^{{commit}}");
    let Ok(resolved) = resolve
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(&revision)
        .output()
    else {
        return CommitReachability::Unreachable;
    };
    if !resolved.status.success() {
        return CommitReachability::Unreachable;
    }

    let canonical = String::from_utf8_lossy(&resolved.stdout).trim().to_string();
    let Some(mut ancestor) = git_command(repo_path) else {
        return CommitReachability::Unreachable;
    };
    match ancestor
        .args(["merge-base", "--is-ancestor"])
        .arg(&canonical)
        .arg("HEAD")
        .status()
    {
        Ok(status) if status.success() => CommitReachability::Reachable,
        _ => CommitReachability::Unreachable,
    }
}

/// Resolve user-supplied evidence to the canonical commit SHA, rejecting
/// missing or unreachable objects before they enter execution state.
pub fn verified_commit(repo_path: &Path, commit: &str) -> Result<String, String> {
    if commit_reachability(repo_path, Some(commit)) != CommitReachability::Reachable {
        return Err(format!(
            "commit evidence \"{}\" is missing or not reachable from HEAD",
            commit.trim()
        ));
    }
    let mut resolve = git_command(repo_path)
        .ok_or_else(|| "git is unavailable; commit evidence cannot be verified".to_string())?;
    let revision = format!("{}^{{commit}}", commit.trim());
    let output = resolve
        .args(["rev-parse", "--verify"])
        .arg(&revision)
        .output()
        .map_err(|e| format!("failed to verify commit evidence: {e}"))?;
    if !output.status.success() {
        return Err(format!("commit evidence \"{}\" is invalid", commit.trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Git and filesystem freshness info for a project directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitInfo {
    /// ISO 8601 timestamp of the last git commit, or None if no commits / no git.
    pub last_commit_date: Option<String>,
    pub last_commit_message: Option<String>,
    /// Whether the working tree has uncommitted changes.
    pub is_dirty: bool,
    /// ISO 8601 timestamp of the most recently modified tracked file.
    /// Fallback: newest filesystem modification time (skipping ignorable dirs).
    pub last_modified: Option<String>,
    /// Uncommitted change summary: number of changed files, lines added, lines
    /// deleted. All zero when the working tree is clean or there's no git.
    #[serde(default)]
    pub uncommitted: UncommittedStats,
}

/// Aggregate diff stats for an uncommitted working tree.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UncommittedStats {
    /// Number of files with uncommitted changes (staged + unstaged + untracked).
    pub files: u32,
    /// Total inserted lines across the unstaged diff. Untracked files report 0.
    pub added: u32,
    /// Total deleted lines across the unstaged diff.
    pub deleted: u32,
}

pub fn check_git_info(path: &Path) -> GitInfo {
    let has_git = path.join(".git").exists();

    let (last_commit_date, last_commit_message, is_dirty, uncommitted) = if has_git {
        let last_commit_date = last_commit_date(path);
        let dirty = has_uncommitted_changes(path);
        let last_commit_message = last_commit_message(path);
        let uncommitted = if dirty {
            uncommitted_stats(path)
        } else {
            UncommittedStats::default()
        };
        (last_commit_date, last_commit_message, dirty, uncommitted)
    } else {
        (None, None, false, UncommittedStats::default())
    };

    let last_modified = last_modified_time(path);
    GitInfo {
        last_commit_date,
        last_commit_message,
        is_dirty,
        last_modified,
        uncommitted,
    }
}
/// Get the commit message from last git commit.
fn last_commit_message(repo_path: &Path) -> Option<String> {
    let mut cmd = git_command(repo_path)?;
    let output = cmd.args(["log", "-1", "--format=%s"]).output().ok()?;

    if !output.status.success() {
        return None;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let date = stdout.trim().to_string();

    if date.is_empty() {
        None
    } else {
        Some(date)
    }
}

/// Get the ISO 8601 date of the last git commit.
fn last_commit_date(repo_path: &Path) -> Option<String> {
    let mut cmd = git_command(repo_path)?;
    let output = cmd.args(["log", "-1", "--format=%cI"]).output().ok()?;

    if !output.status.success() {
        return None;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let date = stdout.trim().to_string();

    if date.is_empty() {
        None
    } else {
        Some(date)
    }
}

#[derive(Serialize)]
pub(crate) struct WorktreeChange {
    status: String,
    path: String,
    original_path: Option<String>,
}

pub(crate) fn worktree_changes(path: &Path) -> Result<Vec<WorktreeChange>, String> {
    let mut command = read_only_git_command(path).ok_or("Git is unavailable")?;
    let output = command
        .args([
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ])
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err("Git could not read changes in the worktree.".into());
    }
    parse_worktree_changes(&output.stdout)
}

fn parse_worktree_changes(bytes: &[u8]) -> Result<Vec<WorktreeChange>, String> {
    let mut entries = bytes
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty());
    let mut changes = Vec::new();
    while let Some(entry) = entries.next() {
        if entry.len() < 4 || entry[2] != b' ' {
            return Err("Git returned an invalid worktree status.".into());
        }
        let status = &entry[..2];
        let original_path = if status.iter().any(|code| matches!(code, b'R' | b'C')) {
            let original = entries
                .next()
                .ok_or("Git omitted the original file path.")?;
            Some(String::from_utf8_lossy(original).into_owned())
        } else {
            None
        };
        changes.push(WorktreeChange {
            status: String::from_utf8_lossy(status).into_owned(),
            path: String::from_utf8_lossy(&entry[3..]).into_owned(),
            original_path,
        });
    }
    Ok(changes)
}

#[derive(Serialize)]
pub(crate) struct WorktreeDiff {
    staged: String,
    unstaged: String,
    truncated: bool,
}

pub(crate) fn worktree_diff(path: &Path) -> Result<WorktreeDiff, String> {
    use std::io::{self, Read};
    use std::process::Stdio;

    const MAX_PATCH_BYTES: usize = 64 * 1024;
    let read_patch = |extra: &[&str]| -> Result<(String, bool), String> {
        let mut command = git_command(path).ok_or("Git is unavailable")?;
        let mut child = command
            .args([
                "--no-optional-locks",
                "-c",
                "core.fsmonitor=false",
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--ignore-submodules=all",
            ])
            .args(extra)
            .arg("--")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| error.to_string())?;
        let mut bytes = Vec::new();
        let mut stdout = child
            .stdout
            .take()
            .ok_or("Git's diff output is unavailable")?;
        let read = (&mut stdout)
            .take(MAX_PATCH_BYTES as u64 + 1)
            .read_to_end(&mut bytes);
        let truncated = bytes.len() > MAX_PATCH_BYTES;
        if truncated || read.is_err() {
            let _ = child.kill();
        }
        drop(stdout);
        let status = child.wait().map_err(|error: io::Error| error.to_string())?;
        read.map_err(|error| error.to_string())?;
        if !truncated && !status.success() {
            return Err("Git could not read the worktree diff.".into());
        }
        bytes.truncate(MAX_PATCH_BYTES);
        Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
    };
    let (staged, staged_truncated) = read_patch(&["--cached"])?;
    let (unstaged, unstaged_truncated) = read_patch(&[])?;
    Ok(WorktreeDiff {
        staged,
        unstaged,
        truncated: staged_truncated || unstaged_truncated,
    })
}

fn has_uncommitted_changes(repo_path: &Path) -> bool {
    let Some(mut cmd) = git_command(repo_path) else {
        return false;
    };
    let output = cmd.args(["status", "--porcelain"]).output();

    match output {
        Ok(out) => !out.stdout.is_empty(),
        Err(_) => false,
    }
}

/// True when a linked worktree contains no staged, unstaged, or untracked
/// changes. Cleanup callers use this as a deliberately conservative gate:
/// inability to inspect the tree is treated as dirty and therefore retained.
pub fn worktree_is_pristine(repo_path: &Path) -> bool {
    let Some(mut cmd) = git_command(repo_path) else {
        return false;
    };
    match cmd.args(["status", "--porcelain"]).output() {
        Ok(output) if output.status.success() => output.stdout.is_empty(),
        _ => false,
    }
}

/// Aggregate uncommitted change stats for a dirty working tree.
///
/// `files` counts every entry in `git status --porcelain` (staged + unstaged +
/// untracked). `added`/`deleted` are parsed from `git diff --shortstat` on the
/// unstaged diff (the "what you'd commit if you staged everything" view);
/// untracked files don't contribute line counts because git doesn't diff them.
fn uncommitted_stats(repo_path: &Path) -> UncommittedStats {
    let files = count_changed_files(repo_path);
    let (added, deleted) = diff_shortstat(repo_path);
    UncommittedStats {
        files,
        added,
        deleted,
    }
}

/// Count entries in `git status --porcelain` (one per changed file).
fn count_changed_files(repo_path: &Path) -> u32 {
    let Some(mut cmd) = git_command(repo_path) else {
        return 0;
    };
    let output = cmd.args(["status", "--porcelain"]).output();
    match output {
        Ok(out) => String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.is_empty())
            .count() as u32,
        Err(_) => 0,
    }
}

/// Parse `git diff --shortstat` into `(added, deleted)` line counts.
/// Output looks like ` 5 files changed, 120 insertions(+), 30 deletions(-)\n`
/// (any segment may be absent when its count is zero).
fn diff_shortstat(repo_path: &Path) -> (u32, u32) {
    let Some(mut cmd) = git_command(repo_path) else {
        return (0, 0);
    };
    let output = cmd.args(["diff", "--shortstat"]).output();
    let Ok(out) = output else {
        return (0, 0);
    };
    let line = String::from_utf8_lossy(&out.stdout);
    parse_shortstat(&line)
}

/// Parse a single `git diff --shortstat` line into `(added, deleted)`.
fn parse_shortstat(line: &str) -> (u32, u32) {
    let mut added = 0u32;
    let mut deleted = 0u32;
    for token in line.split(',') {
        let token = token.trim();
        if let Some(num) = parse_count_after(token, "insertion") {
            added = num;
        } else if let Some(num) = parse_count_after(token, "deletion") {
            deleted = num;
        }
    }
    (added, deleted)
}

/// If `token` matches `"<n> <key>[s] [(+)|(-)]"` (e.g. `"42 insertions(+)"`),
/// return the leading integer. Otherwise None.
fn parse_count_after(token: &str, key: &str) -> Option<u32> {
    let cleaned = token.trim();
    // Drop the trailing `(+)/(-)` marker.
    let rest = cleaned
        .strip_suffix("(+)")
        .or_else(|| cleaned.strip_suffix("(-)"))?;
    // `rest` now looks like " 42 insertions" — strip the trailing keyword
    // (singular or plural) and parse the leading number.
    let rest = rest.trim_end();
    let without_key = rest
        .strip_suffix(&format!("{key}s"))
        .or_else(|| rest.strip_suffix(key))?;
    without_key.trim().parse::<u32>().ok()
}

/// Get the ISO 8601 timestamp of the most recently modified file in the directory.
/// Skips `.git`, `node_modules`, `target`, and other large build directories.
fn last_modified_time(path: &Path) -> Option<String> {
    let mut newest: Option<std::time::SystemTime> = None;

    let is_ignored = |name: &str| -> bool {
        matches!(
            name,
            ".git"
                | "node_modules"
                | "target"
                | "__pycache__"
                | ".venv"
                | "venv"
                | "dist"
                | "build"
                | ".DS_Store"
        )
    };

    let walker = walkdir::WalkDir::new(path)
        .max_depth(8)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| !is_ignored(e.file_name().to_str().unwrap_or("")));

    for entry in walker {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };

        if !entry.file_type().is_file() {
            continue;
        }

        let metadata = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let modified = match metadata.modified() {
            Ok(t) => t,
            Err(_) => continue,
        };

        match newest {
            None => newest = Some(modified),
            Some(ref current) if modified > *current => newest = Some(modified),
            _ => {}
        }
    }

    newest.and_then(|t| {
        t.duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| chrono::DateTime::from_timestamp(d.as_secs() as i64, 0))
            .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
    })
}

#[cfg(test)]
mod tests {
    fn matching_phase_draft(output: &[u8], branch: &str, commit: &str) -> Option<PhaseDraft> {
        matching_pull_request(output, branch, commit, true)
    }

    #[test]
    fn watchdog_lookup_requires_a_unique_draft_for_the_exact_branch_and_commit() {
        let draft = serde_json::json!({
            "url": "https://github.com/o/r/pull/17",
            "body": "verification",
            "isDraft": true,
            "isCrossRepository": false,
            "state": "OPEN",
            "headRefName": "run/phase",
            "headRefOid": "abc123",
        });
        let encoded = |drafts: Vec<serde_json::Value>| serde_json::to_vec(&drafts).unwrap();
        let one = encoded(vec![draft.clone()]);
        assert!(matching_phase_draft(&one, "run/phase", "abc123").is_some());
        assert!(matching_phase_draft(&one, "run/sibling", "abc123").is_none());
        assert!(matching_phase_draft(&one, "run/phase", "stale").is_none());
        assert!(matching_phase_draft(
            &encoded(vec![draft.clone(), draft.clone()]),
            "run/phase",
            "abc123"
        )
        .is_none());

        let mut ready = draft.clone();
        ready["isDraft"] = false.into();
        assert!(matching_phase_draft(&encoded(vec![ready]), "run/phase", "abc123").is_none());

        let mut merged = draft.clone();
        merged["isDraft"] = false.into();
        merged["state"] = "MERGED".into();
        assert!(matching_pull_request(
            &encoded(vec![merged.clone()]),
            "run/phase",
            "abc123",
            false
        )
        .is_some());
        merged["state"] = "CLOSED".into();
        assert!(
            matching_pull_request(&encoded(vec![merged]), "run/phase", "abc123", false).is_none()
        );

        let mut fork = draft;
        fork["isCrossRepository"] = true.into();
        assert!(matching_phase_draft(&encoded(vec![fork]), "run/phase", "abc123").is_none());
    }

    use super::*;
    use std::fs;
    use std::io::Write;

    fn create_temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("loopdeck-git-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_no_git_directory() {
        let dir = create_temp_dir();
        fs::write(dir.join("README.md"), "# Test").unwrap();

        let info = check_git_info(&dir);
        assert!(info.last_commit_date.is_none());
        assert!(!info.is_dirty);
        // Should have a last_modified from the file we just wrote
        assert!(info.last_modified.is_some());

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_git_repo_with_commits() {
        let dir = create_temp_dir();

        // Init git repo and make a commit
        let _ = Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .arg("init")
            .output()
            .unwrap();

        // Configure git user for test
        let _ = Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(["config", "user.email", "test@loopdeck.dev"])
            .output();
        let _ = Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(["config", "user.name", "LoopDeck Test"])
            .output();

        let mut file = fs::File::create(dir.join("hello.txt")).unwrap();
        file.write_all(b"hello world").unwrap();

        let _ = Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(["add", "."])
            .output()
            .unwrap();
        let _ = Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(["commit", "-m", "initial commit"])
            .output()
            .unwrap();

        let info = check_git_info(&dir);
        assert!(info.last_commit_date.is_some());
        assert!(!info.is_dirty); // clean working tree

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn worktree_lifecycle_add_list_remove() {
        let dir = create_temp_dir();
        let linked = dir.with_extension("linked-worktree");
        Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .arg("init")
            .output()
            .unwrap();
        Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(["config", "user.email", "test@loopdeck.dev"])
            .output()
            .unwrap();
        Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(["config", "user.name", "LoopDeck Test"])
            .output()
            .unwrap();
        fs::write(dir.join("README.md"), "# test\n").unwrap();
        Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(["add", "."])
            .output()
            .unwrap();
        Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(["commit", "-m", "initial"])
            .output()
            .unwrap();

        let added = worktree_add(&dir, &linked, "run/worktree-test").unwrap();
        assert_eq!(added.path, fs::canonicalize(&linked).unwrap());
        assert!(worktree_list(&dir).unwrap().contains(&added.path));
        worktree_remove(&dir, &added.path).unwrap();
        assert!(!linked.exists());

        fs::remove_dir_all(&dir).unwrap();
    }

    /// Regression: a successful run leaves the worktree dirty (e.g. a
    /// post-push `.loopdeck/loops.md` update), and plain `git worktree
    /// remove` refuses dirty worktrees. Removal must be forced.
    #[test]
    fn worktree_remove_dirty_worktree() {
        let dir = create_temp_dir();
        let linked = dir.with_extension("dirty-linked-worktree");
        Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .arg("init")
            .output()
            .unwrap();
        Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(["config", "user.email", "test@loopdeck.dev"])
            .output()
            .unwrap();
        Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(["config", "user.name", "LoopDeck Test"])
            .output()
            .unwrap();
        fs::write(dir.join("README.md"), "# test\n").unwrap();
        Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(["add", "."])
            .output()
            .unwrap();
        Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(["commit", "-m", "initial"])
            .output()
            .unwrap();

        let added = worktree_add(&dir, &linked, "run/dirty-worktree-test").unwrap();
        // Dirty it the way a run does: untracked post-push write.
        fs::write(linked.join("uncommitted.txt"), "dirty").unwrap();

        worktree_remove(&dir, &added.path).expect("forced removal must succeed on dirty worktree");
        assert!(!linked.exists());

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_git_repo_with_uncommitted_changes() {
        let dir = create_temp_dir();

        let _ = Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .arg("init")
            .output()
            .unwrap();

        let _ = Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(["config", "user.email", "test@loopdeck.dev"])
            .output();
        let _ = Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(["config", "user.name", "LoopDeck Test"])
            .output();

        let mut file = fs::File::create(dir.join("committed.txt")).unwrap();
        file.write_all(b"committed").unwrap();

        let _ = Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(["add", "."])
            .output()
            .unwrap();
        let _ = Command::new("git")
            .args(["-C"])
            .arg(&dir)
            .args(["commit", "-m", "first"])
            .output()
            .unwrap();

        // Make an uncommitted change
        let mut file = fs::File::create(dir.join("uncommitted.txt")).unwrap();
        file.write_all(b"dirty").unwrap();

        let info = check_git_info(&dir);
        assert!(info.last_commit_date.is_some());
        assert!(info.is_dirty); // has untracked/uncommitted file

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_empty_directory_last_modified_none() {
        let dir = create_temp_dir();
        let info = check_git_info(&dir);
        // No files at all
        assert!(info.last_modified.is_none());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_parse_shortstat_insertions_only() {
        assert_eq!(
            parse_shortstat(" 1 file changed, 42 insertions(+)"),
            (42, 0)
        );
    }

    #[test]
    fn test_parse_shortstat_both() {
        assert_eq!(
            parse_shortstat(" 3 files changed, 120 insertions(+), 17 deletions(-)"),
            (120, 17)
        );
    }

    #[test]
    fn test_parse_shortstat_single_insertion() {
        // git uses the singular form when count == 1
        assert_eq!(parse_shortstat(" 1 file changed, 1 insertion(+)"), (1, 0));
    }

    #[test]
    fn test_parse_shortstat_empty() {
        // clean tree → git prints an empty shortstat line
        assert_eq!(parse_shortstat(""), (0, 0));
    }

    #[test]
    fn test_uncommitted_stats_clean_tree() {
        let dir = create_temp_dir();
        init_repo(&dir);

        fs::write(dir.join("a.txt"), "a").unwrap();
        commit(&dir, "init");

        let stats = uncommitted_stats(&dir);
        assert_eq!(
            stats,
            UncommittedStats {
                files: 0,
                added: 0,
                deleted: 0
            }
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_uncommitted_stats_dirty_tree() {
        let dir = create_temp_dir();
        init_repo(&dir);

        fs::write(dir.join("a.txt"), "a\nb\nc\n").unwrap();
        commit(&dir, "init");

        // Edit tracked file (1 file, +1/-1 region) + add untracked (counts in files only)
        fs::write(dir.join("a.txt"), "a\nb\nCHANGED\n").unwrap();
        fs::write(dir.join("new.txt"), "fresh").unwrap();

        let stats = uncommitted_stats(&dir);
        assert_eq!(stats.files, 2, "tracked edit + untracked file");
        assert!(stats.added >= 1, "should report added lines");
        assert!(stats.deleted >= 1, "should report deleted lines");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_check_git_info_carries_uncommitted() {
        let dir = create_temp_dir();
        init_repo(&dir);
        fs::write(dir.join("a.txt"), "a").unwrap();
        commit(&dir, "init");

        // Clean → zero stats
        let info = check_git_info(&dir);
        assert_eq!(info.uncommitted, UncommittedStats::default());

        // Dirty → non-zero files
        fs::write(dir.join("b.txt"), "b").unwrap();
        let info = check_git_info(&dir);
        assert_eq!(info.uncommitted.files, 1);

        fs::remove_dir_all(&dir).unwrap();
    }

    fn init_repo(dir: &Path) {
        let _ = Command::new("git")
            .args(["-C"])
            .arg(dir)
            .arg("init")
            .output()
            .unwrap();
        let _ = Command::new("git")
            .args(["-C"])
            .arg(dir)
            .args(["config", "user.email", "test@loopdeck.dev"])
            .output();
        let _ = Command::new("git")
            .args(["-C"])
            .arg(dir)
            .args(["config", "user.name", "LoopDeck Test"])
            .output();
    }

    fn commit(dir: &Path, msg: &str) {
        let _ = Command::new("git")
            .args(["-C"])
            .arg(dir)
            .args(["add", "."])
            .output()
            .unwrap();
        let _ = Command::new("git")
            .args(["-C"])
            .arg(dir)
            .args(["commit", "-m", msg])
            .output()
            .unwrap();
    }
}
