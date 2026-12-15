---
artifact: store-perf-once-schema-init
author_role: planner
phase: store-perf/once-schema-init
type: report
output_type: code-branch
created: 2026-12-10
summary: The operational store reuses an initialized SQLite pool across document operations.
---

## Summary

The operational store opens its pool on first use. It publishes the pool after schema setup and version validation succeed.

The store keeps its Tokio runtime alive so SQLx can return connections to the pool between synchronous calls.

## Requirements

- R1. Apply foreign-key enforcement, WAL mode, and the three-second busy timeout when SQLx opens a connection.
- R2. Run schema setup and version validation in one transaction during pool initialization.
- R3. Reuse the initialized pool for all operational document reads and writes.
- R4. Allow a later call to retry failed initialization.

## Constraints

- C1. Preserve legacy YAML import and updates that check the expected revision.
- C2. Keep test databases separate from the application database.

## Non-Goals

- Change the operational schema or YAML formats.
- Change Tauri commands, status events, or transition rules.
