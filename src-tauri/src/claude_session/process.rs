use super::ClaudeSession;
use crate::agents::apply_agent_config;
use crate::config::AgentConfig;
use crate::error::AppError;
use crate::permission::PermissionPolicy;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;

impl ClaudeSession {
    /// Spawn a persistent `claude --input-format stream-json` process.
    ///
    /// `resume_session_id` is forwarded to claude as `--resume <id>` when set,
    /// so a process re-spawned after an app restart restores the model's
    /// conversation context. `None` starts a fresh conversation. Within a
    /// single live process, context is retained across turns automatically —
    /// resume is only needed for cross-restart continuity.
    pub fn spawn(
        project_path: &PathBuf,
        agent_config: &AgentConfig,
        resume_session_id: Option<&str>,
        policy: PermissionPolicy,
    ) -> Result<Self, AppError> {
        // Resolve `claude` to an absolute, vetted path ourselves rather than
        // handing a bare name to the OS PATH search — defeats the cwd-hijack
        // vector (a `.`/empty PATH entry resolving against `project_path`, which
        // is a user-selected, untrusted directory) and pins the binary for the
        // process lifetime. See `binary`.
        let claude_path = crate::binary::claude()
            .map_err(|e| AppError::Agent(format!("failed to resolve claude binary: {e}")))?;
        let mut cmd = Command::new(claude_path);
        cmd.args([
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            // Route permission prompts over stdio as `control_request` lines
            // so Selasar can answer them via `control_response`. Without this,
            // un-approved tools would prompt the (absent) TTY and stall.
            "--permission-prompt-tool",
            "stdio",
        ]);
        if let Some(id) = resume_session_id {
            cmd.args(["--resume", id]);
        }
        // `default` permission mode: every tool call that doesn't match an
        // allow rule in `.claude/settings.json` emits a `control_request`
        // that Selasar decides (floor → manual approval → auto-policy).
        // This is the honest single-source-of-truth: nothing is silently
        // auto-approved by Claude itself. Earlier iterations used
        // `acceptEdits`, which auto-approves Edit/Write/NotebookEdit inside
        // Claude and made the `MANUAL_APPROVAL_TOOLS` entries for those tools
        // dead code. See docs/PRD-trust-boundary-hardening.md FR1.
        cmd.args(["--permission-mode", "default"]);

        // Shared writing guidance applies to every session. An optional role
        // charter precedes it in the same system-prompt argument.
        let prompt = crate::harness::session_prompt(agent_config);
        cmd.args(["--append-system-prompt", &prompt]);

        if let Some(model) = agent_config.model.clone() {
            cmd.args(["--model", &model]);
        }

        // Load user + project + local settings so the curated
        // `permissions.allow` list written by `skills::setup_hooks` (and any
        // user allow rules) short-circuit the control protocol for known-safe
        // commands, while everything else still routes through `policy`.
        cmd.args(["--setting-sources", "user,project,local"]);
        // Reuse the same env-var wiring as call_agents so the single-shot and
        // persistent paths can't drift out of sync.
        apply_agent_config(&mut cmd, agent_config);
        cmd.current_dir(project_path);
        cmd.stdin(Stdio::piped());
        cmd.stdout(Stdio::piped());
        // stderr must be piped (not null) so a verbose child can't fill its
        // OS pipe buffer and deadlock. A drain task below keeps it empty and
        // surfaces the output via tracing.
        cmd.stderr(Stdio::piped());

        // Log the resolved spawn config at INFO so a gateway error (e.g. 529
        // overloaded, 401 bad token, wrong base URL) is diagnosable without
        // guessing what model/endpoint the CLI actually used. The
        // AgentConfig Debug impl redacts the auth token. The binary path is the
        // vetted, absolute resolution from `binary::claude` — logging it makes a
        // hostile `$PATH` (a different claude than the user expects) visible.
        tracing::info!(
            "spawning claude in {} | binary={} | model={} | base_url={} | auth_token={} | effort={} | resume={}",
            project_path.display(),
            claude_path.display(),
            agent_config.model.as_deref().unwrap_or("<cli default>"),
            agent_config.base_url.as_deref().unwrap_or("<cli default>"),
            if agent_config.auth_token.is_some() { "set" } else { "<none>" },
            agent_config.effort.as_deref().unwrap_or("<none>"),
            resume_session_id.unwrap_or("none"),
        );

        let mut child = cmd
            .spawn()
            .map_err(|e| AppError::Agent(format!("failed to spawn claude: {}", e)))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| AppError::Agent("failed to get stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AppError::Agent("failed to get stdout".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| AppError::Agent("failed to get stderr".into()))?;

        // Drain claude's stderr in the background so it can't deadlock the
        // stdout read. Verbose `--verbose` output lands here as line-delimited
        // diagnostics; we log them at debug so they're available when
        // troubleshooting but don't spam at the default level.
        let stderr_drain = tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) => return, // EOF — child closed stderr (usually exiting)
                    Ok(_) => {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            tracing::debug!("[claude stderr] {trimmed}");
                        }
                    }
                    Err(e) => {
                        tracing::warn!("claude stderr read error: {e}");
                        return;
                    }
                }
            }
        });

        Ok(Self {
            child: Some(child),
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
            stderr_drain: Some(stderr_drain),
            policy,
            // A freshly-spawned process starts in `default` permission mode
            // (the CLI's own default, never overridden by our spawn args) —
            // a real confirmed fact, not an assumption, so `Some(false)` is
            // correct here rather than `None`.
            plan_mode_active: Some(false),
            run_event_channel: None,
            run_events: None,
        })
    }
}

