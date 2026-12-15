use super::{app_database_path, open, project_key, project_root, schema, sync, BUSY_TIMEOUT};
use crate::error::AppError;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{sqlite::SqliteConnectOptions, ConnectOptions, Connection, SqliteConnection};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use uuid::Uuid;

mod mapping;

#[cfg(test)]
mod tests;

const MAPPING_VERSION: i64 = 1;

const IMPORT_PROJECTS_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS legacy_import_projects (
        project_id TEXT PRIMARY KEY NOT NULL,
        locator TEXT UNIQUE NOT NULL,
        imported_at TEXT NOT NULL
    );";

const IMPORT_RECORDS_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS legacy_import_records (
        project_id TEXT NOT NULL REFERENCES legacy_import_projects(project_id),
        kind TEXT NOT NULL,
        id TEXT NOT NULL,
        source_kind TEXT NOT NULL,
        source_path TEXT NOT NULL,
        source_hash TEXT NOT NULL,
        mapping_version INTEGER NOT NULL,
        synthetic BOOLEAN NOT NULL,
        payload TEXT NOT NULL,
        imported_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        PRIMARY KEY (project_id, kind, id)
    );";

struct ImportRecord {
    kind: &'static str,
    id: String,
    source_kind: &'static str,
    source_path: String,
    source_hash: String,
    synthetic: bool,
    payload: serde_json::Value,
}

struct Collected {
    records: Vec<ImportRecord>,
    divergences: Vec<Divergence>,
}

#[derive(Debug, Serialize)]
struct Divergence {
    kind: String,
    sqlite_source: String,
    legacy_path: String,
    sqlite_revision: Option<u64>,
    legacy_revision: Option<u64>,
    detail: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct ImportReport {
    database_path: PathBuf,
    project_id: String,
    project_created: bool,
    dry_run: bool,
    inserted: usize,
    updated: usize,
    unchanged: usize,
    divergences: Vec<Divergence>,
}

pub(crate) fn import(project: &Path, dry_run: bool) -> Result<ImportReport, AppError> {
    import_at(app_database_path(project)?, project, dry_run)
}

pub(super) fn import_at(
    db_path: PathBuf,
    project: &Path,
    dry_run: bool,
) -> Result<ImportReport, AppError> {
    let project = project
        .canonicalize()
        .map_err(|error| AppError::ProjectNotFound(format!("{} ({error})", project.display())))?;
    if !project.is_dir() {
        return Err(AppError::InvalidPath(format!(
            "project must be a directory: {}",
            project.display()
        )));
    }
    let project = project_root(&project);
    let marker = project.join(".loopdeck").join("project.yaml");
    if !marker.is_file() {
        return Err(AppError::ProjectNotFound(format!(
            "no project file at {}",
            marker.display()
        )));
    }
    if project.to_str().is_none() {
        return Err(AppError::InvalidPath(format!(
            "project path is not UTF-8: {}",
            project.display()
        )));
    }
    let locator = project_key(&project);
    sync(move || async move {
        let id = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!("loopdeck:project:{locator}").as_bytes(),
        )
        .to_string();
        if dry_run && !db_path.try_exists()? {
            let collected = collect(&project, &BTreeMap::new())?;
            return Ok(ImportReport {
                database_path: db_path,
                project_id: id,
                project_created: true,
                dry_run,
                inserted: collected.records.len(),
                updated: 0,
                unchanged: 0,
                divergences: collected.divergences,
            });
        }

        if dry_run {
            let options = SqliteConnectOptions::new()
                .filename(&db_path)
                .read_only(true)
                .busy_timeout(BUSY_TIMEOUT);
            let mut connection = options.connect().await.map_err(db_error)?;
            let mut tx = connection.begin().await.map_err(db_error)?;
            if schema::schema_version(&mut tx).await? == 0 {
                return Err(AppError::OperationalStore(
                    "operational store has no initialized schema".into(),
                ));
            }
            let report = import_transaction(&mut tx, &project, &locator, id, db_path, true).await?;
            tx.commit().await.map_err(db_error)?;
            return Ok(report);
        }

        let pool = open(db_path.clone()).await?;
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.map_err(db_error)?;
        for ddl in [IMPORT_PROJECTS_SCHEMA, IMPORT_RECORDS_SCHEMA] {
            sqlx::query(ddl).execute(&mut *tx).await.map_err(db_error)?;
        }
        let report = import_transaction(&mut tx, &project, &locator, id, db_path, false).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(report)
    })
}

