use super::*;
use crate::operational_store::{open, tests::temp_dir};
use sqlx::sqlite::SqliteConnectOptions;
use std::path::Path;

async fn raw_pool(path: &Path) -> SqlitePool {
    SqlitePool::connect_with(
        SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true),
    )
    .await
    .unwrap()
}

async fn version(pool: &SqlitePool) -> i64 {
    sqlx::query_scalar("SELECT version FROM schema_meta WHERE id = 1")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn upgrades_version_one_without_changing_the_legacy_snapshot() {
    let dir = temp_dir("upgrade");
    let path = dir.join("store.sqlite3");
    let old = raw_pool(&path).await;
    sqlx::raw_sql(LEGACY_SCHEMA).execute(&old).await.unwrap();
    sqlx::raw_sql(
        "UPDATE schema_meta SET version = 1;
         INSERT INTO operational_documents VALUES
            ('repo', 'run_plan', 'old snapshot', 'run-plan.yaml', 'imported', 'updated');",
    )
    .execute(&old)
    .await
    .unwrap();
    old.close().await;

    let upgraded = open(path.clone()).await.unwrap();
    let snapshot: (String, String, String, String) = sqlx::query_as(
        "SELECT payload, source_path, imported_at, updated_at FROM operational_documents
         WHERE project_key = 'repo' AND kind = 'run_plan'",
    )
    .fetch_one(&upgraded)
    .await
    .unwrap();
    assert_eq!(snapshot.0, "old snapshot");
    assert_eq!(snapshot.1, "run-plan.yaml");
    assert_eq!(snapshot.2, "imported");
    assert_eq!(snapshot.3, "updated");
    assert_eq!(version(&upgraded).await, SCHEMA_VERSION);
    upgraded.close().await;

    let reopened = open(path).await.unwrap();
    assert_eq!(version(&reopened).await, SCHEMA_VERSION);
    reopened.close().await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn concurrent_openers_migrate_a_new_database_once() {
    let dir = temp_dir("concurrent-open");
    let path = dir.join("store.sqlite3");
    let (first, second) = tokio::join!(open(path.clone()), open(path));
    let first = first.unwrap();
    let second = second.unwrap();
    assert_eq!(version(&first).await, SCHEMA_VERSION);
    assert_eq!(version(&second).await, SCHEMA_VERSION);
    first.close().await;
    second.close().await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn migration_failure_rolls_back_ddl_and_keeps_the_previous_version() {
    let dir = temp_dir("failed-upgrade");
    let path = dir.join("store.sqlite3");
    let old = raw_pool(&path).await;
    sqlx::raw_sql(LEGACY_SCHEMA).execute(&old).await.unwrap();
    sqlx::raw_sql("UPDATE schema_meta SET version = 1; CREATE TABLE decisions (id INTEGER);")
        .execute(&old)
        .await
        .unwrap();
    old.close().await;

    assert!(open(path.clone()).await.is_err());

    let old = raw_pool(&path).await;
    assert_eq!(version(&old).await, 1);
    let tables: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")
            .fetch_all(&old)
            .await
            .unwrap();
    assert_eq!(
        tables,
        ["decisions", "operational_documents", "schema_meta"]
    );
    old.close().await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn newer_schema_is_rejected_without_creating_tables() {
    let dir = temp_dir("newer-version");
    let path = dir.join("store.sqlite3");
    let newer = raw_pool(&path).await;
    sqlx::raw_sql(
        "CREATE TABLE schema_meta (id INTEGER PRIMARY KEY, version INTEGER NOT NULL);
         INSERT INTO schema_meta VALUES (1, 99);",
    )
    .execute(&newer)
    .await
    .unwrap();
    newer.close().await;

    let error = open(path.clone()).await.unwrap_err();
    assert!(error.to_string().contains("unsupported schema version 99"));
    let newer = raw_pool(&path).await;
    assert_eq!(version(&newer).await, 99);
    let tables: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_schema WHERE type = 'table'")
            .fetch_all(&newer)
            .await
            .unwrap();
    assert_eq!(tables, ["schema_meta"]);
    newer.close().await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_schema_supports_atomic_changes_and_rejects_duplicate_command_keys() {
    let dir = temp_dir("transaction");
    let pool = open(dir.join("store.sqlite3")).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO projects VALUES ('project', '/checkout');
         INSERT INTO runs VALUES ('run', 'project', 'queued', 'running', 0, 'created');
         INSERT INTO phases VALUES ('run', 'spec/phase', 0, 'running', 'created');",
    )
    .execute(&pool)
    .await
    .unwrap();

    let mut transaction = pool.begin().await.unwrap();
    sqlx::raw_sql(
        "UPDATE runs SET revision = 1, status = 'delivered' WHERE id = 'run';
         INSERT INTO decisions (run_id, id, phase_id, phase_attempt, status, updated_at)
            VALUES ('run', 'request', 'spec/phase', 0, 'answered', 'first');
         INSERT INTO delivery_evidence (run_id, id, phase_id, phase_attempt, status, updated_at)
            VALUES ('run', 'delivery', 'spec/phase', 0, 'verified', 'first');
         INSERT INTO applied_commands VALUES ('run', 'command', 1);",
    )
    .execute(&mut *transaction)
    .await
    .unwrap();
    transaction.commit().await.unwrap();

    let mut retry = pool.begin().await.unwrap();
    let error = sqlx::raw_sql(
        "UPDATE runs SET revision = 2 WHERE id = 'run';
         INSERT INTO decisions (run_id, id, status, updated_at)
            VALUES ('run', 'duplicate-decision', 'answered', 'second');
         INSERT INTO delivery_evidence (run_id, id, status, updated_at)
            VALUES ('run', 'duplicate-delivery', 'verified', 'second');
         INSERT INTO applied_commands VALUES ('run', 'command', 2);",
    )
    .execute(&mut *retry)
    .await
    .unwrap_err();
    assert!(error.as_database_error().unwrap().is_unique_violation());
    retry.rollback().await.unwrap();

    let state: (i64, String, String, String) = sqlx::query_as(
        "SELECT revision, runs.status, decisions.id, delivery_evidence.id
         FROM runs
         JOIN decisions ON decisions.run_id = runs.id
         JOIN delivery_evidence ON delivery_evidence.run_id = runs.id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        state,
        (1, "delivered".into(), "request".into(), "delivery".into())
    );
    let outcomes: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM decisions) + (SELECT COUNT(*) FROM delivery_evidence)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(outcomes, 2);
    pool.close().await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn connection_enforces_foreign_keys_and_integrity_check_detects_orphans() {
    let dir = temp_dir("integrity");
    let pool = open(dir.join("store.sqlite3")).await.unwrap();
    let mut connection = pool.acquire().await.unwrap();
    let orphan = "INSERT INTO phases VALUES ('missing', 'spec/phase', 0, 'queued', 'created')";
    let error = sqlx::query(orphan)
        .execute(&mut *connection)
        .await
        .unwrap_err();
    assert!(error
        .as_database_error()
        .unwrap()
        .is_foreign_key_violation());
    check_integrity(&mut connection).await.unwrap();

    sqlx::query("PRAGMA foreign_keys = OFF")
        .execute(&mut *connection)
        .await
        .unwrap();
    sqlx::query(orphan).execute(&mut *connection).await.unwrap();
    let error = check_integrity(&mut connection).await.unwrap_err();
    assert!(error
        .to_string()
        .contains("foreign key check failed in phases"));
    drop(connection);
    pool.close().await;
    let _ = std::fs::remove_dir_all(dir);
}
