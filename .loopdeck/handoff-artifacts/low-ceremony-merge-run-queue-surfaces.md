---
artifact: low-ceremony-merge-run-queue-surfaces
author_role: planner
phase: low-ceremony/merge-run-queue-surfaces
type: report
output_type: code-branch
created: 2026-12-13
summary: One project Runs view hosts plan creation, live run controls, morning reports, and delivery reports.
cites: []
---

## Summary

The project drawer has one Runs view with Plan, Live, and Reports sections. The drawer shares its run status snapshot with Runs and Overview.

## Requirements

- R1. Plan tonight opens Plan. Epics passes the selected phase IDs to the same planning form.
- R2. Plan can save the queue for later or continue through interviews and consent. A successful start opens Live.
- R3. The rail moon opens Live. Live shows phase status, budget usage, execution activity, and run controls.
- R4. The rail sun opens Reports. The sun clears after the matching completed morning report loads.
- R5. Overview run actions open Live or Reports. Loops links to the delivery report in Reports.
- R6. Live and Reports share the parked question and retry controls.

## Constraints

- C1. Pending input on a rail door opens Worker activity first.
- C2. Waiting phases keep a run in Live. They do not make the morning report ready.
- C3. A running project cannot create a replacement plan from Plan.

## Non-Goals

- Changes to the run executor, storage, or Tauri command contract.
- Changes to the separate agent entry point consolidation.