impl Drop for ClaudeSession {
    fn drop(&mut self) {
        // Close stdin FIRST so claude sees EOF and exits on its own. We are
        // inside drop(), so struct fields have NOT dropped yet — without this
        // explicit close, the reap below would wait on a process that's itself
        // blocked reading more stdin.
        self.stdin.take();

        // Move the child + stderr-drain handle out so the reap task can own
        // them without touching `self` (being torn down). Both are `Option`
        // precisely so Drop can take them here.
        let child = self.child.take();
        let stderr_drain = self.stderr_drain.take();

        let Some(child) = child else {
            return; // already taken — nothing to reap
        };

        // Reap the child OFF the tokio worker thread. `poll_reap` sleeps up to
        // 7s (5s graceful EOF window + 2s after SIGKILL) using `thread::sleep`;
        // running that on an async worker stalls every other task sharing it
        // (and `ClaudeSession` is dropped from inside async Tauri commands). We
        // fire-and-forget a `spawn_blocking` task that owns the child + drain,
        // reaps the child, then aborts the drain. `tokio::spawn` + `child
        // .wait().await` would also avoid blocking, but `spawn_blocking` lets
        // us keep the bounded graceful-then-forceful reap (claude gets a chance
        // to flush its `--resume` session state before SIGKILL).
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                // Detach: `spawn_blocking` has already queued the closure on the
                // blocking pool, so dropping the JoinHandle does NOT cancel it —
                // it runs to completion and reaps the child. (Distinct from
                // `Child::kill()`, whose future must be *awaited* to send the
                // signal — dropping that one unawaited was the checkpoint-4 bug.)
                drop(handle.spawn_blocking(move || reap_child(child, stderr_drain)));
            }
            Err(_) => {
                // No runtime context (e.g. process teardown, or dropped from a
                // non-runtime thread). Block here — there's no async worker to
                // stall — so we still reap instead of leaking a zombie.
                reap_child(child, stderr_drain);
            }
        }
    }
}

/// Graceful-then-forceful reap of a claude child, then abort the stderr drain.
///
/// Phase 1 gives the child a bounded window to exit on EOF (stdin was closed
/// before this is called). Phase 2 SIGKILLs and reaps again. The stderr-drain
/// task is kept alive *throughout* the reap so a verbose child can't fill its
/// stderr pipe buffer and block on exit; it's aborted only after the child is
/// gone (its stderr then EOFs and the drain would end on its own anyway — the
/// abort is a defensive backstop for a stuck read). `start_kill()` is
/// synchronous — the correct tokio API from a sync context; its `kill()`
/// counterpart returns a future that can't be awaited here, and `let _ =
/// kill()` would silently leak the child instead of killing it.
fn reap_child(mut child: Child, stderr_drain: Option<JoinHandle<()>>) {
    let reaped = poll_reap(&mut child, Duration::from_secs(5));

    if !reaped {
        tracing::debug!("claude session didn't exit on EOF; force-killing");
        let _ = child.start_kill();
        poll_reap(&mut child, Duration::from_secs(2));
    }

    if let Some(handle) = stderr_drain {
        handle.abort();
    }
}

/// Synchronously poll `try_wait()` in a tight loop until the child exits or
/// the deadline passes.
///
/// Drop can't `.await` tokio futures, so we use the non-blocking `try_wait()`
/// paced with short `thread::sleep`s — the pattern tokio itself recommends for
/// reaping from a sync context. Returns `true` if the child was reaped,
/// `false` on timeout or `try_wait` error.
fn poll_reap(child: &mut Child, window: Duration) -> bool {
    let deadline = Instant::now() + window;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true, // reaped
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => return false, // wait errored or window expired
        }
    }
}
