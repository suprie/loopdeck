use super::{app_server_protocol, code_mode_host, CodexSession};
use crate::config::AgentConfig;
use crate::error::AppError;
use crate::permission::PermissionPolicy;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

impl CodexSession {
    pub(crate) fn process_id(&self) -> Option<u32> {
        self.child.as_ref().and_then(Child::id)
    }

    pub(crate) fn process_exit_status(&mut self) -> Option<std::process::ExitStatus> {
        self.child.as_mut()?.try_wait().ok().flatten()
    }

    pub(crate) async fn shutdown(&mut self) -> Result<(), AppError> {
        self.stdin.take();
        if let Some(child) = self.child.as_mut() {
            child.kill().await?;
        }
        if let Some(mut drain) = self.stderr_drain.take() {
            if tokio::time::timeout(Duration::from_millis(250), &mut drain)
                .await
                .is_err()
            {
                drain.abort();
            }
        }
        Ok(())
    }

    pub(crate) fn stderr_tail(&self) -> String {
        self.stderr_tail.lock().map_or_else(
            |_| String::new(),
            |lines| lines.iter().cloned().collect::<Vec<_>>().join("\n"),
        )
    }

    pub(crate) async fn prepare_thread(&mut self) -> Result<String, AppError> {
        self.ensure_initialized().await?;
        self.thread_id
            .clone()
            .ok_or_else(|| AppError::Agent("Codex did not provide a thread ID".into()))
    }

    pub fn spawn(
        cwd: &Path,
        config: &AgentConfig,
        resume_thread_id: Option<&str>,
        policy: PermissionPolicy,
    ) -> Result<Self, AppError> {
        Self::spawn_with_binary(
            crate::binary::codex()?,
            cwd,
            config,
            resume_thread_id,
            policy,
            true,
        )
    }

