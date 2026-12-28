//! Central, per-user SQLite store for mutable operational snapshots.
//!
//! Human-authored project files remain in the repository. The first read of a
//! legacy operational document imports it once; subsequent writes stay in the
//! app data directory, shared by the project's managed worktrees.

use crate::error::AppError;
use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
    Row, SqlitePool,
};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use tokio::runtime::{Handle, Runtime, RuntimeFlavor};
use tokio::sync::OnceCell;

pub(crate) mod legacy_import;
pub(crate) mod permission_decisions;
mod schema;

const BUSY_TIMEOUT: Duration = Duration::from_secs(3);

use std::time::Duration;
static RUNTIME: OnceLock<Result<Runtime, std::io::Error>> = OnceLock::new();
pub(crate) static STORE: OperationalStore = OperationalStore {
    pool: OnceCell::const_new(),
};

pub(crate) struct OperationalStore {
    pool: OnceCell<SqlitePool>,
}

pub(crate) fn app_database_path(_project: &Path) -> Result<PathBuf, AppError> {
    #[cfg(test)]
    {
        static TEST_DB: OnceLock<PathBuf> = OnceLock::new();
        return Ok(TEST_DB
            .get_or_init(|| {
                std::env::temp_dir()
                    .join(format!("loopdeck-tests-{}", uuid::Uuid::new_v4()))
                    .join("operational.sqlite3")
            })
            .clone());
    }
    #[cfg(not(test))]
    {
        let dirs =
            directories::ProjectDirs::from("com", "loopdeck", "LoopDeck").ok_or_else(|| {
                AppError::OperationalStore("cannot resolve app data directory".into())
            })?;
        Ok(dirs.data_local_dir().join("operational.sqlite3"))
    }
}

/// Share operational state only between a checkout and its linked worktrees.
pub(crate) fn project_root(path: &Path) -> PathBuf {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    crate::git::linked_main_checkout(&canonical).unwrap_or(canonical)
}

fn project_key(path: &Path) -> String {
    project_root(path).to_string_lossy().into_owned()
}

fn runtime() -> Result<&'static Runtime, AppError> {
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("loopdeck-operational-store")
                .enable_all()
                .build()
        })
        .as_ref()
        .map_err(|error| AppError::OperationalStore(error.to_string()))
}

fn sync<T: Send + 'static, Fut: Future<Output = Result<T, AppError>> + Send + 'static>(
    make_future: impl FnOnce() -> Fut,
) -> Result<T, AppError> {
    block_on(make_future())
}

fn block_on<T: Send + 'static>(
    future: impl Future<Output = Result<T, AppError>> + Send + 'static,
) -> Result<T, AppError> {
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    runtime()?.spawn(async move {
        let _ = sender.send(future.await);
    });
    let receive = || {
        receiver
            .recv()
            .map_err(|_| AppError::OperationalStore("database worker panicked".into()))?
    };
    match Handle::try_current().map(|handle| handle.runtime_flavor()) {
        Ok(RuntimeFlavor::MultiThread) => tokio::task::block_in_place(receive),
        _ => receive(),
    }
}

async fn run<T: Send + 'static>(
    future: impl Future<Output = Result<T, AppError>> + Send + 'static,
) -> Result<T, AppError> {
    let task = runtime()?.spawn(future);
    let _abort_on_cancel = AbortOnDrop(task.abort_handle());
    task.await
        .map_err(|error| AppError::OperationalStore(error.to_string()))?
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) fn initialize() -> Result<(), AppError> {
    block_on(async { STORE.pool().await.map(|_| ()) })
}

