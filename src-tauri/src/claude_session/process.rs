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
    pub fn spawn(
        project_path: &PathBuf,
        agent_config: &AgentConfig,
        resume_session_id: Option<&str>,
        policy: PermissionPolicy,
    ) -> Result<Self, AppError> {
        let claude_path = crate::binary::claude()
            .map_err(|e| AppError::Agent(format!("failed to resolve claude binary: {e}")))?;
        let mut cmd = Command::new(claude_path);
        cmd.args([
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--permission-prompt-tool",
            "stdio",
        ]);
        if let Some(id) = resume_session_id {
            cmd.args(["--resume", id]);
        }
        cmd.args(["--permission-mode", "default"]);

        let prompt = crate::harness::session_prompt(agent_config);
        cmd.args(["--append-system-prompt", &prompt]);

        if let Some(model) = agent_config.model.clone() {
            cmd.args(["--model", &model]);
        }

        cmd.args(["--setting-sources", "user,project,local"]);
        apply_agent_config(&mut cmd, agent_config);
        cmd.current_dir(project_path);
        cmd.stdin(Stdio::piped());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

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

        let stderr_drain = tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) => return,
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
            plan_mode_active: Some(false),
            run_event_channel: None,
            run_events: None,
        })
    }
}

impl Drop for ClaudeSession {
    fn drop(&mut self) {
        self.stdin.take();

        let child = self.child.take();
        let stderr_drain = self.stderr_drain.take();

        let Some(child) = child else {
            return;
        };

        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                drop(handle.spawn_blocking(move || reap_child(child, stderr_drain)));
            }
            Err(_) => {
                reap_child(child, stderr_drain);
            }
        }
    }
}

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

fn poll_reap(child: &mut Child, window: Duration) -> bool {
    let deadline = Instant::now() + window;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => return false,
        }
    }
}