    pub(crate) fn spawn_with_binary(
        binary: &Path,
        cwd: &Path,
        config: &AgentConfig,
        resume_thread_id: Option<&str>,
        policy: PermissionPolicy,
        enable_code_mode: bool,
    ) -> Result<Self, AppError> {
        tracing::info!(
            target: "loopdeck::codex",
            binary = %binary.display(),
            cwd = %cwd.display(),
            resume = resume_thread_id.is_some(),
            "spawning Codex app-server harness"
        );

        // Code Mode is optional in the npm distribution. The regular app-server
        // (including request_user_input) must remain usable when the optional
        // sidecar package is not installed.
        let code_mode_host = if enable_code_mode {
            match code_mode_host::code_mode_host_binary(binary) {
                Ok(host_binary) => Some(code_mode_host::spawn_code_mode_host_binary(&host_binary)?),
                Err(error) => {
                    tracing::warn!(
                        target: "loopdeck::codex",
                        "Codex Code Mode host unavailable; continuing without Code Mode: {error}"
                    );
                    None
                }
            }
        } else {
            None
        };
        let code_mode_host_url = code_mode_host
            .as_ref()
            .map(|(_, endpoint)| endpoint.as_str());
        let mut command = Command::new(binary);
        command
            .args(app_server_protocol::app_server_args(code_mode_host_url))
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                if let Some((mut code_mode_host, _)) = code_mode_host {
                    code_mode_host::terminate_code_mode_host(&mut code_mode_host);
                }
                return Err(AppError::Agent(format!(
                    "failed to start Codex app-server: {error}"
                )));
            }
        };
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| AppError::Agent("Codex app-server stdin unavailable".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AppError::Agent("Codex app-server stdout unavailable".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| AppError::Agent("Codex app-server stderr unavailable".into()))?;
        let stderr_tail = Arc::new(Mutex::new(VecDeque::new()));
        let tail = stderr_tail.clone();
        let stderr_drain = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(target: "loopdeck::codex_stderr", "{line}");
                if !line.trim().is_empty() {
                    if let Ok(mut tail) = tail.lock() {
                        if tail.len() == 4 {
                            tail.pop_front();
                        }
                        tail.push_back(
                            crate::secret_scan::redact_secrets(&line)
                                .chars()
                                .take(480)
                                .collect(),
                        );
                    }
                }
            }
        });

        Ok(Self {
            child: Some(child),
            code_mode_host: code_mode_host.map(|(child, _)| child),
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
            stderr_drain: Some(stderr_drain),
            stderr_tail,
            cwd: cwd.to_path_buf(),
            model: config.model.clone().filter(|v| !v.is_empty()),
            effort: config.effort.clone().filter(|v| !v.is_empty()),
            resume_thread_id: resume_thread_id.map(ToOwned::to_owned),
            require_native_resume: false,
            thread_id: None,
            next_request_id: 1,
            initialized: false,
            plan_collaboration_mode: None,
            policy,
            charter_prompt: Some(crate::harness::session_prompt(config)),
            run_event_channel: None,
            run_events: None,
        })
    }

    pub(super) async fn ensure_initialized(&mut self) -> Result<(), AppError> {
        if self.initialized {
            return Ok(());
        }

        let initialize_id = self.next_id();
        self.write_message(json!({
            "method": "initialize",
            "id": initialize_id,
            "params": app_server_protocol::initialize_params()
        }))
        .await?;
        self.write_message(json!({"method": "initialized", "params": {}}))
            .await?;
        self.wait_for_response(initialize_id).await?;

        let modes_id = self.next_id();
        self.write_message(json!({
            "method": "collaborationMode/list",
            "id": modes_id,
            "params": {}
        }))
        .await?;
        let modes = self.wait_for_response(modes_id).await?;

        let models_id = self.next_id();
        self.write_message(json!({
            "method": "model/list",
            "id": models_id,
            "params": { "limit": 20, "includeHidden": false }
        }))
        .await?;
        let models = self.wait_for_response(models_id).await?;
        self.plan_collaboration_mode = app_server_protocol::plan_collaboration_mode(
            &modes,
            &models,
            self.model.as_deref(),
            self.effort.as_deref(),
        );

        let thread_id = self.next_id();
        let mut params = if let Some(resume_id) = self.resume_thread_id.take() {
            json!({
                "threadId": resume_id,
                "cwd": self.cwd,
                "approvalPolicy": "on-request",
                "sandbox": "workspace-write",
            })
        } else {
            json!({
                "cwd": self.cwd,
                "approvalPolicy": "on-request",
                "sandbox": "workspace-write",
            })
        };
        if let Some(model) = &self.model {
            params["model"] = Value::String(model.clone());
        }
        let method = if params.get("threadId").is_some() {
            "thread/resume"
        } else {
            "thread/start"
        };
        self.write_message(json!({"method": method, "id": thread_id, "params": params}))
            .await?;
        let result = match self.wait_for_response(thread_id).await {
            Ok(result) => result,
            Err(error)
                if method == "thread/resume"
                    && app_server_protocol::missing_resume_thread(&error) =>
            {
                if self.require_native_resume {
                    return Err(AppError::RunSessionUnavailable);
                }
                // No task has been sent yet. A missing provider-local thread
                // can safely fall back to a new thread with the recovery prompt.
                tracing::warn!(
                    "saved Codex thread is unavailable; starting recovery thread: {error}"
                );
                let fresh_id = self.next_id();
                let mut fresh_params = params;
                if let Some(object) = fresh_params.as_object_mut() {
                    object.remove("threadId");
                }
                self.write_message(
                    json!({"method": "thread/start", "id": fresh_id, "params": fresh_params}),
                )
                .await?;
                self.wait_for_response(fresh_id).await?
            }
            Err(error) => return Err(error),
        };
        let id = result
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                AppError::Agent(format!(
                    "Codex {method} response did not include a thread id"
                ))
            })?;
        self.thread_id = Some(id.to_owned());
        self.initialized = true;
        Ok(())
    }

    pub(super) fn child_exited(&mut self) -> Result<bool, AppError> {
        let Some(child) = self.child.as_mut() else {
            return Ok(true);
        };
        child
            .try_wait()
            .map(|status| status.is_some())
            .map_err(|e| AppError::Agent(format!("failed to inspect Codex process: {e}")))
    }

    pub(crate) fn is_usable(&mut self) -> bool {
        matches!(self.child_exited(), Ok(false))
    }

    pub(super) fn abort_child(&mut self) {
        self.stdin.take();
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
        }
        if let Some(mut host) = self.code_mode_host.take() {
            code_mode_host::terminate_code_mode_host(&mut host);
        }
        self.initialized = false;
    }
}

impl Drop for CodexSession {
    fn drop(&mut self) {
        self.stdin.take();
        if let Some(task) = self.stderr_drain.take() {
            task.abort();
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
        }
        if let Some(mut host) = self.code_mode_host.take() {
            code_mode_host::terminate_code_mode_host(&mut host);
        }
    }
}
