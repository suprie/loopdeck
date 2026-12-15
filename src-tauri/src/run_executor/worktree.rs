use crate::error::AppError;
use crate::runplan::RunPlan;
use crate::{git, scheduler};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tracing::{info, warn};

const MANAGED_RUNS_RULE: &str = ".loopdeck/runs/";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BootstrapStop {
    Completed,
    Cancelled,
    TimedOut,
}
pub(crate) fn ensure_phase_worktree(
    root: &Path,
    plan: &RunPlan,
    index: usize,
) -> Result<(PathBuf, String, bool), AppError> {
    let phase = &plan.phases[index];
    let legacy_path = plan.environment.worktree_path.as_ref().filter(|_| {
        phase.worktree_path.is_none()
            && (phase.recovery_requested || phase.resume_session_id.is_some())
    });
    let (path, branch) = if let Some(path) = legacy_path {
        let branch = plan.environment.worktree_branch.clone().ok_or_else(|| {
            AppError::RunPlan("legacy recovery worktree branch was not recorded".into())
        })?;
        (path.clone(), branch)
    } else {
        let branch = phase
            .worktree_branch
            .clone()
            .unwrap_or_else(|| scheduler::phase_branch_name(&plan.id, &phase.execution_id, index));
        let path = phase
            .worktree_path
            .clone()
            .unwrap_or_else(|| scheduler::phase_worktree_path(root, &branch));
        (path, branch)
    };

    if phase.quick_task_prompt.is_some() {
        exclude_managed_runs_dir(root)?;
    }
    let known = git::worktree_list(root).map_err(AppError::RunPlan)?;
    if known.iter().any(|candidate| candidate == &path) && path.is_dir() {
        if git::current_branch(&path).as_ref() != Some(&branch) {
            return Err(AppError::Conflict(format!(
                "saved worktree {} is no longer on branch {branch}",
                path.display()
            )));
        }
        return Ok((path, branch, false));
    }
    let branch_survives = git::branch_exists(root, &branch);
    if (phase.recovery_requested || phase.resume_session_id.is_some())
        && (phase.attempt > 0 || phase.worktree_path.is_some() || legacy_path.is_some())
    {
        let detail = if branch_survives {
            format!("branch {branch} still has its commits, but the missing worktree may contain uncommitted changes")
        } else {
            format!("branch {branch} is also missing")
        };
        return Err(AppError::Conflict(format!(
            "cannot continue from {}: {detail}. Restore the prior worktree or start a new run explicitly.",
            path.display()
        )));
    }
    if branch_survives {
        let worktree =
            git::worktree_add_existing(root, &path, &branch).map_err(AppError::RunPlan)?;
        info!(
            "recreated phase worktree {} from surviving branch {branch}",
            worktree.path.display()
        );
        return Ok((worktree.path, worktree.branch, true));
    }
    if legacy_path.is_some() {
        return Err(AppError::RunPlan(format!(
            "legacy recovery worktree and branch {branch} are both missing"
        )));
    }

    if phase.quick_task_prompt.is_none() {
        ignore_managed_runs_dir(root);
    }
    std::fs::create_dir_all(path.parent().expect("worktree path has a parent"))?;
    let base = git::default_branch(root).unwrap_or_else(|| "HEAD".to_string());
    let worktree =
        git::worktree_add_from(root, &path, &branch, &base).map_err(AppError::RunPlan)?;
    Ok((worktree.path, worktree.branch, true))
}
pub(super) fn ignore_managed_runs_dir(root: &Path) {
    let gitignore = root.join(".gitignore");
    let existing = std::fs::read_to_string(&gitignore).unwrap_or_default();
    if existing
        .lines()
        .any(|line| line.trim() == MANAGED_RUNS_RULE)
    {
        return;
    }
    let mut next = existing;
    if !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(MANAGED_RUNS_RULE);
    next.push('\n');
    if std::fs::write(&gitignore, next).is_err() {
        warn!("could not add {MANAGED_RUNS_RULE} to .gitignore — runs will show as untracked");
    }
}

fn exclude_managed_runs_dir(root: &Path) -> Result<(), AppError> {
    let path = git::checked(
        root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "info/exclude",
        ],
    )
    .map_err(AppError::RunPlan)?;
    let path = Path::new(path.trim_end_matches(['\r', '\n']));
    let existing = match std::fs::read(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    if String::from_utf8_lossy(&existing)
        .lines()
        .any(|line| line.trim() == MANAGED_RUNS_RULE)
    {
        return Ok(());
    }
    let prefix = if existing.is_empty() || existing.ends_with(b"\n") {
        ""
    } else {
        "\n"
    };
    let rule = format!("{prefix}{MANAGED_RUNS_RULE}\n");
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)?;
    file.write_all(rule.as_bytes())?;
    Ok(())
}

pub(super) async fn bootstrap_worktree(
    path: &Path,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<BootstrapStop, AppError> {
    if timeout.is_zero() {
        return Ok(BootstrapStop::TimedOut);
    }
    if !path.join("package.json").is_file() || path.join("node_modules").is_dir() {
        return Ok(BootstrapStop::Completed);
    }
    let mut command = tokio::process::Command::new("npm");
    command.arg("ci").current_dir(path).kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|e| AppError::RunPlan(format!("failed to bootstrap npm dependencies: {e}")))?;

    let outcome = wait_for_bootstrap_child(&mut child, timeout, cancel).await?;
    if outcome != BootstrapStop::Completed {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    Ok(outcome)
}

pub(crate) async fn wait_for_bootstrap_child(
    child: &mut tokio::process::Child,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<BootstrapStop, AppError> {
    let cancellation = async {
        loop {
            if cancel.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::pin!(cancellation);

    let outcome = tokio::select! {
        status = child.wait() => {
            let status = status.map_err(|e| {
                AppError::RunPlan(format!("failed while waiting for npm ci: {e}"))
            })?;
            if !status.success() {
                return Err(AppError::RunPlan("npm ci failed in isolated worktree".into()));
            }
            BootstrapStop::Completed
        }
        _ = &mut cancellation => BootstrapStop::Cancelled,
        _ = tokio::time::sleep(timeout) => BootstrapStop::TimedOut,
    };

    Ok(outcome)
}

pub(crate) fn finalize_worktree(plan: &mut RunPlan) {
    plan.environment.worktree_kept = true;
}