impl OperationalStore {
    async fn pool(&'static self) -> Result<&'static SqlitePool, AppError> {
        if let Some(pool) = self.pool.get() {
            return Ok(pool);
        }
        runtime()?
            .spawn(
                self.pool
                    .get_or_try_init(|| async { open(app_database_path(Path::new(""))?).await }),
            )
            .await
            .map_err(|error| AppError::OperationalStore(error.to_string()))?
    }
}

async fn open(path: PathBuf) -> Result<SqlitePool, AppError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(BUSY_TIMEOUT);
    let deadline = tokio::time::Instant::now() + BUSY_TIMEOUT;
    let pool = loop {
        let connection = SqlitePoolOptions::new()
            .max_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(options.clone());
        match tokio::time::timeout_at(deadline, connection).await {
            Ok(Ok(pool)) => break pool,
            Err(_) => {
                return Err(AppError::Conflict("operational store is busy".into()));
            }
            Ok(Err(error)) => {
                let error = schema::store_error(error);
                if !matches!(error, AppError::Conflict(_)) {
                    return Err(error);
                }
                let retry = tokio::time::Instant::now() + Duration::from_millis(10);
                if retry >= deadline {
                    return Err(error);
                }
                tokio::time::sleep_until(retry).await;
            }
        }
    };
    schema::migrate(&pool).await?;
    Ok(pool)
}

/// Read an operational snapshot, importing `legacy_path` exactly once when
/// the central record does not yet exist. The legacy file is never rewritten.
pub(crate) fn load_document(
    project: &Path,
    kind: &str,
    legacy_path: &Path,
) -> Result<Option<String>, AppError> {
    let project = project.to_path_buf();
    let kind = kind.to_owned();
    let legacy_path = legacy_path.to_path_buf();
    block_on(load_document_on_store(project, kind, legacy_path))
}

pub(crate) async fn load_document_async(
    project: &Path,
    kind: &str,
    legacy_path: &Path,
) -> Result<Option<String>, AppError> {
    run(load_document_on_store(
        project.to_path_buf(),
        kind.to_owned(),
        legacy_path.to_path_buf(),
    ))
    .await
}

async fn load_document_on_store(
    project: PathBuf,
    kind: String,
    legacy_path: PathBuf,
) -> Result<Option<String>, AppError> {
    let pool = STORE.pool().await?;
    let key = project_key(&project);
    let existing = sqlx::query(
        "SELECT payload FROM operational_documents WHERE project_key = ?1 AND kind = ?2",
    )
    .bind(&key)
    .bind(&kind)
    .fetch_optional(pool)
    .await
    .map_err(|error| AppError::OperationalStore(error.to_string()))?
    .map(|row| row.try_get::<String, _>(0))
    .transpose()
    .map_err(|error| AppError::OperationalStore(error.to_string()))?;
    if existing.is_some() {
        return Ok(existing);
    }
    let project_root = PathBuf::from(&key);
    let legacy_kind = kind.clone();
    let Some((source_path, payload)) = tokio::task::spawn_blocking(move || {
        let canonical_project = project.canonicalize().ok();
        let legacy_relative = legacy_path
            .strip_prefix(&project)
            .ok()
            .or_else(|| legacy_path.strip_prefix(canonical_project.as_ref()?).ok())
            .unwrap_or(&legacy_path);
        let legacy_path = project_root.join(legacy_relative);
        if !legacy_path.exists() {
            return Ok(None);
        }
        let payload = match legacy_kind.as_str() {
            "execution" => {
                serde_yaml::to_string(&crate::execution::load_from_path(&legacy_path)?.state)?
            }
            "run_plan" => crate::runplan::read_legacy_contents(&legacy_path)?,
            _ => crate::limits::read_bounded_to_string(&legacy_path, 2 * 1024 * 1024)?,
        };
        Ok::<_, AppError>(Some((legacy_path.to_string_lossy().into_owned(), payload)))
    })
    .await
    .map_err(|error| AppError::OperationalStore(error.to_string()))??
    else {
        return Ok(None);
    };
    let imported_at = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT OR IGNORE INTO operational_documents
             (project_key, kind, payload, source_path, imported_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
    )
    .bind(&key)
    .bind(&kind)
    .bind(payload)
    .bind(source_path)
    .bind(imported_at)
    .execute(pool)
    .await
    .map_err(|error| AppError::OperationalStore(error.to_string()))?;
    let row = sqlx::query(
        "SELECT payload FROM operational_documents WHERE project_key = ?1 AND kind = ?2",
    )
    .bind(&key)
    .bind(kind)
    .fetch_one(pool)
    .await
    .map_err(|error| AppError::OperationalStore(error.to_string()))?;
    let imported: String = row
        .try_get(0)
        .map_err(|error| AppError::OperationalStore(error.to_string()))?;
    Ok(Some(imported))
}

