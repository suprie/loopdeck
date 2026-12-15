---
artifact: low-ceremony-platform-neutral-copy
author_role: planner
phase: low-ceremony/platform-neutral-copy
type: report
output_type: code-branch
created: 2026-12-13
summary: Dashboard uses device-neutral copy and the project drawer labels its folder action for the current platform.
---

## Summary

The Dashboard footer says “All project data stays on this device” (`src/components/dashboard/Dashboard.tsx:141`).
The drawer uses the WebView user agent to choose the folder action label (`src/components/detail/ProjectDrawer.tsx:804`).
The production frontend build passed. All 45 frontend tests passed.

## Requirements

- R1: Use the same local-data message on every platform.
- R2: Show “Open in Finder” on macOS and “Open in File Explorer” on Windows.
- R3: Show “Open folder” on Linux or when the platform is unknown.

## Constraints

- C1: Use the existing folder action handler for all labels.
- C2: Platform tests use user-agent fixtures in `tests/frontend/platformCopy.test.mjs`.