async fn import_transaction(
    connection: &mut SqliteConnection,
    project: &Path,
    locator: &str,
    id: String,
    database_path: PathBuf,
    dry_run: bool,
) -> Result<ImportReport, AppError> {
    let current = sqlx::query_as::<_, (String, String)>(
        "SELECT kind, payload FROM operational_documents WHERE project_key = ?1
         AND kind IN ('execution', 'run_plan', 'delivery_handoff', 'delivery_retry')",
    )
    .bind(locator)
    .fetch_all(&mut *connection)
    .await
    .map_err(db_error)?
    .into_iter()
    .collect();
    let tables_initialized: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table'
                        AND name = 'legacy_import_projects')",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(db_error)?;
    let stored_id: Option<String> = if tables_initialized {
        sqlx::query_scalar("SELECT project_id FROM legacy_import_projects WHERE locator = ?1")
            .bind(locator)
            .fetch_optional(&mut *connection)
            .await
            .map_err(db_error)?
    } else {
        None
    };
    let project_created = stored_id.is_none();
    let project_id = stored_id.unwrap_or(id);
    let Collected {
        records,
        divergences,
    } = collect(project, &current)?;
    let timestamp = chrono::Utc::now().to_rfc3339();
    if project_created && !dry_run {
        sqlx::query(
            "INSERT INTO legacy_import_projects (project_id, locator, imported_at)
             VALUES (?1, ?2, ?3)",
        )
        .bind(&project_id)
        .bind(locator)
        .bind(&timestamp)
        .execute(&mut *connection)
        .await
        .map_err(db_error)?;
    }

    let mut report = ImportReport {
        database_path,
        project_id,
        project_created,
        dry_run,
        inserted: 0,
        updated: 0,
        unchanged: 0,
        divergences,
    };
    for mut record in records {
        record.payload.sort_all_objects();
        let payload = record.payload.to_string();
        let changed = if project_created {
            None
        } else {
            sqlx::query_scalar::<_, bool>(
                "SELECT NOT (source_kind = ?4 AND source_path = ?5 AND source_hash = ?6
                             AND mapping_version = ?7 AND synthetic = ?8 AND payload = ?9)
                 FROM legacy_import_records WHERE project_id = ?1 AND kind = ?2 AND id = ?3",
            )
            .bind(&report.project_id)
            .bind(record.kind)
            .bind(&record.id)
            .bind(record.source_kind)
            .bind(&record.source_path)
            .bind(&record.source_hash)
            .bind(MAPPING_VERSION)
            .bind(record.synthetic)
            .bind(&payload)
            .fetch_optional(&mut *connection)
            .await
            .map_err(db_error)?
        };
        match changed {
            None => report.inserted += 1,
            Some(true) => report.updated += 1,
            Some(false) => {
                report.unchanged += 1;
                continue;
            }
        }
        if !dry_run {
            sqlx::query(
                "INSERT INTO legacy_import_records
                    (project_id, kind, id, source_kind, source_path, source_hash,
                     mapping_version, synthetic, payload, imported_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
                 ON CONFLICT(project_id, kind, id) DO UPDATE SET
                    source_kind = excluded.source_kind, source_path = excluded.source_path,
                    source_hash = excluded.source_hash, mapping_version = excluded.mapping_version,
                    synthetic = excluded.synthetic, payload = excluded.payload,
                    updated_at = excluded.updated_at",
            )
            .bind(&report.project_id)
            .bind(record.kind)
            .bind(&record.id)
            .bind(record.source_kind)
            .bind(record.source_path)
            .bind(record.source_hash)
            .bind(MAPPING_VERSION)
            .bind(record.synthetic)
            .bind(payload)
            .bind(&timestamp)
            .execute(&mut *connection)
            .await
            .map_err(db_error)?;
        }
    }
    Ok(report)
}

fn collect(project: &Path, current: &BTreeMap<String, String>) -> Result<Collected, AppError> {
    let collected = mapping::collect(project, current)?;
    let mut keys = BTreeSet::new();
    for record in &collected.records {
        if !keys.insert((record.kind, &record.id)) {
            return Err(AppError::OperationalStore(format!(
                "duplicate imported {} identity {}",
                record.kind, record.id
            )));
        }
    }
    Ok(collected)
}

fn db_error(error: sqlx::Error) -> AppError {
    AppError::OperationalStore(format!("legacy import database: {error}"))
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
