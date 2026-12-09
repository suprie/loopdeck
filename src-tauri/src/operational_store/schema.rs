use crate::error::AppError;
use sqlx::{SqliteConnection, SqlitePool};

#[cfg(test)]
mod tests;

const LEGACY_SCHEMA: &str = include_str!("0001_documents.sql");
const MIGRATIONS: &[&str] = &[LEGACY_SCHEMA, include_str!("0002_records.sql")];
const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

pub(super) async fn migrate(pool: &SqlitePool) -> Result<(), AppError> {
    let version = {
        let mut connection = pool.acquire().await.map_err(store_error)?;
        schema_version(&mut connection).await?
    };
    if version == SCHEMA_VERSION {
        return Ok(());
    }

    // Serialize the version read and the DDL across application processes.
    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(store_error)?;
    let version = schema_version(&mut transaction).await?;

    if version == 1 {
        // The old initializer could record version 1 before creating its document table.
        sqlx::raw_sql(LEGACY_SCHEMA)
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
    }
    for (index, migration) in MIGRATIONS.iter().enumerate().skip(version as usize) {
        sqlx::raw_sql(migration)
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        sqlx::query("UPDATE schema_meta SET version = ? WHERE id = 1")
            .bind(index as i64 + 1)
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
    }
    if version < SCHEMA_VERSION {
        check_integrity(&mut transaction).await?;
    }
    transaction.commit().await.map_err(store_error)
}

async fn schema_version(connection: &mut SqliteConnection) -> Result<i64, AppError> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'schema_meta')",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(store_error)?;
    let version = if exists {
        sqlx::query_scalar("SELECT version FROM schema_meta WHERE id = 1")
            .fetch_optional(connection)
            .await
            .map_err(store_error)?
            .unwrap_or(0)
    } else {
        0
    };
    if !(0..=SCHEMA_VERSION).contains(&version) {
        return Err(AppError::OperationalStore(format!(
            "unsupported schema version {version} (latest supported is {SCHEMA_VERSION})"
        )));
    }
    Ok(version)
}

pub(super) async fn check_integrity(connection: &mut SqliteConnection) -> Result<(), AppError> {
    let result: String = sqlx::query_scalar("PRAGMA integrity_check(1)")
        .fetch_one(&mut *connection)
        .await
        .map_err(store_error)?;
    if result != "ok" {
        return Err(AppError::OperationalStore(format!(
            "SQLite integrity check failed: {result}"
        )));
    }
    let violation: Option<String> = sqlx::query_scalar("PRAGMA foreign_key_check")
        .fetch_optional(connection)
        .await
        .map_err(store_error)?;
    if let Some(table) = violation {
        return Err(AppError::OperationalStore(format!(
            "SQLite foreign key check failed in {table}"
        )));
    }
    Ok(())
}

pub(super) fn store_error(error: sqlx::Error) -> AppError {
    let sqlite_code = error
        .as_database_error()
        .and_then(|error| error.code())
        .and_then(|code| code.parse::<i32>().ok());
    if matches!(sqlite_code.map(|code| code & 0xff), Some(5 | 6)) {
        return AppError::Conflict(format!("operational store is busy: {error}"));
    }
    AppError::OperationalStore(error.to_string())
}
