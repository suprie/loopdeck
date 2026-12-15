---
artifact: operational-store-create-schema
author_role: planner
phase: operational-store/create-schema
type: plan
output_type: code-branch
created: 2026-12-09
summary: Versioned SQLite schema, migration and integrity checks, and an external backup procedure for the operational store.
---

## Summary

The operational store uses schema version 2 in the existing per-user `operational.sqlite3` database. The schema gives later phases a place to store normalized records. Read the migration source under `src-tauri/src/operational_store/` before adding store writers.

## Requirements

1. R1. Open the database through the existing operational store module. The runner creates a fresh database or upgrades a version 1 database in a transaction.
2. R2. Keep existing `operational_documents` rows and their source metadata during migration.
3. R3. Store stable project IDs separately from project locators. Retain the original run and spec phase IDs during import.
4. R4. Use the schema keys for phase attempts, sessions, decisions, and delivery evidence. These keys retain history and link records to their run.
5. R5. Record command keys and import provenance with the keys in `0002_records.sql`. Use one transaction for each later transition and its related records.
6. R6. Check SQLite integrity and foreign keys before a migration commits. Follow `operational-store-backup.md` to check restored snapshots.
7. R7. Create a timestamped backup outside the repository before legacy import. Verify the SHA-256 manifest before a rollback.
8. R8. Preserve the `RunPlan` and `RunPhase` YAML shapes for compatibility export. The field rules are in `migration-map.md`.

## Constraints

1. C1. Keep authored project files, specifications, and decisions in the repository. Keep legacy operational files available for comparison and rollback.
2. C2. Keep existing readers until the pilot proves that the new projection agrees with the compatibility data.

## Non-Goals

- Representative legacy import and provenance population belong to `operational-store/import-legacy`.
- Transition routing, restart reconciliation, and pilot read changes belong to later loops.
