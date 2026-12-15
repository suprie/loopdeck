---
artifact: operational-store-import-legacy
author_role: planner
phase: operational-store/import-legacy
type: report
created: 2026-12-09
summary: Import legacy run evidence with stable IDs, source provenance, repeatable writes, and full run-plan compatibility.
---

## Summary

Use `loopdeck store import --path <project> --dry-run` to compare sources and preview record counts. Use `loopdeck store import --path <project>` to write import records. The JSON report includes the database path, record counts, and divergence diagnostics.

The importer writes to `legacy_import_projects` and `legacy_import_records`. The backup procedure is in `docs/epics/execution-foundations/operational-store-decision.md`. The import fixtures are in `src-tauri/src/operational_store/legacy_import/tests.rs`.

## Requirements

- R1. Select the current SQLite document for queued and execution snapshots when it exists. Use legacy YAML as the source when the SQLite document is absent.
- R2. Report source differences with both locators and any available execution revisions. Report an unreadable legacy snapshot when a usable SQLite document takes precedence.
- R3. Preserve every field emitted by the current `RunPlan` serializer. The `run_plan` snapshot contains the round-trip YAML in its `yaml` payload field.
- R4. Preserve queued, multi-agent, phase, and provider session identities. Generate deterministic IDs for the project and interactive transcripts that lack run IDs.
- R5. Record the source kind, path, SHA-256 digest, mapping version, and import time. Mark synthetic identities in the record.
- R6. Commit the imported records together in one SQLite transaction. An unchanged repeat import adds zero records and updates zero records.
- R7. Preserve archived session transcripts and delivery evidence. Treat process status from imported evidence as unknown.

## Constraints

- C1. Read import inputs from the canonical project checkout. Preserve the source files byte for byte.
- C2. Keep import on the explicit CLI path during the pilot. Gate any default read-path change on the pilot comparison.
- C3. Take a backup before import. Keep the backup and its source hash manifest outside the checkout.

## Non-Goals

- Migration of authored specs or decisions.
- Changes to permission or delivery gates.
- Deletion of legacy files.