pub(crate) fn save_document(project: &Path, kind: &str, payload: &str) -> Result<(), AppError> {
    block_on(save_document_on_store(
        project.to_path_buf(),
        kind.to_owned(),
        payload.to_owned(),
    ))
}

pub(crate) fn update_document(
    project: &Path,
    kind: &str,
    legacy_path: &Path,
    update: impl FnOnce(Option<&str>) -> Result<String, AppError> + Send + 'static,
) -> Result<(), AppError> {
    let project = project.to_path_buf();
    let kind = kind.to_owned();
    let legacy_path = legacy_path.to_path_buf();
    block_on(async move {
        load_document_on_store(project.clone(), kind.clone(), legacy_path).await?;
        update_current_document_on_store(project, kind, update).await
    })
}

pub(crate) async fn load_current_document_async(
    project: &Path,
    kind: &str,
) -> Result<Option<String>, AppError> {
    let project = project.to_path_buf();
    let kind = kind.to_owned();
    run(async move {
        let pool = STORE.pool().await?;
        sqlx::query_scalar(
            "SELECT payload FROM operational_documents WHERE project_key = ?1 AND kind = ?2",
        )
        .bind(project_key(&project))
        .bind(kind)
        .fetch_optional(pool)
        .await
        .map_err(|error| AppError::OperationalStore(error.to_string()))
    })
    .await
}

pub(crate) async fn update_current_document_async(
    project: &Path,
    kind: &str,
    update: impl FnOnce(Option<&str>) -> Result<String, AppError> + Send + 'static,
) -> Result<(), AppError> {
    run(update_current_document_on_store(
        project.to_path_buf(),
        kind.to_owned(),
        update,
    ))
    .await
}

async fn update_current_document_on_store(
    project: PathBuf,
    kind: String,
    update: impl FnOnce(Option<&str>) -> Result<String, AppError> + Send,
) -> Result<(), AppError> {
    let pool = STORE.pool().await?;
    let key = project_key(&project);
    let mut tx = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|error| AppError::OperationalStore(error.to_string()))?;
    let prior: Option<String> = sqlx::query_scalar(
        "SELECT payload FROM operational_documents WHERE project_key = ?1 AND kind = ?2",
    )
    .bind(&key)
    .bind(&kind)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| AppError::OperationalStore(error.to_string()))?;
    let payload = update(prior.as_deref())?;
    sqlx::query(
        "INSERT INTO operational_documents (project_key, kind, payload, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(project_key, kind) DO UPDATE SET payload = excluded.payload,
            updated_at = excluded.updated_at",
    )
    .bind(key)
    .bind(kind)
    .bind(payload)
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(&mut *tx)
    .await
    .map_err(|error| AppError::OperationalStore(error.to_string()))?;
    tx.commit()
        .await
        .map_err(|error| AppError::OperationalStore(error.to_string()))
}

pub(crate) fn save_revisioned_document(
    project: &Path,
    kind: &str,
    payload: &str,
    expected_revision: u64,
) -> Result<(), AppError> {
    block_on(save_revisioned_document_on_store(
        project.to_path_buf(),
        kind.to_owned(),
        payload.to_owned(),
        expected_revision,
    ))
}

pub(crate) async fn save_revisioned_document_async(
    project: &Path,
    kind: &str,
    payload: &str,
    expected_revision: u64,
) -> Result<(), AppError> {
    run(save_revisioned_document_on_store(
        project.to_path_buf(),
        kind.to_owned(),
        payload.to_owned(),
        expected_revision,
    ))
    .await
}

