# Selasar desktop app

## Tech Stack

- The desktop app uses Tauri v2, Rust, Vite, React 19, and TypeScript.
- Repository files hold authored specs and project memory. A global YAML registry holds projects and settings.
- A per-user SQLite store holds mutable run plans and execution snapshots. Linked worktrees share their project's operational state.

## IPC architecture

The React frontend uses typed wrappers in [`src/lib/tauri.ts`](src/lib/tauri.ts) to call Rust through Tauri IPC.
Keep TypeScript payloads in sync with Rust types. See [`src/types/index.ts`](src/types/index.ts) and `src/types/generated/`.

[`src-tauri/src/lib.rs`](src-tauri/src/lib.rs) registers handlers in `tauri::generate_handler!` using their defining module paths.
Use [`src-tauri/src/commands/mod.rs`](src-tauri/src/commands/mod.rs) to find the command modules.

| Module | Responsibility |
|---|---|
| `commands::composer` | File and skill lookup, directory scanning |
| `commands::project` | Project import, registration, metadata, and repository actions |
| `commands::config_cmds` | Agent settings, tokens, and diagnostics |
| `commands::epics` | Decisions, loops, epics, and specs |
| `commands::execution` | Execution state, progress, and migration |
| `commands::run_queue` | Queued runs, interviews, and recovery |
| `commands::delivery` | Delivery reports, reconciliation, and retries |
| `commands::agent` | Agent sessions, conversations, and pending interactions |
| `task_run` and `multi_agent` | Task attempts and multi-agent runs registered from top-level modules |

Tauri manages `AppState` from [`commands/state.rs`](src-tauri/src/commands/state.rs) and a separate `TaskRuntime` from [`task_run.rs`](src-tauri/src/task_run.rs).
Release the outer session-map lock before awaiting the per-project session lock.
Use `AppError` for structured IPC errors and Zustand selectors for frontend state.

## Product name

Use Selasar in product documentation, UI copy, and window titles.
Keep `.loopdeck/`, `loopdeck-*` skill names, and existing storage identifiers for compatibility.

## Context discipline

- Search for symbols and read only the relevant lines of large files.
- Reuse earlier file reads and cite `file:line` in handoffs.
- In the main checkout, flag files over approximately 1,500 lines in `loops.md` for splitting.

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

Find project skills in `.agents/skills/` and bundled Rust and Tauri skills in `templates/skills/`.

| Skill | When to use |
|---|---|
| `loopdeck-rust-expert` | Write Rust backend code in `src-tauri/`. |
| `loopdeck-rust-code-reviewer` | Review Rust backend code. |
| `loopdeck-tauri-expert` | Change Tauri config, IPC, capabilities, or plugins. |
| `loopdeck-tauri-code-reviewer` | Review Tauri setup and integration. |
| `loopdeck-vite-senior-engineer` | Write frontend code in `src/`. |
| `loopdeck-orchestrator` | Implement a PRD or a queued PRD phase. |
| `loopdeck-prd-verifier` | Check changes against PRD acceptance criteria. |
| `loopdeck-loop-runner` | Execute an active loop. |
| `loopdeck-open-pr` | Deliver approved work through a draft PR. |
| `loopdeck-memory` | Record project decisions and loop status. |
| `loopdeck-epic-author` | Draft an epic or PRD. |

## PRD Reference

Read the active PRD in [`docs/epics/`](docs/epics/) for its scope and acceptance criteria.
[`docs/PRD.md`](docs/PRD.md) records the V1 requirements and later amendments.

## .loopdeck/ Memory Convention

Update the `.loopdeck/` memory files in the main checkout after significant work.

### After each session, update:

| File | Action |
|------|--------|
| `.loopdeck/decisions.md` | Append any architectural decisions made (date, status, context) |
| `.loopdeck/loops.md` | Update current loop status, next steps, move completed loops to history |

In managed run worktrees, use the queued-loop context from the executor.
The executor owns `.loopdeck/execution.yaml`, `.loopdeck/run-plan.yaml`, and delivery bookkeeping in the main checkout.
Do not read, edit, or commit `.loopdeck/` state from a managed run worktree.
Write any handoff artifact that the queued phase explicitly requests.

### Decision format

```markdown
## YYYY-MM-DD — Title
- **Status**: proposed | accepted | superseded
- **Context**: Why this was needed.
- **Consequences**: What changed.
```

### Loop format

```markdown
## Current
- **Started**: YYYY-MM-DD
- **Goal**: What we're building
- **Status**: in_progress

## Next Steps
- [ ] Pending task

## History
### YYYY-MM-DD — Completed loop title
- **Status**: completed
- **Completed**: YYYY-MM-DD
```

The Stop hook in `.codex/hooks.json` checks this convention.
