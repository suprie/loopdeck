use crate::agents::{AskUserQuestionSpec, TokenBudget};
use crate::claude_session::{ParkSlots, QuestionAnswer, QuestionAnswers, QuestionSlot};
use crate::codex_session::CodexSession;
use crate::commands::state::{resolve_root, AppState};
use crate::config::{AgentConfig, AgentHarness};
use crate::error::AppError;
use crate::permission::{PermissionMode, PermissionPolicy};
use crate::{git, operational_store};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{File, TryLockError};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::State;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::oneshot;
use uuid::Uuid;

pub(crate) mod board;
mod import;

use board::{Check, Placement};

const DOCUMENT: &str = "local_tasks_v1";
const RUN_LIMIT: Duration = Duration::from_secs(30 * 60);
const OUTPUT_LIMIT: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Running,
    Stopped,
    ChecksNeedAttention,
    Ready,
    NoChanges,
}

#[derive(Clone, Deserialize, Serialize)]
struct Activity {
    at: DateTime<Utc>,
    message: String,
}

#[derive(Clone, Deserialize, Serialize)]
struct Attempt {
    id: String,
    status: Status,
    activity: Vec<Activity>,
    reason: Option<String>,
    summary: Option<String>,
    check_output: Option<String>,
    tree: Option<String>,
    worker_pid: Option<u32>,
    #[serde(default)]
    model_completed: bool,
    #[serde(default)]
    session_id: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct LocalTask {
    id: String,
    prompt: String,
    #[serde(default)]
    placement: Placement,
    #[serde(default)]
    checklist: Vec<Check>,
    base: Option<String>,
    check: Option<Vec<String>>,
    worktree: PathBuf,
    branch: String,
    attempts: Vec<Attempt>,
}

#[derive(Default, Deserialize, Serialize)]
struct TaskStore {
    imported_board_tasks: Option<usize>,
    tasks: Vec<LocalTask>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredTasks {
    Current(TaskStore),
    Legacy(Vec<LocalTask>),
}

impl TaskStore {
    fn find(&mut self, id: &str) -> Result<&mut LocalTask, AppError> {
        self.tasks
            .iter_mut()
            .find(|task| task.id == id)
            .ok_or_else(|| task_error("This task is no longer available."))
    }
}

impl LocalTask {
    fn saved(id: String, prompt: String, check: Option<Vec<String>>, directory: &Path) -> Self {
        Self {
            branch: format!("loopdeck/task-{id}"),
            worktree: directory.join("worktree"),
            id,
            prompt,
            placement: Placement::default(),
            checklist: Vec::new(),
            base: None,
            check,
            attempts: Vec::new(),
        }
    }

    fn latest(&self) -> Option<&Attempt> {
        self.attempts.last()
    }

    fn base(&self) -> Result<&str, AppError> {
        self.base
            .as_deref()
            .ok_or_else(|| task_error("This task has not started."))
    }

    fn last(&self) -> &Attempt {
        self.attempts.last().expect("a started task has an attempt")
    }

    fn last_mut(&mut self) -> &mut Attempt {
        self.attempts
            .last_mut()
            .expect("a started task has an attempt")
    }

    fn activity_path(&self) -> PathBuf {
        self.directory()
            .join(format!("activity-{}.json", self.last().id))
    }

    fn directory(&self) -> &Path {
        self.worktree
            .parent()
            .expect("a worktree has a task directory")
    }
}

impl Attempt {
    fn new(message: &str) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            status: Status::Running,
            activity: vec![activity(message)],
            reason: None,
            summary: None,
            check_output: None,
            tree: None,
            worker_pid: None,
            model_completed: false,
            session_id: None,
        }
    }
}

fn activity(message: impl Into<String>) -> Activity {
    Activity {
        at: Utc::now(),
        message: message.into(),
    }
}

#[derive(Default)]
pub(crate) struct TaskRuntime(Mutex<HashMap<String, Arc<LiveAttempt>>>);

struct LiveAttempt {
    stop: Mutex<Option<oneshot::Sender<()>>>,
    activity: Arc<Mutex<Vec<Activity>>>,
    question: QuestionSlot,
}

#[derive(Serialize)]
pub(crate) struct TaskView {
    task: LocalTask,
    question: Option<TaskQuestion>,
    retained_files: Option<Vec<git::WorktreeChange>>,
}

