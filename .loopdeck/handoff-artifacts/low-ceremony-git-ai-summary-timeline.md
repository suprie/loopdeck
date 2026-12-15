---
artifact: low-ceremony-git-ai-summary-timeline
author_role: planner
phase: low-ceremony/git-ai-summary-timeline
type: plan
output_type: code-branch
created: 2026-12-13
summary: Show recent Git commits, active worktrees, and local diff stats in the project Overview.
---

## Summary

The project Overview shows live Git activity in the Repository Activity section. The Rust command `get_project_git_activity` supplies the data through the typed frontend wrapper.

## Requirements

- R1. Show up to 10 recent commits from local branches and active detached worktree heads. Show each commit's hash, subject, and commit time.
- R2. List the project checkout and active linked worktrees. Show each path and branch or detached HEAD state. Label managed checkouts under `.loopdeck/runs` as LoopDeck and other linked checkouts as External.
- R3. Show changed file counts and net line totals against each checkout's HEAD. Include untracked files in file counts. Include staged and unstaged tracked changes in line totals.
- R4. Load Git data when Overview opens. Let users refresh it and show loading, empty, unavailable, and clean states.

## Constraints

- C1. Resolve the requested path against the local project registry. Read Git data from that project and its Git-reported worktrees.
- C2. Use local Git reads. Exclude bare and stale worktree entries. Keep unavailable diff stats distinct from clean stats.
- C3. Return a `commits` array of `hash`, `subject`, and `committed_at` records. Return a `worktrees` array of `path`, nullable `branch`, `kind`, and nullable `changes` records.
- C4. Use `project`, `loopdeck`, or `external` for `kind`. Include `files`, `added`, and `deleted` when `changes` is available.

## Non-Goals

- Quick task launch and external transcript discovery belong to sibling loops.
- The existing structured planning workflow and run controls are outside this loop.
