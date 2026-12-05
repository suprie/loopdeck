---
prd: prd-low-ceremony-ai-workflow
epic: ai-workflow-streamlining
milestone: "0.6.0"
status: proposed
description: >
  Make LoopDeck immediately useful for any AI-assisted project by supporting
  PRD-free quick tasks, surfacing git and external CLI AI activity, and
  unifying overlapping run and agent UI surfaces.
order: 30
---

# PRD — Low-Ceremony AI Workflow

## Overview

Lower the onboarding and daily-usage barrier so developers get immediate value
managing AI-assisted repositories—even when they do not author `docs/epics/`
PRDs upfront or run every AI prompt inside LoopDeck.

## Problem Statement

Today, LoopDeck's strongest features (isolated worktree runs, phase tracking,
night runs, morning reports) assume the user structures work into
`Epic -> PRD -> Phase -> Loop` markdown files with strict frontmatter and runs
agents exclusively inside LoopDeck. Users who work ad-hoc, use external AI
tools (Claude Code CLI, Codex CLI, Cursor, etc.), or open a project drawer for
the first time face both high upfront ceremony and overlapping UI surfaces
(`RunQueuePanel` vs `PlanTonightWizard`/`NightRunTab`/`MorningReportTab`, and
`/agent` vs drawer `Worker activity`).

## Goals

| Priority | Goal |
|---|---|
| P0 | Allow launching a single isolated worktree AI task from a one-line prompt or issue without creating an `Epic` or `PRD`. |
| P0 | Surface recent git commits, active branches/worktrees, and unreviewed diffs in the project Overview so users immediately see what AI changed. |
| P0 | Consolidate `RunQueuePanel` and `PlanTonightWizard`/`NightRunTab`/`MorningReportTab` into one unified queue/run/report experience. |
| P1 | Discover and display external local Claude Code / Codex CLI session transcripts read-only in project activity. |
| P1 | Align `/agent` (`AgentRunner`) and drawer `Worker activity` onto one shared session component tree. |
| P2 | Replace macOS-specific UI copy and file-manager labels with OS-aware equivalents. |

## Non-Goals

- Replacing the structured `Epic -> PRD -> Phase -> Loop` workflow for users who
  want multi-phase planning.
- Building bidirectional cloud integrations with Jira, Linear, or GitHub
  Projects in this PRD.
- Writing to external AI tools' private session directories.

## Design

_Design stub — quick-task storage model (ephemeral run record vs synthetic
ad-hoc phase), external transcript discovery paths, and unified run/agent tab
wireframes to be resolved before implementation._

## Phases

### Phase 1 — Zero-ceremony task and AI change capture

- [ ] `low-ceremony/quick-task-launch` Add a quick-task launcher that starts an isolated worktree agent run from a one-line prompt or pasted issue without requiring an `Epic` or `PRD` file.
- [ ] `low-ceremony/git-ai-summary-timeline` Surface recent git commits, active LoopDeck/external worktrees, and diff stats in the project Overview tab.
- [ ] `low-ceremony/ingest-external-sessions` Discover local external Claude Code and Codex CLI transcripts matching a project path and display them read-only in project activity.

### Phase 2 — Unify overlapping run and agent surfaces

- [ ] `low-ceremony/merge-run-queue-surfaces` Consolidate `RunQueuePanel` with `PlanTonightWizard`, `NightRunTab`, and `MorningReportTab` so queue planning, live runs, and reports share one canonical UI.
- [ ] `low-ceremony/unify-agent-entry-points` Share one canonical session/approval component tree and state contract between `/agent` (`AgentRunner`) and the project drawer's `Worker activity` tab.

### Phase 3 — Cross-platform polish and verification

- [ ] `low-ceremony/platform-neutral-copy` Replace hardcoded macOS copy (`"on this Mac"`, macOS-only phrasing) with platform-aware labels across Dashboard and drawer actions.
- [ ] `low-ceremony/verify-e2e-flows` Verify quick-task execution, git/external session visibility, and unified run/agent views with Rust unit tests and frontend build/smoke checks.

## Open Questions

- Should quick-task runs use `RunPlan` with an ad-hoc flag so they share the
  existing verification/PR delivery pipeline automatically, or a lighter
  single-turn record?
- Which local transcript paths and retention limits should external session
  discovery scan for Claude Code and Codex CLI?