#[derive(Serialize)]
pub(crate) struct TaskList {
    tasks: Vec<TaskView>,
    imported_board_tasks: Option<usize>,
    import_error: Option<String>,
}

#[derive(Serialize)]
struct TaskQuestion {
    request_id: String,
    questions: Vec<AskUserQuestionSpec>,
}

#[derive(Deserialize)]
pub(crate) struct TaskAnswer {
    labels: Vec<String>,
    #[serde(rename = "otherText")]
    other_text: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct TaskDiff {
    patch: String,
    truncated: bool,
}

fn task_error(message: impl Into<String>) -> AppError {
    AppError::Agent(message.into())
}

fn safe(text: &str, limit: usize) -> String {
    crate::secret_scan::redact_secrets(text)
        .chars()
        .take(limit)
        .collect()
}

fn directory(root: &Path, id: &str) -> Result<PathBuf, AppError> {
    operational_store::app_database_path(root)?
        .parent()
        .map(|path| path.join("tasks").join(id))
        .ok_or_else(|| task_error("The app data directory is unavailable."))
}

async fn read(root: &Path) -> Result<TaskStore, AppError> {
    let contents = operational_store::load_current_document_async(root, DOCUMENT).await?;
    decode(contents.as_deref())
}

fn decode(value: Option<&str>) -> Result<TaskStore, AppError> {
    let Some(value) = value else {
        return Ok(TaskStore::default());
    };
    let stored = serde_json::from_str(value)
        .map_err(|error| AppError::OperationalStore(error.to_string()))?;
    Ok(match stored {
        StoredTasks::Current(store) => store,
        StoredTasks::Legacy(tasks) => TaskStore {
            tasks,
            ..TaskStore::default()
        },
    })
}

async fn update(
    root: &Path,
    edit: impl FnOnce(&mut TaskStore) -> Result<(), AppError> + Send + 'static,
) -> Result<(), AppError> {
    operational_store::update_current_document_async(root, DOCUMENT, move |prior| {
        let mut store = decode(prior)?;
        edit(&mut store)?;
        serde_json::to_string(&store).map_err(|error| AppError::OperationalStore(error.to_string()))
    })
    .await
}

async fn get(root: &Path, id: &str) -> Result<LocalTask, AppError> {
    read(root).await?.find(id).cloned()
}

async fn save(root: &Path, task: &LocalTask) -> Result<(), AppError> {
    let id = task.id.clone();
    let attempt = task.last().clone();
    update(root, move |store| {
        let task = store.find(&id)?;
        match task.attempts.iter_mut().find(|item| item.id == attempt.id) {
            Some(previous) => *previous = attempt,
            None => task.attempts.push(attempt),
        }
        Ok(())
    })
    .await
}

async fn import_board_tasks(root: &Path) -> Result<(), AppError> {
    if read(root).await?.imported_board_tasks.is_some() {
        return Ok(());
    }
    let imported = import::read(root)?;
    if imported.is_empty() {
        return Ok(());
    }
    let project = root.to_path_buf();
    update(root, move |store| import::merge(&project, store, imported)).await
}

struct WorkerLease(File);

impl Drop for WorkerLease {
    fn drop(&mut self) {
        if let Err(error) = self.0.unlock() {
            tracing::warn!("Could not release task worker lock: {error}");
        }
    }
}

fn lease(path: &Path) -> Result<Option<WorkerLease>, AppError> {
    std::fs::create_dir_all(path)?;
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.join("worker.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(WorkerLease(file))),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

async fn reconcile(root: &Path, task: &mut LocalTask) -> Result<(), AppError> {
    if task.latest().map(|attempt| attempt.status) != Some(Status::Running) {
        return Ok(());
    }
    let Some(_lease) = lease(task.directory())? else {
        return Ok(());
    };
    *task = get(root, &task.id).await?;
    if task.last().status == Status::Running {
        let activity = crate::persist::read_if_exists(&task.activity_path())
            .ok()
            .flatten()
            .and_then(|text| serde_json::from_str::<Vec<Activity>>(&text).ok());
        let attempt = task.last_mut();
        if let Some(activity) = activity {
            if activity.last().map(|event| event.at) > attempt.activity.last().map(|event| event.at)
            {
                attempt.activity = activity;
            }
        }
        attempt.status = Status::Stopped;
        attempt.reason =
            Some("Selasar closed before this attempt finished. The worktree was kept.".into());
        save(root, task).await?;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn list_local_tasks(
    path: String,
    runtime: State<'_, TaskRuntime>,
    state: State<'_, AppState>,
) -> Result<TaskList, AppError> {
    let root = resolve_root(&state, &path)?;
    let import_error = import_board_tasks(&root)
        .await
        .err()
        .map(|error| error.to_string());
    let store = read(&root).await?;
    let mut result = Vec::with_capacity(store.tasks.len());
    for mut task in store.tasks.into_iter().rev() {
        reconcile(&root, &mut task).await?;
        let live = runtime
            .0
            .lock()
            .map_err(|_| AppError::LockError)?
            .get(&task.id)
            .cloned();
        let mut question = None;
        if let Some(live) = live.filter(|_| {
            task.latest()
                .is_some_and(|attempt| attempt.status == Status::Running)
        }) {
            if let Ok(events) = live.activity.lock() {
                task.last_mut().activity = events.clone();
            }
            if let Ok(slot) = live.question.lock() {
                question = slot
                    .as_ref()
                    .filter(|entry| entry.sender.is_some())
                    .map(|entry| TaskQuestion {
                        request_id: entry.request_id.clone(),
                        questions: entry.questions.clone(),
                    });
            }
        }
        let retained_files = task
            .latest()
            .is_some_and(|attempt| attempt.status == Status::Stopped)
            .then(|| {
                validate_worktree(&root, &task)
                    .ok()
                    .and_then(|_| git::worktree_changes(&task.worktree).ok())
            })
            .flatten();
        result.push(TaskView {
            task,
            question,
            retained_files,
        });
    }
    Ok(TaskList {
        tasks: result,
        imported_board_tasks: store.imported_board_tasks,
        import_error,
    })
}

#[tauri::command]
pub(crate) async fn save_local_task(
    state: State<'_, AppState>,
    path: String,
    prompt: String,
    check: Option<String>,
) -> Result<String, AppError> {
    let prompt = board::valid_prompt(&prompt)?;
    if check.as_ref().is_some_and(|command| command.len() > 4096) {
        return Err(task_error("The check command is too long."));
    }
    let check = check
        .as_deref()
        .map(str::trim)
        .filter(|check| !check.is_empty())
        .map(shell_words::split)
        .transpose()
        .map_err(|error| task_error(error.to_string()))?;
    if check
        .as_ref()
        .is_some_and(|args| args.first().is_none_or(String::is_empty))
    {
        return Err(task_error("Enter an executable for the check."));
    }
    let root = resolve_root(&state, &path)?;
    let id = Uuid::new_v4().to_string();
    let task = LocalTask::saved(id.clone(), prompt, check, &directory(&root, &id)?);
    update(&root, move |store| {
        store.tasks.push(task);
        Ok(())
    })
    .await?;
    Ok(id)
}

#[tauri::command]
pub(crate) async fn start_local_task(
    app: tauri::AppHandle,
    runtime: State<'_, TaskRuntime>,
    state: State<'_, AppState>,
    path: String,
    id: String,
) -> Result<(), AppError> {
    let root = resolve_root(&state, &path)?;
    let (task, guard) = prepare_start(&root, &id).await?;
    spawn(app, &runtime, root, task, guard, false)
}

async fn prepare_start(root: &Path, id: &str) -> Result<(LocalTask, WorkerLease), AppError> {
    let task = get(root, id).await?;
    board::valid_prompt(&task.prompt)?;
    let base = git::head_commit(root)
        .ok_or_else(|| task_error("Start from a Git repository with a commit."))?;
    let guard =
        lease(task.directory())?.ok_or_else(|| task_error("This task is already running."))?;
    let started = id.to_owned();
    update(root, move |store| {
        let task = store.find(&started)?;
        if !task.attempts.is_empty() {
            return Err(task_error("This task has already started."));
        }
        task.base = Some(base);
        task.placement = Placement::Backlog;
        task.attempts
            .push(Attempt::new("Preparing isolated worktree"));
        Ok(())
    })
    .await?;
    Ok((get(root, id).await?, guard))
}

#[tauri::command]
pub(crate) async fn retry_local_task(
    app: tauri::AppHandle,
    runtime: State<'_, TaskRuntime>,
    state: State<'_, AppState>,
    path: String,
    id: String,
    resume: bool,
) -> Result<(), AppError> {
    let root = resolve_root(&state, &path)?;
    let mut task = get(&root, &id).await?;
    reconcile(&root, &mut task).await?;
    let guard =
        lease(task.directory())?.ok_or_else(|| task_error("This task is still running."))?;
    task = get(&root, &id).await?;
    let last = task
        .latest()
        .ok_or_else(|| task_error("This task has not started."))?;
    let checks_only = last.model_completed;
    if !matches!(
        task.last().status,
        Status::Stopped | Status::ChecksNeedAttention
    ) {
        return Err(task_error(
            "Only stopped attempts or failed checks can be retried.",
        ));
    }
    if let Some(pid) = task.last().worker_pid {
        if process_may_be_running(pid) {
            return Err(task_error(
                "The previous worker may still be running. Wait for it to exit before retrying.",
            ));
        }
    }
    let session_id = if resume && !checks_only {
        Some(
            task.last()
                .session_id
                .clone()
                .ok_or_else(|| task_error("This task has no saved Codex session."))?,
        )
    } else {
        None
    };
    let mut attempt = Attempt::new(if checks_only {
        "Preparing to rerun checks"
    } else {
        "Preparing saved worktree"
    });
    attempt.model_completed = checks_only;
    attempt.session_id = session_id;
    task.attempts.push(attempt.clone());
    update(&root, move |store| {
        let task = store.find(&id)?;
        task.placement = Placement::Backlog;
        task.attempts.push(attempt);
        Ok(())
    })
    .await?;
    spawn(app, &runtime, root, task, guard, checks_only)
}

fn process_may_be_running(pid: u32) -> bool {
    #[cfg(unix)]
    {
        use std::process::Command;
        Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "stat="])
            .output()
            .map_or(true, |output| match output.status.code() {
                Some(1) => false,
                Some(0) => !output.stdout.starts_with(b"Z"),
                _ => true,
            })
    }
    #[cfg(windows)]
    {
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output()
            .map_or(true, |output| {
                !output.status.success()
                    || String::from_utf8_lossy(&output.stdout).contains(&format!("\",\"{pid}\","))
            })
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        true
    }
}

fn live(runtime: &TaskRuntime, id: &str) -> Result<Arc<LiveAttempt>, AppError> {
    runtime
        .0
        .lock()
        .map_err(|_| AppError::LockError)?
        .get(id)
        .cloned()
        .ok_or_else(|| task_error("This attempt is no longer active."))
}

#[tauri::command]
pub(crate) fn stop_local_task(runtime: State<'_, TaskRuntime>, id: String) -> Result<(), AppError> {
    let live = live(&runtime, &id)?;
    let sender = live.stop.lock().map_err(|_| AppError::LockError)?.take();
    sender
        .ok_or_else(|| task_error("This attempt is already stopping."))?
        .send(())
        .map_err(|_| task_error("This attempt is no longer active."))
}

#[tauri::command]
pub(crate) fn answer_local_task(
    runtime: State<'_, TaskRuntime>,
    id: String,
    request_id: String,
    answers: HashMap<String, TaskAnswer>,
) -> Result<(), AppError> {
    let live = live(&runtime, &id)?;
    let mut slot = live.question.lock().map_err(|_| AppError::LockError)?;
    let request = slot
        .as_mut()
        .filter(|request| request.request_id == request_id)
        .ok_or_else(|| task_error("This question is no longer active."))?;
    let answers: QuestionAnswers = answers
        .into_iter()
        .map(|(key, answer)| {
            (
                key,
                QuestionAnswer {
                    labels: answer.labels,
                    other_text: answer.other_text,
                },
            )
        })
        .collect();
    request
        .sender
        .take()
        .ok_or_else(|| task_error("This question was already answered."))?
        .send(answers)
        .map_err(|_| task_error("This question is no longer active."))
}

fn record(events: &Mutex<Vec<Activity>>, message: impl Into<String>) -> bool {
    let Ok(mut events) = events.lock() else {
        return false;
    };
    let message = message.into();
    if events.last().is_some_and(|previous| {
        previous.message == message
            && Utc::now().signed_duration_since(previous.at).num_seconds() < 5
    }) {
        return false;
    }
    if events.len() == 32 {
        events.remove(0);
    }
    events.push(activity(message));
    true
}

async fn checkpoint(
    root: &Path,
    task: &mut LocalTask,
    live: &LiveAttempt,
    message: &str,
    pid: Option<u32>,
) -> Result<(), AppError> {
    record(&live.activity, message);
    let attempt = task.last_mut();
    attempt.worker_pid = pid;
    attempt.activity = live
        .activity
        .lock()
        .map_err(|_| AppError::LockError)?
        .clone();
    save(root, task).await
}

fn spawn(
    app: tauri::AppHandle,
    runtime: &TaskRuntime,
    root: PathBuf,
    mut task: LocalTask,
    guard: WorkerLease,
    checks_only: bool,
) -> Result<(), AppError> {
    let (stop, stopped) = oneshot::channel();
    let live = Arc::new(LiveAttempt {
        stop: Mutex::new(Some(stop)),
        activity: Arc::new(Mutex::new(task.last().activity.clone())),
        question: QuestionSlot::default(),
    });
    runtime
        .0
        .lock()
        .map_err(|_| AppError::LockError)?
        .insert(task.id.clone(), live.clone());
    tauri::async_runtime::spawn(async move {
        use tauri::Manager;
        let result = tokio::select! {
            biased;
            _ = stopped => Err(task_error("Stopped by you.")),
            result = tokio::time::timeout(RUN_LIMIT, drive(&root, &mut task, &live, checks_only)) => {
                result.unwrap_or_else(|_| Err(task_error("The attempt reached its 30-minute time limit.")))
            }
        };
        finish(&mut task, &live, result);
        if let Err(error) = save(&root, &task).await {
            tracing::error!(task_id = %task.id, "Could not save task outcome: {error}");
        }
        if let Ok(mut running) = app.state::<TaskRuntime>().0.lock() {
            running.remove(&task.id);
        }
        drop(guard);
    });
    Ok(())
}

fn finish(task: &mut LocalTask, live: &LiveAttempt, result: Result<(), AppError>) {
    let attempt = task.last_mut();
    if let Err(error) = result {
        attempt.status = Status::Stopped;
        attempt.reason = Some(safe(&error.to_string(), 3000));
    }
    if let Ok(activity) = live.activity.lock() {
        attempt.activity = activity.clone();
    }
}

async fn drive(
    root: &Path,
    task: &mut LocalTask,
    live: &LiveAttempt,
    checks_only: bool,
) -> Result<(), AppError> {
    if !task.worktree.exists() {
        if checks_only {
            return Err(task_error("The saved worktree is missing."));
        }
        git::worktree_add_from(root, &task.worktree, &task.branch, task.base()?)
            .map_err(task_error)?;
    }
    validate_worktree(root, task)?;
    if !checks_only {
        run_codex(root, task, live).await?;
    }
    task.last_mut().model_completed = true;
    checkpoint(root, task, live, "Capturing changes", None).await?;
    verify(root, task, live).await
}

fn validate_worktree(root: &Path, task: &LocalTask) -> Result<(), AppError> {
    let canonical = task.worktree.canonicalize()?;
    let branch = format!("refs/heads/{}", task.branch);
    let entries = git::worktree_inventory(root).map_err(task_error)?;
    if canonical != task.directory().canonicalize()?.join("worktree")
        || !entries
            .iter()
            .any(|entry| entry.path == canonical && entry.branch.as_deref() == Some(&branch))
    {
        return Err(task_error(
            "The saved worktree or its branch no longer matches this task.",
        ));
    }
    Ok(())
}

async fn run_codex(root: &Path, task: &mut LocalTask, live: &LiveAttempt) -> Result<(), AppError> {
    run_codex_with_binary(root, task, live, crate::binary::codex()?).await
}

async fn run_codex_with_binary(
    root: &Path,
    task: &mut LocalTask,
    live: &LiveAttempt,
    binary: &Path,
) -> Result<(), AppError> {
    checkpoint(root, task, live, "Starting Codex", None).await?;
    let config = AgentConfig {
        harness: AgentHarness::Codex,
        ..AgentConfig::default()
    };
    let mut session = CodexSession::spawn_with_binary(
        binary,
        &task.worktree,
        &config,
        task.last().session_id.as_deref(),
        PermissionPolicy::with_mode(PermissionMode::Autonomous),
        false,
    )?;
    session.require_native_resume = task.last().session_id.is_some();
    let pid = session.process_id();
    checkpoint(root, task, live, "Connecting to Codex", pid).await?;
    match session.prepare_thread().await {
        Ok(id) => task.last_mut().session_id = Some(id),
        Err(error) => {
            if matches!(error, AppError::RunSessionUnavailable) {
                task.last_mut().session_id = None;
            }
            return close_session(&mut session, task, Err(error)).await;
        }
    }
    checkpoint(root, task, live, "Waiting for Codex", pid).await?;
    let events = live.activity.clone();
    let activity_path = task.activity_path();
    let channel = Channel::new(move |body| {
        if let InvokeResponseBody::Json(json) = body {
            if let Ok(event) = serde_json::from_str::<serde_json::Value>(&json) {
                let message = match event.get("type").and_then(|kind| kind.as_str()) {
                    Some("tool_use") => event
                        .get("name")
                        .and_then(|name| name.as_str())
                        .map(|name| format!("Codex used {}", safe(name, 120))),
                    Some("text_delta") | Some("thinking_delta") => {
                        Some("Codex is responding".into())
                    }
                    Some("ask_user_question") => Some("Codex asked a question".into()),
                    Some("result") => Some("Codex reported a result".into()),
                    _ => None,
                };
                if let Some(message) = message.filter(|message| record(&events, message.clone())) {
                    if let Ok(events) = events.lock() {
                        if let Ok(payload) = serde_json::to_string(&*events) {
                            if let Err(error) =
                                crate::persist::atomic_write(&activity_path, &payload)
                            {
                                tracing::warn!(
                                    "Could not persist Codex task activity at {message}: {error}"
                                );
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    });
    let slots = ParkSlots {
        question: &live.question,
        permission: &Default::default(),
        plan: &Default::default(),
    };
    let prompt = format!(
        "Work on the task below in this isolated worktree. Leave the changes here for review. Do not push, open a pull request, or update Selasar execution bookkeeping. Ask for input if you cannot proceed without a decision.\n\n{}",
        board::agent_request(root, &task.id).await?
    );
    let token_budget = TokenBudget::new(crate::limits::DEFAULT_RUN_PHASE_TOKEN_CAP);
    let response = session
        .send_message_streaming(
            &prompt,
            &[],
            &channel,
            &slots,
            &Default::default(),
            false,
            Some(&token_budget),
        )
        .await;
    let response = close_session(&mut session, task, response).await?;
    if response.is_error {
        return Err(task_error(if response.result.trim().is_empty() {
            "Codex reported a failed turn without an explanation.".into()
        } else {
            format!("Codex reported a failed turn: {}", response.result)
        }));
    }
    if !response.result.trim().is_empty() {
        task.last_mut().summary = Some(safe(&response.result, 6000));
    }
    Ok(())
}

async fn close_session<T>(
    session: &mut CodexSession,
    task: &mut LocalTask,
    result: Result<T, AppError>,
) -> Result<T, AppError> {
    let exit = session.process_exit_status();
    let shutdown = session.shutdown().await;
    if shutdown.is_ok() {
        task.last_mut().worker_pid = None;
    }
    match result {
        Err(AppError::RunSessionUnavailable) => Err(AppError::RunSessionUnavailable),
        Err(error) => {
            let mut reason = error.to_string();
            if let Some(status) = exit {
                reason.push_str(&format!(" ({status})"));
            }
            let stderr = session.stderr_tail();
            if !stderr.is_empty() {
                reason.push('\n');
                reason.push_str(&stderr);
            }
            Err(task_error(reason))
        }
        Ok(value) => shutdown.map(|_| value),
    }
}

async fn verify(root: &Path, task: &mut LocalTask, live: &LiveAttempt) -> Result<(), AppError> {
    validate_worktree(root, task)?;
    let mut tree = snapshot(task)?;
    let base_tree = git::checked(root, &["rev-parse", &format!("{}^{{tree}}", task.base()?)])
        .map_err(task_error)?;
    let base_tree = base_tree.trim();
    if tree == base_tree {
        task.last_mut().status = Status::NoChanges;
        return Ok(());
    }
    let check_result = if let Some(check) = task.check.clone() {
        let result = run_check(root, task, live, &check).await?;
        validate_worktree(root, task)?;
        let after = snapshot(task)?;
        if after != tree {
            tree = after;
            Some(
                "The worktree changed while the check ran. Rerun checks for the new diff."
                    .to_string(),
            )
        } else {
            result
        }
    } else {
        None
    };
    let reference = format!("refs/loopdeck/tasks/{}/{}", task.id, task.last().id);
    if tree != base_tree {
        git::checked(root, &["update-ref", &reference, &tree]).map_err(task_error)?;
        task.last_mut().tree = Some(tree);
    }
    let attempt = task.last_mut();
    attempt.reason = check_result;
    attempt.status = if attempt.reason.is_some() {
        Status::ChecksNeedAttention
    } else {
        Status::Ready
    };
    Ok(())
}

fn snapshot(task: &LocalTask) -> Result<String, AppError> {
    let index = task.directory().join(format!("index-{}", Uuid::new_v4()));
    let run = |args: &[&str]| {
        let binary = crate::binary::git()?;
        let output = std::process::Command::new(binary)
            .current_dir(&task.worktree)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()?;
        if !output.status.success() {
            return Err(task_error(format!(
                "Git could not capture the changes: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    let result = (|| {
        run(&["read-tree", "HEAD"])?;
        run(&["-c", "core.fsmonitor=false", "add", "-A", "--", "."])?;
        run(&["write-tree"])
    })();
    let _ = std::fs::remove_file(index);
    result
}

async fn run_check(
    root: &Path,
    task: &mut LocalTask,
    live: &LiveAttempt,
    check: &[String],
) -> Result<Option<String>, AppError> {
    checkpoint(root, task, live, "Running configured check", None).await?;
    let program = Path::new(&check[0]);
    let executable = if program.components().count() == 1 && !program.is_absolute() {
        match crate::binary::resolve_command(&check[0]) {
            Ok(path) => path,
            Err(error) => return Ok(Some(format!("The check could not start: {error}"))),
        }
    } else {
        task.worktree.join(program)
    };
    let mut child = match tokio::process::Command::new(executable)
        .args(&check[1..])
        .current_dir(&task.worktree)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            return Ok(Some(format!(
                "The check could not start: {}",
                safe(&error.to_string(), 3000)
            )))
        }
    };
    checkpoint(root, task, live, "Running configured check", child.id()).await?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| task_error("Check output is unavailable."))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| task_error("Check error output is unavailable."))?;
    let (status, stdout, stderr) =
        tokio::try_join!(child.wait(), bounded_output(stdout), bounded_output(stderr))?;
    let attempt = task.last_mut();
    attempt.worker_pid = None;
    attempt.check_output = Some(safe(&format!("{stdout}\n{stderr}"), OUTPUT_LIMIT));
    Ok((!status.success()).then(|| format!("The configured check exited with {status}.")))
}

async fn bounded_output(mut reader: impl AsyncRead + Unpin) -> std::io::Result<String> {
    let mut output = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let count = reader.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        output.extend_from_slice(
            &buffer[..count.min((OUTPUT_LIMIT / 2).saturating_sub(output.len()))],
        );
    }
    Ok(String::from_utf8_lossy(&output).into_owned())
}

#[tauri::command]
pub(crate) async fn local_task_diff(
    path: String,
    id: String,
    state: State<'_, AppState>,
) -> Result<TaskDiff, AppError> {
    let root = resolve_root(&state, &path)?;
    let task = get(&root, &id).await?;
    let tree = task
        .latest()
        .and_then(|attempt| attempt.tree.as_ref())
        .ok_or_else(|| task_error("There is no saved diff for this attempt."))?;
    let binary = crate::binary::git()?;
    let mut child = std::process::Command::new(binary)
        .current_dir(&root)
        .args([
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            task.base()?,
            tree,
            "--",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut bytes = Vec::new();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| task_error("Git diff output is unavailable."))?;
    let read = stdout
        .take((OUTPUT_LIMIT + 1) as u64)
        .read_to_end(&mut bytes);
    let truncated = bytes.len() > OUTPUT_LIMIT;
    if truncated || read.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    read?;
    if !truncated && !status.success() {
        return Err(task_error("Git could not read the saved diff."));
    }
    bytes.truncate(OUTPUT_LIMIT);
    Ok(TaskDiff {
        patch: safe(&String::from_utf8_lossy(&bytes), OUTPUT_LIMIT),
        truncated,
    })
}

#[cfg(all(test, unix))]
mod tests;
