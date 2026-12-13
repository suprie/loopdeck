use super::{is_managed_worktree, read_only_git_command, worktree_changes, worktree_inventory};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Default, Serialize)]
pub(crate) struct ProjectGitActivity {
    commits: Vec<RecentCommit>,
    worktrees: Vec<ActiveWorktree>,
}

#[derive(Debug, Serialize)]
struct RecentCommit {
    hash: String,
    committed_at: String,
    subject: String,
}

#[derive(Debug, Serialize)]
struct ActiveWorktree {
    path: String,
    branch: Option<String>,
    kind: WorktreeKind,
    changes: Option<DiffStats>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum WorktreeKind {
    Project,
    Loopdeck,
    External,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
struct DiffStats {
    files: usize,
    added: u64,
    deleted: u64,
}

pub(crate) fn project_git_activity(root: &Path) -> Result<ProjectGitActivity, String> {
    if !root
        .join(".git")
        .try_exists()
        .map_err(|error| format!("Could not read the project's Git directory: {error}"))?
    {
        return Ok(ProjectGitActivity::default());
    }
    let active: Vec<_> = worktree_inventory(root)?
        .into_iter()
        .filter(|entry| !entry.bare && !entry.prunable && entry.path.join(".git").exists())
        .collect();
    let detached_heads = active
        .iter()
        .filter(|entry| entry.detached)
        .filter_map(|entry| entry.head.as_deref());
    let commits = recent_commits(root, detached_heads)?;
    let mut worktrees: Vec<_> = active
        .into_iter()
        .map(|entry| {
            let path = entry
                .path
                .canonicalize()
                .unwrap_or_else(|_| entry.path.clone());
            let kind = if path == root {
                WorktreeKind::Project
            } else if is_managed_worktree(root, &path) {
                WorktreeKind::Loopdeck
            } else {
                WorktreeKind::External
            };
            ActiveWorktree {
                path: entry.path.to_string_lossy().into_owned(),
                branch: entry.branch.map(|branch| {
                    branch
                        .strip_prefix("refs/heads/")
                        .unwrap_or(&branch)
                        .to_owned()
                }),
                kind,
                changes: worktree_diff_stats(&entry.path, entry.head.as_deref()).ok(),
            }
        })
        .collect();
    worktrees.sort_by_key(|worktree| worktree.kind != WorktreeKind::Project);
    Ok(ProjectGitActivity { commits, worktrees })
}

fn recent_commits<'a>(
    root: &Path,
    detached_heads: impl Iterator<Item = &'a str>,
) -> Result<Vec<RecentCommit>, String> {
    let output = read_only_git_command(root)
        .ok_or("Git is unavailable")?
        .args([
            "log",
            "--branches",
            "--max-count=10",
            "--no-show-signature",
            "--no-patch",
            "--no-decorate",
            "--encoding=UTF-8",
            "-z",
            "--format=%H%x00%cI%x00%s",
        ])
        .args(detached_heads)
        .arg("--")
        .output()
        .map_err(|error| format!("Could not read recent Git commits: {error}"))?;
    if !output.status.success() {
        return Err("Could not read recent Git commits.".into());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut fields = text.split_terminator('\0');
    let mut commits = Vec::new();
    while let Some(hash) = fields.next() {
        let committed_at = fields.next().ok_or("Git omitted the commit date.")?;
        let subject = fields.next().ok_or("Git omitted the commit subject.")?;
        commits.push(RecentCommit {
            hash: hash.into(),
            committed_at: committed_at.into(),
            subject: subject.into(),
        });
    }
    Ok(commits)
}

fn worktree_diff_stats(path: &Path, head: Option<&str>) -> Result<DiffStats, String> {
    let files = worktree_changes(path)?.len();
    if files == 0 {
        return Ok(DiffStats::default());
    }
    let empty_tree;
    let base = match head {
        Some(commit) => commit,
        None => {
            // The empty tree ID depends on the repository's object format.
            let output = read_only_git_command(path)
                .ok_or("Git is unavailable")?
                .args(["hash-object", "-t", "tree", "--stdin"])
                .output()
                .map_err(|error| error.to_string())?;
            if !output.status.success() {
                return Err("Could not identify the empty Git tree.".into());
            }
            empty_tree = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            &empty_tree
        }
    };
    let output = read_only_git_command(path)
        .ok_or("Git is unavailable")?
        .args([
            "diff",
            "--numstat",
            "-z",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--find-renames",
            "--ignore-submodules=dirty",
            base,
            "--",
        ])
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err("Could not read Git diff statistics.".into());
    }
    parse_diff_stats(files, &output.stdout)
}

fn parse_diff_stats(files: usize, bytes: &[u8]) -> Result<DiffStats, String> {
    fn line_count(field: &[u8]) -> Option<u64> {
        if field == b"-" {
            return Some(0); // Binary changes count as files without line totals.
        }
        std::str::from_utf8(field).ok()?.parse().ok()
    }

    let mut stats = DiffStats {
        files,
        ..DiffStats::default()
    };
    let mut records = bytes
        .split(|&byte| byte == 0)
        .filter(|record| !record.is_empty());
    let invalid = "Git returned invalid diff statistics.";
    while let Some(record) = records.next() {
        let mut fields = record.splitn(3, |&byte| byte == b'\t');
        let added = fields.next().and_then(line_count).ok_or(invalid)?;
        let deleted = fields.next().and_then(line_count).ok_or(invalid)?;
        if fields.next().ok_or(invalid)?.is_empty() {
            // With -z Git emits separate old and new names after a rename's counts.
            records.next().ok_or(invalid)?;
            records.next().ok_or(invalid)?;
        }
        stats.added = stats.added.saturating_add(added);
        stats.deleted = stats.deleted.saturating_add(deleted);
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::checked;
    use std::fs;
    use std::path::PathBuf;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("git-activity-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path.canonicalize().unwrap())
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn git(path: &Path, args: &[&str]) {
        checked(path, args).unwrap();
    }

    fn init(path: &Path) {
        git(path, &["init", "-b", "main"]);
        git(path, &["config", "user.email", "test@loopdeck.dev"]);
        git(path, &["config", "user.name", "LoopDeck Test"]);
    }

    #[test]
    fn git_activity_lists_live_worktrees_and_their_diff_stats() {
        let fixture = Fixture::new();
        let root = fixture.0.join("repo");
        fs::create_dir(&root).unwrap();
        init(&root);
        fs::write(root.join("tracked.txt"), "one\ntwo\nthree\n").unwrap();
        git(&root, &["add", "tracked.txt"]);
        git(&root, &["commit", "--no-gpg-sign", "-m", "First commit"]);

        let managed = root.join(".loopdeck/runs/managed");
        let external = fixture.0.join("external checkout");
        let stale = fixture.0.join("stale");
        for (location, branch_args) in [
            (&managed, ["-b", "run/managed"]),
            (&external, ["--detach", "--"]),
            (&stale, ["-b", "stale"]),
        ] {
            git(
                &root,
                &[
                    "worktree",
                    "add",
                    branch_args[0],
                    branch_args[1],
                    location.to_str().unwrap(),
                ],
            );
        }
        fs::remove_dir_all(stale).unwrap();
        git(
            &external,
            &[
                "commit",
                "--no-gpg-sign",
                "--allow-empty",
                "-m",
                "Detached commit",
            ],
        );
        fs::write(managed.join("tracked.txt"), "one\nthree\nfour\n").unwrap();
        git(&managed, &["add", "tracked.txt"]);
        fs::write(managed.join("tracked.txt"), "one\nthree\nfour\nfive\n").unwrap();
        fs::write(managed.join("untracked.txt"), "untracked\n").unwrap();

        let summary = project_git_activity(&root).unwrap();
        assert_eq!(summary.commits.len(), 2);
        assert!(summary
            .commits
            .iter()
            .any(|commit| commit.subject == "Detached commit"));
        assert_eq!(summary.worktrees.len(), 3);
        assert_eq!(summary.worktrees[0].kind, WorktreeKind::Project);
        let managed = summary
            .worktrees
            .iter()
            .find(|tree| tree.kind == WorktreeKind::Loopdeck)
            .unwrap();
        assert_eq!(managed.branch.as_deref(), Some("run/managed"));
        assert_eq!(
            managed.changes,
            Some(DiffStats {
                files: 2,
                added: 2,
                deleted: 1
            })
        );
        let external = summary
            .worktrees
            .iter()
            .find(|tree| tree.kind == WorktreeKind::External)
            .unwrap();
        assert_eq!(external.branch, None);
        assert_eq!(external.changes, Some(DiffStats::default()));
    }

    #[test]
    fn git_activity_reports_unborn_stats_and_an_empty_non_git_project() {
        let Fixture(path) = &Fixture::new();
        let summary = project_git_activity(path).unwrap();
        assert!(summary.commits.is_empty());
        assert!(summary.worktrees.is_empty());
        init(path);
        fs::write(path.join("first.txt"), "first\n").unwrap();
        git(path, &["add", "first.txt"]);
        fs::write(path.join("first.txt"), "first\nsecond\n").unwrap();

        let summary = project_git_activity(path).unwrap();
        assert!(summary.commits.is_empty());
        assert_eq!(
            summary.worktrees[0].changes,
            Some(DiffStats {
                files: 1,
                added: 2,
                deleted: 0
            })
        );
    }
}
