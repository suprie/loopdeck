# Selasar desktop app

Read [AGENTS.md](AGENTS.md) for the IPC module map, storage architecture, and product naming.

## Development Commands

```bash
# Install dependencies
npm install

# Run in development mode (hot reload)
npm run tauri dev

# Build for production
npm run tauri build

# Rust tests
cd src-tauri && cargo test

# Rust lint
cd src-tauri && cargo clippy

# Frontend type-check
npx tsc --noEmit
```

## Skills

Use these skills when working on Selasar:

| Skill | When to use |
|---|---|
| `loopdeck-orchestrator` | Build from a PRD: clarify, plan, build, review, verify, ship |
| `loopdeck-loop-runner` | Execute a single queued loop end-to-end |
| `loopdeck-prd-verifier` | Verify implemented code against a PRD's acceptance criteria |
| `loopdeck-open-pr` | Ship the current branch as a reviewable (draft) PR |
| `loopdeck-memory` | `.loopdeck/` write conventions (decisions.md, loops.md) |
| `loopdeck-epic-author` | Author epics / PRDs under `docs/epics/` |
| `loopdeck-vite-senior-engineer` | Writing frontend code in `src/` |

## PRD Reference

See `docs/PRD.md` for the V1 product requirements (historical) and its
Amendments section for the current scope. The app has grown beyond V1: it runs
AI agents (Claude Code + Codex), executes engineering loops from a run queue,
and tracks epics/PRDs/decisions. Cloud sync and team collaboration remain out
of scope.

## Context discipline

See [AGENTS.md](AGENTS.md#context-discipline) for large-file reads and source citations.

## Project memory

Follow the [project memory rules](AGENTS.md#loopdeck-memory-convention), including the exception for managed run worktrees.