async fn save_revisioned_document_on_store(
    project: PathBuf,
    kind: String,
    payload: String,
    expected_revision: u64,
) -> Result<(), AppError> {
    let pool = STORE.pool().await?;
    let mut tx = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|error| AppError::OperationalStore(error.to_string()))?;
    let key = project_key(&project);
    let current = sqlx::query(
        "SELECT payload FROM operational_documents WHERE project_key = ?1 AND kind = ?2",
    )
    .bind(&key)
    .bind(&kind)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| AppError::OperationalStore(error.to_string()))?;
    let actual = current
        .map(|row| row.try_get::<String, _>(0))
        .transpose()
        .map_err(|error| AppError::OperationalStore(error.to_string()))?
        .map(|yaml| {
            let state = serde_yaml::from_str::<crate::execution::ExecutionState>(&yaml).map_err(
                |error| {
                    AppError::OperationalStore(format!(
                        "cannot verify stored execution revision: {error}"
                    ))
                },
            )?;
            crate::execution::check_schema_version(
                state.schema_version,
                "the operational database",
            )?;
            Ok::<u64, AppError>(state.revision)
        })
        .transpose()?
        .unwrap_or(0);
    if actual != expected_revision {
        return Err(AppError::Conflict(format!(
            "execution state changed before this write (expected revision {expected_revision}, found {actual} in central store); reload and retry."
        )));
    }
    sqlx::query(
        "INSERT INTO operational_documents
         (project_key, kind, payload, source_path, imported_at, updated_at)
         VALUES (?1, ?2, ?3, NULL, NULL, ?4)
         ON CONFLICT(project_key, kind) DO UPDATE SET payload = excluded.payload,
             updated_at = excluded.updated_at",
    )
    .bind(key)
    .bind(kind)
    .bind(payload)
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(&mut *tx)
    .await
    .map_err(|error| AppError::OperationalStore(error.to_string()))?;
    tx.commit()
        .await
        .map_err(|error| AppError::OperationalStore(error.to_string()))
}

pub(crate) async fn save_document_async(
    project: &Path,
    kind: &str,
    payload: &str,
) -> Result<(), AppError> {
    run(save_document_on_store(
        project.to_path_buf(),
        kind.to_owned(),
        payload.to_owned(),
    ))
    .await
}

async fn save_document_on_store(
    project: PathBuf,
    kind: String,
    payload: String,
) -> Result<(), AppError> {
    save_document_at(STORE.pool().await?, project, kind, payload).await
}

async fn save_document_at(
    pool: &SqlitePool,
    project: PathBuf,
    kind: String,
    payload: String,
) -> Result<(), AppError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|error| AppError::OperationalStore(error.to_string()))?;
    sqlx::query(
        "INSERT INTO operational_documents
         (project_key, kind, payload, source_path, imported_at, updated_at)
         VALUES (?1, ?2, ?3, NULL, NULL, ?4)
         ON CONFLICT(project_key, kind) DO UPDATE SET payload = excluded.payload,
             updated_at = excluded.updated_at",
    )
    .bind(project_key(&project))
    .bind(kind)
    .bind(payload)
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(&mut *tx)
    .await
    .map_err(|error| AppError::OperationalStore(error.to_string()))?;
    tx.commit()
        .await
        .map_err(|error| AppError::OperationalStore(error.to_string()))
}

pub(crate) fn has_document(project: &Path, kind: &str) -> Result<bool, AppError> {
    let project = project.to_path_buf();
    let kind = kind.to_owned();
    block_on(async move {
        let pool = STORE.pool().await?;
        sqlx::query("SELECT 1 FROM operational_documents WHERE project_key = ?1 AND kind = ?2")
            .bind(project_key(&project))
            .bind(kind)
            .fetch_optional(pool)
            .await
            .map(|row| row.is_some())
            .map_err(|error| AppError::OperationalStore(error.to_string()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    pub(super) fn temp_dir(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("loopdeck-store-{label}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn document_calls_reuse_the_initialized_sqlite_connection() {
        let root = temp_dir("reuse");

        sync({
            move || async move {
                sqlx::raw_sql(
                    "CREATE TEMP TABLE operational_store_probe (kind TEXT NOT NULL);
                     CREATE TEMP TRIGGER operational_store_probe_insert
                     AFTER INSERT ON main.operational_documents BEGIN
                         INSERT INTO operational_store_probe VALUES (new.kind);
                     END;
                     CREATE TEMP TABLE schema_meta (id INTEGER, version INTEGER);
                     INSERT INTO temp.schema_meta VALUES (1, -1);",
                )
                .execute(STORE.pool().await?)
                .await
                .map_err(|error| AppError::OperationalStore(error.to_string()))?;
                Ok(())
            }
        })
        .unwrap();

        let kind = uuid::Uuid::new_v4().to_string();
        save_document(&root, &kind, "payload").unwrap();
        assert_eq!(
            load_document(&root, &kind, &root.join("missing"))
                .unwrap()
                .as_deref(),
            Some("payload")
        );

        let captured = sync({
            let kind = kind.clone();
            move || async move {
                let pool = STORE.pool().await?;
                let captured: Option<String> = sqlx::query_scalar(
                    "SELECT kind FROM temp.operational_store_probe WHERE kind = ?1",
                )
                .bind(kind)
                .fetch_optional(pool)
                .await
                .map_err(|error| AppError::OperationalStore(error.to_string()))?;
                sqlx::raw_sql(
                    "DROP TABLE temp.schema_meta;
                     DROP TRIGGER temp.operational_store_probe_insert;
                     DROP TABLE temp.operational_store_probe;",
                )
                .execute(pool)
                .await
                .map_err(|error| AppError::OperationalStore(error.to_string()))?;
                Ok(captured)
            }
        })
        .unwrap();
        assert_eq!(captured.as_deref(), Some(kind.as_str()));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn import_is_idempotent_and_does_not_modify_legacy_file() {
        let root = temp_dir("import");
        let project = root.join("repo");
        fs::create_dir_all(project.join(".loopdeck")).unwrap();
        let legacy = project.join(".loopdeck/run-plan.yaml");
        fs::write(&legacy, "original plan").unwrap();
        assert_eq!(
            load_document(&project, "fixture", &legacy)
                .unwrap()
                .as_deref(),
            Some("original plan")
        );
        fs::write(&legacy, "changed source must not overwrite import").unwrap();
        assert_eq!(
            load_document(&project, "fixture", &legacy)
                .unwrap()
                .as_deref(),
            Some("original plan")
        );
        assert_eq!(
            fs::read_to_string(legacy).unwrap(),
            "changed source must not overwrite import"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn sync_callers_and_concurrent_async_updates_share_the_store() {
        let project = temp_dir("concurrent");
        let legacy = project.join("unused.yaml");
        save_document(&project, "counter", "0").unwrap();

        let mut updates = tokio::task::JoinSet::new();
        for _ in 0..16 {
            let project = project.clone();
            updates.spawn(async move {
                update_current_document_async(&project, "counter", |prior| {
                    let value = prior.unwrap().parse::<u32>().unwrap();
                    Ok((value + 1).to_string())
                })
                .await
                .unwrap();
            });
        }
        while let Some(result) = updates.join_next().await {
            result.unwrap();
        }

        assert_eq!(
            load_document(&project, "counter", &legacy)
                .unwrap()
                .as_deref(),
            Some("16")
        );
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn worktree_identity_resolves_to_shared_git_root() {
        let root = temp_dir("worktree");
        let repo = root.join("repo");
        let worktree = root.join("managed");
        fs::create_dir_all(&repo).unwrap();
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap();
        assert!(status.success());
        fs::write(repo.join("README.md"), "fixture\n").unwrap();
        for args in [
            vec!["config", "user.email", "loopdeck-test@example.invalid"],
            vec!["config", "user.name", "LoopDeck Test"],
            vec!["add", "README.md"],
            vec!["commit", "-qm", "fixture"],
        ] {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .status()
                .unwrap();
            assert!(status.success());
        }
        let status = std::process::Command::new("git")
            .args([
                "worktree",
                "add",
                "-qb",
                "managed",
                worktree.to_str().unwrap(),
            ])
            .current_dir(&repo)
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(project_root(&repo), project_root(&worktree));
        let _ = fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod contention_tests;
