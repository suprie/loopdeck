## History

### 2026-07-19 — Phase 3b — Bounded untrusted work (FR4)

- **Status**: completed
- **Completed**: 2026-07-19

Closes Gate A item 6 ("Bound untrusted work"). Phase 3's second slice of the
trust-boundary hardening PRD made every path that processes untrusted input —
a repository's filesystem, the `claude` CLI's NDJSON stream, and accumulated
agent/model output — bounded by a named, centralized budget so a large or
adversarial input can't freeze the UI or exhaust memory. The blocking-pool
offload (the other half of FR4) was already done in the earlier `spawn_blocking`
work; this step adds the size/time/depth budgets.

**The shape — one `limits` module, one structured error.**

- `limits.rs` (NEW): every budget is a named `pub const` in one place —
  `SCAN_MAX_ENTRIES` / `SCAN_MAX_RESULTS` / `SCAN_MAX_DURATION`,
  `SEARCH_MAX_DEPTH` / `SEARCH_MAX_ENTRIES` / `SEARCH_MAX_DURATION`,
  `README_MAX_BYTES` / `SPEC_MAX_BYTES` / `SKILL_MAX_BYTES` /
  `TRANSCRIPT_MAX_BYTES`, `STREAM_LINE_MAX_BYTES`,
  `ACCUMULATOR_MAX_BLOCKS` / `ACCUMULATOR_MAX_BYTES`, and
  `PARKED_SLOT_TIMEOUT`. Centralizing them makes the budgets visible and
  tunable as a set rather than scattered magic numbers. Plus a shared
  `read_bounded_to_string(path, max)` helper (lossy-decoded, `AsRef<Path>`).
- `error.rs`: new `AppError::Limit(String)` variant, serialized as
  `kind: "limit"`. The frontend only switches on `kind === "conflict"`, so a
  new kind degrades to a generic message — the error surface is unchanged.

**The bounds, by surface.**

- *Recursive discovery scan* (`scanner::scan_directory`): the walkdir loop now
  counts visited entries and watches the clock; on either budget (or the
  result-count cap) it stops and returns what it found so far with a `warn!`.
  Returning partial results (not an error) is the deliberate choice — discovery
  still surfaces repos, just fewer, and the app stays usable. Core extracted as
  `scan_directory_bounded(...)` so the budgets are injectable in tests.
- *`@`-mention search walk* (`commands::walk_root`): gained a `SearchBudget`
  (max depth, entries, time). Depth also bounds the recursion / call stack.
  Same stop-and-return-partial stance. `SearchBudget::with(...)` is the
  test seam.
- *File reads*: README (`project.rs`), spec/PRD/epic Markdown (`epic.rs`),
  SKILL.md (`commands.rs`), and transcripts (`conversation.rs`) now read
  through `read_bounded_to_string` so a planted oversized file isn't loaded
  wholly into memory. Lossy decode + the existing lenient parsers mean a cap
  that splits a line/UTF-8 sequence degrades, not errors.
- *NDJSON stream lines* (`claude_session.rs`): a new cancel-safe
  `read_bounded_line` helper replaces `read_line` in both read loops. It never
  buffers more than `STREAM_LINE_MAX_BYTES` for one line — once exceeded, the
  line is drained (discarded through its newline) and the turn ends with
  `AppError::Limit`. Cancel-safety (only `fill_buf` is awaited; `consume` is
  sync) means it's safe to race in the streaming `select!` against interrupt /
  timeout, and a dropped partial line is re-read cleanly next turn. Generic
  over `AsyncBufRead + Unpin` so it's unit-tested with a `Cursor`.
- *`ResponseAccumulator`* (`agents.rs`): tracks running `bytes` and an
  `over_limit` flag; `at_limit()` guards every content push against
  `ACCUMULATOR_MAX_BLOCKS` / `ACCUMULATOR_MAX_BYTES`. Past the cap, further
  content is dropped (the terminal `Result` fields are still recorded) and
  `finish()` / `clone_partial()` stamp a visible truncation marker onto the
  result text. The turn finishes naturally rather than aborting — consistent
  with the best-effort-channel / always-recorded-transcript architecture.
- *Parked approval / question* (`claude_session.rs`): a new `park_or_expire`
  helper races the oneshot receiver against `PARKED_SLOT_TIMEOUT` (10 min) in
  both `answer_ask_user_question` and `answer_manual_permission`. On expiry the
  slot is reclaimed, the request is denied (so claude unblocks), the pending
  approval card resolves to ✗, and the turn ends — the per-project turn lock is
  never held indefinitely. This restores the bound the old turn-level timeout
  gave up (it fired mid-park) without that flaw.

**Design decisions.** Walk/scan budgets stop-and-return-partial (logged)
because that's the most usable outcome for discovery; the `Limit` error is
reserved for single-object loads that can't degrade to a partial (an oversized
stream line). The accumulator caps *memory* and stamps a marker rather than
aborting the turn — aborting would orphan the live process for a bound that's
about the persisted response size, not turn correctness. The bounded line
reader is the riskiest change (hot streaming path, `select!`); it's cancel-safe
by construction and pinned by 5 `Cursor`-based unit tests. The stderr drain in
`spawn` still uses unbounded `read_line` — deliberately out of scope (stderr is
small diagnostics, not the NDJSON content path); noted as a follow-up. So are
the small structured-config reads (`project.yaml`, `config.yaml`,
`.claude/settings.json`, `.loopdeck/*.md` via `memory.rs`) — low-risk and not
the bulk-text inputs FR4 targets. See decisions.md ("Bounded untrusted work via
central `limits` budgets").

**Verification.** `cargo fmt --check` clean; `cargo clippy --all-targets` exit
0 — 0 new warnings (all 12 remaining are pre-existing: 6 `ingest_event`
`must_use` in existing accumulator tests + 6 in untouched modules);
`cargo test --lib` 305 passed / 0 failed / 8 ignored (+18 vs Phase 3a's 287:
+4 `limits`, +2 scanner budgets, +2 `walk_root` budgets, +2 accumulator caps,
+3 `read_bounded_line`, +3 `park_or_expire`, +1 … rounding); `npx tsc --noEmit`
clean. The 8 ignored are the live `claude`/keychain integration tests; the
bounded-reader and parked-expiry contracts are pinned by the offline
`Cursor`/oneshot tests. Backend-only change (the new `limit` error kind
degrades gracefully in the frontend), so `npm run build` was not re-run.
Recommend the manual alpha smoke test (oversized file read, long-running
approval that times out) on a packaged build before tagging.

**Files changed:** src-tauri/src/{limits.rs (new), lib.rs, error.rs, scanner.rs,
commands.rs, project.rs, epic.rs, conversation.rs, agents.rs, claude_session.rs},
.loopdeck/{loops.md, decisions.md}.


### 2026-07-19 — Phase 3a — Central registered-project boundary (FR3)

- **Status**: completed
- **Completed**: 2026-07-19

Closes Gate A item 5 ("Central project boundary"). Phase 3's first slice of
the trust-boundary hardening PRD made the project filesystem boundary a single
chokepoint instead of a per-command convention. Before this work, every
project-scoped command did `PathBuf::from(&path)` + `if path.exists()` and
trusted the result — no command verified the path was a **registered** project
root, and only two (`list_dir_entries`, `epic::resolve_spec_path`) did any
containment checking. The most acute gap: `toggle_prd_loop` joined
`epic_slug`/`prd_filename` straight into a filesystem path, so a `../` in
either escaped `docs/epics/` and read/wrote an arbitrary file, and
`agent_add_allow_rule` wrote `.claude/settings.local.json` with zero checks.

**The fix — one shared module, two responsibilities.**

- `paths.rs` (NEW): the boundary helpers every project-scoped command funnels
  through.
  - `canonical_root(raw)` — canonicalize, must be an existing directory. The
    filesystem half of the check.
  - `resolve_registered_root(&config, raw)` — `canonical_root` + must be in the
    registry. Returns `ProjectNotFound` (the structured "missing/moved" state
    FR3 calls for) for an unregistered path. Borrows `config` so the caller
    controls lock lifetime — important because most callers must release the
    config lock before doing blocking I/O on the returned root.
  - `resolve_within(root, rel, must_exist)` — join a relative path beneath a
    canonical root and reject traversal/escape. Lexically rejects `..`,
    absolute (`RootDir`), and Windows `Prefix` components *before* touching the
    filesystem (a `join` with an absolute path silently replaces the base — the
    classic containment bug). Then: `must_exist=true` canonicalizes the target
    (a symlink pointing outside the root resolves out and fails `starts_with`);
    `must_exist=false` canonicalizes the longest existing ancestor
    (`canonicalize_prefix`) and re-appends the rest, so a write to a new file
    still gets a symlink-escaped prefix caught.
  - `canonicalize_prefix(path)` — moved here from `epic.rs` (it was a local
    copy); now `pub(crate)` and the single implementation.
  - 15 unit tests cover canonical resolution, registered/unregistered split,
    `..`/absolute/symlink-escape rejection for both read and write paths, and
    the empty-rel (list-root) case.
- `epic.rs`: `resolve_spec_path` now delegates traversal/symlink/absolute
  checks to `paths::resolve_within` (keeps only the spec-specific `.md`
  requirement); `canonicalize_prefix` deleted (lives in `paths`).
  `toggle_prd_loop` resolves `epic_slug`/`prd_filename` through
  `paths::resolve_within` under the canonical `docs/epics/` root — closing the
  `../` escape. New test `test_toggle_prd_loop_rejects_traversal_in_slug`
  pins it.

**Routed through the helpers.** Every project-scoped IPC command now resolves
its path via `resolve_registered_root` (read/parse/write/spec/agent/open) or
`canonical_root` (`import_project`, `remove_project` — the registration and
deregistration paths themselves, which can't require registration):

- Read/parse: `get_project`, `get_decisions`, `get_loops`, `get_epics`,
  `get_epics_by_milestone`, `rescan_project`, `list_dir_entries` (+ `subdir`
  via `resolve_within`), `search_project_files`, `list_skills`.
- Write/spec: `update_description`, `regenerate_description`,
  `promote_epic_loop`, `toggle_loop_step`, `toggle_prd_loop`, `read_spec_file`,
  `write_spec_file`, `agent_add_allow_rule`.
- Agent: `agent_start_loop[_streaming]`, `agent_send_message[_streaming]`,
  `agent_get_conversation[_by_id]`, `agent_list_conversations`,
  `agent_promote_to_active`, `agent_reset_session`.
- OS open: `open_in_finder`, `open_in_terminal` (the old `resolve_dir_arg` is
  deleted; the registered-root resolve replaces it and still blocks the
  scheme-handler tricks `resolve_dir_arg` was written for).

**Deliberately not routed** — the six pure in-memory slot/session-map commands
(`agent_answer_question`, `agent_answer_permission`, `agent_interrupt`,
`agent_pending_question`, `agent_pending_permission`, `agent_is_busy`). They
touch no filesystem — they pop slots / read a session map keyed by the same
canonical `project.path` the frontend always supplies (it only ever has
canonical paths from `list_projects`), so the keys already match. Adding a
registration check there would be dead weight and would change
`agent_interrupt`'s documented "Ok(()) whether or not a turn is in flight"
contract. FR5 (session recovery, a later step) handles the
removal-during-turn edge case properly.

**Symlink-during-search.** `walk_root` (the `@`-mention autocomplete walk) now
skips symlinks entirely — `entry.file_type().is_symlink()` → `continue` — so
the search can't traverse out of the root via a planted link and never
descends into a symlinked directory. `scan_directory` (the discovery scanner)
already used `walkdir::follow_links(false)`, so it was already correct.

**Bonus correctness fix.** Routing `get_project` / `update_description` /
`regenerate_description` / `rescan_project` through canonical resolution also
fixed a latent bug: those commands looked the registry up with the raw
(non-canonical) input, but the registry stores canonical paths, so a
non-canonical input silently failed to match and returned a spurious
`ProjectNotFound`.

**Design decisions.** The helpers borrow `config` rather than taking the
`AppState` lock, so each caller controls lock lifetime — needed for the
`spawn_blocking`-offloaded commands (`rescan_project`, `import_project`,
`list_projects`) that must release the lock before blocking I/O. A small
`resolve_root(state, path)` convenience wraps the lock+resolve for commands
that only read project state and don't otherwise need the lock; mutating
commands resolve inline so the lock spans the mutation. An unregistered path
surfaces as the *existing* `ProjectNotFound` kind (not a new variant) — the
frontend only switches on `kind === "conflict"`, so the error surface is
unchanged and it degrades to a message. The registration requirement is
strict on every mutating/executing path (the security-critical ones) and on
every read of project state — there is no legitimate flow that operates on an
unregistered project, since the frontend only ever holds paths from
`list_projects` / `import_project`. See decisions.md ("Central registered-
project boundary via shared `paths` helpers").

**Tradeoff accepted.** `list_dir_entries`, `search_project_files`,
`list_skills`, `open_in_finder`, `open_in_terminal`, and
`agent_add_allow_rule` each gained a brief config-lock acquisition (they
previously took no `State`). The lock is held only for the `find_by_path`
lookup — microseconds — so the autocomplete / open paths are unaffected in
practice.

**Verification.** `cargo fmt --check` clean; `cargo clippy --all-targets`
exit 0 — 0 new warnings (all 14 pre-existing: 5 lib + test, none in `paths.rs`
or the changed `commands.rs`/`epic.rs` sections); `cargo test --lib` 287
passed / 0 failed / 8 ignored (+16 vs Phase 2's 271: +15 `paths`, +1 epic
traversal); `npx tsc --noEmit` clean. The 8 ignored are the live
`claude`/keychain integration tests; the boundary helpers are offline-tested,
and the command-layer wiring is structural (Tauri injects `State`, so the
frontend `invoke` calls are unchanged). Recommend the manual alpha smoke test
(import → agent turn → approval → interrupt) on a packaged build before
tagging.

**Files changed:** src-tauri/src/{paths.rs (new), lib.rs, commands.rs,
epic.rs}, .loopdeck/{loops.md, decisions.md}.
### 2026-07-19 — Phase 3a — Crash-safe critical state + recoverable registry (Gate A items 3-4)



- **Status**: completed
- **Completed**: 2026-07-19

Closes Gate A items 3 (Crash-safe critical state) and 4 (Recoverable
registry). Phase 2 of the trust-boundary hardening PRD made LoopDeck's
critical on-disk state survive process crashes and malformed data — no
database, no journal, just the write pattern the filesystem already gives
us for free.

**The bug it fixed.** Every critical write in the codebase used
`std::fs::write` (truncate-then-write): a crash, full disk, or OS-dropped
write between the open and the final byte left a partial file. The most
dangerous instance was the registry (`~/.config/loopdeck/config.yaml`): on
malformed YAML, `GlobalConfig::load()` returned `Err`, and `lib.rs` caught
it with `unwrap_or_else(|e| { let fresh = default(); fresh.save(); fresh })`
— silently overwriting the malformed primary with an empty default. That
turned recoverable corruption into silent data loss: the user's entire
project list vanished without a trace.

**Changes (5 commits, task-by-task).**
- `1ddccba` — `persist.rs` (NEW): one shared `atomic_write(path, contents)`
  primitive. Writes to a sibling temp file in the target's parent directory,
  flushes + fsyncs, then renames over the target. Same-directory rename is
  atomic on POSIX and atomic-with-replace on Windows for same-volume moves.
  The temp name includes the PID so two writers can't collide; a stale temp
  from a crashed prior run never conflicts. On any error the temp is removed
  and the original is left untouched. 8 unit tests cover create / overwrite
  / parent-dirs / no-temp-left / untouched-on-fail plus a `read_if_exists`
  helper.
- `6ca126e` — `config.rs`: `GlobalConfig::save_to_path` backs up the existing
  primary to `config.yaml.bak` (best-effort) before `atomic_write`-ing the
  new one. `load_from_path` runs a 4-step recovery: primary missing → fresh
  default; primary parses → load; primary malformed → try the backup and
  warn; both malformed → `Err`. The malformed primary is **never**
  overwritten. `lib.rs` startup turned the `unwrap_or_else` silent-overwrite
  into a hard `error!` + `exit(1)` so the user gets a structured log line
  and the file stays on disk for manual recovery. Test-friendly inner fns
  (`load_from_path` / `save_to_path`) take explicit paths so the 5 new
  recovery tests can redirect without touching production code paths.
  *Investigation note:* `serde_yaml` parses `:::not yaml:::` as a valid
  empty document — the malformed-test fixtures use `agent: [unclosed` (a
  rejected flow sequence) instead.
- `6ee84bc` — `memory.rs` + `epic.rs`: `persist::atomic_write` applied to
  every project-scoped markdown rewrite — `memory::toggle_loop_step` (loops.md
  checklist toggles), `memory::ensure_memory_files` (fresh decisions.md /
  loops.md bootstrap), `epic::toggle_epic_step` (loops.md Current section),
  `epic::toggle_prd_step` (PRD phase checklists), `epic::write_spec_file`
  (general PRD/epic markdown). `AppError`'s existing `#[from] std::io::Error`
  meant the `io::Result` from `atomic_write` converted via `?` with no
  adapter. Test-fixture writes in `#[cfg(test)]` stay on `std::fs::write`
  for speed (fsync would slow tests; fixtures own their temp dirs).
- `8b3d9c2` — `skills.rs`: `setup_hooks` writes the generated
  `.claude/settings.json` (the curated permissions allowlist + hook config)
  atomically. A crash here used to risk dropping the user's curated rules
  or leaving malformed JSON that claude refuses to load.
- `d697705` — `conversation.rs`: the whole-transcript rewrite path (promote
  archive to active — archives current then seeds fresh active.jsonl) now
  uses `atomic_write` so a crash can't break the next agent resume.
  `append_turn` now `flush()`es the OS page cache before returning. No
  `fsync` — that would tank streaming throughput; the PRD accepts line-
  atomic appends as sufficient. New test
  `load_tolerates_partial_final_line_after_crash` pins the recovery
  contract: a valid user/assistant pair followed by a truncated final line
  (what a crash mid-write leaves behind) loads the pair cleanly, skipping
  the partial. Complements the existing mid-file-malformed test.

**Design decisions.** Hand-rolled `persist` module over pulling in
`tempfile` or `atomicwrites` — the primitive is ~80 lines and full control
over the temp + fsync + rename sequence matters (e.g. dropping the file
handle before the rename for Windows compatibility). Test-friendly inner
fns (`load_from_path` / `save_to_path`) over an env-var path override —
production code paths stay untouched and the recovery tests are honest
about what they exercise. The `.bak` is overwritten on every save, so it's
at most 1× the primary size — no unbounded growth. `append_turn` skips
`fsync` deliberately: the PRD accepts line-atomic appends as sufficient
for transcripts and per-turn fsync would tank streaming throughput; the
`flush()` is enough to make an append visible to a same-process read
without waiting for OS writeback. `parse_turns` already skipped
unparseable lines via `filter_map` + warn, so read-side partial-line
tolerance was in place — the new test just pins the specific crash-during-
append scenario as a documented contract. `read_if_exists` helper lives in
`persist` with `#[allow(dead_code)]` until a production caller arrives.
See decisions.md ("Atomic writes via temp-file + fsync + same-dir rename;
last-known-good backup for the registry").

**Tradeoff accepted.** Every critical save now pays an `fsync`. In
practice these saves are infrequent (registry updates, loop toggles,
settings regen) — not per-token — so the latency is invisible. Transcript
*appends* deliberately skip fsync (only `flush()` to the page cache) to
keep streaming throughput reasonable.

**Verification.** `cargo fmt --check` clean; `cargo clippy --all-targets`
exit 0 — 0 new warnings (all 5 lib + 11 test warnings pre-existing at the
Phase 2 baseline, same 14 count); `cargo test --lib` 271 passed / 0 failed
/ 8 ignored (+13 vs Phase 1's 258: +7 `persist`, +5 registry recovery,
+1 partial-line tolerance); `npm run build` not re-run (backend-only
changes, frontend unaffected). The 8 ignored are the live
`claude`/keychain integration tests; recommend running them manually
before tagging the alpha. Manual smoke test (kill app mid-save, corrupt
registry on disk, restart) is the final confirmation the user runs.

**Files changed:** src-tauri/src/{persist.rs (new), lib.rs, config.rs,
memory.rs, epic.rs, skills.rs, conversation.rs}, .loopdeck/{loops.md,
decisions.md}.

### 2026-07-19 — Phase 1 — Honest permission contract (ConfirmChanges default)

- **Status**: completed
- **Completed**: 2026-07-19

Closes Gate A item 1 ("Honest permission default"). Phase 1 of the
trust-boundary hardening PRD made the agent permission policy explicit,
testable, and consistent across the four places it had previously been
contradicting itself. The four-arm `answer_control_request` flow in
`claude_session.rs` (AskUserQuestion → destructive floor →
`MANUAL_APPROVAL_TOOLS` interception → fallback policy) was already
confirm-first by construction; this phase fixed the three layers silently
bypassing it and renamed the misleading types so the contract is visible at
the type level.

**The four contradictions, pre-Phase-1.**

1. `claude_session.rs:227` ran `--permission-mode acceptEdits` while the
   comment directly above it said "Run in `default` permission mode".
   `acceptEdits` auto-approves Edit/Write/NotebookEdit inside Claude before
   any `control_request` reaches LoopDeck, so the `MANUAL_APPROVAL_TOOLS`
   entries for those three tools were dead code under that flag.
2. `skills.rs::setup_hooks` seeded a curated `.claude/settings.json` allow
   list that included `Edit(*)`, `Write(*)`, and broad build-runner rules
   (`Bash(cargo:*)`, `Bash(npm:*)`, `Bash(npx:*)`, `Bash(go:*)`,
   `Bash(pnpm:*)`, `Bash(yarn:*)`). These matched at the Claude layer
   before any `control_request` reached LoopDeck, silently auto-approving
   all file mutation and most build/test execution.
3. `permission.rs` types — `PolicyDefault::Allow/Deny`,
   `PermissionPolicy::allow_by_default()` — implied an
   auto-approve-everything posture that contradicted the actual confirm-first
   behavior (the manual-approval interception runs before the fallback
   `decide` is consulted, so under `Allow` the fallback only ever
   auto-allowed read-only tools).
4. The approval card in `Chat.tsx` had no effective-mode indicator, so a
   user couldn't tell what was gated vs. silent.

**Net effect pre-Phase-1:** all file edits + cargo/npm/go/pnpm/yarn command
execution were silently auto-approved. Only other Bash commands + WebFetch +
MCP reached the approval card. The UI implied more gating than existed.

**Changes (5 commits, task-by-task).**
- `32ce7a3` — `claude_session.rs`: flipped `--permission-mode acceptEdits` →
  `default` with an honest comment. One-line behavioral change, the
  highest-leverage fix in the phase: routes every un-ruled tool call through
  LoopDeck's policy instead of letting Claude auto-approve file edits.
- `beb7930` — `skills.rs::setup_hooks`: removed `Edit(*)`, `Write(*)`, and
  the six broad build-runner Bash rules from the curated `CURATED_ALLOW`
  array. Kept the narrow read-only rules (`Bash(ls:*)`, `Bash(git status:*)`,
  etc.). Comment block above the array now documents *what is deliberately
  not there and why* — a hostile repo controls its own scripts and build
  steps, so a broad allow rule is a privilege-escalation vector. The
  approval-card "Always allow" button remains the escape hatch for users to
  add narrow rules (e.g. `Bash(npm run test:*)`) to
  `.claude/settings.local.json` once they trust a project.
  `test_setup_hooks_writes_curated_allowlist` updated to assert the removed
  rules are absent.
- `fe9d175` — `permission.rs`: renamed `PolicyDefault` → `PermissionMode`
  (`Allow` → `ConfirmChanges`, `Deny` stays), `PermissionPolicy::allow_by_default`
  → `confirm_changes`, `with_default` → `with_mode`. Module-level doc
  rewritten to describe the actual confirm-changes posture. 10 call sites
  updated (commands.rs ×2, claude_session.rs test scaffolding ×8). The
  `deny_mode_*` tests and the `Deny` variant were kept: the ignored
  `test_session_deny_path_is_graceful` integration test uses them to verify
  the CLI recovers from a hard deny without hanging.
- `45e4bfc` — `permission.rs::tests`: new consolidated
  `confirm_changes_decision_matrix_documented` regression test pinning the
  full gating matrix in one readable place — read-only tools auto-allow,
  mutating tools (Edit/Write/NotebookEdit/WebFetch/Bash) clear the floor but
  gate on the UI card via `MANUAL_APPROVAL_TOOLS`, MCP tools always gate,
  and the destructive floor hard-denies regardless of mode. Pairs the
  `policy.decide` layer with the `requires_manual_approval` layer so a
  change to either is visible in one spot.
- `20909f6` — `src/components/shared/PermissionModeBadge.tsx` (NEW): a small
  "Confirm changes" badge with `ShieldCheck` icon (same icon as the approval
  card in Chat.tsx). Wired into `AgentPanel.tsx` toolbar (first child, left
  of Start button) and `AgentRunner.tsx` `PageHeader` actions Fragment.
  Designed as a single self-contained component so Phase 3's
  `AutonomousProject` mode has one file to update.

**Design decisions.** The four-arm `answer_control_request` flow was left
untouched — it was already correct. `AutonomousProject` was *not* added as a
type variant despite the plan initially suggesting it as future-proofing:
both match arms would return `Allow` under `ConfirmChanges` today (the
gating happens upstream in `MANUAL_APPROVAL_TOOLS` interception), so adding
`AutonomousProject` now would be a dead match arm — the textbook YAGNI
violation. It lands in Phase 3 alongside the path-containment helpers it
needs. The `Deny` variant was kept against the plan's suggestion to delete
it: reading the actual integration test showed `test_session_deny_path_is_graceful`
uses `PolicyDefault::Deny` to verify the CLI recovers from a hard deny, a
real safety property worth keeping verified. The curated allowlist keeps
its read-only Bash rules (`ls`, `cat`, `git status`, etc.) — they genuinely
reduce prompt fatigue without enabling mutation. See decisions.md
("ConfirmChanges as the default permission mode").

**Tradeoff accepted.** Flipping `acceptEdits` → `default` causes more
approval prompts: file edits the agent used to do silently now park on an
approval card. This is the intended behavior (PRD FR1) and the "Always
allow" button is the documented escape hatch. The PRD explicitly accepts
this tradeoff for the alpha.

**Verification.** `cargo fmt --check` clean; `cargo clippy --all-targets`
exit 0 (0 new warnings — all 5 lib + 11 test warnings pre-existing at Task 0
baseline); `cargo test --lib` 258 passed / 0 failed / 8 ignored (+1 from the
new decision-matrix test); `npx tsc --noEmit` clean; `npm run build` passes
(only the pre-existing >500kB chunk-size warning). The 8 ignored Rust tests
are the live `claude`/keychain integration tests; the spawn-flag change is
observable there but the offline tests assert the policy layer, which is
unaffected. Recommend running the ignored suite manually before tagging the
alpha.

**Files changed:** src-tauri/src/{claude_session.rs, skills.rs, permission.rs,
commands.rs}, src/components/{shared/PermissionModeBadge.tsx (new),
detail/AgentPanel.tsx, agent/AgentRunner.tsx}, .loopdeck/{loops.md, decisions.md}.

### 2026-07-19 — Transient gateway-error retry for agent turns (reconciliation)

- **Status**: completed
- **Completed**: 2026-07-19 (documented after the fact; the module shipped in
  the in-flight WIP between commits `7d4e860` and HEAD without a loops/decisions
  record — this entry closes that gap)

LoopDeck spawns the `claude` CLI as a subprocess and reads its turns as NDJSON.
A transient gateway failure — `529` overloaded, retryable on the provider side —
arrives as a normal `Ok(AgentResponse { is_error: true, result: "API Error: 529
… overloaded …" })`, not as a transport error or a process crash. Before this
work the caller's `is_error` check surfaced it as a hard turn failure, so a
single transient blip ended the loop run and the user had to re-prompt by hand.

**Changes.**
- `retry.rs` (NEW — was untracked, documented here): the retry policy.
  - `MAX_ATTEMPTS = 4` (1 initial + 3 retries), `BACKOFF_BASE_MS = 2_000`,
    `BACKOFF_FACTOR = 2`, `BACKOFF_CAP_MS = 30_000` — yielding ~2s, 4s, 8s
    backoffs before giving up.
  - `is_overloaded(result: &str) -> bool` — substring match for `529` or
    `overloaded`, case-insensitive. The `claude` CLI flattens gateway status
    into human-readable text; there is no structured status code on this side
    of the wire, so eligibility is a text match by necessity. Returns `false`
    for non-transient failures (401 auth, 400 bad request, "not logged in") —
    those won't fix themselves on retry and must surface immediately.
  - `backoff_ms(attempt: u32) -> Option<u64>` — 0-based attempt index → wait
    before the next try, exponential with the cap. `None` when `attempt + 1 >=
    MAX_ATTEMPTS` (no retry slot left), which the callers use as the terminal
    signal. `saturating_mul`/`saturating_pow` guard the 32-bit multiply long
    before the cap binds; `.min(BACKOFF_CAP_MS)` is what actually enforces it.
  - 5 unit tests covering the real captured 529 string, variants, non-transient
    negatives, the backoff progression, and the cap.
- `agents.rs`: new `ClaudeEvent::Retrying { attempt, max_attempts, backoff_ms,
  error }` variant. Emitted on the streaming path *between* a failed attempt
  and its retry so the UI can show "Retrying 2/4 in 4s…" instead of seeing a
  terminal `Result{is_error:true}` silently followed by a second `Result`. The
  final `Result` (success or terminal failure) stays authoritative.
- `commands.rs`: two retry wrappers, `send_with_retry` and
  `send_streaming_with_retry`, wrapping `ClaudeSession::send_message` and
  `send_message_streaming`. Each loops until a non-retryable outcome (success,
  non-overload error, or `MAX_ATTEMPTS` exhausted), then returns the final
  `AgentResponse` — which may still carry `is_error: true`; the caller's
  `is_error` check decides whether to propagate as `Err`. Both log at `warn!`
  on every retry and on exhaustion. The streaming wrapper emits
  `ClaudeEvent::Retrying` with the upcoming 1-based attempt number
  (`attempt + 2`) between attempts.

**Design decisions.** Transcript recording stays *out* of the retry wrappers:
the pipeline helpers (`send_and_record` / `send_and_record_streaming`) record
the user turn once before sending and the final assistant turn once after, so a
retried turn appears as a single exchange in the transcript, not N — the user's
intent and the eventual outcome are what's durable, not the transient blips.
Backoff uses `tokio::time::sleep` (the `time` feature was already enabled).
Non-transient errors return immediately rather than burning the retry budget —
retrying a 401 or a 400 only delays the user's feedback. The substring match
is deliberately loose on wording (`overloaded`) and tight on status (`529`) so
it survives minor CLI/gateway phrasing changes without matching unrelated
errors; the test suite pins representative positive and negative strings. See
decisions.md ("Transient gateway-error retry for agent turns").

**Verification.** `cargo fmt --check` clean; `cargo clippy --all-targets` exit
0 — 0 new warnings introduced (all 5 lib + 6 test warnings pre-existing at
HEAD, none in `retry.rs` or the `Retrying` variant); `cargo test --lib` 257
passed / 0 failed / 8 ignored (+5 from `retry::tests`); `npm run build` passes
(only the pre-existing >500kB chunk-size warning). The 8 ignored are the live
`claude`/keychain integration tests; retry behavior against a real overloaded
gateway is not unit-testable from this side of the CLI, so the contract is
pinned by the 5 substring/backoff tests plus the captured real-world 529
string in `matches_the_real_529_message`.

Files changed: src-tauri/src/{retry.rs (new), agents.rs, commands.rs},
.loopdeck/{loops.md, decisions.md}.

### 2026-07-10 — Panic/abort audit + hardening (P2 robustness)

- **Status**: completed
- **Completed**: 2026-07-10

Under `[profile.release] panic = "abort"`, any panic is a process abort — so
any `expect()`/`unwrap()` reachable from user or untrusted input during
normal operation is a robustness defect (one malformed file kills the whole
desktop app). The audit item named two spots; the work swept the whole crate.

**Audit method.** Grep'd every `unwrap()`/`expect()`/`panic!`/`unreachable!`
in `src-tauri/src`, mapped each file's `#[cfg(test)]` boundary, and
classified every *production* (pre-test) hit as either user-input-reachable
(defect) or a provable programmer invariant (acceptable). All `#[cfg(test)]`
panics and all `.unwrap_or_else(...)` sites with graceful fallbacks were
already safe.

**Production panic surface, classified.**
- `skills.rs` `find_or_create_matcher_group` —
  `.expect("hook event must be an array")`. **User-input-reachable → FIXED.**
- `lib.rs` `.run(...).expect("error while running tauri application")` —
  startup-only, no recovery path → **hardened to logged exit.**
- `permission.rs` `split_stages` (×4) — `.expect("stages non-empty")`;
  `stages` is seeded `vec![String::new()]` and only ever `.push()`ed →
  provably never empty. **Safe invariant — left as-is.**
- `commands.rs:1018` `single.into_iter().next().unwrap()` — `single` is a
  1-element vec and `derive_run_states` only mutates entries in place →
  provably non-empty. **Safe invariant — left as-is.**
- `memory.rs:174` `checklist_prefix_len(...).unwrap()` — re-derives a prefix
  whose `.is_some()` was already checked in the preceding search loop.
  **Safe invariant — left as-is.**

**Changes.**
- `skills.rs`: `find_or_create_matcher_group` now coerces a non-array hook
  event to an empty array instead of panicking. Reachable from `setup_hooks`
  (on the import path) when a user's `.claude/settings.json` holds a hook
  event keyed to a non-array value (string/number/object — hand-edited or
  from a different tool). The prior guard only created the array when the key
  was *missing*; a present-but-non-array value flowed straight into the
  `.expect()`. The coercion mirrors the lenient JSON-parse fallback already
  at the top of `setup_hooks` (malformed JSON → `{}`): treat malformed user
  config as "no existing hooks" and proceed. The surviving `.expect()` is now
  provably unreachable (coerced immediately above) — an invariant, not a
  user-input abort. New test `test_setup_hooks_survives_malformed_hook_events`
  feeds `Stop: "not-an-array"` + `PreToolUse: 42` and asserts both get coerced
  to populated arrays.
- `lib.rs`: `.run(tauri::generate_context!()).expect(...)` → `if let Err(e) =
  ...run(...) { tracing::error!(...); std::process::exit(1); }`. `run()` only
  errors on an unrecoverable startup failure (WebView init, context
  generation, plugin init) — terminating is correct either way — but the
  explicit form removes the panic/abort source under `panic = "abort"` and
  lands a structured log line (tracing is initialized at the top of `run()`)
  instead of a raw panic message, so a user can find *why* the app won't
  start. `std::process::exit` doesn't run destructors, but neither does an
  abort, and there's nothing meaningful to drop at that point.

**Design decisions.** The three "safe invariant" sites were left as-is rather
than rewritten: under abort the audit's concern is panics *reachable from bad
input*, not every `.unwrap()` in the codebase, and converting provable
invariants to defensive `match`/`if let` would be churn with no robustness
gain. The `skills.rs` fix is lenient (coerce + proceed) rather than returning
an `AppError`, because `setup_hooks` already degrades leniently on a
malformed `settings.json` elsewhere and erroring the whole import on one odd
hook field would be worse than overwriting it. See decisions.md ("Lenient
coercion for malformed user hook events; logged exit for unrecoverable Tauri
startup").

**Verification.** `cargo check --lib` clean (1 pre-existing `parse_response`
dead-code warning in `agents.rs`); `cargo clippy --lib` 0 new warnings (all
5 pre-existing); `cargo fmt` applied to the two changed files; `cargo test
--lib` 257 passed / 0 failed / 8 ignored (was 256; +1
`test_setup_hooks_survives_malformed_hook_events`). The 8 ignored are the
live `claude`/keychain integration tests (need network +
`LOOPDECK_TEST_AUTH_TOKEN`).

Files changed: src-tauri/src/{skills.rs, lib.rs},
.loopdeck/{loops.md, decisions.md}.

### 2026-07-10 — Top-level React error boundary (P2 robustness)

- **Status**: completed
- **Completed**: 2026-07-10

A render-time crash anywhere in the app tree blanked the window with no
recovery path. The router's `errorComponent` (`router.tsx` `ErrorComponent`)
only catches errors thrown *inside* a route component — anything that blows up
before or around the router (`ThemeProvider`, `RouterProvider`, `Toaster`, the
root `App`'s own render) fell through to React's default uncaught-error
behavior: a blank white screen.

**Changes.**
- `RootErrorBoundary.tsx` (NEW — `src/components/shared/RootErrorBoundary.tsx`):
  a class component implementing the canonical React error-boundary contract
  (`static getDerivedStateFromError` + `componentDidCatch` + a render-time
  fallback). Mounted above `<App>` so it spans the whole tree the router can't.
  State is `{ error, resetKey }`.
- `main.tsx`: wraps `<App />` in `<RootErrorBoundary>` inside `React.StrictMode`.
  The boundary sits closest to the failing tree (StrictMode doesn't catch
  errors, so its position relative to the boundary doesn't matter).

**Recovery model (two buttons).**
- **Reload app** — `window.location.reload()`. Guaranteed recovery. LoopDeck is
  offline-first, so on-disk data (`.loopdeck/`, `config.yaml`, the keychain
  auth token) survives a full reload untouched; the copy explains this.
- **Try again** — `setState({ error: null, resetKey: prev + 1 })`. The bumped
  `resetKey` is applied as a `Fragment` `key` around the children, forcing React
  to unmount + remount the whole app subtree (dropping transient React state;
  Zustand persists to storage so it rehydrates). A *deterministic* crash will
  re-trip the boundary immediately — leaving the user no worse off and pointed
  at Reload. Best-effort, not a guarantee.

**Design decisions.** The fallback is deliberately self-contained — no Tauri,
router, theme, or store imports — so it renders even when the provider it
normally wraps is the thing that crashed. It relies only on the base OKLCH
tokens declared in `:root` (`styles.css`), which are present without
`ThemeProvider` (ThemeProvider only toggles the `.dark` class; base tokens
exist unconditionally). Styling matches the nearest sibling UI — the router's
`ErrorComponent` / `NotFoundComponent` (centered max-w-md card, same primary +
secondary button classes). `cn()` was dropped for the single unconditional
className, matching `ErrorComponent`'s plain-string style. A collapsible
error-details panel shows `error.message` + `stack` for dev diagnostics
(future source-map / `__APP_VERSION__` reporting is a P6 item). React error
boundaries catch render / lifecycle / constructor errors only — async,
event-handler, and `useEffect`-callback errors are out of scope and already
surface through `appStore.error` banner + toasts. See decisions.md ("Top-level
React error boundary above `<App>`").

**Verification.** `npx tsc --noEmit` clean; `npm run build` passes (only the
pre-existing >500kB chunk-size warning, unrelated). No frontend test harness
exists yet (the P3 vitest task), so the React error-boundary contract was
verified by construction — the change is a passthrough when healthy (renders
children unchanged), so it cannot regress existing behavior.

Files changed: src/{main.tsx, components/shared/RootErrorBoundary.tsx (new)},
.loopdeck/{loops.md, decisions.md}.

### 2026-07-10 — Absolute, vetted binary resolution for `claude` + `git` (P2 security)

- **Status**: completed
- **Completed**: 2026-07-10

Both subprocess spawns handed a bare name to the OS PATH search at spawn time
(`Command::new("claude")` / `Command::new("git")`). The production-readiness
audit flagged this as "over-broad capabilities + PATH-resolved binaries": with a
`.` or empty `$PATH` entry present, the bare-name search resolves against the
process cwd — which is a user-selected project for `claude` (where the agent
auth token is also injected into the child env) and a scanned repo for `git`.
A project shipping a `claude`/`git` script could otherwise run that script under
LoopDeck's privileges.

**Changes.**
- `binary.rs` (NEW): `resolve_command(name)` walks `$PATH` via
  `std::env::split_paths` and returns the first absolute, executable match.
  Three defenses: (1) **skips every non-absolute component** — an empty string
  or `.`/relative dir means "the cwd", which is the hijack vector this closes;
  (2) **vets executability** — `metadata` follows symlinks, requires a regular
  file, and (Unix) a set execute bit (`mode & 0o111`); (3) **pins the result in
  a `OnceLock`** so a later `$PATH` mutation by a sibling/child process cannot
  redirect subsequent spawns. `git()` / `claude()` are the two cached accessors;
  a failed resolution leaves the cell empty and re-resolves next call (so a
  mid-session install is picked up). Windows probes `exe`/`bat`/`cmd`/`com`
  (PATHEXT mirroring); non-`NotFound` stat errors are logged at debug and
  treated as "not a match" so one unreadable PATH entry can't abort the search.
  7 unit tests cover the hijack defense, executability gating, and the
  mixed-relative/absolute PATH case deterministically (temp dirs + `chmod`).
- `claude_session.rs`: `spawn` resolves `claude` via `crate::binary::claude()`
  before `Command::new`; resolution failure is a hard `AppError::Agent` (no
  claude ⇒ no agent). The resolved path is logged at INFO so a hostile `$PATH`
  (a different claude than the user expects) is visible.
- `git.rs`: new `git_command(repo_path)` resolves `git` via `crate::binary::git()`
  and pins the repo with `git -C <repo_path>` instead of `current_dir(repo_path)`
  + bare name. All six production git helpers route through it. Resolution
  failure returns `None`, so callers see "no git info" — matching the prior
  behavior of a failed spawn (rather than erroring the whole `check_git_info`).
- `lib.rs`: `mod binary;`.

**Deliberately left bare.** The `Command::new("git")` calls inside `git.rs`
`#[cfg(test)]` (test repo setup) and the `Command::new("claude")` calls in
`agents.rs` `apply_agent_config` tests — the former spawn in temp dirs the test
owns, the latter never spawn at all (they build a `Command` only to inspect the
env vars via `get_envs()`). Neither touches a user-selected/untrusted directory.
`call_agents` survives only as a stale doc reference; the single-shot spawn path
no longer exists, so there's no second production `claude` spawn to fix.

**Design decisions.** Failure semantics split by consumer: claude must exist to
function (hard error), git is advisory metadata (soft `None`). `OnceLock` over
re-resolving-every-time trades freshness for pinning — a once-good binary stays
good, and a once-missing one is retried until found. What this *cannot* prevent
is documented in the module: a compromised `$PATH` where a legitimate earlier
entry wins by design, and the GUI-launch minimal-PATH blind spot (no Homebrew /
npm global dirs) — discovering common install dirs is a separate follow-up, out
of scope for the hijack fix. See decisions.md ("Resolve `claude`/`git` to
absolute, vetted paths at spawn").

**Verification.** `cargo check --lib` clean (1 pre-existing dead-code warning in
`agents.rs`); `cargo fmt --check` clean for the changed files (only `commands.rs`
— the unrelated retry work — shows diffs); `cargo clippy --lib` 0 new warnings
(all 5 pre-existing, none in `binary.rs`/`git.rs`/`claude_session.rs`); `cargo
test --lib` 256 passed / 0 failed / 8 ignored (was 244; +7 from `binary::tests`,
rest from concurrent work). The 8 ignored are the live `claude` integration
tests (need `LOOPDECK_TEST_AUTH_TOKEN` + network); the spawn mechanics they
exercise are unchanged.

Files changed: src-tauri/src/{binary.rs (new), git.rs, claude_session.rs, lib.rs},
.loopdeck/{loops.md, decisions.md}.

### 2026-07-10 — `ClaudeSession::drop` reap moved off the tokio worker (P2 robustness)

- **Status**: completed
- **Completed**: 2026-07-10

`ClaudeSession::drop` reaped the child with a synchronous `poll_reap` loop
(`try_wait()` paced by `thread::sleep`, up to 7s: 5s graceful EOF window + 2s
after `start_kill`). Because `Drop` can't `.await`, the sleep was the
recommended sync-reap pattern — but `ClaudeSession` lives behind
`Arc<tokio::sync::Mutex<…>>` and is dropped from inside async Tauri commands,
so that 7s of `thread::sleep` ran on a tokio worker thread, stalling every
other async task on the runtime (the UI, plus concurrent IPC). The
`Drop`-flavour twin of the blocking-on-worker anti-pattern the
`spawn_blocking` command fix had just closed.

**Changes (`claude_session.rs`).**
- `child: Child` → `child: Option<Child>` so `Drop` can `take()` ownership and
  hand it to a reap task without touching `self` (being torn down). The field
  is only touched in `spawn` and `Drop`, so the change is contained.
- New free fn `reap_child(child: Child, stderr_drain: Option<JoinHandle<()>>)`
  holding the graceful-then-forceful sequence: `poll_reap(5s)` → if not reaped,
  `start_kill()` + `poll_reap(2s)` → then abort the stderr-drain task.
  Extracted from the old inline `Drop` body; `poll_reap` itself is unchanged.
- `Drop` now closes stdin, takes `child` + `stderr_drain`, and dispatches:
  - Runtime present (`Handle::try_current()` → `Ok`): fire-and-forget
    `handle.spawn_blocking(move || reap_child(...))`, detached via `drop(...)`
    (dropping a `spawn_blocking` `JoinHandle` does NOT cancel the task — it runs
    to completion; distinct from `Child::kill()`, whose future must be awaited
    to send the signal — the checkpoint-4 bug).
  - No runtime (teardown / drop from a non-runtime thread): call `reap_child`
    synchronously. Blocking is fine there (no async worker to stall) and it
    prevents a zombie.

**Design decisions.** `spawn_blocking` was chosen over `tokio::spawn` +
`child.wait().await` to keep the bounded graceful-then-forceful reap (claude
gets a chance to flush its `--resume` session state before SIGKILL) rather
than immediate-kill-and-detach. The stderr-drain task is kept alive
*throughout* the reap and aborted only after the child is gone, preserving the
original ordering so a verbose child can't fill its stderr pipe buffer and
block on exit during the graceful window. The `try_current()` guard means the
common case (drop inside an async command) never blocks a worker, while the
edge case (drop with no runtime) still reaps instead of leaking. No
caller-observable behavior change; the live integration tests assert session
semantics, not which thread reaps. See decisions.md ("Reap claude child off
the tokio worker in `Drop` via `spawn_blocking`").

**Verification.** `cargo check --lib` clean (1 pre-existing dead-code warning
in `agents.rs`); `cargo fmt --check` clean; `cargo clippy --all-targets`
introduces 0 new warnings (the `let_underscore_future` lint on the detached
`spawn_blocking` handle was resolved with `drop(...)` — clippy's recommended
fix for an intentional detach, and not the real unawaited-`kill()`-future bug
it flagged in checkpoint 4); `cargo test --lib` 244 passed / 0 failed / 8
ignored. The 8 ignored are the live `claude` integration tests (need
`LOOPDECK_TEST_AUTH_TOKEN` + network); not re-run here, but the reap behavior
is unchanged so they should still pass.

Files changed: src-tauri/src/claude_session.rs,
.loopdeck/{loops.md, decisions.md}.

### 2026-07-10 — Blocking I/O offloaded to `spawn_blocking` (P2 robustness)

- **Status**: completed
- **Completed**: 2026-07-10

Four `async` Tauri commands were doing real blocking work on the tokio worker
thread — recursive `walkdir`, per-repo `git` subprocess spawns, and file reads.
A scan of a large directory tree or a `list_projects` over many repos parked the
worker for seconds, stalling every other IPC command sharing that thread (the UI
froze for the duration). The `Mutex<GlobalConfig>` lock was held *across* that
work too, so concurrent config access blocked as well.

**Changes (`commands.rs`).**
- New private `blocking_task_failed(JoinError) -> AppError` helper + new
  `AppError::BlockingTask(String)` variant (with serialize `kind` arm) so a join
  failure (task panic/cancel) crosses the IPC boundary instead of leaking a raw
  `tokio::task::JoinError`.
- `scan_directory`: `scanner::scan_directory` (walkdir + per-repo git) moved
  inside `spawn_blocking`. The config lock is acquired only briefly — once before
  (to read `scan_depth`) and once after (to cross-reference `has_loopdeck`).
- `import_project`: the early "already registered" return stays under a brief
  lock; the heavy bootstrapping — `quick_scan_directory` + `bootstrap_project` +
  `git::check_git_info` + `read_current_loop` — runs in `spawn_blocking`,
  returning `(ProjectMeta, GitInfo, Option<String>)`. Registry add + `save()`
  happen under a brief lock after.
- `list_projects`: snapshots project paths under a brief lock, refreshes git
  info + current loop per project on the blocking pool keyed by path, then
  applies + saves under a brief lock. Keying by path keeps the apply aligned
  even if the registry changed between snapshot and apply. `derive_run_states`
  now runs outside the config lock.
- `rescan_project`: resolves the target (registered + path-exists) under a
  brief lock, runs `git::check_git_info` in `spawn_blocking`, applies + saves
  under a brief lock. Preserved the prior quirk of not refreshing
  `last_commit_message` (out of scope to change).

**Design decisions.** The multi-second walkdir/git work was the problem;
`config.save()` (a brief atomic file write) is intentionally kept on the worker
under the lock. Command signatures and return types are unchanged, so no
frontend edits were needed (the frontend only switches on `kind === "conflict"`,
unaffected by the new variant). See decisions.md ("Offload blocking I/O in Tauri
commands to `spawn_blocking`").

**Verification.** `cargo check --lib` clean (1 pre-existing dead-code warning);
`cargo fmt --check` clean for the changed files (pre-existing `secrets.rs`
diffs untouched); `cargo clippy --all-targets` introduces 0 new warnings (all
warnings pre-existing); `cargo test --lib` 242 passed / 0 failed / 8 ignored.

Files changed: src-tauri/src/{commands.rs, error.rs},
.loopdeck/{loops.md, decisions.md}.

### 2026-07-10 — Auth token moved to OS keychain (P2 secret hygiene)

- **Status**: completed
- **Completed**: 2026-07-10

Moved the agent auth token out of plaintext `~/.config/loopdeck/config.yaml`
into the platform-native credential store, and hardened the config file's
permissions as a defense-in-depth floor.

**Backend.**
- `secrets.rs` (already scaffolded): `load_auth_token` / `store_auth_token` /
  `delete_auth_token` over the `keyring` crate (macOS Keychain / Windows
  Credential Manager / Linux Secret Service). Failures degrade gracefully — a
  missing token is `Ok(None)`; an unrecoverable backend is `AppError::Config`.
- `config.rs`: `AgentConfig` gained a `has_auth_token: bool` presence flag
  (`#[serde(default, skip_serializing_if = "is_false")]`) — populated only on
  the `get_agent_config` read path so the UI can show a "token stored"
  affordance; never persisted to YAML. `GlobalConfig::save()` now applies a
  `0600` owner-only floor on Unix (`restrict_file_perms`). New
  `migrate_auth_token_to_keychain()` moves a plaintext token to the keychain
  and scrubs it from the in-memory config (`Ok(true)` if it moved something,
  `Ok(false)` for none/empty, `Err` if the keychain rejected a real token —
  then the token is put back so it's never lost).
- `commands.rs`: `set_agent_config` stores a newly-typed token in the keychain
  and scrubs it from the persisted YAML; an empty/`None` token means "leave the
  existing keychain token untouched" (the UI never receives the plaintext back,
  so an unchanged field shows up empty). `get_agent_config` never returns the
  plaintext token — only `has_auth_token`. New `resolve_agent_config` helper
  injects the keychain token at spawn time into a local `AgentConfig` (the
  token lives only for the spawn call, never on `Mutex<GlobalConfig>`), used by
  both `with_session` and the reset-spawn path. New `clear_auth_token` command.
- `lib.rs`: startup migration — `migrate_auth_token_to_keychain` + `save` so a
  plaintext token left by a prior version is moved on first launch and the file
  is (re)tightened to `0600`. If the keychain is unavailable the token stays in
  the `0600` file as the interim floor.
- Drive-by: removed a dead `use tokio::process::Command;` in `agents.rs` left
  by the prior `CommandEnv` refactor.

**Frontend.**
- `types/index.ts`: `AgentConfig.has_auth_token?: boolean`.
- `lib/tauri.ts`: `clearAuthToken()` IPC wrapper.
- `Settings.tsx`: the auth-token field no longer pre-fills the plaintext token
  (it isn't returned over IPC); a "Token stored in OS keychain" badge with a
  "Clear stored token" button appears when a token is set and the field is
  empty; saving a new token clears the field and flips to the stored badge;
  the hint now says the token is stored in the OS keychain, not config.yaml.

**Design decisions.** The plaintext token never crosses IPC to the renderer —
only a presence flag does. The token is resolved from the keychain at spawn
time into a local value, not held on long-lived app state. Keychain
unavailability falls back to the `0600` plaintext file rather than dropping the
token. See decisions.md ("Auth token stored in OS keychain, not config.yaml").

**Verification.** `cargo test --lib` 242 passed / 0 failed / 8 ignored (+5 new
config tests for the presence flag + migration no-op paths); live
`cargo test --lib secrets -- --ignored` round-trip passes against the real
macOS Keychain; `cargo clippy --all-targets` clean for new code; `tsc --noEmit`
clean; `npm run build` passes.

Files changed: src-tauri/src/{config.rs, commands.rs, lib.rs, agents.rs,
claude_session.rs, secrets.rs}, src/{types/index.ts, lib/tauri.ts,
components/settings/Settings.tsx}, .env.example, .loopdeck/{loops.md, decisions.md}.

### 2026-07-05 — Phase 1: Stop the bleeding (security)

- **Status**: completed
- **Completed**: 2026-07-05

Closed the critical/high security findings from the production-readiness audit.
Reframing documented for future readers: `permission.rs` already parks
`Bash`/`Edit`/`Write`/`NotebookEdit`/`WebFetch`/MCP on a manual-approval card
(`MANUAL_APPROVAL_TOOLS`), so the user *is* in the loop for mutating tools; the
"allow-by-default" only governs read-only tools. The destructive floor is the
backstop for when a user clicks "Allow" without reading — that's what got
strengthened, rather than flipping the whole posture.

**Changes.**

- **Leaked API key removed from source.** `sk-64a72…` was hardcoded in
  `claude_session.rs` test_config and a dead commented block in `agents.rs`.
  `test_config()` now reads `LOOPDECK_TEST_AUTH_TOKEN` from env (also
  `LOOPDECK_TEST_BASE_URL`/`LOOPDECK_TEST_MODEL`); the dead block was deleted.
  History scrub intentionally skipped (rotated literal is dead). New
  `.env.example` documents all runtime + test env vars.
- **Strict CSP** (`tauri.conf.json`). Was `null`; now `default-src 'self' ipc:
  http://ipc.localhost`, `script-src 'self'` (no unsafe-inline/eval), only
  `style-src 'unsafe-inline'` (Tailwind v4 + Radix need it). img/font/data
  allowlisted minimally.
- **Shell injection fixed** (`commands.rs`). New `resolve_dir_arg()` canonicalizes
  and rejects non-directories — used by both `open_in_finder` and
  `open_in_terminal` (blocks the macOS `open "x-apple-…"` handler trick).
  macOS terminal launchers no longer interpolate the path into AppleScript —
  it's passed as a separate `osascript … <path>` argv with `on run argv` +
  `quoted form of`. Windows dropped `cmd /C "cd /d {path}"` for `cmd /K` +
  `current_dir()`. Linux was already safe.
- **Destructive floor strengthened** (`permission.rs`). Was a 5-rule prefix list
  trivially bypassed (`rm -r -f`, `find -delete`, `ls; rm -rf`, etc.). Now: lex
  with `shell-words`, quote-aware stage split on `| ; && ||`, walk every stage,
  peel privilege wrappers (`sudo`/`command`/`exec`/`eval`/…), inspect argv[0] +
  flags (case-insensitive, short-flag bundling aware). Catches `rm` with
  recursive+force in any order/form, `find -delete`/`-exec rm`, `dd`, `mkfs*`,
  `chmod/chown -R`, all force-push variants including `--force-with-lease`,
  `curl|sh` pipe-to-shell, smuggled pipeline stages, and wrappers. Falls back
  to legacy prefix rules if parse fails. +13 new tests, all 30 floor tests pass.
- **Capabilities scoped** (`capabilities/default.json`). `shell:default` →
  `shell:allow-open` (the only shell function the frontend uses is `open()` in
  `Markdown.tsx`).
- **Markdown href allowlist** (`Markdown.tsx`). The `a` override handed any
  `href` to Tauri `open()`; now only `http:`/`https:`/`mailto:` get through,
  others drop `href` entirely. Belt-and-braces alongside the CSP.

**Verification.** `cargo test --lib` 188 passed / 0 failed / 7 ignored (was 175
before; +13 new floor tests). `cargo clippy --all-targets` 0 warnings. `cargo fmt`
applied. `npm run build` passes (tsc + vite).

**Outstanding from this loop (carried to P2-P6).** Code signing / notarization /
updater (P2); plaintext token → keychain, `spawn_blocking`, `Drop` blocking,
absolute-path binary resolution, top-level error boundary (P3). CI, lint, frontend
tests (P4). LICENSE / SECURITY.md / CONTRIBUTING / README refresh (P5).

Files changed: src-tauri/src/{permission.rs, commands.rs, claude_session.rs,
agents.rs, Cargo.toml}, src-tauri/{tauri.conf.json, capabilities/default.json},
src/components/shared/Markdown.tsx, .env.example (new), .loopdeck/loops.md.

### 2026-07-05 — Production readiness audit

- **Status**: completed
- **Completed**: 2026-07-05

Three-pronged read of the codebase (Rust backend, React frontend, ops/tooling)
to enumerate what's needed before production. Verdict: not production-ready —
solid foundation (typed IPC, good Rust test coverage, navigation-stable
streaming stores) but real blockers in security, distribution, and quality
gates. Findings fed directly into the Phase 1-6 next-steps list above.

Top blockers surfaced: leaked API key in git history; no CSP; shell injection
in `open_in_terminal`; over-broad capabilities + PATH-resolved binaries; no
code signing / notarization / updater; no CI; no LICENSE/SECURITY/CONTRIBUTING;
zero frontend tests; no markdown sanitization; A11y failures on hand-rolled
dropdowns and question/approval cards.

### 2026-07-03 — TanStack Router (replace Zustand view switching)

- **Status**: completed
- **Completed**: 2026-07-03

Replaced the Zustand `currentView` + conditional rendering pattern with
`@tanstack/react-router` v1 using memory history (no browser URL bar in Tauri).
Views are now proper routes with type-safe navigation.

**`router.tsx`** (NEW — `src/router.tsx`, 200 lines):
- `AppShellLayout` — root route component with sidebar nav, error banner, and
  `<Outlet />` for child route content. Nav items use `<Link>` components;
  active-state detection uses `useRouterState().location.pathname`.
- Route tree: `/` (Dashboard), `/activity`, `/agent`, `/decisions`, `/loops`,
  `/settings`, `/import`, `/project/$projectPath` (URL-encoded filesystem path).
- `createMemoryHistory({ initialEntries: ["/"] })` — in-memory routing for
  the Tauri desktop environment.
- Re-exports `RouterProvider`, `Outlet`, `useNavigate`, `useParams`, `Link`
  for convenience.

**Store changes** (`appStore.ts`):
- Removed `currentView` and `setCurrentView` from the Zustand store — navigation
  is now the router's responsibility.
- `setSelectedProject` simplified: no longer sets `currentView` to `"detail"`.
- Persisted state (`loopdeck-nav`) reduced to `selectedProject` + `detailTab`.

**Hook changes** (`useProjects.ts`):
- `scanFolder` → navigates to `/import` after scan.
- `importRepo` → navigates to `/` after import.
- `removeProject` → navigates to `/` after removal.
- All use `useNavigate()` instead of the old `setCurrentView`.

**View component changes:**
- `Dashboard.tsx`: `handleSelect` and `handleStart` now call `navigate({ to: "/project/$projectPath", params: { projectPath: encodeURIComponent(path) } })` instead of relying on `setSelectedProject` to change views.
- `ProjectDetail.tsx`: reads `projectPath` from `useParams()`, decodes with `decodeURIComponent`, syncs `selectedProject` via `useEffect`. Back button uses `navigate({ to: "/" })`.
- `ImportFlow.tsx`: back button uses `navigate({ to: "/" })`.
- `AppShell.tsx`: reduced to only `PageHeader` export (the layout moved to `router.tsx`'s `AppShellLayout`).

**Design decisions:**
- **Memory history over browser history** — Tauri has no URL bar, so
  `createMemoryHistory` is the natural fit. Routes are purely internal.
- **URL-encoded project paths** — filesystem paths like `/Users/foo/bar` are
  URI-encoded so they travel as a single route segment (`/project/$projectPath`).
  `encodeURIComponent`/`decodeURIComponent` at the navigation/cosumption boundary.
- **Zustand for data, Router for navigation** — the store still owns
  `selectedProject`, `detailTab`, `pendingAgentStart`, and the project list.
  The router owns the current location. No more store-driven view switching.
- **Persisted selection reconciliation** — `loadProjects` still resolves the
  persisted `selectedProject` against the fresh project list on startup,
  clearing it if the project was removed or refreshing it if stale.

**Verification.** `tsc --noEmit` clean; `cargo check` 0 new errors.

Closes loops.md #13 (TanStack Router).

Files changed: src/{router.tsx (new), App.tsx, store/appStore.ts,
hooks/useProjects.ts, components/{layout/AppShell.tsx, dashboard/Dashboard.tsx,
detail/ProjectDetail.tsx, import/ImportFlow.tsx}},
.loopdeck/{loops.md, decisions.md}.

### 2026-07-03 — Standalone Decisions + Loops views

- **Status**: completed
- **Completed**: 2026-07-03

Added two standalone top-level views — Decisions and Loops — that aggregate data
across all projects. Previously this content was only accessible inside
`ProjectDetail`'s tabbed sidebar; now both are first-class views accessible from
the main navigation.

**`DecisionsView.tsx`** (NEW — `src/components/decisions/DecisionsView.tsx`, 240 lines):
- Loads all decisions from every project's `.loopdeck/decisions.md`.
- Filters: free-text search (title, context, consequences, project name),
  status tabs (All / accepted / proposed / superseded), project dropdown.
- Cards grouped by month, each showing project name, date, title, status badge,
  context preview (2-line clamp). Click to expand full context + consequences.
- Colour-coded status: accepted=green, proposed=amber, superseded=muted.
- States: loading spinner, error, empty ("No decisions yet"), filtered-empty
  with "Clear filters" link.

**`LoopsView.tsx`** (NEW — `src/components/loops/LoopsView.tsx`, 210 lines):
- Loads all loop statuses from every project's `.loopdeck/loops.md`.
- Stats bar: active loops, pending next steps, completed history, project count.
- Cards sorted: in-progress loops first, then by project name. Active cards
  have a green-tinted border + background highlight, Play icon, and "Active" tag.
  Completed/paused get CheckCircle/Circle icons.
- Expanded card shows: current loop metadata (started/completed dates), next
  steps list (checked items in green strikethrough, unchecked with arrow icon),
  history summary (last 5 completed loops with "+N more" overflow).
- States: loading, error, empty ("No loops yet").

**Integration:**
- `types/index.ts`: `AppView` gained `"decisions"` and `"loops"`.
- `AppShell.tsx`: Lightbulb and Repeat nav items added.
- `App.tsx`: Both views wired.

**Design decisions:**
- **Project-level sorting for Loops** — active projects first, then
  alphabetical. The user's primary question is "what should I work on next?",
  so active loops must surface above completed ones. Within the same
  activity tier, alphabetical is predictable.
- **Expand-in-place cards vs separate pages** — both views use click-to-
  expand cards instead of navigating to a detail page. Since there's no
  TanStack Router yet, per-card routing would need Zustand state management
  (selected decision ID, selected loop path), which adds complexity without
  clear benefit. The expand-in-place pattern shows detail inline while keeping
  the list visible for context.
- **Month grouping for Decisions** — decisions use month-level buckets
  (not day-level like Activity Feed) because decision dates are date-only
  strings (no time component) and there are typically fewer decisions than
  agent turns. Month grouping avoids single-item day sections.

**Verification.** `tsc --noEmit` clean; `cargo check` 0 new errors.

Closes loops.md #11 (standalone Decisions) and #12 (standalone Loops).

Files changed: src/{types/index.ts, App.tsx,
components/{layout/AppShell.tsx, decisions/DecisionsView.tsx (new),
loops/LoopsView.tsx (new)}}, .loopdeck/{loops.md, decisions.md}.

### 2026-07-03 — Activity Feed view (`/activity`)

- **Status**: completed
- **Completed**: 2026-07-03

Added a chronological event feed that aggregates activity from all registered
projects into a single timeline — agent turns, architectural decisions, and
development loop completions, merged and sorted by timestamp.

**`ActivityFeed.tsx`** (NEW — `src/components/activity/ActivityFeed.tsx`, 240 lines):

- **Data collection**: on mount, iterates all registered projects and fetches
  three data sources per project: `agentGetConversation` (turns),
  `getDecisions` (decisions), and `getLoops` (loop history). Each source is
  caught independently — a missing file (e.g. no transcript yet) is skipped
  silently without failing the entire feed.
- **Event unification**: three collectors (`turnsToEvents`, `decisionsToEvents`,
  `loopsToEvents`) normalise each source into a common `ActivityEvent` shape
  with `kind` discriminator (`turn_user` | `turn_assistant` | `turn_error` |
  `decision` | `loop_completed`), project name/path, timestamp, one-line
  summary, and optional detail body.
- **Timeline rendering**: events sorted descending by timestamp, grouped into
  date buckets (Today / Yesterday / "Monday, July 1"), each group shown as a
  section with a sticky date heading, count badge, and a divider line.
- **Event row**: colour-coded icon per kind (User=neutral, Bot=primary,
  Error=destructive, Decision=warning, Loop=success). Project name + timestamp
  on the top row, summary on the second (line-clamped to 2 lines). Click-to-
  expand detail for events with body content (turn text, decision context,
  loop metadata) shown in a monospace block with max-height + scroll.
- **States**: loading spinner, error display, empty state ("No activity yet"
  with Activity icon and guidance text).

**Integration:**
- `types/index.ts`: `AppView` gained `"activity"`.
- `AppShell.tsx`: Activity icon nav item between Dashboard and Agent Runner.
- `App.tsx`: `ActivityFeed` rendered on `currentView === "activity"`.

**Design decisions:**
- **Unified event shape over separate sections** — merging conversations,
  decisions, and loops into a single `ActivityEvent[]` (discriminated by
  `kind`) keeps the timeline rendering logic simple: one sort, one grouping
  pass, one render loop. The alternative (separate sections per source) would
  fragment the chronology and require the user to mentally merge timelines.
- **Best-effort per-source fetching** — each API call per project is tried
  independently; a missing `.loopdeck/sessions/active.jsonl` doesn't prevent
  decisions and loops from appearing. This is important for projects that
  haven't run an agent yet but have decisions/loops from manual edits.
- **Date-only timestamps for decisions/loops** — decisions use `"2026-06-22"`
  format (no time component). We synthesise midnight UTC timestamps
  (`dateToTs`) so they sort correctly within the day's bucket. This means
  decisions always appear at the top of their date group, which is acceptable
  since they're typically batched by session, not by exact hour.

**Verification.** `tsc --noEmit` clean; `cargo check` 0 new errors.

Closes loops.md #10 (Activity Feed view).

Files changed: src/{types/index.ts, App.tsx,
components/{layout/AppShell.tsx, activity/ActivityFeed.tsx (new)}},
.loopdeck/{loops.md, decisions.md}.

### 2026-07-03 — Agent Runner view (`/agent`)

- **Status**: completed
- **Completed**: 2026-07-03

Added a standalone, terminal-themed AI agent runner view accessible from the
sidebar. Unlike the project-specific Agent tab in ProjectDetail, the Agent
Runner is a top-level view where the user can switch between projects without
leaving the agent interface.

**`AgentRunner.tsx`** (NEW — `src/components/agent/AgentRunner.tsx`, 370 lines):

- **Left panel** (280px) — scrollable project list showing all registered
  projects with session metadata: live status indicator (green dot for active
  sessions within 30 min), turn count, last activity timestamp, and project
  path. Sorted: live sessions first, then by recency. Empty state when no
  projects are registered.
- **Right panel** — terminal-themed agent interface:
  - Header bar with terminal icon, `loopdeck agent ~/project-name` path, and
    project filesystem path.
  - Toolbar: **Run next loop** (green, starts/continues development loop from
    `.loopdeck/loops.md`) and **Reset** (archive transcript, drop process).
    Turn counter on the right.
  - Scrollable output area with monospace font (`JetBrains Mono`):
    - `❯ user` / `❯ assistant` prompts in green/primary with timestamps and
      token-usage stats
    - Turn content with `whitespace-pre-wrap` preserving agent formatting
    - Empty state: "Select a project" or "No conversation yet" with CTA
  - Live streaming: tool-call activity (diamond `◈` markers in warning color),
    streaming text with green pulsing cursor, busy indicator
  - Composer: green `❯` prompt + single-line input, Enter to send
- **Streaming orchestration**: reuses the same `Channel<ClaudeEvent>` pattern
  as `AgentPanel` — `runStreamingTurn(prompt?)` creates a Channel, wires
  `onmessage` for delta accumulation (`text_delta`, `tool_use`, `result`), and
  calls `agentStartLoopStreaming` / `agentSendMessageStreaming` accordingly.
  Transcript reload on Result event. Mounted guard for channel safety.
- **Session scanning**: on mount, queries all projects for their transcripts
  to derive live/not-live status (active if last assistant turn < 30 min ago).

**Integration:**
- `types/index.ts`: `AppView` gained `"agent"`.
- `AppShell.tsx`: Terminal icon nav item between Dashboard and Import Repo.
- `App.tsx`: `AgentRunner` component rendered on `currentView === "agent"`.

**Design decisions:**
- **Terminal theme not Chat bubble theme** — The Agent Runner uses monospace
  font, dark background (`oklch(0.13_0.01_270)`), prompt indicators (`❯`),
  and flat line-by-line output instead of rounded chat bubbles. This
  distinguishes it from the project-specific Agent Panel and signals
  "developer tool" rather than "chat app".
- **Standalone project selector** — Unlike AgentPanel (reached via Dashboard →
  project → Agent tab), the Agent Runner has its own project list, so the user
  can switch between agent sessions without navigating back to the dashboard.
  This is the "tmux for AI agents" pattern.
- **Shared streaming pattern** — `AgentRunner` does NOT reuse the `Chat`
  component because the terminal aesthetic requires fundamentally different
  rendering (no avatars, no bubbles, prompt-based layout, monospace font). It
  DOES reuse the same streaming orchestration pattern: Channel → `onmessage` →
  delta accumulation → Result → reload. The two components (AgentPanel+Chat,
  AgentRunner) are rendering-siblings but orchestration-cousins — same
  approach, different visual output.

**Verification.** `tsc --noEmit` clean; `cargo check` 0 new errors (3
pre-existing warnings).

Closes loops.md #9 (Agent Runner view).

Files changed: src/{types/index.ts, App.tsx,
components/{layout/AppShell.tsx, agent/AgentRunner.tsx (new)}},
.loopdeck/{loops.md, decisions.md}.

### 2026-07-03 — Streaming frontend chat UI with Tauri Channel
- **Status**: completed
- **Completed**: 2026-07-03

Upgraded `AgentPanel.tsx` from batch-only APIs to real-time streaming via Tauri
`Channel<ClaudeEvent>`. The agent's response now renders token-by-token as it
arrives instead of showing a spinner for the full turn duration.

**Backend.**
- `commands.rs`: new `agent_start_loop_streaming` command — builds the next-loop
  prompt server-side (same `build_next_loop_prompt`) and sends via
  `send_and_record_streaming` so the Start-next-loop flow also streams.
- `lib.rs`: registered `agent_start_loop_streaming` in the invoke handler.

**Frontend.**
- `lib/tauri.ts`: `agentStartLoopStreaming(path, onEvent: Channel<ClaudeEvent>)`
  — typed IPC wrapper for the new streaming start-loop command.
- `AgentPanel.tsx`: full rewrite with streaming architecture:
  - `runStreamingTurn(prompt?)` — shared helper that creates a `Channel`,
    wires `onmessage` to accumulate `TextDelta`/`ThinkingDelta`/`Result` events,
    calls the appropriate streaming IPC, and reloads the transcript on completion.
  - Both "Start next loop" and free-form Send use streaming — no batch fallback.
  - `mountedRef` guards channel event handlers against post-unmount state updates.
- `Chat.tsx` (NEW, extracted from AgentPanel) — reusable presentational component:
  - `TurnBubble` — persisted transcript turn (user/assistant/error with usage meta).
  - `ThinkingBlock` — collapsible model reasoning (ChevronDown/ChevronRight toggle).
  - `StreamingBubble` — live token accumulation with typewriter cursor, spinner→Bot
    avatar transition on Result, usage/duration meta in transient window.
  - `Chat` container — scrollable transcript, auto-scroll, empty state, error banner
    with dismiss, composer (Enter to send, Shift+Enter for newline).
  - Pure presentational — no Tauri/Channel imports; all state via props.

**Design decisions:**
- Channel events are the single source of truth for turn state. The invoke
  Promise is only used for infra-level error catching (timeout, no config,
  spawn failure). Model-level errors (`is_error: true`) are surfaced from the
  `Result` event, not from Promise rejection — consistent with the existing
  decision that streaming commands return `()` not `AgentResponse`.
- The `StreamingBubble` renders alongside persisted `TurnBubble`s during a
  turn. When the `Result` event triggers a transcript reload, the streaming
  bubble is naturally replaced by the newly-persisted turn. No imperative
  DOM manipulation — React reconciliation handles the transition.
- Thinking is hidden by default (collapsed) and toggled explicitly. This
  keeps the UI clean during normal turns while making extended thinking
  inspectable when needed.
- **Presentational Chat, streaming orchestration in AgentPanel** — `Chat`
  is a pure rendering component with zero Tauri knowledge, making it reusable
  (e.g. for a standalone `/agent` view) and testable in isolation. `AgentPanel`
  remains the single owner of Channel lifecycle and transcript persistence.
  State flows one way: Channel events → AgentPanel setState → Chat props.

**Verification.** `cargo check` 0 new errors (3 pre-existing warnings);
`cargo test --lib` 108/108 passed (5 ignored live); `tsc --noEmit` clean.

Closes loops.md "Frontend chat UI" step.

Files changed: src-tauri/src/{commands.rs, lib.rs}, src/{lib/tauri.ts,
components/detail/{AgentPanel.tsx, Chat.tsx (new)}}, .loopdeck/{loops.md, decisions.md}.

### 2026-07-03 — Streaming `send_message_streaming` with `ClaudeEvent` + `Channel<T>`
- **Status**: completed
- **Completed**: 2026-07-03

Added a streaming variant of `send_message` so the frontend can render assistant
tokens as they arrive instead of waiting for the full turn to buffer. The
streaming path shares the same process/lock/transcript pipeline as the batch
path — only the read loop differs.

**Backend.**
- `agents.rs`: new `ClaudeEvent` enum (Serialize, Clone) with three variants —
  `TextDelta` (one per `ContentBlock::Text`), `ThinkingDelta`, and `Result`
  (terminal; carries the full aggregated `AgentResponse` fields). Made
  `ContentBlock`, `AssistantMessage`, and `RawUsage` `pub(crate)` so
  `claude_session.rs` can iterate content blocks for per-block event emission.
- `claude_session.rs`: `send_message_streaming(&mut self, text, channel:
  &Channel<ClaudeEvent>)` — writes the user turn to stdin (same as `send_message`),
  then reads NDJSON lines, emitting per-content-block `ClaudeEvent`s as each
  `assistant` message arrives, accumulating into `ResponseAccumulator`, and
  emitting the terminal `ClaudeEvent::Result` on turn completion. Channel sends
  are best-effort (`let _ = channel.send(…)`) — a closed channel (frontend
  navigates away) is silently dropped. Same 180s timeout as `send_message`.
- `commands.rs`: `agent_send_message_streaming(path, prompt, on_event:
  Channel<ClaudeEvent>)` Tauri command + `send_and_record_streaming` helper
  (same pre-send user-turn append + post-send assistant-turn append as
  `send_and_record`, but calls `send_message_streaming`). Returns `()`
  rather than `AgentResponse` — the terminal `ClaudeEvent::Result` is the
  single source of truth for the frontend.
- `lib.rs`: registered `agent_send_message_streaming` in the invoke handler.

**Frontend.**
- `types/index.ts`: `ClaudeEvent` discriminated union type mirroring the Rust
  enum (`text_delta`, `thinking_delta`, `result`).
- `lib/tauri.ts`: `agentSendMessageStreaming(path, prompt, onEvent:
  Channel<ClaudeEvent>)` — typed IPC wrapper that passes the Tauri `Channel`
  from `@tauri-apps/api/core`.

**Design decisions:**
- The streaming and batch paths share `ResponseAccumulator` — they can't drift
  in how they aggregate the final response.
- Per-content-block emission (not per-NDJSON-line) matches the UI's natural
  rendering granularity: each `TextDelta` is a complete text fragment.
- `send_message` is *not* refactored to call `send_message_streaming` with a
  dropped channel — the batch path is simpler and doesn't allocate channel
  overhead; the duplication (~15 lines of stdin write) is small.
- Channel dropping is expected and non-fatal: the turn completes regardless,
  and the transcript is always recorded.

**Verification.** `cargo check` 0 new errors (3 pre-existing warnings);
`cargo test --lib` 108/108 passed (4 ignored live); `tsc --noEmit` clean.

Closes loops.md #7 (streaming variant).

Files changed: src-tauri/src/{agents.rs, claude_session.rs, commands.rs,
lib.rs}, src/{types/index.ts, lib/tauri.ts}, .loopdeck/{loops.md, decisions.md}.

### 2026-07-03 — Multi-project Claude session orchestration (Start button + Agent tab)
- **Status**: completed
- **Completed**: 2026-07-03

Wired the existing `ClaudeSession` into the LoopDeck UI — pressing **Start** on
a project card now spawns the agent, prompts it for the next loop from
`.loopdeck/loops.md`, and drives work via the orchestrator skill conventions.
Adds true cross-project parallelism, a persisted conversation transcript, and
resume-across-restarts.

**Phase 0 — resume spike (the gate).** The PRD's central risk —
`--resume <id>` composed with `--input-format stream-json` had never been
tested together — was de-risked first with a single ignored integration test
(`test_session_resume_after_restart`): plant a codeword → drop the session
(process dies, simulating restart) → re-spawn with `--resume <id>` → assert
recall. It passed against the live provider, so the full resume path was
built on top of it.

**Backend.**
- `claude_session.rs`: `spawn` gained `resume_session_id: Option<&str>`;
  pushes `--resume <id>` when set.
- `conversation.rs` (NEW): `ConversationTurn` (Serialize/Deserialize) +
  `load_conversation` / `last_session_id` / `append_turn` / `archive_conversation`.
  Storage: `<project>/.loopdeck/sessions/active.jsonl` (append-only JSONL) +
  `archive-<ts>.jsonl` (rotated on reset). 11 offline unit tests.
- `commands.rs`: `AppState.claude_sessions` restructured to the two-layer lock
  (`Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<ClaudeSession>>>>`) — outer
  std Mutex guards the map for microseconds (never across `.await`), inner
  per-project tokio Mutex holds for a full turn so projects run concurrently
  while same-project turns serialize. `with_session` (get-or-spawn, returns
  the Arc), `build_next_loop_prompt` (first unchecked `- [ ]` under
  `## Next Steps`, raw read since `memory::parse_loops` drops the
  checked/unchecked distinction), and `send_and_record` (append user turn
  before send → send → append assistant turn — crash-safe). Four Tauri
  commands: `agent_start_loop`, `agent_send_message`, `agent_get_conversation`,
  `agent_reset_session`.
- `agents.rs`: `UsageInfo` made `pub` + `Deserialize` + `PartialEq` so
  `ConversationTurn` can carry and round-trip it.

**Frontend.**
- `ProjectCard.tsx`: prominent **Start** CTA (Play icon, primary) above the
  icon-tile row.
- `Dashboard.tsx`: wires `onStart` → `setSelectedProject` +
  `setDetailTab("agent")` + `setPendingAgentStart(path)`.
- `ProjectDetail.tsx`: local `useState<DetailTab>` lifted into the store
  (`detailTab` / `setDetailTab`); new `agent` tab (Bot icon) renders
  `<AgentPanel>`.
- `AgentPanel.tsx` (NEW): loads transcript on mount; auto-fires
  `agent_start_loop` when `pendingAgentStart` matches; renders chat bubbles
  (user/assistant/error styling, usage + duration meta); Start / Send
  (free-form, Enter-to-send) / New conversation controls; spinner while busy.
- `types/index.ts`, `lib/tauri.ts`, `store/appStore.ts`: `"agent"` tab,
  `ConversationTurn` / `AgentResponse` / `UsageInfo` types, four typed IPC
  wrappers, `detailTab` + `pendingAgentStart` store state.

**Verification.** `cargo check` 0 errors; `cargo clippy` 0 new warnings (8
pre-existing untouched); offline `cargo test --lib` 108 passed; live
`cargo test --lib claude_session -- --ignored` 4/4 passed (existing 3 +
resume); `tsc --noEmit` clean. Manual `tauri dev` UI verification left to the
user.

Closes loops.md #4 (per-project turn lock), #5 (`with_session`), #6
(`agent_send_message`).

Files changed: src-tauri/src/{claude_session.rs, conversation.rs (new),
commands.rs, agents.rs, lib.rs}, src/{types/index.ts, lib/tauri.ts,
store/appStore.ts, components/dashboard/{ProjectCard.tsx, Dashboard.tsx},
components/detail/{ProjectDetail.tsx, AgentPanel.tsx (new)}},
.loopdeck/loops.md.

### 2026-07-03 — ClaudeSession resilience hardening (checkpoint 4)
- **Status**: completed
- **Completed**: 2026-07-03

Closed the three foundation gaps flagged in checkpoint 3, plus a real Drop
bug found via clippy along the way.

- **stderr-drain task**: `Stdio::null()` → `Stdio::piped()` + a background
  `tokio::spawn` that loops `read_line` on stderr and logs each non-empty line
  at debug (`[claude stderr] …`), exiting on EOF. Eliminates the latent
  deadlock where a verbose child fills its OS pipe buffer with nowhere to go.
  Handle stored as `stderr_drain: Option<JoinHandle<()>>`; `Drop` aborts it
  defensively after reaping the child.
- **`send_message` timeout**: wrapped the whole turn (stdin write + read-until-
  `result`) in `tokio::time::timeout` with a new `SEND_MESSAGE_TIMEOUT`
  const (180s). A stuck peer now fails loudly as `AppError::Agent("…
  timed out after 180s")` instead of hanging the caller. Post-timeout the
  session is left mid-turn — documented as "drop, don't resend".
- **Drop restructure (bonus bug fix)**: clippy's `let_underscore_future`
  warning surfaced a real defect — the force-kill path used `let _ =
  self.child.kill()` / `wait()`, but tokio's `kill()`/`wait()` return
  *futures*; dropping them unawaited meant the SIGKILL was never sent and the
  child was leaked, not killed. Rewrote `Drop` into two clear phases (graceful
  5s EOF window → forceful `start_kill()` + 2s reap) sharing a new
  `poll_reap(child, window)` helper (non-blocking `try_wait()` paced with
  `thread::sleep`). `start_kill()` is synchronous — the correct tokio API for
  a sync `Drop`.

Verified: `cargo check` + `cargo clippy` clean for new code (remaining
warnings are pre-existing dead-code that clears once `ClaudeSession` is wired
into a Tauri command). All 3 live integration tests pass (`test_session_single_turn`,
`test_session_current_directory`, `test_session_retains_context_across_turns`) —
the stream-json protocol is unaffected and `Drop` still reaps cleanly.

Next up: #4 per-project turn lock, #5 `with_session` helper, #6 `agent_send_message`
Tauri command.

Files changed: src-tauri/src/claude_session.rs.

### 2026-07-02 — ClaudeSession async/tokio migration (checkpoint 3)
- **Status**: completed
- **Completed**: 2026-07-02

Migrated `ClaudeSession` from `std::process` to `tokio::process` to prepare for
concurrent multi-project sessions and streaming. `send_message` is now `async`,
reading stdout via `AsyncBufReadExt::read_line().await` and writing stdin via
`AsyncWriteExt::write_all().await`. `Drop` rewritten for tokio: `start_kill()`
plus a bounded `try_wait()` reap loop (no `.await` in `Drop`).

Two bugs fixed along the way: (1) missing `\n` on NDJSON writes — lost when
`writeln!` became `write_all` during the migration, it silently broke the input
protocol and stalled reads; surfaced by removing a stray `.ok()` that was
swallowing the write error. (2) `Stdio::piped()` stderr with no reader — latent
deadlock risk, switched to `Stdio::null()` for now (proper drain task is a
next step).

Also introduced a `CommandEnv` trait so `apply_agent_config` is generic over
both std and tokio `Command` — keeps the offline env-var inspection tests
working via std's `get_envs()` while production uses tokio. `spawn` now takes
`project_path` and calls `cmd.current_dir(project_path)` so claude runs in the
project, not in loopdeck's cwd.

Live integration tests pass against the provider (single-turn, current-directory,
and cross-turn context retention). Commits `4a10df9` (config foundation) and
`192ac8a` (ClaudeSession) on `feat/claude-session`.

Files changed: src-tauri/src/{claude_session.rs, agents.rs, commands.rs, lib.rs,
config.rs}, src/{types/index.ts, lib/tauri.ts, App.tsx, components/{layout/AppShell.tsx, settings/Settings.tsx}}.

### 2026-06-22 — V2 Agent Memory Layer
- **Status**: completed
- **Completed**: 2026-06-22

Full V2 agent memory layer implemented across 4 phases:

**Phase 1 — Backend (rust-expert):** memory.rs with lenient Markdown parser for decisions.md
(architectural decision records) and loops.md (current loop, next steps, history). Two new IPC
commands: get_decisions, get_loops. 22 unit tests covering edge cases (em dash, hyphen,
empty files, missing headings, partial file creation).

**Phase 2 — Frontend (vite-senior-engineer):** DecisionsPanel and LoopsPanel components
with loading/empty/error states. Sidebar tab navigation in ProjectDetail (Overview |
Decisions | Loops). All matches existing Zustand + typed IPC conventions.

**Phase 3 — Agent Convention:** Project-local .claude/skills/orchestrator SKILL.md extending
the global orchestrator with .loopdeck/ write conventions. CLAUDE.md updated with memory
convention. settings.local.json Stop hook with dual approach: command hook with
hookSpecificOutput.additionalContext (injects memory reminder into model context) and shell
script (mechanical heartbeat fallback). Initial implementation used `type: "prompt"` which
silently failed — fixed by switching to `type: "command"` with JSON output. Hook verified
working via pipe-test and jq validation.

**Phase 4 — Review:** rust-code-reviewer and vite-senior-engineer review completed. One
medium finding (leading-newline split pattern) fixed. 5 additional edge case tests added.
Final: 52 Rust tests passing, TypeScript clean, 12 IPC commands registered.

Files created: memory.rs (610 lines), DecisionsPanel.tsx, LoopsPanel.tsx (both ~120 lines),
DecisionsPanel.css, LoopsPanel.css, orchestrator SKILL.md, loopdeck-memory-write.sh.
Updated: ProjectDetail.tsx/CSS (sidebar nav), types/index.ts, tauri.ts, lib.rs, commands.rs,
CLAUDE.md, settings.local.json, .loopdeck/decisions.md (6 decisions), .loopdeck/loops.md.

### 2026-06-22 — V2 Agent Memory Backend
- **Status**: completed
- **Completed**: 2026-06-22

Created memory.rs with Markdown parser for decisions.md and loops.md. Two new IPC commands:
get_decisions and get_loops. 18 new tests. All 47 tests passing.

### 2026-06-22 — V1 Gaps
- **Status**: completed
- **Completed**: 2026-06-22

Fixed 4 V1 gaps: scan_depth enforcement, last_opened on dashboard, detected_stack +
description_preview on import, rescan_project command. 30→30 tests (added max_depth test).

### 2026-06-22 — V1 Core
- **Status**: completed
- **Completed**: 2026-06-22

Built the scanner, .loopdeck/ bootstrap, project config registry, and full React UI.
10 IPC commands: scan, import, list, get, update_description, remove, open_in_finder,
open_in_terminal, regenerate_description, rescan_project. 30 Rust tests passing.

### 2026-08-28 — prd-night-run-surfaces Phase 2: plan-tonight wizard (3-step modal + queueRun final action)
- **Status**: completed
- **Completed**: 2026-08-28

`PlanTonightWizard.tsx` (3-step modal mounted from the drawer header's `PlanTonightButton`),
`dependencyLabel()` in lib/nightRun.ts, createRunPlan at the 1→2 transition, live interviews
inline via the shared pending-question slot, final action = queueRun. Verifier PASS (2/2). PR #89.

### 2026-08-30 — prd-night-run-surfaces Phase 3: morning-report drawer + rail sun badge + shared parked inbox
- **Status**: completed
- **Completed**: 2026-08-30

All three queued loops in one session: `MorningReportTab.tsx` (verdict table, kill callouts,
collapsible `AuditSlice` tail) in the Agent-tab slot with a stay-on-report latch; rail door sun
"morning report ready" badge with clear-once-opened latch (`appStore.morningReportSeen`);
`ParkedQuestionInbox.tsx` extracted from NightRunTab so the report's "Answer & requeue" runs both
night-variant requeue paths identically. `morningReportReady()` + tests in lib/rail.ts.

---

## Archived from loops.md — 2026-08-30 (memory-hygiene compaction)

<!-- Full-fidelity copy of origin/main's active loops.md from '## History'
     down (post-#92 state). An earlier variant of this appendix derived from
     the c81ab69 lineage was superseded by this union rebuild; that lineage's
     unique Current/Next Steps text is preserved in git history (c81ab69). -->

## History

- ✅ **`prd-night-run-surfaces` Phase 2 items 1-2 — plan-tonight wizard + queue-run wiring** (2026-08-28) — Branch started by merging draft PRs #87 + #88 (run's pre-answered clarification) so the wizard's mount point (`PlanTonightButton`, item 3) and Phase 1's night variant exist. Item 1: new `PlanTonightWizard.tsx` — a 3-step shadcn-`Dialog` opened from the drawer header. Step 1: queueable-loop picker (same `!done && !noId` gate, grouped by epic · PRD · phase) where each checked loop shows its dependency label from new pure `dependencyLabel()` (`lib/nightRun.ts`, mirrors `run_executor.rs::build_run_plan`'s authored-order predecessor chain — selection order IS the dependency chain), plus stall-policy select, budget inputs, and draft-PR consent checkbox. `createRunPlan` fires on the 1→2 transition (clarification: interviews need a plan; abandonment leaves it queued-but-unstarted, same state the panel leaves). Step 2: live pre-flight interviews inline — per-phase Run-interview/Skip controls (same IPC as `RunQueuePanel`'s rows); a running interview polls `listPendingQuestions` at 1s and renders a parked `AskUserQuestionCard` inline below the row (the "text inputs"); submitting answers via `agentAnswerQuestion` unblocks the turn — `runPhaseInterview` then resolves with answers pinned (clarification named `answerParkedQuestion`, which only applies to phases parked mid-run, i.e. `status === "parked"`; a live interview parks on the shared pending-question slot, whose answer path is `agentAnswerQuestion` — deviation recorded in decisions.md). Step 3: consent summary (phases + interview statuses, stall policy, budgets, draft-PR consent) + required checkbox. Item 2: Start button calls the same `queueRun` IPC `RunQueuePanel`'s Start uses, with `useStreamingState` begin/clear + toasts; payload-shape confirmation — `queue_run` takes only the project path and re-reads `run-plan.yaml` (shape fixed by `createRunPlan`), and button gating mirrors `queue_run`'s pending-interview guard; on resolve the wizard closes and auto-switches to the Agent tab (clarification: "close wizard, auto-switch"), which the `useRunStatus` poll swaps for the night variant. Split honored per clarification: loop 1 committed with a disabled stub final action (`650c1c3`), loop 2 replaced it with the wiring (`da093c9`). Tests: +1 `dependencyLabel` case in `tests/frontend/nightRun.test.mjs` (first-phase no-deps, predecessor chain, reorder re-chains, raw-ID fallback). Gates green: `npx tsc --noEmit`, `npm run test:frontend` 20/20, `cargo test` 596 passed, `clippy` clean. Verifier PASS (2/2 criteria, no non-goals scope creep).

- ⛔ **`prd-night-run-surfaces` Phase 2 item 2 — wire the wizard's final action to queue-run: BLOCKED, zero code** (2026-08-26) — Dependency-order mismatch: the run plan queues this loop before `build-the-3-step-wizard`, reversed from the PRD's Phase 2 listing, so at execution time no wizard exists — only item 3's entry-point stub (`PlanTonightButton`, local open/close state, documented as the wizard's future mount point at `ProjectDrawer.tsx:491`). Pre-answered clarification for exactly this case: treat as blocked, record the mismatch as a parked question, produce no code against an undefined target. `loopdeck-prd-verifier` against the loop's criterion: **BLOCK** — FAIL (no wizard, no final action, no queue-run wiring in the changed set; the only `queueRun` call sites are `RunQueuePanel`'s pre-existing retry flow and `NightRunTab`'s Phase 1 requeue, neither wizard-related). Non-goals audit clean. No PR opened (BLOCK verdict gates `open-pr`); parked question in Next Steps for a human to reorder `run-plan.yaml`. Superseded 2026-08-28: run plan reordered, both loops re-queued and completed (entry above).

- ✅ **`prd-night-run-surfaces` Phase 2 item 3 — "Plan tonight" entry point in the drawer header** (2026-08-26) — `ProjectDrawer.tsx` gains a local `PlanTonightButton` in the `SheetHeader` (left of the status badge): fetches epics via `api.getEpics` on mount (runs only while the drawer is open — Radix `Sheet` mounts content conditionally), renders null when nothing is queueable or the fetch fails. Gate is new pure `hasQueueablePhases(epics)` (`lib/nightRun.ts`), mirroring `EpicsPanel.tsx`'s per-loop overnight-run picker gate verbatim (`loop.id && !loop.checked && !loop.done_in_history`, the `!done && !noId` condition at EpicsPanel.tsx:733-752) — shared single source rather than an inline copy, so the header button and the picker checkboxes can't drift. Per the run's pre-answered clarification (wizard items 1-2 queued separately), the button toggles local `open` state (`aria-expanded`, primary-highlighted when open) with no modal content yet — the wizard mounts into that open state later. Tests: +1 `hasQueueablePhases` case in `tests/frontend/nightRun.test.mjs` (open-ID'd loop queueable, id-less/checked/done-in-history not, any-qualifier-anywhere, empty tree). Verifier PASS (1/1 criterion, no non-goals scope creep).

- ✅ **`prd-night-run-surfaces` Phase 1 item 3 — rail-door indicator confirmed + automatic drawer variant switch** (2026-08-26) — Two halves. (1) Rail door: `prd-detail-drawer`'s spike ADR-3 resolved "night run" as the derived run-plan flag (`hasActiveOrQueuedRun`, `src/lib/rail.ts`) — not a new `RunState` variant — so the door's moon badge (built as an explicit placeholder in `prd-rail-corridor-shell` Phase 1) is *the* indicator unchanged; its doc comments in `rail.ts` + `useNightRunStatuses.ts` de-placeholdered to cite ADR-3. (2) Drawer: the Agent-tab-local swap from item 1 didn't auto-select the tab, so opening a moon-badged door could land on any persisted tab. `ProjectDrawer.tsx` now switches to the Agent tab via new pure `shouldAutoSelectNightVariant` (`lib/nightRun.ts`): fires once per continuous drawer-open span per project (local `switchedForPath` ref; reset on drawer close, re-armed on project switch), gated on the same `nightPlan` the tab's swap already uses — a user who navigates away mid-run (or who was already on Agent) is latched and never yanked back, while a run that *starts* while the drawer is open still triggers the one-time switch. Tests: +1 `shouldAutoSelectNightVariant` case in `tests/frontend/nightRun.test.mjs` (fresh-open switches, already-on-Agent no-ops but latches, latched-user-not-yanked, project-switch re-arms, no-plan/closed-drawer never switch). Verifier PASS (1/1 criterion, no non-goals scope creep).

- ✅ **`prd-night-run-surfaces` Phase 1 item 2 — inline parked-question card ("Answer & requeue")** (2026-08-26) — `NightRunTab.tsx`'s parked section replaced read-only payload rendering with an interactive "Parked questions" inbox stacked below the rail/gauges (run's pre-answered clarification: mirror `RunQueuePanel`'s inbox, reuse its component boundary — so the shared `AskUserQuestionCard` is reused, not duplicated). Card split via new `parkedInbox(plan)` (`lib/nightRun.ts`): status-gated to *currently-parked* phases (`p.status === "parked" && park_payload` — payload-only filtering would re-show cards for phases that later completed, since `park_payload` persists); structured `__QUESTIONS__` payloads → `AskUserQuestionCard` with new optional `submitLabel` prop ("Answer & requeue") → `api.answerParkedQuestion` (pin answers + requeue in one IPC, same as `RunQueuePanel`'s `handleAnswerParked`); raw-text payloads → plain "Answer & requeue" button → `api.requeueRunPhase` + `api.queueRun` with `useStreamingState` begin/clear (the exact `handleRetry` flow). Success hides the card optimistically via a local `resolved` set until the drawer's 5s `useRunStatus` poll replaces the plan (NightRunTab doesn't own plan state — can't `setPlan` like RunQueuePanel). Tests: +1 `parkedInbox` case in `tests/frontend/nightRun.test.mjs` (structured/raw split, completed-with-payload excluded, queued-no-payload excluded). Verifier PASS (1/1 criterion, no non-goals scope creep).

- ✅ **`prd-night-run-surfaces` Phase 1 item 1 — night drawer variant (phase-chip rail + 3 budget gauges)** (2026-08-26) — `NightRunTab.tsx` renders one status-colored chip per `plan.phases` (shared `STATUS_COLOR`/`STATUS_LABEL`) and 3 gauges (`budgetGauges`: tokens/phase, wall-clock/phase, total run) with progressbar a11y; per-phase gauges track the worst phase (sequential executor), total reads `plan.wall_clock_secs`. `None` caps fall back to `DEFAULT_RUN_PHASE_TOKEN_CAP=500_000`/`5400`/`28800` literals sync-commented to `limits.rs:102-108` (no new IPC — PRD Non-Goal). `RunQueuePanel`'s `STATUS_LABEL`/`STATUS_COLOR`/`parseParkedQuestions` and `EpicsPanel`'s `idToTitle` walk relocated to shared single sources (`lib/nightRun.ts`, exported `buildIdToTitle`) — reused, not re-deriving; relocation fixed the `slice(start+14)` off-by-one that had silently broken structured parked-question parsing. `ProjectDrawer` swaps `AgentPanel` for the night variant while `hasActiveOrQueuedRun` (same derived flag the rail doors use — no new `RunState` variant, backend untouched). Read-only parked payloads render under the rail; the interactive card is item 2. Tests: `tests/frontend/nightRun.test.mjs` (defaults mirror, worst-phase-not-sum, run-clock-not-phase-sum, clamp, parser round-trip incl. off-by-one regression). Verifier PASS (1/1 criterion, no non-goals scope creep).

- ✅ **`prd-detail-drawer` Phase 1 (spike) + Phase 2 (overlay drawer shell), all 6 checklist items** (2026-08-23) — This run's assigned loop was Phase 1's first item alone (`decide-whether-the-drawer-stays-url-backed-route-or-query-param`), but the working tree at session start already carried a complete, coherent Phase 1+2 implementation (routed `ProjectDetail.tsx` → app-wide overlay `ProjectDrawer.tsx`, built on the previously-unused shadcn `Sheet` primitive) — the spike's decision was validated by building it, not just written as prose first. Recorded 3 ADRs in `docs/epics/selasar-revamp/README.md` (previously a placeholder): **ADR-1** — drawer is pure UI state (`appStore.drawerOpen` + `selectedProjectPath`), not URL/route-backed, because this Tauri app runs an in-memory router with no visible address bar, so route-backing bought no real bookmark/back-button value; the old `/project/$projectPath` route and `ProjectDetail.tsx` are deleted. **ADR-2** — Epics (`EpicsPanel.tsx`, incl. `RunQueuePanel`) and Graph (`KnowledgeGraphPanel.tsx`) tabs relocate as nested sub-tabs under the drawer's Loops and Decisions top-level tabs respectively (`LoopsTabContent`/`DecisionsTabContent` in `ProjectDrawer.tsx`), keeping the drawer at the mockup's literal 4-tab width with both panels reused unchanged. **ADR-3** — Phase 1's third item (confirm with `prd-night-run-surfaces`'s owner whether "night run" needs a real `RunState` variant) resolved as not this spike's blocker: that PRD's own Design section already tracks the question as its own Phase 1 item, and this PRD's Phase 2 build has no variant-selection logic to need it yet. Rail doors, corridor cards, the attention panel, command palette, and stuck-session recovery (`Rail.tsx`/`Dashboard.tsx`/`AttentionPanel.tsx`/`CommandPalette.tsx`/`useStuckSessions.ts`/`useProjects.ts`) all switched from `navigate({ to: "/project/$projectPath" })` to `appStore.openDrawer(path)`. Both PRD checklist files updated in place (`prd-detail-drawer.md` Phase 1 + Phase 2 boxes checked, citing the ADRs and touched files; Phase 3's `tsc` box checked, its manual-smoke box left unchecked — see Next Steps). `loopdeck-prd-verifier` run against the PRD's Goals-table P0/P1 rows (no labeled Acceptance Criteria section): **PASS**, 4/4 criteria, no non-goals scope creep (no night-run variant, wizard, morning report, or `RunState` change in the diff). Gates green: `npx tsc --noEmit` clean, `npm run build` clean; no `src-tauri/` files touched this loop, so `cargo test`/`clippy` not run (frontend-only change, matching this repo's own established convention for backend-untouched loops).
- ✅ **`prd-rail-corridor-shell` Phase 1 — Project rail, all 4 loops** (2026-08-12) — New 72px `Rail.tsx` (`src/components/layout/`) replacing `AppShell.tsx`'s feature-first sidebar: one door per registered project (2-letter initials, `src/lib/rail.ts::doorInitials`), sorted last-active-first (`sortByLastActive`). Door glow ties to `RunState` (idle/working/waiting/done) via a tone→CSS-var map + `color-mix` box-shadow. Night-run badge is a placeholder per the run's own pre-answered clarification — derived from an active/queued `.loopdeck/run-plan.yaml` (`hasActiveOrQueuedRun`, polled every 5s per visible door via new `useNightRunStatuses` hook + existing `getRunStatus`), pending `prd-detail-drawer`'s spike for the real representation. Pin/unpin is a right-click context menu on the door (Radix `DropdownMenu` driven by state, not its default click-trigger, so left-click still navigates); backed by a new `pinned: bool` on `ProjectEntry` (`config.rs`) + `set_project_pinned` command, mirroring the existing `autonomous` flag exactly. Rail shows all doors at ≤5 projects; past 5, pinned-only + one fixed overflow door back to the corridor — falling back to the 5 most recently active when nobody has pinned yet (`selectRailDoors`). Settings moved to a gear icon at the rail's foot (`/settings` route unchanged); the old sidebar's brand mark and "Local only v0.2.0" footer were dropped per the run's answers, with the version badge relocated into the shared header instead (visible on every page, not just the rail). `onNavClick` prop plumbing (AppShell/router.tsx) deleted as dead code — its only branch (`/import`) had no live caller since the Dashboard redesign replaced that nav link with a dropdown. 8 new frontend tests (`tests/frontend/rail.test.mjs`, pure logic — `doorInitials`/`sortByLastActive`/`selectRailDoors`/`hasActiveOrQueuedRun`) since this repo's `node:test` runner has no DOM. Gates green: fmt/clippy(lib, `-D warnings`)/test(596 passed, unchanged — no new Rust tests, matching the untested `set_project_autonomous` precedent)/`tsc --noEmit`/`npm run build`. **Not verified live**: this is a Tauri desktop app with no `_electron`/Playwright driver in this repo and no browser-mode IPC mock, so a real click-through (door glow colors, right-click pin menu, overflow threshold) needs a human with `npm run tauri dev` — same documented gap as every prior UI-only loop in this file.
- **Previous** (2026-08-05):
- **Goal**: `selasar-revamp` / `prd-rebrand-tokens` — complete (all 3 phases). Phase 2 rebrand: full-repo audit + rename of window title, wordmark, and in-app copy to "Selasar" (`.loopdeck/` + `project.yaml` untouched). Phase 3 verification: visual pass in light/dark/system-auto over every existing screen found and fixed 6 sub-4.5:1 WCAG contrast defects in `src/styles.css` (light warning/success/destructive darkened, dark muted-foreground + primary lightened, dark destructive-foreground → ink), and `npx tsc --noEmit` clean with "Selasar" statically confirmed in the window title bar.
- **Status**: completed
- ✅ **PRD delivery order — `order:` frontmatter, migrate/reorder commands, and two epic-sort bug fixes** (2026-08-06, ad-hoc user request, not tied to a docs/epics PRD, branch `claude/debug-vite-components-a36688`) — Added optional `order: u32` PRD frontmatter (`epic.rs`); `read_prds` sort key is `order` → README `## PRD Index` table position → filename, read-only (a first version auto-backfilled on read and corrupted this repo's own `docs/epics/**/*.md` via `cargo test`'s dogfood test — reverted). Two new explicit commands: `migrate_prd_order` (backfill missing values only, idempotent) and `set_prd_order` (full drag-to-reorder rewrite, permutation-validated). New `PrdReorderDialog.tsx` wired into `EpicsPanel.tsx` (reorder button before the edit pencil) — built on plain pointer events, not HTML5 `draggable`, after discovering Tauri's window-level drag-drop (used by `Chat.tsx`/`ImportFlow.tsx`) silently swallows `dragover`/`drop`. Also fixed two real epic-ordering bugs surfaced along the way: `EpicsView.tsx`'s cross-project milestone merge wasn't actually sorted (stale comment claimed it was), and `EpicsPanel.tsx`'s per-project epic list had no sort at all. Both now use a shared `sortEpics` helper (`lib/utils.ts`) — status-primary (`in_progress` → `proposed` → `abandoned` → `completed`), milestone ascending (numeric) secondary. Gates green: `cargo test` 596 passed (61 in `epic.rs`), `tsc --noEmit` clean. See decision of same date. Not verified live in the running app — Tauri IPC needs the real webview, and the dev-server port was held by another session throughout.
- ✅ **`selasar-revamp/grep-the-repo-for-user-visible-loopdeck-occurrences-component`** (2026-08-05) — Full-repo grep of every `LoopDeck`/`loopdeck` occurrence, each tagged by category (user-visible copy / comments / test assertions / left-intact on-disk paths + internal identifiers / docs & tooling); the full tagged list appended to the PRD as `## Phase 2 Audit — "LoopDeck" occurrences (2026-08-05)`, the rename source of truth for the two update loops.
- ✅ **`selasar-revamp/update-src-tauri-tauri-conf-json-s-window-title-and-product-name-to`** (2026-08-05) — `src-tauri/tauri.conf.json` `productName` (`:3`) + window `title` (`:16`) → "Selasar"; `index.html:6` `<title>` → "Selasar" (drives the WebView title bar, per the run interview); bundle `identifier` `com.loopdeck.app` → `com.selasar.app` (`:5`, Phase-2 open-question resolution). `scripts/smoke-test-release.sh` artifact names updated to match (`Selasar.app`/`Contents/MacOS/Selasar`/`com.selasar.app`); the real config-dir path `com.loopdeck.LoopDeck` (`:114`) preserved.
- ✅ **`selasar-revamp/update-all-in-app-user-visible-copy-found-in-the-audit-to-selasar`** (2026-08-05) — Renamed every user-visible "LoopDeck" to "Selasar": sidebar wordmark (`AppShell.tsx:138`), error/empty/settings/import copy (`RootErrorBoundary`/`EmptyState`/`Settings`/`ImportFlow`/`NewProjectDialog`/`KnowledgeGraphPanel`), agent initial prompts (`commands/agent.rs:1000,1011` + `run_executor.rs:152,157`), chat truncation marker (`agents.rs:844`), Codex `clientInfo` title + turn errors (`codex_session.rs:655,745,1254`), run-queue notification titles (`run_queue.rs`), schema-version + deny-reason error strings (`execution.rs`/`permission.rs`), exported-summary header (`progress.rs`), 5 hook templates' docstrings + nudge messages, and the smoke script. Comments renamed for consistency (full file list in the PRD audit); test assertions (`skills.rs` hook-content asserts) + hook templates updated in lockstep. Left untouched: `.loopdeck/` dir name, `project.yaml` schema, `config.rs` `ProjectDirs` (`com.loopdeck.LoopDeck`), log dir `~/Library/Logs/LoopDeck/`, and all lowercase `loopdeck` identifiers. Gates green: `cargo fmt --check` / `cargo clippy --lib -- -D warnings` / `cargo test` 590 passed / `tsc --noEmit` / `npm run build`.
- ✅ **`selasar-revamp/replace-src-styles-css-s-light-and-dark-token-values-with-the`** (2026-08-05) — Replaced `src/styles.css`'s `:root`/`.dark` token values with the paper/ink/teak palette from the run's 3 anchors only (paper `#F5F1E8`, ink `#241E17`, teak `#8A5A3A`): `--background`/`--foreground`/`--primary` map to the literal anchors in both schemes, neutrals are warm oklch interpolations (hue ≈73–87), functional colors (destructive/success/warning) warmed to the family, `--hljs-*` keyword/name/tag remapped to teak, `--shadow-*` ink-tinted (light) / border-based (dark), and the `card-accent-top` gradient to-color warmed. `--color-*` names unchanged. Gates: `tsc --noEmit` + `npm run build` clean.
- ✅ **`selasar-revamp/add-a-font-display-token-for-the-serif-display-font-and-apply-it`** (2026-08-05) — Added `--font-display: ui-serif, Charter, "Iowan Old Style", "Palatino Linotype", Georgia, serif` to the `@theme inline` block (generates the Tailwind `font-display` utility). Applied to the AppShell wordmark + subtitle (rail mark = subtitle per the run interview — the brand tile is icon-only, no wordmark text) and to project names at all 3 render sites (`ProjectList.tsx` row, `ProjectDetail.tsx` breadcrumb header, `ProjectDetail.tsx` tab-rail label).
- ✅ **`selasar-revamp/verify-the-existing-light-dark-system-theme-toggle-renders-correctly`** (2026-08-05) — Verified the light/dark/system toggle renders against the new values via build + structural check (the chosen mechanism — no browser/e2e infra in this repo): `tsc --noEmit` and `npm run build` clean; compiled CSS contains all 3 anchors in both `:root` (light: background `#f5f1e8`, foreground `#241e17`, primary `#8a5a3a`) and `.dark` (background `#241e17`, foreground `#f5f1e8`); `theme.tsx` mechanism untouched (`.dark` class toggle + `prefers-color-scheme` listener in auto); `font-display` utility compiled. PASS per the run interview = 3 anchors present at token level.
- ✅ **`selasar-revamp/visual-pass-in-light-dark-and-system-auto-against-every-existing`** (2026-08-05) — Phase 3 visual pass: system-auto emulated via `theme.tsx` `matchMedia` path (OS untouched); computed WCAG contrast for all 34 token pairs + the real-usage `/10`-tinted blends (StatusBadge/Alert/badges) in light and dark; fixed 6 sub-4.5:1 defects in `src/styles.css` (light warning/success/destructive darkened, dark muted-foreground + primary lightened, dark destructive-foreground → ink); 0 normal-text failures remain (sole residual: dark `text-destructive` on `/10` tint at 4.14, pre-existing). Eyeball + destructive/focus deep interaction deferred to human.
- ✅ **`selasar-revamp/npx-tsc-noemit-clean-manual-smoke-confirming-selasar-appears-in`** (2026-08-05) — `npx tsc --noEmit` clean (exit 0, rerun after token edits); static smoke confirms "Selasar" in the window title bar: `index.html:6` `<title>` + `tauri.conf.json:3` productName + `:16` window title, no "LoopDeck" left in title surfaces. Eyeball deferred to human.
- ✅ **Create Epic/PRD shortcuts + Start a New Project** (2026-08-04, ad-hoc) — `create_project` IPC command (name validation, non-empty-dir guard, best-effort `git init`, shared `register_directory` helper); Dashboard "Add project" dropdown (Import repo / New project), empty-state "New Project" button, `NewProjectDialog`, `CreateSpecDialog` (epic/PRD skeleton writers, collision-guarded, jump into spec editor). Gates: `cargo test` 590 passed, clippy clean, `tsc --noEmit` clean. See decision 2026-08-04.
- ✅ **`prd-docs-accuracy` complete, all 3 phases** (2026-08-04, optimization epic) — Phase 1 audit produced `docs/epics/optimization/docs-accuracy-audit.md` (contradictions D1–D8 in `docs/PRD.md`, C1–C5 in `CLAUDE.md`); Phase 2 rewrote both docs (`docs/PRD.md` Amendments section marking shipped non-goals historical with epic cross-links, `CLAUDE.md` whole-tree + Context Discipline + V1 non-goal line fixed); Phase 3 re-audit zero contradictions (verified counts: 81 commands, 32+9 backend modules, `cargo test` 586 passed/8 ignored), `loopdeck-prd-verifier` PASS, PRD `status` flipped `proposed` → `accepted`, all phase boxes `[x]`. Draft PR opened for review (see `## Next Steps`).
- ✅ **Run-queue reliability: verdict marker must survive to the final message; branch names are now descriptive** (2026-08-04) — A live overnight run parked all 6 batched phases with "no verify verdict found in the turn's final response" despite the agent reporting success; root cause was `extract_verdict` (`run_executor.rs`) reading only the turn's final chat message, which never repeated the `**Verdict:** PASS` marker stated earlier in the transcript. Fixed by strengthening `build_combined_phase_prompt` to require the final message itself end with the literal verdict line — not by loosening the executor's strict "missing marker → does not advance" gate (auto-completing on a missing verdict would ship un-verified work, against ADR-5). Also fixed `run_branch_name` to derive from the first phase's `execution_id` instead of an opaque `run-<uuid>`, e.g. `run/wake-up-notify-after-completed-922a0bfc6c7e`. 4 new tests. Gates green: fmt/clippy(lib, `-D warnings`)/test(589 passed, +4, 8 ignored). See decision of same date.
- ✅ **`assign-loop-id/collision-tests` + `assign-loop-id/round-trip-tests` + `assign-loop-id/frontend-check` — Phase 3, all done in one loop; `prd-assign-loop-id` now fully done, all 3 phases** (2026-08-04) — Read every Phase 1 test first per the task brief before writing anything new: `test_generate_loop_id_no_collision`/`_one_collision`/`_multiple_collisions` already fully covered the 0/1/2+ collision matrix, `test_assign_loop_id_rejects_when_already_has_id` already covered rejection, and `test_assign_loop_id_rewrites_line_preserving_rest_unchecked`/`_preserves_checked_state`/`_collision_scoped_to_epic` already covered round-trip preservation — all against synthetic fixtures built by this test module's own `create_temp_repo`/`write_prd` helpers (`epic.rs`). The literal gap: `round-trip-tests` asks for round-trips "against this repo's own real PRD files," which none of those did. Added one new test, `test_assign_loop_id_round_trips_against_real_repo_prd` (`src-tauri/src/epic.rs:2229`, right after the collision-scoped test) — reads the real, tracked `docs/epics/optimization/prd-memory-hygiene.md` (an id-less unchecked item, "Confirm both active files are under the new budget.", sitting among wrapped list items/prose/headers/blank lines — real-world formatting a synthetic fixture wouldn't exercise), copies it into a temp repo so the tracked file is never mutated, runs `assign_loop_id`, and asserts the result is byte-for-byte identical to the original except the target line gaining the id prefix. No other new Rust tests added — padding the suite with redundant coverage would have missed the point. `assign-loop-id/collision-tests` and the round-trip half of `assign-loop-id/round-trip-tests` are checked because Phase 1's existing tests already fully satisfy them, not because anything new was written for those two. **`frontend-check`**: `npx tsc --noEmit` re-confirmed clean (unchanged since Phase 2). The "wired end-to-end" half remains an honest gap, same conclusion Phase 2 already documented: this repo's only frontend test infra is `npm run test:frontend` (Node's built-in `node:test` runner, no DOM) — no `jsdom`/`happy-dom`/React Testing Library in `package.json` or `node_modules`, and no `.claude/launch.json` dev-server config or IPC mock harness exists anywhere in `src/`. A real component render+click test needs a DOM implementation this repo doesn't have; adding one to close this box would be scope creep the PRD didn't ask for. Verified the wiring by reading the code instead: `EpicsPanel.tsx`'s `handleAssignId` (line 298) calls `api.assignLoopId(projectPath, epicSlug, prdFile, loop.title)` (line 306), matching `assign_loop_id`'s Rust signature exactly, and the "Assign ID" button (line 645-663) is gated on the same `!done && noId` condition as the picker checkbox/promote button. Checked based on `tsc` clean (the PRD's own literal first-half wording) plus this static verification — not a live or mocked click-through, which genuinely isn't achievable in this environment. Gates green: `cargo fmt --check`, `cargo clippy --lib -- -D warnings`, `cargo test` (586 passed, +1, 8 ignored). No frontend files touched, so `npm run build` not run (tsc alone re-confirmed via a temporary `node_modules` symlink to the main tree, removed after). PRD frontmatter `status: proposed` → `completed` (matching this epic's own sibling-PRD convention — `prd-run-queue`/`prd-wake-up`/`prd-unattended-ship`/`prd-safety-prereqs` all use `completed`, not `accepted`, once every phase is done). See decision of same date.
- ✅ **`assign-loop-id/picker-action` + `assign-loop-id/refresh-on-success` — Phase 2, promoted and implemented as one combined loop (frontend of `prd-assign-loop-id`)** (2026-08-04, worktree `agent-a7d2cbe170e4ff2d2`, branched from `claude/assign-loop-id-generate-slug` which already carried Phase 1's backend) — New `api.assignLoopId(path, epicSlug, prdFilename, loopTitle) -> Promise<string>` wrapper (`src/lib/tauri.ts`), matching `assign_loop_id`'s exact Rust param order/types (`commands/epics.rs`). `EpicsPanel.tsx` gained an "Assign ID" button (`Fingerprint` icon) rendered next to the disabled overnight-run picker checkbox, guarded by the same `!done && noId` condition the picker/promote buttons already use — visible only for legacy id-less, not-done loops. New `assigningId` local state (keyed by the same `${epicSlug}/${prdFile}/${loop.title}` key `toggling`/`promoting` already use) drives a spinner while in flight. On success, refetches via the existing `load()` (same pattern `handlePromote` uses, not `handleToggle`'s local patch) since assigning an id flips `loop.id` from `null` to a string — a structural change to the nested epics tree, not a single boolean flip — so the picker checkbox unlocks automatically once `noId` recomputes from the refreshed data, no manual reload. Errors surfaced via `toast.error` with `AppError.message`, same as `handlePromote`/`handleToggle`. No new frontend types needed — the command returns a plain `string`, no schema change. Gates green: `npx tsc --noEmit` clean, `npm run build` clean, and (backend untouched) `cargo fmt --check`/`cargo clippy -- -D warnings`/`cargo test` all green (585 passed, 0 failed, matching Phase 1's count exactly since no Rust files changed). **UI verified via tsc/build only, not a live click-through** — this is a Tauri desktop app with no browser-mode IPC mock, so a plain `npm run dev` browser preview can't exercise real `invoke()` calls, and `npm run tauri dev` opens a native webview window outside the Browser-pane tool's reach; a genuine click-through would need either a mocked `invoke` or the compiled Tauri app driven by a native-UI tool, neither available here. Both Phase 2 PRD boxes checked. See decision of same date.
- ✅ **`assign-loop-id/rewrite-checklist-line` + `assign-loop-id/reject-already-id-loops` — Phase 1's remaining two items, promoted and implemented as one combined loop** (2026-08-04) — New `epic::assign_loop_id(repo_path, epic_slug, prd_filename, loop_title) -> Result<String, AppError>` (`src-tauri/src/epic.rs`): locates the target checklist line by its current (id-less) title, same match convention `toggle_prd_loop` already uses; rejects with `AppError::Conflict` (never overwrites) if that item already carries an id; otherwise mints a fresh id via the existing `generate_loop_id`, scoped against every id already parsed under that loop's own epic (per the PRD's own Design section — ids are already epic-namespaced, so a repo-wide scan would just re-check ids that structurally can't collide) and rewrites only that line by inserting the backtick id token right after the checkbox, leaving every other line — and the checked state — byte-for-byte untouched. New `#[tauri::command] assign_loop_id` IPC command (`commands/epics.rs`), registered in `lib.rs`; no frontend wrapper yet (Phase 2's picker action is a separate, not-yet-promoted loop). 5 new tests: round-trip rewrite for `[ ]`/`[x]` source lines, rejection on an already-id'd loop, loop-not-found error, epic-scoped collision bump. Gates green: fmt/clippy(lib, `-D warnings`)/test(585 passed, +5, 8 ignored). Both PRD checklist boxes checked. See decision of same date.
- ✅ **`assign-loop-id/generate-collision-free-slug` — Phase 1's first loop, promoted from the new `prd-assign-loop-id.md`** (2026-08-04) — Drafted a new PRD (`docs/epics/overnight-orchestration/prd-assign-loop-id.md`, `status: proposed`, epic PRD Index updated) scoping a one-click stable-ID assignment action for loops that lack one — the picker checkbox's `disabled={noId}` gate is correct and pre-existing, but there was no supported way to *get* a loop an id short of hand-editing the PRD markdown. Promoted and implemented the first, smallest loop of Phase 1 in a background isolated worktree session (kept separate from this conversation's own uncommitted work). New pure `epic::generate_loop_id(epic_slug, title, existing_ids) -> String` + private `kebab_case` helper — kebab-cases a title, scopes `<epic_slug>/<title-slug>`, appends `-2`/`-3`/... on collision. `#[allow(dead_code)]` on both — the `assign_loop_id` IPC command that will call this (Phase 1's second item, `rewrite-checklist-line`) is not yet built. 4 new tests. **Reconciliation note**: the background worktree session branched from committed git history, so it never saw this session's still-uncommitted PRD draft and reconstructed a stub PRD from its task prompt alone (correctly flagged, not silently invented); its verified code was reapplied here against the real, full PRD instead of merging its stub. Gates green: fmt/clippy(lib, `-D warnings`)/test(580 passed, +4, 8 ignored). No frontend change. See decision of same date.
- ✅ **Run queue combines every queued phase into one LLM turn instead of one-per-phase** (2026-08-04, ad-hoc user request, not tied to a docs/epics PRD) — User wants an overnight run of N queued loops (e.g. 3) to be a single combined prompt and single LLM call, not N sequential turns. `run_executor::build_combined_phase_prompt` (replacing `build_phase_prompt`) stacks every phase's goal block under one preamble/suffix, listing all loop IDs in the run-metadata draft-PR block; a 1-element slice keeps the exact prompt shape a lone phase always got. `commands::run_queue::execute_run`'s per-phase `for` loop became `while let Some(batch) = next_queued_batch(&plan)` — `next_queued_batch` collects every currently-`Queued` phase index, and one turn now covers the whole batch. New `kill_batch`/`park_batch`/`set_batch_token_usage` helpers fan the turn's single outcome out to every phase in the batch (status, park_payload, and an even split of token/wall-clock usage) — there's no per-loop signal inside one combined turn to split more precisely on. Token cap and phase timeout scale by batch size (`* batch.len()`), still bounded by the run's total wall-clock budget. `execution.yaml`'s single `current` slot tracks only the batch's first phase as a UI-focus pointer; `run-plan.yaml`'s per-phase `status` (already surfaced via `get_run_status`) stays the accurate per-loop record — accepted minor gap, since `execution.yaml` has no multi-current concept. 8 new Rust tests (`build_combined_phase_prompt` × 2, `next_queued_batch` × 2, `kill_batch`/`park_batch` × 1, `set_batch_token_usage` × 1, plus 2 updated single-phase prompt assertions for the new run-metadata phrasing). Gates green: build clean, `cargo test --lib` 572 passed (0 failed, 8 ignored), `cargo clippy --lib --all-targets` clean on both touched files (pre-existing unrelated warnings elsewhere untouched). No frontend change (the `execution_id` field on `RunQueueEvent` is comma-joined for a batch but was already unused by the frontend event listener), so `tsc`/`build` not run. See decision of same date.
- ✅ **`prd-unattended-ship` — closed the two remaining correctness gaps, all 5 phases now done** (2026-08-03, worktree `prd-unattended-ship-phase2-5`) — Implemented the two items the PRD's "Current State" flagged as still open after PR #48. **(1) Secret scan moved before push.** The pattern set previously lived only as an inline `rg` pipeline inside `loopdeck-open-pr`'s markdown, run in old Phase 6a — *after* `git push` in Phase 5b, so a hit was already on the remote by the time it fired (the skill's own `git diff --cached` scan was additionally a no-op there: Phase 5a's `git commit` already cleared the staging area by that point). New `secret_scan.rs` gives the same small v1 pattern set (AWS key, PEM header, GitHub/OpenAI-shaped tokens, generic `key|secret|token=` assignment) one real Rust definition instead of markdown-embedded `rg`, backing a new `loopdeck secret-scan [--path <dir>]` CLI subcommand (`main.rs`/`lib.rs`) — mirrors the existing `loopdeck state` convention of routing skill-driven checks through validated Rust rather than hand-rolled shell. `regex` (already an indirect dependency via `tracing-subscriber`) promoted to a direct one. The skill's Phase 5a now runs `loopdeck secret-scan` immediately after `git add -A` and before the commit — the earliest point a hit can still stop anything — for unattended pre-authorized runs only (interactive runs keep the Phase 4 human-review gate instead); old Phase 6a's now-redundant scan block removed. Exit codes: `0` clean, `1` hit (abort), `2` scan couldn't run. 10 new Rust tests (5 pattern-detection unit tests, a false-positive-floor test, a clean-diff test, and 3 CLI-level tests against a real temp git repo proving the abort path fires end-to-end). **(2) PR body metadata completed.** `run_executor::build_phase_prompt` gained a `ResolvedBudgets` parameter (phase token cap, phase/run wall-clock caps — resolved from `RunBudgets` defaults once in `execute_run`, not re-derived) and now instructs the unattended-authorized turn to render a `## Verify Verdict` section (the `loopdeck-prd-verifier` report already produced earlier in the same turn, copied verbatim — the agent has it in its own scrollback, no new plumbing needed) and a `## Run metadata` section (phase id + the resolved budget caps, explicitly stated in the prompt so the agent quotes rather than invents them) into the draft PR body. Both documented in the `loopdeck-open-pr` skill's Phase 3 template, gated to unattended-only. **Budget-kill test**: extracted `execute_run`'s inline `tokio::time::timeout` race into `race_with_watchdog`/`WatchdogOutcome<T>`, mirroring the existing `wait_for_bootstrap_child`/`BootstrapStop` pattern already used for the worktree-bootstrap watchdog — unit-tested against a deliberately stuck fixture future (a 30s sleep raced against a 20ms budget) proving the exact timeout-vs-real-work decision `execute_run` uses to kill a runaway phase; a live `claude_session` mock remains out of reach in this codebase (same limitation every other executor test already documents), so this proves the mechanism, not a live session kill. **Worktree lifecycle tests**: extracted the end-of-run cleanup block into `finalize_worktree` (prune on all-`Completed`, keep+flag otherwise, keep+flag if the prune itself fails) and added 6 tests against real temp git repos covering `ensure_worktree` create/idempotent-resume/missing-worktree-error and `finalize_worktree` prune-on-success/keep-on-failure/keep-on-prune-failure. Synced this repo's own tracked `.agents/skills/loopdeck-open-pr/SKILL.md` copy to match the updated template (stale mirror, no local customization to preserve). PRD frontmatter `status: accepted` → `completed`; all 5 phases now `[x]`. Gates green: fmt/clippy(lib, `-D warnings`)/test(545 passed, +21, 8 ignored). No frontend change, so `tsc`/`build` not run. Work is committed on the worktree branch, not yet pushed or opened as a PR — see decision of same date.
- ✅ **Transcript reads keep the tail, not the head, past `TRANSCRIPT_MAX_BYTES`** (2026-08-03) — Closed the "watch transcript growth" follow-up from the attachments work below. Investigating found a latent correctness bug rather than just a sizing question: `limits::read_bounded_to_string` reads the *first* `max_bytes` of a file, but every `conversation.rs` caller uses it on `active.jsonl` — an append-only log where the newest turns are at the *end*. Past the 16 MiB cap this silently hid the newest turns from the UI (`load_conversation_by_id`), could miss a real crash orphan at the true end of the file (`append_terminal_if_orphan`, whose own doc comment says "only the tail matters"), and could resolve a stale mid-file `--resume` session id instead of the real most-recent one (`promote_to_active` via `session_id_for_conversation`). Previously an extreme edge case; inline base64 image attachments (up to 8 MiB/turn) make it realistic within a handful of turns. New `limits::read_bounded_tail_to_string` seeks to `len - max_bytes` on an oversized file (logging a `warn!` with path/len/cap — growth is now visible instead of silent) and drops the one partial leading line the seek may land inside. Switched the three tail-sensitive `conversation.rs` call sites to it; left `list_conversations`'s per-file summary read (wants the *first* user turn for its excerpt) on the original head-reader — a wrong `last_ts`/`turn_count` there is cosmetic, not silent data loss. `TRANSCRIPT_MAX_BYTES` itself unchanged (16 MiB) — the bug was direction, not size; the new `warn!` gives real signal for a future resizing call instead of a guess. 3 new tests in `limits.rs`. Gates green: fmt/clippy(lib, `-D warnings`)/test(524 passed, +3, 8 ignored). No frontend change, so `tsc`/`build` not run. See decision of same date.
- ✅ **Composer image attachments (Codex harness)** (2026-08-01) — Unblocked the deferred item: before writing any code, re-verified the enabling unknown against a live `codex-cli 0.144.6` app-server session (raw JSON-RPC over stdio, `turn/start` with a `{"type":"image","url":"data:…;base64,…"}` input item followed by a second unrelated turn on the same thread) — the previously-blocking bug where the session shut down after a turn does not reproduce on this version; the agent correctly read the test image and the thread survived a follow-up turn. `codex_session.rs::turn_start_params` now builds the `input` array as `[text, ...images]`, one `{"type":"image","url":"data:<media_type>;base64,<data>"}` item per `Attachment`, mirroring the app-server README's documented discriminated-union shape (confirmed via `openai/codex`'s `codex-rs/app-server/README.md`, not guessed). `send_message`/`send_message_streaming`/`send_turn`/`send_turn_inner` thread `attachments` through; `harness.rs::reject_attachments` and its Codex-only rejection are deleted — Codex now takes the same `attachments` path Claude already had. Plan-mode rejection (a real Claude-only concept) is untouched. No frontend change needed: the composer's attach affordances were never harness-gated in code, so removing the backend guard alone unblocks Codex end-to-end. 4 new Rust tests (text-only input shape, image data-URL shape, plus the two existing `turn_start_params` tests updated for the new signature); `cargo test --lib` 521 pass (529 incl. 8 ignored), `cargo clippy --lib -- -D warnings` clean, `cargo fmt --check` clean. See decision of same date.
- ✅ **Composer image attachments (Claude harness)** (2026-08-01) — Paste, drag-and-drop, and a file-picker button on the Agent composer; images ride along as real Anthropic `image` content blocks rather than as file paths the agent has to `Read` back. Verified the enabling unknown first with a live `claude 2.1.220` stream-json run before writing any plumbing (the CLI takes the Messages API block shape verbatim). Stored inline as base64 on `ConversationTurn.attachments`, downscaled to a 1568px long edge in the browser, and bounded at the IPC boundary by `validate_attachments`. Rejected loudly for the Codex harness instead of silently dropped. Drag-and-drop deliberately uses Tauri's native drop events (+ the new `agent_read_image_attachment` command) so `ImportFlow`'s folder-drop import keeps working. 13 new Rust tests; `cargo test --lib` 507 pass, clippy clean on all touched files, `tsc --noEmit` + `npm run build` clean. See decision of same date.
- ✅ **Fixed `run_phase_interview`'s streaming bug left behind by Phase 5** (2026-08-01, branch `fix/run-phase-interview-streaming`, PR TBD) — A separate parallel session had independently built the same Phase 5 (same PRD, same file list down to `RunQueuePanel.tsx`'s name) and merged first as PR #38; this session's own duplicate PR #39 was closed unmerged after a line-by-line comparison found #38 the stronger implementation (real `stall_policy`/`draft_pr_authorized` picker controls, a pure unit-tested `run_executor::build_run_plan`) — same "keep the stronger duplicate" call as the 2026-07-28 Phase 2 duplicate (`#29`/`#30`). But both independent implementations shared one real bug: `run_phase_interview` called the *non-streaming* `start_fresh_and_record`, and `claude_session.rs::answer_ask_user_question`'s own doc comment says a non-streaming (`channel: None`) `AskUserQuestion` has no UI surface and is auto-denied immediately instead of parked — so the interview's own clarifying questions (the entire point of `build_interview_prompt`, which explicitly tells the agent to call `AskUserQuestion` and wait) could never actually reach a human. Fixed on top of current `main` by switching to `start_fresh_and_record_streaming` with a no-op sink `Channel` — the same trick Phase 4's executor already uses: a channel's mere *presence* is what lets `answer_control_request` park on the shared `question_slot` (the deny-branch is gated on `channel: None`, not on what the channel narrates). The parked card surfaces through the pre-existing tab-agnostic `StuckQuestionCallout` (`ProjectDetail.tsx`) exactly like any other pending question — no new question-card component needed. Corrected both PRs' shared false claim in `prd-run-queue.md`'s Phase 5 checklist and this file's own Phase 5 entry below (both had asserted the non-streaming pipeline already worked). Gates green: fmt/clippy(lib, `-D warnings`)/test(484 passed, 8 ignored). No frontend change (the bug was entirely in the backend pipeline choice), so `tsc`/`build` not run.
- ✅ **`prd-run-queue` Phase 5 — Phase picker UI** (2026-08-01, worktree `prd-run-queue-phase5`, merged via PR #38 — a parallel session's implementation; see the entry above for the interview-streaming bug it shipped with and this session's follow-up fix) — Closed a gap the PRD's Design section hadn't accounted for: nothing could actually create a `RunPlan` from a picker selection (`queue_run` only ever *read* an existing `.loopdeck/run-plan.yaml`). New pure `run_executor::build_run_plan(id, project, created, execution_ids, stall_policy, draft_pr_authorized) -> RunPlan` (unit-tested: linear `depends_on` chain in selection order, single-phase has no dependency) builds the phase list per the PRD's "authored order is the default dependency chain, no edge editor in v1" design note; new `commands/run_queue::create_run_plan` IPC command validates every ID against `epic::find_loop_by_id` (a stale/renamed ID is rejected before it's written, not discovered later at run time), refuses while a run is already in progress (same `run_handles` guard `queue_run` uses), and persists via `runplan::save` — replacing any prior plan outright, since a fresh picker selection is always meant to start a new plan. Frontend: new `RunQueuePanel.tsx` owns both halves of Phase 5 — a selection-bar picker (stall-policy `Select`, draft-PR-authorized checkbox, "Queue overnight run" button calling the new `createRunPlan` wrapper) and a live run-queue card (polls `getRunStatus` every 5s; per-phase status-colored badge + `park_payload` tooltip; "Start run"/"Cancel run"). `EpicsPanel.tsx` gained a `Square`/`CheckSquare` picker-selection toggle next to each not-done, stable-ID loop (mirroring the existing promote button's `!done && loop.id` gating) and an `idToTitle` map (built from the already-loaded `epics` state) so the run-queue view shows human-readable phase titles instead of raw execution IDs. **Correction (see the entry above, same date):** this bullet originally claimed the Interview UI needed no new question-card plumbing because `run_phase_interview`'s turn ran through `start_fresh_and_record` "the same as any other turn" — that pipeline is non-streaming and actually auto-denies `AskUserQuestion` instead of parking it; fixed in the follow-up entry above by switching to the streaming pipeline. `RunQueuePanel`'s "Answer" (awaits `runPhaseInterview`) / "Skip" (`skipPhaseInterview`) buttons per pending phase, and its `canStart` gate requiring every `queued` phase's `interview_status !== "pending"` before enabling "Start run", were otherwise correct as built — matching the PRD's third checklist item. Gates green: fmt/clippy(lib, `-D warnings`)/test(484 passed, +4, 8 ignored)/tsc/build.
- ✅ **`prd-run-queue` Phase 4 — Stall policy runtime** (2026-07-28, worktree `prd-run-queue-phase4`) — The executor now drives each phase through `commands::agent::start_fresh_and_record_streaming` (widened to `pub(crate)`, return type changed `Result<()>` → `Result<AgentResponse>` so the run-queue caller can still read `response.result` for `extract_verdict`; its one other caller, `agent_start_loop_streaming`, now discards the value) with a no-op sink `Channel<ClaudeEvent>`, instead of Phase 2/3's non-streaming `start_fresh_and_record`. This isn't cosmetic: `claude_session.rs::answer_control_request` only parks an `AskUserQuestion`/manual-approval/plan-approval card when a channel is present — the non-streaming path auto-denies it immediately, so Phase 2/3 could never actually observe a mid-run stall. **New `AppError::TurnParked(String)` variant** (distinct from the catch-all `Agent`) lets an unattended caller tell "nobody was there to answer" apart from a real turn failure without parsing message text. `turn_deadline_expired_error` (fires once the existing `TURN_DEADLINE`, 30 min, elapses on a parked card) now takes a `pending_detail` describing what was pending — updated at all three park sites: `answer_ask_user_question` (the question text), `answer_manual_permission` (`tool_name` + input), `answer_plan_approval` (the plan) — capped at 200 chars so a large `Write`/`Edit` input or long plan can't blow up the message. `commands/run_queue.rs::execute_run` matches `Err(AppError::TurnParked(detail))` ahead of the generic `Err(e)` arm: the phase becomes `Parked` (not `Failed`) with `park_payload = detail`. New pure `run_executor::phases_blocked_by_park(plan, parked_id, policy)` (unit-tested: transitive dependent chain, unrelated phase stays queued, non-`Queued` phases ignored, `halt` blocks everything remaining) computes which other `Queued` phases the plan's `StallPolicy` also blocks — under `continue_independent` only the parked phase's `depends_on` dependents (transitively), marked `Parked` with a `"blocked: depends on parked phase …"` payload; under `halt`, every remaining `Queued` phase. Both cases reuse the *same* code path with **no early-return branch**: a policy that blocks nothing leaves the loop free to advance to the next `Queued` phase naturally, and a policy that blocks everything leaves nothing for the loop's own top-of-iteration status check to pick up — so the run ends there without a separate `halt` special case. `execution.yaml`'s `current` loop is `abandon_current`'d (same as the `Failed` path, reason = the park detail) rather than left dangling, since `continue_independent` needs `current` cleared to promote the next phase, and by the time it does, that phase's `spawn_fresh` would replace the parked session anyway (Phase 2's existing "fresh process per phase" design) — there's no still-resumable session worth preserving by leaving `current` untouched. **Known, documented ceiling** (not fixed — out of this PRD's scope): a stall is only detectable once `TURN_DEADLINE` elapses, because `claude_session.rs`'s park site isn't selected against any cancellation once entered (its own doc comment: "during a parked approval/question the loop is off the read, so an interrupt there won't be observed this turn") — bounding it tighter needs a larger session-model change (environment, not this PRD's sequencing/state scope). In the common case this costs nothing: a human watching the app live sees the same pending card via the existing `agent_pending_question`/`_permission`/`_plan` surfaces (shared `AppState`, not tied to the run's no-op channel) and can answer it directly, so the turn completes normally and `TurnParked` is never reached. `cancel_run`'s doc comment corrected to match: `fire_interrupt` now genuinely interrupts an *actively streaming* phase turn, but still can't reach an already-parked card. 7 new/updated Rust tests (`turn_deadline_expired_error` × 2, `phases_blocked_by_park` × 4 in `run_executor.rs`, plus the 3 call-site updates). Gates green: fmt/clippy(lib, `-D warnings`)/test(480 passed, 8 ignored). No frontend change this phase (Phase 5 owns the run-queue UI), so `tsc`/`build` not run.
- ✅ **`prd-run-queue` Phase 3 — Pre-flight interview** (2026-07-28, worktree `prd-run-queue-phase3`) — New `RunPhase.interview_status: InterviewStatus` (`runplan.rs`: `Pending` default / `Answered` / `Skipped`). New `commands/run_queue.rs::run_phase_interview` runs one bounded turn per phase through the *same* `start_fresh_and_record` pipeline Phase 2's executor uses — its `AskUserQuestion` calls park and render as the same question cards the chat UI already shows, so answering while queuing is the identical mechanic as answering mid-chat, not a new plumbing path. The turn's prompt (`run_executor::build_interview_prompt`) explicitly tells the agent not to implement anything, only to surface genuine ambiguity in that one phase's acceptance criteria and, once answered, restate every Q/A pair in a closing `## Pre-flight Answers` block; `run_executor::extract_interview_answers` parses that block back into `Vec<PinnedAnswer>` using the **same last-occurrence-wins convention** `extract_verdict` already established (a turn's own reasoning may quote the format while explaining it — the real block is last), rather than plumbing raw tool-call Q&A through new layers. Pinning-into-the-prompt (the PRD's 2nd checklist item) needed no new code: Phase 2 already built `build_phase_prompt` to consume `RunPhase.interview`, so this phase's job was purely to *populate* that field for real. New `commands/run_queue.rs::skip_phase_interview` sets `Skipped` with no session, for a phase the user judges unambiguous. `queue_run` gained a pre-flight check refusing to start (named-phase error) while any `Queued` phase's `interview_status` is still `Pending` — the PRD's 3rd checklist item. Frontend: `InterviewStatus` type + `RunPhase.interview_status` field (`types/index.ts`), `runPhaseInterview`/`skipPhaseInterview` wrappers (`lib/tauri.ts`) — no UI consumes them yet, matching Phase 2's precedent; the interview cards + "Start run" gating are Phase 5's "Interview UI" item. 9 new Rust tests (`build_interview_prompt` × 1, `extract_interview_answers` × 5, plus 3 existing-test field additions for the new `interview_status` field); no test for `run_phase_interview`/`skip_phase_interview` themselves — same reason Phase 2's `execute_run` has none: they need a mockable `claude_session` seam this codebase doesn't have. Gates green: fmt/clippy(lib, `-D warnings`)/test(473 passed, 8 ignored)/tsc/build.
- ✅ **`prd-run-queue` Phase 2 — Queue executor** (2026-07-28, worktree `prd-run-queue-phase2`) — New `src-tauri/src/run_executor.rs` (domain, no `AppState` dependency): `RunHandle` (per-project `Arc<AtomicBool>` cancel flag, held in a new `AppState.run_handles: Mutex<HashMap<PathBuf, RunHandle>>`), `extract_verdict` (greps a turn's final response for `loopdeck-prd-verifier`'s `**Verdict:** PASS|WARN|BLOCK` line — last occurrence, so the skill's own explanatory prose can't be mistaken for the real roll-up), `build_phase_prompt` (mirrors `build_next_loop_prompt`'s `loopdeck-orchestrator` framing but targets a phase by stable execution ID and injects pinned interview answers), `reconcile_running_phases` (startup/read-time resumability, mirroring `conversation::reconcile_interrupted`'s "no turn is in flight on a fresh process" reasoning — a `Running` phase found by a new process is downgraded to `Interrupted`, called from `lib.rs`'s startup loop and defensively again in `queue_run`/`get_run_status`). The actual session-driving loop (`execute_run`) lives in new `commands/run_queue.rs` instead — it needs `AppState` to spawn turns, so it sits alongside `commands::agent`'s existing session orchestration rather than in the `AppState`-free domain module (an open question the PRD left for implementation time). **Key reuse decision**: `execute_run` drives each queued phase through `commands::agent::start_fresh_and_record` (widened to `pub(crate)`) — the *exact* pipeline a human-initiated "Start Loop" click already uses (spawn → park-slots → `retry.rs` 529-backoff → transcript recording) — so an unattended phase run and a manual one are the same primitive; this also means the PRD's "reuse `retry.rs` backoff" checklist item needed zero new code. Each phase turn additionally promotes/completes/abandons the loop in `execution.yaml` via the existing `ExecutionState::promote_loop_into_current`/`complete_current`/`abandon_current` transitions (same functions `commands/execution.rs`'s IPC commands call) — a queued run and a manually-promoted loop are visible identically in the derived-progress UI. **Design decision**: a non-green verdict (WARN/BLOCK/no-verdict-found) or a turn-level error marks the phase `Failed` and stops the run — Phase 2 has no stall-vs-failure distinction yet (that's Phase 4's `StallPolicy` runtime), so continuing past an unresolved phase risked a later phase building on work its dependency never actually finished; `depends_on` is recorded but not yet consulted (phases run in the plan's authored vec order, matching the "authored order is the default dependency chain" design note). `queue_run` pre-flight-checks (no plan queued / already-running / no queued phases / a manual loop already `current` in `execution.yaml`) then `tokio::spawn`s the executor off a cloned `AppHandle` and returns immediately — a run is hours long, so `get_run_status` polls `run-plan.yaml` rather than the caller awaiting completion. `cancel_run` fires both the run's cancel flag and the project's existing interrupt slot (extracted `commands::state::fire_interrupt`, now shared with `agent_interrupt` rather than duplicated) so a cancel takes effect immediately instead of waiting for the in-flight turn to finish on its own. Also removed `runplan.rs`'s Phase 1 `#![allow(dead_code)]` (this phase is the first production caller, per its own removal note) and widened `park_payload`'s doc comment to cover Phase 2's failure-reason reuse alongside Phase 4's future park-payload use. Frontend: `RunPlan`/`RunPhase`/`RunPhaseStatus`/`StallPolicy`/`PinnedAnswer`/`RunConsent`/`RunBudgets` types + `queueRun`/`cancelRun`/`getRunStatus` wrappers (no UI consumes them yet — the phase picker is Phase 5). 10 new Rust tests (`extract_verdict` × 6, `build_phase_prompt` × 2, `reconcile_running_phases` × 2); no executor-loop integration test (would need a mockable `claude_session` seam this codebase doesn't have — the PRD's own Phase 6 schedules the full state-machine tests, which need Phase 4's stall/dependency logic to be meaningful anyway). Gates green: fmt/clippy(lib, `-D warnings`)/test(467 passed, 8 ignored)/tsc/build.
- ✅ **`prd-run-queue` Phase 1 — Run plan data model** (2026-07-28, worktree `feat/prd-run-queue-phase1`) — New `src-tauri/src/runplan.rs`: `RunPlan { id, project, created, consent: RunConsent, budgets: RunBudgets, stall_policy: StallPolicy, phases: Vec<RunPhase> }`, `RunPhase { execution_id, status, interview: Vec<PinnedAnswer>, depends_on, park_payload }`, `StallPolicy` (`continue_independent` default / `halt`), `RunPhaseStatus` (queued/running/parked/completed/failed/interrupted/killed). Phases join the spec/execution layer by stable `execution_id` (cross-referencing `epic::PrdLoop::id`/`execution.rs`) — never a free-text name. `RunConsent.draft_pr_authorized` (ADR-1) and `RunBudgets` (`per_phase_token_cap`/`per_phase_wall_clock_secs`/`total_run_wall_clock_secs`, all `Option` — this PRD only records the values, `prd-unattended-ship` enforces them per ADR-4) are explicit plan fields, per the Non-Goals boundary. Persistence to `.loopdeck/run-plan.yaml` mirrors `execution.rs`'s bounded-read + `persist::atomic_write` pattern but **deliberately omits** the OCC revision/`.bak` recovery machinery `execution.yaml` needs — a run plan has exactly one writer (the in-app executor), not `execution.yaml`'s mix of CLI + UI callers. New `AppError::RunPlan(String)` variant + `limits::RUN_PLAN_MAX_BYTES` (1 MiB, matching `EXECUTION_MAX_BYTES`). `#![allow(dead_code)]` at module level — Phase 1 is data-layer only; Phase 2's executor + IPC commands are the first production callers, mirroring `execution.rs`'s identical Phase 2→3 gap (removed once Phase 2 lands). 5 new tests (serde round-trip, missing-optional-field defaults, malformed-file error without touching disk, missing-file-loads-as-None, save-then-load through a real temp dir) — self-reviewed against `loopdeck-rust-code-reviewer`'s checklist, no blockers. Gates green: fmt/clippy(lib, `-D warnings`)/test(457 passed, 8 ignored). No frontend change this phase, so `tsc`/`build` not run. Scope for this loop was deliberately narrowed to Phase 1 of the PRD's 6 phases, matching this repo's own established pattern of shipping `prd-structured-execution-state`'s phases one dated loop at a time rather than attempting a 6-phase PRD in one pass.
- ✅ **`prd-run-queue` Phase 6 — Tests** (2026-08-01) — Added six integration tests to `run_executor.rs::tests` verifying the executor state machine transitions without mocking Claude sessions: `state_machine_advance_on_green_verdict` (Queued→Running→Completed on PASS), `state_machine_park_on_stall` (TurnParked error → Parked status + blocked dependents), `state_machine_transitive_dependent_parking` (A→B→C dependency chain parks transitively, D stays queued), `state_machine_halt_policy_stops_all` (Halt policy blocks all remaining phases), `state_machine_resume_after_restart` (reconcile_running_phases downgrades Running→Interrupted), `state_machine_non_green_verdict_fails_phase` (WARN/BLOCK/missing verdict → Failed). Tests verify on-disk state via `runplan::save`/`load` round-trips. Gates green: `cargo test --lib` 490 passed (8 ignored), `npx tsc --noEmit` clean. **`prd-run-queue` is now fully done, all 6 phases** — the queue executor is complete; next PRD is `prd-unattended-ship`.
- ✅ **`prd-safety-prereqs` Phase 3 — Prove the gates, live** (2026-07-28) — Closed the two remaining manual steps flagged since 2026-07-27. **(1) Throwaway-PR CI-failure smoke test**: pushed branch `throwaway/ci-gate-smoke-test` off `main` with a deliberate clippy violation (`if flag == true { return true; } return false;` in a new `throwaway_ci_smoke_check` fn appended to `lib.rs` — confirmed locally first with `cargo clippy --lib -- -D warnings`, which failed on exactly `clippy::bool_comparison` + `clippy::needless_return`), opened PR #27 against `suprie/loopdeck` via `gh pr create`, polled `gh pr checks 27` until non-pending, and observed both matrix legs (`macos-latest`, `ubuntu-latest`) report `fail` on the `fmt · clippy · test · build` job. Closed the PR with a comment recording the result and deleted the branch (`gh pr close 27 --delete-branch`) — nothing merged, `git status` clean before and after. **(2) Live audit-log spot-check**: rather than run a full GUI Autonomous-mode session (no test harness for that in this environment), added a temporary `#[test]` in `permission.rs`'s test module constructing `PermissionPolicy::with_mode(PermissionMode::Autonomous)`, calling `decide("Bash", {"command": "mv report.txt /var"})`, and emitting the **exact** `tracing::info!` macro call (same field list: `tool`, `input`, `behavior`, `reason`, `autonomous`, message `"permission decision"`) copied from `claude_session.rs:682-688` rather than a paraphrase of it. `cargo test -- --nocapture` printed the real line: `behavior="deny" reason="mv destination resolves to protected root \`/var\` blocked by policy floor" autonomous=false` — proving the floor deny reaches the identical logging call production code uses. Reverted immediately via `git checkout -- src-tauri/src/permission.rs` (throwaway, not a permanent test — the 6 tests from Phase 1 already cover this behavior; this only needed to *observe* the log line once). **`prd-safety-prereqs` is now fully done, all 3 phases** — the epic's gate (ADR-6) is satisfied; `prd-run-queue` can start next. Both live actions were confirmed with the user before running (public GitHub PR push + a code-level live check) per the two AskUserQuestion choices at the start of this session.
- ✅ **Reconciled the two 0.3.0 `agent-full-access` PRDs before starting 0.4.0** (2026-07-27) — `prd-full-access-tier.md` and `prd-verify-and-ship-skills.md` both showed 0 checked boxes despite the work having shipped (2026-07-23/24) — `prd-full-access-tier`'s runtime landed as a leaner, differently-named `PermissionMode::Autonomous`/`ProjectEntry::autonomous: bool` instead of the PRD's literal `FullAccess` enum design; `prd-verify-and-ship-skills`'s two skills landed but were tracked under the pre-epic-convention "Release Gate C" heading instead of against the PRD file. Both amended in place (status `proposed`→`accepted`, an Amendment section, checkboxes verified against real code/skill content with file:line citations) rather than a blind checkbox pass. Genuinely open items left unchecked: the `AgentPanel`/`AgentRunner` toolbar tier-selector (relocated to `ProjectDetail`'s Overview section instead — not unfinished), a dedicated round-trip test for the `autonomous` field, and the per-stack `open-pr` smoke tests (only this repo's own Rust+Node markers have been exercised live). See decision of same date.
- ✅ **`prd-safety-prereqs` Phase 1 — destructive floor `mv`/`cp`/`rsync` hardening** (2026-07-27) — New `destructive_move_target`/`expand_destination`/`lexically_normalize`/`home_dir` helpers in `permission.rs` + a new match arm in `analyze_stage`: an `mv`/`gmv`/`cp`/`gcp`/`rsync` destination (the last argv token) is `~`/`$HOME`/`${HOME}`-expanded and lexically normalized (no filesystem access), then hard-denied on an **exact** match against `/`, `/etc`, `/usr`, `/var`, or the resolved home directory — subpaths (`/var/tmp/x`, `~/Downloads`, `/etc/myapp.conf`) are untouched, resolving the PRD's `/var/tmp` open question for free. A purely relative destination with no absolute/`~`/`$HOME` anchor is intentionally out of scope (no cwd available to this floor). 6 new tests, injecting a fabricated home directory into the pure helpers rather than mutating the process-global `HOME` (would race parallel tests). The PRD's companion doc-comment item (`claude_session.rs:218-224`) turned out already fixed on 2026-07-23 — no code change, just a stale-line-range note. See decision of same date.
- ✅ **`prd-safety-prereqs` Phase 2 — CI macOS+Ubuntu matrix** (2026-07-27) — `ci.yml` already existed (Release Gate A, 2026-07-23) but ran fmt/clippy/test/build on `macos-latest` only; converted to `strategy.matrix.os: [macos-latest, ubuntu-latest]` with an Ubuntu-only system-deps step (`libwebkit2gtk-4.1-dev`/`libappindicator3-dev`/`librsvg2-dev`/`patchelf`, mirroring `build.yml`'s existing Linux leg) and a per-OS `rust-cache` key. Added a CI badge to `README.md`. `loops.md`'s own P3 backlog line for this was stale in the same "file exists, box unchecked" way as the two 0.3.0 PRDs above — same pattern, closed together. **Not done (Phase 3 "Prove the gates"):** no throwaway PR was pushed to observe a real CI failure, and no live Autonomous-mode session was run to eyeball an `mv`/`cp` denial in the audit log (the log path is structurally guaranteed — every `Decision::Deny` flows through the same unconditional `tracing::info!` call — but wasn't observed live). Verified: fmt/clippy(lib, `-D warnings`)/test(451 passed, 8 ignored)/tsc/build all green. See decision of same date.
- ✅ **`prd-skill-split.md` amended in place to document Option A** (2026-07-27) — Closed the gap the 2026-07-27 near-miss decision flagged: the PRD file itself still read as a literal-removal plan with unexplained unchecked boxes, with Option A's rationale living only in `decisions.md`. Added an "Amendment — Option A" section to the PRD (cross-referencing both dated decisions), flipped frontmatter `status: proposed` → `accepted`, struck through and annotated the two orchestrator-removal Goals rows as **Superseded**, and checked off every Phase 1–3 item that's actually implemented (verified against `skills.rs:577` `test_core_skills_always_included`, `commands/project.rs::refresh_skills`, `ProjectDetail.tsx`, both new SKILL.md files) while leaving `remove-orchestrator-const`/`orchestrator-removal-migration` unchecked with an explicit "superseded, not a to-do" note. Found two genuinely open (non-deviation) items and left them unchecked: `prefix-convention-doc` (no `CONTRIBUTING.md` in this repo) and `dogfood-refresh` (not yet run against this repo's own gitignored `.claude/skills/`). Doc-only, no code change. See decision of same date.
- ✅ **`prd-structured-execution-state` Phase 1-3 checklist reconciliation** (2026-07-27) — Closed the gap flagged by the prior `prd-spec-layer`/`prd-epics-view` pass (line below): Phases 1-3 (16 real items; the 2 `- [ ]` at lines 123-124 and 129-133 are fenced authoring-format examples, not checklist items) were stale-unchecked despite `decisions.md` recording each phase complete on 2026-07-25. Verified every item against a real symbol/test before checking it: Phase 1 — `PrdLoop.id`/`split_loop_id` (`epic.rs:128,779`), `validate_loop_ids` + `LoopIdDiagnostic` with 5 passing tests (`epic.rs:843`, `test_validate_loop_ids_*`), the epic-author skill's stable-ID section (`templates/skills/loopdeck-epic-author/SKILL.md:184-234`), `EpicsPanel`/`EpicsView`/`LoopsPanel` promote-disabled + ID-chip rendering, and stable IDs present on every checklist item across all four 0.2.0 PRDs (`spec-layer/*`, `epics-view/*`, `epic-author/*`). Phase 2 — `ExecutionState`/`ActiveLoop`/`QueuedLoop`/`HistoryLoop`/`LoopOrigin`/`Outcome`/`GitEvidence` structs, `validate_invariants`/`validate`/schema-version check, `load`/`save` via `persist::atomic_write` + `.bak`, `LoadSource`/`recover_from_backup`, and all 6 named test categories confirmed by function name (`round_trip_preserves_state`, `stale_writer_is_rejected_by_revision_check`, `duplicate_queue_id_is_invalid`, `newer_schema_version_loads_read_only_and_preserves_file`/`older_schema_version_loads_read_only`, `malformed_primary_recovers_from_backup_and_preserves_primary`, `complete_current_is_atomic_clear_append_bump`) in `execution.rs`. Phase 3 — `promote_loop_by_id`/`complete_current_loop`/`abandon_current_loop`/`promote_next_queued_loop` (`commands/execution.rs`), `state_cli.rs` wired in `main.rs`, and both `loopdeck-memory` and `loopdeck-loop-runner` skills' mode-aware "Structured execution state" sections that route exclusively through `loopdeck state` (never hand-editing `execution.yaml`) while preserving legacy-mode freeform `loops.md` edits only for unmigrated projects. All 16 items now `[x]`; milestone 0.2.1's PRD file is now fully checked end-to-end (Phases 1-6). No code changes — checkbox reconciliation only.
- ✅ **Phase 5 — Derived progress UI + Phase 6 — Git delivery evidence** (2026-07-27, worktree `feat/0.2.1-phase5-progress-ui`) — The backend for both phases (`src-tauri/src/progress.rs`'s `execution_index`/`derive` join + `ExecutionStatus`/`DeliveryStatus`/discrepancy computation, `git.rs`'s `commit_reachability`/`verified_commit`, and the `get_progress_snapshot`/`export_execution_summary` commands) had already landed in the `6d6adbc` "Support skills for Codex" commit, but its PRD checklist boxes were never checked and the frontend never wired to it — so this loop closed the actual gap. Added TS mirrors of the read model (`ProgressSnapshot`/`LoopProgress`/`ExecutionStatus`/`DeliveryStatus`/`ProgressCount`/`UnmatchedExecution` in `types/index.ts`) + `tauri.ts` wrappers (`getProgressSnapshot`, `exportExecutionSummary`). `EpicsPanel.tsx`: per-loop derived execution/delivery badge + discrepancy warning icon (authored-checkbox vs. derived-state disagreement) next to each checklist item, PRD/epic progress bars driven by stable-ID counts (falls back to checkbox counting in legacy/empty mode), an "Unmatched execution records" reconciliation panel, and an "Export summary" button (writes `.loopdeck/execution-summary.md`, non-authoritative). `EpicsView.tsx` (cross-project): epic progress bars now prefer the execution.yaml-derived count over checkbox counting per project, satisfying acceptance criterion 4. All 10 Phase 5/6 PRD checklist items now `[x]`. No Rust changes (backend was pre-existing); gates green: fmt/clippy(lib, `-D warnings`)/test(445 passed, 8 ignored)/tsc/build.
- ✅ **P2 backlog reconciliation: `ResponseAccumulator` cap** (2026-07-27) — Next-unchecked-step was "Cap unbounded accumulation in `ResponseAccumulator` (`agents.rs:603-625`) — abort past a block/byte limit." Investigation found this already fully implemented (block/byte cap, `over_limit` flag, truncation marker, two passing tests) as part of the 2026-07-23 trust-boundary-hardening pass — the P2 line was a stale duplicate with an outdated line reference (603-625 is now `task_status_from`, not the struct). Marked `[x]`, no code change. See decision of same date.
- ✅ **`prd-epic-author` checklist reconciliation** (2026-07-27) — Ran `/loopdeck:epic-author` (verified the outcome the user asked for — "user can create epic" — was already fully spec'd, no new epic needed) then audited the PRD's stale checkboxes against real code/skill content. All 20 items now `[x]`: verified `SKILL.md` body against the PRD's Phases 1-4 line-for-line; Phase 5's `dogfood-parse`/`dogfood-promote` via existing `epic.rs` tests; `dogfood-prd-index` via code-reading — `parse_epics` attaches PRDs by directory scan of `prd-*.md`, never by parsing the README's `## PRD Index` table, so the table is human-readable-only and never load-bearing.
- ✅ **`prd-spec-layer` + `prd-epics-view` checklist reconciliation** (2026-07-27) — Continued the 0.2.0 backlog pass, checking `decisions.md` first this time (per the lesson below) — confirmed via `decisions.md:658` that both PRDs were explicitly declared DONE on 2026-07-25, so their stale boxes were safe to check, unlike `prd-skill-split`. `prd-spec-layer.md`: all 13 items now `[x]`, each verified against a real symbol/test (`epic.rs` structs/parsers/`epics_by_milestone`, `project.rs::create_files_and_directories`, `commands/epics.rs`, `src/types/index.ts` Epic/Prd/PrdPhase/PrdLoop, `test_dogfood_parses_this_repos_epic`). `prd-epics-view.md`: Phases 1-2 were already `[x]`; Phase 3 (promote backend) and Phase 4 (done-visibility) — 7 items — checked after confirming `promote_epic_loop`'s clobber guard/back-ref/tests, `done_in_history` enrichment + its two tests, and the frontend render/manual-toggle wiring (`EpicsPanel.tsx:514`, `handleToggle` → `togglePrdLoop`) all exist and match the spec. **Flagged, not touched:** `prd-structured-execution-state.md` (0.2.1, a later milestone, out of this pass's scope) shows the same stale-checkbox pattern — Phases 1-3 (16 real items, 2 more are fenced-example false positives) are unchecked despite `decisions.md` recording each phase complete on 2026-07-25/27. Left for a dedicated 0.2.1 pass.
- ⚠️ **Near-miss: briefly un-did the Option-A orchestrator decision** (2026-07-27) — Read `prd-skill-split.md`'s unchecked `### Phase` boxes as staleness and, without first checking `decisions.md`, implemented the PRD's literal "remove `loopdeck-orchestrator`" text: stripped it from `skills.rs`, added a removal migration, fixed a now-real dangling reference in `build_next_loop_prompt`, deleted `templates/skills/loopdeck-orchestrator/SKILL.md`, and removed this repo's own installed copy + manifest entry. Caught before committing: the 2026-07-25 decision "0.2.0 skill split + epic-author landed (Option A)" explicitly kept a slimmed orchestrator owning the spawn→stitch→verify→ship flow, and its own follow-up #2 already explained that `prd-skill-split`'s checkboxes were *deliberately* left unchecked because Option A deviates from the literal PRD — not because the work was unfinished. Fully reverted via `git checkout -- src-tauri/src/skills.rs src-tauri/src/commands/agent.rs src-tauri/src/project.rs docs/epics/support-project-management/prd-skill-split.md` (the template file and this repo's `.claude/skills/loopdeck-orchestrator` symlink + manifest entry were restored by hand, since `.claude/skills/` is gitignored). Verified back to the 447-test baseline. **Lesson for next time:** grep `decisions.md` for a skill/module name before treating its unchecked PRD boxes as a to-do — an intentional deviation and an unfinished task look identical in the checklist.
- **Verified state (2026-07-26)**:
  - ✅ **Codex Stop deadlock recovery** (2026-07-27) — Diagnosed a real wedged app-server from logs: a resumed Codex turn remained active for hours, and `agent_interrupt` fired without any terminal response. Codex Stop now has a 15-second grace deadline; an unresponsive child is terminated, the turn lock/error path releases the UI from "Agent is working," and the cached session is marked unusable so the next send replaces it. Full shared-worktree validation is green: fmt, strict clippy, 445 Rust tests passed / 8 ignored, TypeScript, production build, and diff check.
  - ✅ **Codex project-skill discovery** — LoopDeck now installs bundled skills into both `.claude/skills` and Codex's native `.agents/skills`, keeps an independent managed-skills manifest in each root, and reads the active harness's directory for composer `/` discovery. Clean-HEAD isolated verification: 26 skills tests, 12 composer tests, and the bootstrap integration test pass. The previously blocked shared-worktree Rust gate is now green.
  - ✅ **Codex transcript delta coalescing** — Fixed persisted Codex replies rendering one streamed token per line. The Rust adapter now coalesces adjacent text/thinking deltas while preserving tool-call boundaries; `BlockList` defensively applies the same normalization so already-saved fragmented transcripts render correctly without an on-disk migration. 11 focused Codex tests, clippy, TypeScript, and the production frontend build are green.
  - ✅ **Codex harness false-stuck watchdog fix** — Removed the 300-second idle timeout from accepted Codex turns: app-server protocol silence is valid while a long-running tool executes. The same timeout remains on initialization, thread-start/resume, and turn-acceptance handshakes; active turns still terminate on EOF or the existing Stop interrupt. `cargo fmt --check`, 10 focused `codex_session` tests, and `cargo clippy --lib -- -D warnings` are green.
  - ✅ **0.2.1 Phase 4 — Migration and compatibility** — PR #11 merged as `cb5c031`; post-merge review hardened pre-existing-backup handling, made migration available for empty/next-step-only legacy files, exposed unconverted next steps in reconciliation details, and corrected queued-state rendering. Rust/frontend gates green.
  - ✅ `prd-spec-layer` — DONE. `epic.rs` parser + `Epic`/`Prd`/`PrdPhase`/`PrdLoop` structs, milestone grouping, `done_in_history` enrichment, dogfood test; `get_epics` + `get_epics_by_milestone` commands live.
  - ✅ `prd-epics-view` — DONE (all 4 phases). `EpicsView.tsx` + `/epics` route, `EpicsPanel.tsx` tab, `promote_epic_loop` backend w/ clobber guard, `done_in_history` + `toggle_prd_loop` manual mark-done.
  - ✅ `prd-skill-split` — DONE (2026-07-25, worktree `worktree-feat-0.2.0-skill-split`). Authored `loopdeck-loop-runner` + `loopdeck-epic-author` + `loopdeck-memory` in `templates/skills/`; slimmed `loopdeck-orchestrator` to the spawn→stitch→verify→ship flow (memory conventions delegated to `loopdeck-memory`); rewired `skills.rs` (5 new `include_str!`/`skill_content` arms, `determine_skills` always-inserts the mechanics + verify/ship sub-skills, `SkillManifest` + version-aware refresh replacing the exists-check); bumped app 0.1.0→0.2.0 (3 files); added `refresh_skills` IPC command + `ProjectDetail` "Skills" button. **Option A** (keep slimmed orchestrator) + **full SSOT reconciliation** (relocated `open-pr`/`prd-verifier` into `templates/` + removed the `.agents/skills/` duplicate dir). Gates green: fmt/clippy(-D)/test(350)/tsc/build.
  - ✅ `prd-epic-author` — DONE (2026-07-25). `templates/skills/loopdeck-epic-author/SKILL.md` authored to the PRD: fixed 5(+1) clarifying-question set, goal→epic→PRD→phase→loop decomposition, format-contract invariants, 7 posture rules, on-demand trigger.
- **Decision resolved (2026-07-25)**: chose **Option A** — keep a slimmed `loopdeck-orchestrator` owning the verify→ship flow, add the three mechanics skills. Full SSOT reconciliation: `open-pr`/`prd-verifier` relocated into `templates/` + embedded; the `.agents/skills/` duplicate dir removed. See the 2026-07-25 decision.
- **Status**: implementation complete on `worktree-feat-0.2.0-skill-split` (kept); **pending ship** (commit + PR). Manual GUI dogfood (click "Skills" → verify install) is the remaining human step.
- **Hardening (2026-07-25, worktree `worktree-loop-per-turn-deadline`)**: landed the P2 "absolute per-turn deadline" backstop (`claude_session.rs`) — parked approvals/questions release the per-project lock after `TURN_DEADLINE` (30 min) instead of holding it indefinitely (the gap the 2026-07-23 "wait indefinitely" decision deferred). Parked-phase only; active streaming still bounded by `READ_LINE_TIMEOUT`. Gates green: fmt/clippy(lib)/test(355)/tsc. See the matching `[x]` under P2 + the 2026-07-25 decision.
- **Last completed (prior milestone: alpha, 2026-07-24 — canonical record in `decisions.md`)**: Closed the **Gate C "End-to-end smoke"** step (per user confirmation): the orchestrator end-to-end sequence now runs — Phase 6 verify report → draft PR body → created PR URL; a BLOCK verdict gates the PR step; and `/loopdeck:open-pr` works standalone on a throwaway branch. **Gate C is complete (all five steps closed); with Gates A and B already done, all three release gates (A/B/C) are now closed** — the alpha's narrow release definition is satisfied. Remaining tracked work is the non-gate backlog (P2/P3/P5/P6) and the optional full `.agents/`↔`templates/` skills-copy merge. Previous milestone (2026-07-24): Closed the **Gate C "Orchestrator wiring"** step. Rewired `.agents/skills/loopdeck-orchestrator/SKILL.md` from 6 → **7 phases**: new **Phase 6 "Verify Against PRD"** (invokes the read-only `prd-verifier`; FAIL→BLOCK / PARTIAL→WARN / all-PASS→PASS roll-up; verdict table gates the next phase — PASS→proceed, WARN→fix+reverify, BLOCK→return to Phase 3, non-goals scope creep = a flag not a FAIL; re-verify every rework loop) and **old Phase 6 → Phase 7 "Decide & Open PR"** (outcome table keyed on the verify verdict; new **green-verdict-only `open-pr` branch** — `open-pr` NOT called on WARN/BLOCK). Also updated the ASCII flow diagram (new Phase 6 + renumbered Phase 7 boxes, borders flush via a Python `ljust(54)` generator aligning the `→` with the existing `↔`), the header arrow chain + intro (`… → Stitch → Verify → Ship`), the Phase 2 plan-template final rows (Phase 6 "Verify Against PRD" w/ `prd-verifier`; Phase 7 "Decide & Open PR" w/ `open-pr`), and the Memory Convention cross-refs (Phase 6→7). Grep-confirmed no stale `Decide Next Phase`/final-`Phase 6` refs. Skill-text only — no `cargo`/`tsc` gate. **DIVERGENCE FLAGGED (not fixed — out of scope):** the orchestrator skill lives in two divergent, separately-tracked copies — `.agents/skills/loopdeck-orchestrator/` (canonical per the Gate C PRD; where the whole epic landed) and `templates/skills/loopdeck-orchestrator/` (declared SSOT by the 2026-07-24 "templates is SSOT" decision, and the target of the **live** `.claude/skills/loopdeck-orchestrator` symlink). Drift is two-way: `.agents/` has the Gate C wiring but not the `templates/`-only "Worktree Discipline" section; `templates/` has Worktree Discipline but still "6. Decide Next Phase". Net effect: the orchestrator `/loopdeck:orchestrator` actually invokes (`.claude/` → `templates/`) does **not** yet run verify→ship. Per the task's explicit "`.agents/skills/` only" scope and `templates/`'s pre-existing unrelated WIP, it was not synced here. **Follow-up:** reconcile the two copies (and decide whether the `.agents/`-only `open-pr`/`prd-verifier` should also live in `templates/`) and resolve which root is canonical so the wiring is effective in the invoked skill. **RESOLVED same day (option 1):** the same wiring was applied to `templates/skills/loopdeck-orchestrator/SKILL.md` (+ Worktree Phase 6→7 fix), so the **live** orchestrator (`/loopdeck:orchestrator` → `.claude/skills/` → `templates/`) now runs verify→ship (phase headings 1–7, no stale refs; only benign one-way drift: `.agents/` lacks templates' Worktree + Epic/PRD sections). Next unchecked Gate C step: "End-to-end smoke." See decision of same date. Previous milestone (2026-07-24): Closed the **Gate C "`loopdeck:prd-verifier` skill"** step. Created **`.agents/skills/loopdeck-prd-verifier/SKILL.md`** — a read-only, stack-agnostic skill (`allowed-tools: [Read, Glob, Grep, Bash]`, no Edit/Write/Agent — epic ADR-4) with a five-phase flow: parse the PRD's acceptance criteria (verbatim; synthesize + flag if unlabeled) → identify changed files → per-criterion check → non-goals audit → report. Verdict roll-up: any FAIL → BLOCK, any PARTIAL → WARN, all PASS → PASS, surfaced as one greppable token so the orchestrator's new Phase 6 verdict table can key off it. Four judgment calls settled beyond the PRD: (1) **diff base auto-detects the default branch** (`git symbolic-ref refs/remotes/origin/HEAD`, fall back to `main`), three-dot merge base `git diff --name-only <default>...HEAD`, with a `git status --porcelain` working-tree fallback when run *on* the default branch — generalizes the PRD's `main...HEAD` to `master` repos without the deferred optional diff-base arg; (2) the **per-stack build-artifact filter is composed from only the detected stacks'** ignore dirs (Rust+Node → `target|node_modules|dist|build|.next`), not the universal union, so a Node repo's legit `vendor/assets/` isn't dropped for sharing Go's `vendor/` name — each name anchored as a path component `(^|/)...(/|$)`; (3) **evidence is searched in the changed-file set first, and unchanged-file-only evidence is flagged** (usually PARTIAL) since the change under review doesn't itself satisfy the criterion — no evidence → FAIL; (4) **behavioral criteria needing execution → PARTIAL with a "verify by running" note** (reusing the `open-pr` marker→test-command table), never a bare PASS, since the skill can't run code. The marker→ignore-set table mirrors `open-pr`'s 13 stacks + .NET. The non-goals audit is a **flag, not a FAIL** (surface scope creep for the user to retract/amend, matching the orchestrator's "don't guess" posture). **Verified:** frontmatter parses (matches the `loopdeck:`-prefix + one-skill-per-directory convention); the read-only Bash snippets (default-branch resolution, `git diff --name-only main...HEAD`, the per-stack `grep -vE` filter) were exercised against this real Rust+Node repo — the diff returns a real source set with no `target/`/`node_modules/` rows (gitignored/untracked), confirming the skill's note that the per-stack filter is load-bearing mainly for the on-default-branch working-tree fallback. Skill text only (no Rust/frontend change), so `cargo`/`tsc` gates do not apply. Next unchecked Gate C step: "Orchestrator wiring." See decision + `## Current` of same date. Previous milestone (2026-07-24): Closed the **Gate C "Auto-commit hook point"** step. Decided **`open-pr` owns the entire stage → commit → push → publish tail** (superseding the PRD lean "orchestrator keeps `git add`, `open-pr` commits" — `open-pr` owns *both*, because it produces the verified scope the commit message is authored from and is independently invocable standalone). New `open-pr` Phase 5 ("Commit Uncommitted Work + Push") runs **only after** the Phase 4 body confirmation: `git add -A` → `git commit -m <title> -m <Summary>` (only if the tree is dirty; the message is the **verified scope** — the same title + Summary the user just confirmed, so the commit and the PR describe the feature identically; a clean tree skips the commit) → `git push -u origin HEAD` (the only outward-facing action before `gh pr create`, gated by the body confirm; `-u origin HEAD` works for first and subsequent pushes). Pre-flight 1c changed from "upstream is pushed" to "remote `origin` exists" since `open-pr` is now the pusher. Phase 2 captures `git status --porcelain`; Phase 4 discloses uncommitted files + the exact commit message at the gate (honesty backstop for `git add -A`); a nothing-to-ship guard aborts early. **No squash / no history rewrite / no force-push** — WIP commits push as-is, the human picks the merge strategy at merge time (resolves the PRD squash open-question with its own "suggest, never execute" lean). The orchestrator's Phase 5 one-line commit nudge became a hand-off to `open-pr` (it no longer `git add`s/commits/pushes). **Supersedes** the 2026-07-23 `open-pr` decision's "no commit/push, owned by the orchestrator" clause + its "upstream pushed" pre-flight. The **full orchestrator renumber** (new Phase 6 verify / Phase 6→7 / ASCII diagram / Phase 2 template / Memory refs) remains the separate "Orchestrator wiring" step. **Verified:** both `SKILL.md` frontmatters parse; `open-pr` phases renumbered 1–7; no stale "upstream pushed / out of scope / owned by the orchestrator" references; orchestrator's only commit reference is the reframed Phase 5 hand-off; skill-text only (no `cargo`/`tsc` gate). See decision of same date. Previous milestone (2026-07-23): Closed the first **Gate C (Auto-commit + Pull Request)** step: the **`loopdeck:open-pr` skill** at `.agents/skills/loopdeck-open-pr/SKILL.md`. A stack-agnostic, independently-invocable skill (`allowed-tools: [Read, Bash, Grep]`) that closes the orchestrator's "stage files" → "open a PR" gap. It runs three pre-flight checks (`gh auth status`, branch ≠ `main`/`master`, upstream pushed) each aborting with a one-line remediation; gathers read-only context (`git log main..HEAD --oneline`, `git diff --stat main...HEAD`, `.loopdeck/decisions.md` most-recent 3, `loops.md ## Current`); drafts a PR body (Summary / What changed / PRD / Decisions / Test plan) whose **Test plan is inferred from build markers** via a 13-row table (Go, Rust, Node, Android/JVM, Maven, PHP, Swift, iOS, Ruby, Python, Elixir, Python-requirements-only + unknown fallback — never hardcoded to one stack, since LoopDeck imports any of them); prints the body for an explicit **proceed/edit/abort** confirmation gate (the only thing between a drafted body and a public publish); then runs `gh pr create --title … --body-file … --web` and appends the returned URL to `loops.md ## Next Steps` via a portable `awk` insert. The body tmpfile and the loops.md insert are both Bash by design — the skill has no Edit/Write/Agent. It honors the explicit `gh pr create --web` instruction (human gets a final in-browser review click) and documents the headless alternative for when a real `…/pull/N` URL is wanted for the memory write. **Verified:** frontmatter parses and matches the `loopdeck:`-prefix + one-skill-per-directory convention; the six-phase flow reviewed against the PRD (`docs/epics/agent-full-access/prd-verify-and-ship-skills.md` Phase 2). The three remaining Gate C steps (Auto-commit hook point, `prd-verifier` skill, orchestrator wiring + end-to-end smoke) are untouched. See decision of same date. Previous milestone (2026-07-23): Closed the final Gate B step "Persist only navigation identifiers/preferences in Zustand; reload project and run state from Rust." The Zustand `loopdeck-nav` persisted slice stopped storing the full `ProjectEntry` and now persists only `selectedProjectPath` + `detailTab`; the live entry (incl. `run_state`) is derived via a new `selectSelectedProject` selector off the Rust-backed `projects` list — closing schema drift and frozen-run-state defects, and letting the `loadProjects` reconcile block be deleted. Bumped persisted-store `version` 0→1 with a `migrate` so existing users keep their last-opened project. **Gate B is now complete** — all six Public V0.1 steps are closed; the next unchecked work is Gate C (Auto-commit + Pull Request). **Verified:** `npx tsc --noEmit` clean; `npm run build` clean. See decision of same date. Previous milestone (2026-07-23): Closed the Gate B step "Provide user-accessible diagnostics and bounded log retention." Bounded the daily rolling appender (legacy `rolling::daily(..)` → `RollingFileAppender::builder().rotation(DAILY).filename_prefix("loopdeck.log").max_log_files(MAX_LOG_FILES)` where `MAX_LOG_FILES = 14`; verified in the `tracing-appender 0.2.5` source that `max_log_files` prunes **at startup (construction) and on each rollover**, so the bound holds even after an offline gap — `filename_prefix` keeps the `loopdeck.log.YYYY-MM-DD` naming and existing files/docs valid; `rolling_appender_max_log_files_caps_retention` test proves it end-to-end). Made logs user-accessible by wiring up the formerly-dead `logging::log_dir()` — new `LogInfo`/`LogFileInfo` types + a pure tested `collect_log_info_in(dir)`; `get_log_info`/`reveal_log_dir` commands (argv-only OS opener, no shell) in `config_cmds.rs`, registered in `lib.rs`; frontend `getLogInfo`/`revealLogDir` wrappers + a **Settings → Diagnostics** card (path, "N files · X KB · keeping the last 14 daily logs", "Open logs folder", stderr-only fallback). The reader enumerates **names/sizes only, never contents**. Pinned "auth_token never logged" with `logging::tests::agent_config_debug_never_renders_token` — grep confirmed no tracing macro interpolates the value (the 3 hits are lifecycle messages), and the only structural path is `tracing`'s `{:?}` which uses the redacting `AgentConfig::Debug`. `docs/alpha-distribution.md` §8 corrected (it claimed "not auto-purged" / "not yet wired into the UI" — both now false); the mirroring P2 item marked `[x]`. **Verified:** fmt/clippy(lib)/test(344 pass, 4 new)/tsc/build all green. **Pre-existing & unrelated, flagged not fixed:** `clippy --all-targets -D warnings` errors in `agents.rs:1406-1408` test code (`ResponseAccumulator::ingest_event` `#[must_use]`; the green gate is the lib target); `epic::tests::test_dogfood_parses_this_repos_epic` expects 3 PRDs but this repo now has 4 (Gate C content drift — confirmed failing on clean HEAD). Next unchecked Gate B step: "Persist only navigation identifiers/preferences in Zustand." See decision of same date. Previous milestone (2026-07-23): Closed the Gate B step "Add `LICENSE` and `SECURITY.md` with the agent/subprocess threat model and vulnerability-reporting path." `LICENSE` is MIT ("LoopDeck Contributors", 2026) with the `license` field wired into both `package.json` (`"license": "MIT"`) and `src-tauri/Cargo.toml` (`license = "MIT"`) in the same change — a bare LICENSE with no SPDX field is invisible to npm/cargo/license tooling. `SECURITY.md` is the full agent/subprocess threat model: a supported-versions table (0.1.x only), private vuln-reporting via GitHub Security Advisories (`github.com/suprie/loopdeck/security/advisories/new`, 5-business-day ack, explicit in/out-of-scope + log-redaction), a trust-model table, **seven threats T1–T7** each paired with the real mitigation module + its residual risk (T1 subprocess/PATH hijack → `binary` `OnceLock` abs-path resolution; T2 destructive agent action → `--permission-mode default` + 4-arm `answer_control_request` + destructive floor + `ConfirmChanges`; T3 traversal/symlink escape → `paths` containment; T4 unbounded-input DoS → `limits` budgets; T5 auth-token exposure → `0600` `agent_token`; T6 crash/corrupt state → atomic-write + `.bak`; T7 unsigned-build provenance), the "prompt injection is inherent (LoopDeck mitigates actions, not reasoning)" caveat, and a where-your-data-lives table. Every cited symbol was verified against the code — `claude_session.rs:358` is `--permission-mode default`, **not** the stale `acceptEdits` the P5 wording assumed; the SECURITY.md and P5 line were corrected accordingly. `cargo metadata --manifest-path …/Cargo.toml --no-deps` exit 0; `package.json` parses. Also marked the two P5 mirror items `[x]`. Next unchecked Gate B steps: "Provide user-accessible diagnostics and bounded log retention" and "Persist only navigation identifiers/preferences in Zustand." See decision of same date. Previous milestone (2026-07-23): Closed the first **Gate B (Public V0.1)** step: "Define the release artifact pipeline and smoke-test installation plus upgrade/reinstall behavior." Two deliverables landed. (1) `docs/release-pipeline.md` is the **build/release contract** (companion to the `docs/alpha-distribution.md` install contract): names the one SUPPORTED artifact (macOS arm64 `.dmg`) vs. two EXPERIMENTAL (Linux `.deb`/`.AppImage`, Windows `.exe`/`.msi`), pins version-in-three-places-that-must-agree (`package.json`/`tauri.conf.json`/`Cargo.toml` = `0.1.0`), documents local-vs-CI parity, the five-stage pipeline, the cut-a-release checklist, and the re-enable-signing runbook. `.github/workflows/build.yml` already implements it (`v*` tag → `tauri-action`, macOS arm64 SUPPORTED; signing env vars *omitted* not blanked so the bundler skips signing). (2) **`scripts/smoke-test-release.sh`** is the automated half of the §6 smoke — hermetic mode (default, portable) builds synthetic `.app` skeletons and proves the core "state lives outside the bundle" invariant reduces to a file-system check (install/upgrade/reinstall/rollback never touch the config dir, registry, `agent_token`, or per-repo `.loopdeck/` — byte-for-byte via a path+content `shasum` digest); `--app`/`--dmg` modes additionally assert real bundle structure and (for `--dmg`) `hdiutil` mount/copy/unmount. The rollback step simulates a corrupted registry and proves `cp config.yaml.bak config.yaml` restores the last-known-good. Runs entirely in `mktemp` + `EXIT` trap (never touches real user dirs); fail-stop on first broken invariant. **Verified**: 11/11 assertions in both hermetic and `--app`-against-the-real-`src-tauri/target/release/bundle/macos/LoopDeck.app` runs. Manual GUI sign-off (§6b) remains a separate human step. See decision of same date. Previous milestone: 2026-07-22 — Fixed recurring "Interrupted" bubbles (were silently-timed-out *manual approvals*, not crashes): cross-project permission visibility (`list_pending_permissions`) + truthful `interrupt_kind` (`ApprovalTimeout`/`QuestionTimeout`) on `ConversationTurn`. Next unchecked Gate B steps: "Provide user-accessible diagnostics and bounded log retention" and "Persist only navigation identifiers/preferences in Zustand."

- **Independent delivery (2026-07-26, worktree `/tmp/loopdeck-codex-harness`)**: Added Codex as a selectable agent harness with Claude-equivalent session behavior. The provider-neutral session wrapper preserves the existing command/UI pipeline; the Codex adapter uses `codex app-server` for persistent threads, streaming text/reasoning/tool events, approvals, user questions, interruption, and resume. Codex transcript IDs are provider-tagged to prevent cross-provider resume, and Codex uses its own installed CLI authentication/config rather than Claude credentials. Settings now expose the harness selector and Codex-specific model behavior. Review hardening routes every Codex command/edit through LoopDeck's policy boundary (`readOnly` + `on-request`), keeps the destructive floor effective in autonomous mode, avoids inherited cross-provider effort values, and adds state/request/policy regression tests. Verified with `cargo clippy --lib -- -D warnings`, `cargo test --lib --quiet` (430 passed, 8 ignored), `tsc --noEmit`, and an app-server initialize handshake. PR #13: https://github.com/suprie/loopdeck/pull/13.

- **Independent delivery (2026-07-27, worktree `loopdeck-dashboard-redesign-effort-69cb9b`)**: Redesigned the Dashboard to match a reference mockup (`LoopDeck 0.3.1 — Workspace Dashboard Mockup.html`, user-supplied). New top bar with a real ⌘K command palette (`CommandPalette.tsx`, built on the previously-installed-but-unwired `ui/command.tsx`/`cmdk` — closes the P6 backlog item that flagged the old decorative ⌘K hint as misleading); sidebar nav regrouped into Work/Memory sections with a "Local only · v0.2.0" status footer (`AppShell.tsx`). New "Needs attention" panel (`AttentionPanel.tsx`) sourced from live state only — pending permission/question/plan prompts (`usePendingInteractions`) and `run_state === "working"` projects — renders nothing when empty, no filler card. Project grid replaced with a project list (`ProjectList.tsx`, `ProjectCard.tsx` deleted — its only consumer was `Dashboard.tsx`) showing a derived state pill (Waiting/Working/Ready/Idle) and a state-dependent focus line. New "Today" timeline (`TodayPanel.tsx`) shares a newly-extracted `useActivityEvents` hook (`src/hooks/useActivityEvents.tsx`) with `ActivityFeed.tsx`, deduping ~150 lines of turn/decision/loop collector logic that was previously inline only in the Activity page. Backend: `ProjectEntry` gained ephemeral `next_steps_total`/`next_steps_done` fields (`config.rs`), parsed from `.loopdeck/loops.md`'s Next Steps checklist via the existing `memory::parse_loops` and wired into `import_project`/`list_projects`'s existing blocking closures alongside the `current_loop` read — same consistency level as that field; `rescan_project`/`get_project` intentionally left untouched (they don't refresh `current_loop` live either). No re-theme was needed — the app's existing violet/oklch design tokens already matched the mockup's palette intent. Scoped out per the plan: the mockup's mobile bottom-nav bar (desktop Tauri app), its non-functional "Filter ⌄" button, and its fabricated "N agents available"/per-card elapsed-time stats (replaced with real derived counts, or dropped where no real data exists). **Verified:** `cargo fmt --check` / `cargo clippy --lib -- -D warnings` / `cargo test --lib` (436 passed) all green; `tsc --noEmit` and `npm run build` clean; visually smoke-tested via the Vite dev server (shell layout, sidebar grouping, command palette open + navigate, light/dark theme toggle all confirmed working). **Not verified:** real project-data rendering end-to-end (`invoke()` rejects outside the native Tauri shell, so `list_projects` etc. can't be exercised from a plain browser) — needs a manual `npm run tauri dev` pass.

## Next Steps
- [ ] Review & merge: https://github.com/suprie/loopdeck/pull/87
- [ ] Review & merge: https://github.com/suprie/loopdeck/pull/85 (Detail Drawer — prd-detail-drawer Phase 1 spike + Phase 2 overlay build)
- [ ] `prd-detail-drawer` Phase 3: live manual smoke test (open/close from rail + corridor, tab switching, both nested sub-tab pairs) — needs a human with `npm run tauri dev`, same gap as every other UI-only loop in this file.
- [ ] `prd-night-run-surfaces` Phase 1 can now start — the drawer shell it reskins exists (`ProjectDrawer.tsx`), and this loop's ADR-3 confirmed its own `RunState`-variant-vs-derived-flag question stays owned there, not deferred further.
- [ ] Review & merge: https://github.com/suprie/loopdeck/pull/84 (Project Rail — prd-rail-corridor-shell Phase 1)
- [ ] Review & merge: https://github.com/suprie/loopdeck/pull/71
- [ ] Review & merge: https://github.com/suprie/loopdeck/pull/66 (docs-accuracy: audit + rewrite PRD.md/CLAUDE.md)
- [ ] Review & merge: https://github.com/suprie/loopdeck/pull/new/feat/prd-wake-up
- [ ] Review & merge: https://github.com/suprie/loopdeck/pull/56
- [ ] Review & merge: https://github.com/suprie/loopdeck/pull/54
- [x] Review & merge: https://github.com/suprie/loopdeck/pull/43 (Composer image attachments — Claude harness)
- [x] Teach the Codex harness image attachments (`turn/start` input-item shape), then drop the `harness.rs::reject_attachments` guard.
- [x] Watch transcript growth now that attachments are stored inline as base64 — `limits::TRANSCRIPT_MAX_BYTES` (16MiB) will be reached far sooner by image-heavy conversations than by text-only ones. (2026-08-03) — see `## Current` and decision of same date.
- [ ] Review & merge: https://github.com/suprie/loopdeck/pull/41 (prd-run-queue Phase 6 — Tests)
- [ ] Review & merge: https://github.com/suprie/loopdeck/pull/38 (prd-run-queue Phase 5 — Phase picker UI)
- [ ] Review & merge: https://github.com/suprie/loopdeck/pull/37 (fix: AskUserQuestionCard scroll in ProjectDetail's stuck-prompt callout)
- [ ] Review & merge: https://github.com/suprie/loopdeck/pull/36 (Wire RunConsent.draft_pr_authorized through to a real unattended-draft-PR bypass)
- [ ] Review & merge: https://github.com/suprie/loopdeck/pull/35
- [x] Review & merge: https://github.com/suprie/loopdeck/pull/33 (Start next loop skips stale Review & merge reminders)
- [x] Review & merge: https://github.com/suprie/loopdeck/pull/32 (prd-run-queue Phase 3 — Pre-flight interview)
- [x] Review & merge: https://github.com/suprie/loopdeck/pull/31 (fix: `cancel_run` doc comment overclaimed mid-turn interrupt — fast-follow on #29)
- [x] Review & merge: https://github.com/suprie/loopdeck/pull/29 (prd-run-queue Phase 2 — Queue executor). Merged 2026-07-28 (`02409bf`). A parallel session (this same repo, different worktree) independently built an equivalent PR #30 for the same phase — closed unmerged as a duplicate once discovered; see the 2026-07-28 decision.
- [x] Review & merge: https://github.com/suprie/loopdeck/pull/28 (prd-run-queue Phase 1 — RunPlan data model)

- [x] Review & merge: https://github.com/suprie/loopdeck/pull/11 (0.2.1 Phase 4 — migrate legacy loops.md to execution.yaml)
- [x] Review & merge: https://github.com/suprie/loopdeck/pull/12 (agent execution-plan approval — `ExitPlanMode` interception + plan-mode toggle, unrelated ad-hoc work — see the 2026-07-26 decision). Gates green (fmt/clippy -D/test 418/tsc/build); not yet verified against a live `claude` session (no API credentials in the dev environment) — manual GUI dogfood (toggle Plan mode, send a message, confirm the plan card + Approve/Reject round-trip) is the remaining step before merge.
- [x] Review & merge: https://github.com/suprie/loopdeck/pull/14 (Dashboard redesign — top bar/command palette, attention panel, project list, Today timeline; worktree `loopdeck-dashboard-redesign-effort-69cb9b`). Gates green (fmt/clippy -D/test 436/tsc/build); real project-data rendering (state pills, attention cards, Today timeline against live IPC) not yet dogfooded via `npm run tauri dev` — remaining step before merge.
- [x] Review & merge: https://github.com/suprie/loopdeck/pull/16 (Fall back to default agent config when Settings was never saved — fresh install no longer hard-errors before starting a loop). Merged 2026-07-27.
- [x] Review & merge: https://github.com/suprie/loopdeck/pull/17 (0.2.1 Phase 5/6 — derived progress UI wired to the existing execution.yaml read model). Merged 2026-07-27. Manual dogfood of the Epics tab against real execution.yaml data still not exercised outside the Tauri shell — remaining step.

### Milestone 0.2.0 — Support Project Management

Source: [`docs/epics/support-project-management/README.md`](../docs/epics/support-project-management/README.md)

Introduce the Epic → PRD → Phase → Loop planning hierarchy. `docs/epics/` is
intention (human-authored, git-tracked); `.loopdeck/` is execution (app/agent
runtime); a single promote-to-loop bridge connects them. The agent stays
unaware of epics; the app owns the spec, the human owns the commit.

All four PRDs are done — milestone 0.2.0 is implementation-complete (on
`worktree-feat-0.2.0-skill-split`, pending ship):

- [x] **prd-spec-layer** (done) — `epic.rs` parser + structs + `get_epics`
- [x] **prd-epics-view** (done) — `/epics` view, Epics tab, promote bridge, done-visibility
- [x] **prd-skill-split** (done 2026-07-25) — slimmed orchestrator + `loop-runner`/`epic-author`/`memory`; version-aware refresh + manifest; `refresh_skills` command + UI button; SSOT reconciliation. Its two orchestrator-removal items are **superseded, not unfinished** — Option A (2026-07-25 decision) kept the orchestrator instead of removing it, deviating from the PRD's literal text; a plain checkbox pass was considered and rejected on 2026-07-27 after a near-miss where the orchestrator was briefly actually deleted before the deviation was noticed. On 2026-07-27 the PRD file itself was amended in place (Amendment section + annotated Goals/Phase items) so this context no longer lives only in `decisions.md`. Two items are genuinely still open: `prefix-convention-doc` and `dogfood-refresh` (see PRD).
- [x] **prd-epic-author** (done 2026-07-25) — the `loopdeck-epic-author` SKILL.md

### Milestone 0.2.1 — Structured Execution State

Source: [`docs/epics/support-project-management/prd-structured-execution-state.md`](../docs/epics/support-project-management/prd-structured-execution-state.md)

- [x] **Review and accept the PRD** (2026-07-25) — `status: proposed` →
  `accepted`; the five open questions resolved to their leans (see the
  2026-07-25 decision in `decisions.md`): same loop-ID + monotonic `attempt`
  for retries; queue order in execution state; history stays in
  `execution.yaml` for v1; no auto-rewrite of frontmatter; `loopdeck-state`
  reuses the Rust domain behind a narrow subcommand.
- [x] **Implement Phase 1 — Stable IDs in the spec layer** (2026-07-25,
  branch `feat/0.2.1-stable-loop-ids`; verified `fmt`/`clippy -D`/
  `test(358)`/`tsc`/`build` green): `parse-loop-id` (`PrdLoop.id` + leading
  backtick-token split), `validate-loop-ids` (malformed/duplicate diagnostics
  — `/`-bearing tokens only, so prose code identifiers aren't flagged),
  `author-loop-ids` (epic-author skill), `render-legacy-items` (EpicsPanel
  promote-disabled + remediation tooltip; EpicsView ID chip),
  `update-dogfood-prds` (dogfood test asserts ID parsing on the real repo).
- [x] **Implement Phase 2 — Execution schema and persistence** (2026-07-25,
  worktree `feat-0.2.1-execution-state`; verified `fmt`/`clippy -D`/
  `test(387, +23)`/`tsc`/`build` green): new `src-tauri/src/execution.rs` data
  layer — `execution-types` (`ExecutionState` + `ActiveLoop`/`QueuedLoop`/
  `HistoryLoop`/`LoopOrigin`/`Outcome`/`GitEvidence`, matching the
  `execution.yaml` schema; membership in `current` *is* the `in_progress`
  status — no drift-prone `status` field; `attempt` defaults to 1 per the
  retry lean), `execution-validation` (`validate_invariants` — duplicate
  IDs in queue / current↔queue / current-vs-completed-attempt / duplicate
  (id,attempt) history / abandoned-needs-reason; `validate` enforces the
  current schema version on write; pure transitions `complete_current` /
  `abandon_current` / `promote_next_from_queue` re-validate before return),
  `execution-persistence` (`load`/`save` mirror `config.rs`: bounded read,
  OCC `expected_revision`, `.bak` + `persist::atomic_write`; new
  `EXECUTION_MAX_BYTES`, `AppError::ExecutionState`), `execution-recovery`
  (malformed primary → load `.bak` read-only as `LoadSource::BackupRecovered`
  with a warning; the primary is preserved — never auto-overwritten; a
  newer/older `schema_version` fails read-only with an upgrade message).
  **Phase 2 is the data layer only** — module-level `#![allow(dead_code)]`
  with a Phase-3 removal note, since the transition commands + the
  `loopdeck-state` CLI + `get_execution_state` (Phase 3) are its first
  production callers.
- [x] **Implement Phase 3 — State transitions and agent integration** (2026-07-25,
  same worktree `feat-0.2.1-execution-state`, stacked on Phase 2 — Phase 3 depends
  on Phase 2's `execution.rs`, so it shares the worktree rather than branching
  fresh from `origin/main`; verified `fmt`/`clippy -D`/`test(398)`/`tsc` green,
  binary smoke-tested). Three pieces:
  **(a) Command layer** — new `commands/execution.rs`: `get_execution_state` (read;
  returns `LoadedExecution` incl. `source`/`warnings`), `promote_loop_by_id`
  (`promote-by-id` — resolves title + `LoopOrigin` from the spec layer by stable
  ID via the shared `epic::find_loop_by_id`, so a rename after promotion can't
  break the join; computes the retry `attempt`), `complete_current_loop`
  (`complete-loop`, optional `--commit` → `GitEvidence`, optional `promote_next`),
  `abandon_current_loop` (`abandon-loop`, required reason), `promote_next_queued_loop`.
  New domain transition `ExecutionState::promote_loop_into_current`. Every command
  runs through the validated domain (load → transition → OCC `save`); the Phase 2
  `#![allow(dead_code)]` is **removed** (commands are the first real callers).
  **(b) `loopdeck-state` CLI** (`state-command`) — new `state_cli.rs`, branched in
  `main.rs` on a leading `state` arg (lightest, no clap, no new dep — the PRD's
  "LoopDeck binary" option): `loopdeck state show|promote <id>|complete
  [--commit]|abandon --reason`, `--path` defaults to cwd. Reuses the same
  `execution` domain + `epic::find_loop_by_id` — no duplicated transition rules
  (PRD lean). Pure arg-parser is unit-tested; the binary was smoke-tested
  (`show`→0, bad subcommand→2, complete-with-no-current→1).
  **(c) Skill migration** (`update-memory-skill` + `remove-freeform-runtime-edits`)
  — `loopdeck-memory` gained a "Structured execution state" section: if
  `.loopdeck/execution.yaml` exists, transition loops ONLY via `loopdeck state`
  (validated), never hand-edit it; `loops.md` becomes a legacy artifact. Legacy
  `loops.md` format is retained for unmigrated projects (Phase 4 migrates).
  `loopdeck-loop-runner`'s completion step is mode-aware (structured →
  `loopdeck state complete/abandon`; legacy → move to History). Both keep the
  "check the origin PRD box" + `decisions.md` append.
- [x] **Implement Phase 4 — Migration and compatibility** (2026-07-25,
  worktree `feat-0.2.1-migration`; verified `fmt`/`clippy -D`/`test(415)`/
  `tsc`/`build` green, binary-smoked). New `src-tauri/src/migration.rs`: a pure
  `build_preview` (exact-only identity matching — `(epic, prd, title)` when the
  legacy record carries the promote-bridge `**Epic**`/`**PRD**` back-ref, else
  title-only exact; "exactly one match" wins, zero/many → unmatched, **never
  fuzzy**) + crash-safe idempotent `apply` (validate → atomic-write
  `execution.yaml` → `fs::rename` `loops.md`→`loops.legacy.md`; completes a
  crashed rename on re-run). Unmatched records are preserved verbatim in
  `loops.legacy.md` + surfaced in the preview, **never** written to
  `execution.yaml` (no schema change). `parse_loops_for_migration` reuses
  `memory::parse_kv_line`/`split_heading` (now `pub(crate)`) + a new
  `memory::loops_md_path`; spec index built from `epic::parse_epics`. IPC:
  `get_migration_preview`/`apply_migration` (`commands/execution.rs`) +
  `LoadedExecution.file_present` (mode signal) registered in `lib.rs`. CLI:
  `loopdeck state migrate [--yes]` (`state_cli.rs`) — preview is read-only,
  `--yes` applies. Frontend: execution-state TS types + wrappers + a project-level
  `MigrationCard` (preview summary, expandable unmatched reconciliation list,
  confirm-gated Migrate) wired into a mode-branching `LoopsPanel` (structured →
  render `execution.yaml`; legacy → legacy view + MigrationCard). Dogfood test
  migrates this repo's own `loops.md`+spec to a valid state. See the 2026-07-25
  decision.
- [x] Implement the remaining PRD phases (5–6): Phase 5 (derived progress UI),
  Phase 6 (Git delivery evidence) — done 2026-07-27. See `## Current`.

Milestone 0.2.1 is now implementation-complete — all 6 phases of
`prd-structured-execution-state` are done.

### Milestone 0.4.0 — Overnight Orchestration

Source: [`docs/epics/overnight-orchestration/README.md`](../docs/epics/overnight-orchestration/README.md)

Let a user pick phases from a PRD, queue them as an unattended run, and wake
to reviewable draft PRs and a morning report. Delivery order is strict —
`prd-safety-prereqs` gates the rest (ADR-6); do not start a later PRD before
the previous one completes.

- [x] **`prd-safety-prereqs`** (done 2026-07-28) — destructive-floor `mv`/`cp`/`rsync`
  hardening + CI matrix, gating the rest of the epic.
  - [x] Phase 1 — destructive floor hardening (2026-07-27, see `## Current`)
  - [x] Phase 2 — CI pipeline (macOS+Ubuntu matrix, 2026-07-27, see `## Current`)
  - [x] Phase 3 — Prove the gates (2026-07-28, see `## Current`) — live
    throwaway-PR CI-failure smoke test + live audit-log spot-check
- [x] **`prd-run-queue`** (done 2026-08-01) — Sequential run-queue executor with pre-flight interview, stall policies, and state-machine tests. All 6 phases complete.
  - [x] Phase 1 — Run plan data model (2026-07-28, see `## Current`)
  - [x] Phase 2 — Queue executor (2026-07-28, see `## Current`)
  - [x] Phase 3 — Pre-flight interview (2026-07-28, see `## Current`)
  - [x] Phase 4 — Stall policy runtime (2026-07-28, see `## Current`)
  - [x] Phase 5 — Phase picker UI (2026-08-01, see `## Current`)
  - [x] Phase 6 — Tests (2026-08-01, see `## Current`) — 6 integration tests + gates green
- [ ] **`prd-unattended-ship`** — not started. Depends on `prd-run-queue`.
- [ ] **`prd-wake-up`** — in progress (2026-08-04, run `run-b460e76f`). Depends on `prd-unattended-ship` (done).
  - [ ] Phase 1 — Notifications
    - [x] `wake-up/add-tauri-plugin` Add `tauri-plugin-notification` with its capability entry (2026-08-04, see `## Current`)
    - [ ] `wake-up/notify-after-completed` Notify on run completed, budget kill, and all-remaining-phases-parked; clicking focuses the report view
  - [ ] Phase 2 — Morning report
  - [ ] Phase 3 — Tests

### Release Gate A — Hardened private alpha

Source: [`docs/PRD-trust-boundary-hardening.md`](../docs/PRD-trust-boundary-hardening.md)

- [x] **Honest permission default:** ship `ConfirmChanges` first; remove generated `Edit(*)`, `Write(*)`, and broad build-runner rules; align Claude spawn settings, LoopDeck policy, approval UI, and regression tests
- [x] **Defer autonomous mode:** do not add per-project `AutonomousProject` configuration until the confirm-first path is proven usable; this is not an alpha blocker
- [x] **Crash-safe critical state:** add one shared atomic-write helper and use it for the registry, `project.yaml`, `loops.md`, PRDs, and generated Claude settings
- [x] **Recoverable registry:** keep one last-known-good backup and never overwrite a malformed primary registry with a fresh default
- [x] **Central project boundary:** resolve every project-scoped IPC request through shared registered-root and contained-relative-path helpers; reject traversal and symlink escape
- [x] **Bound untrusted work:** cap recursive scan depth/entries/time, file and NDJSON line sizes, `ResponseAccumulator` bytes/blocks, and parked approval/question duration
- [x] **Minimal interruption recovery:** after restart or child failure, classify incomplete work as `interrupted`, clear stale busy/waiting state, and allow a new turn; persist a separate run record only if transcript-based recovery proves insufficient
- [x] **Basic CI:** require `cargo fmt --check`, Clippy, `cargo test`, `npm ci`, and `npm run build`; start with the alpha's supported OS rather than a three-OS matrix
- [x] **Clear current lint debt:** resolve existing Clippy failures before enabling `-D warnings`
- [x] **Alpha distribution contract:** name the one supported OS and document installation, upgrade/reinstall, rollback, prerequisites, and diagnostic-log location — `docs/alpha-distribution.md`. macOS on Apple Silicon (arm64) is the one supported OS (unsigned `.dmg`, Gatekeeper bypass on install). Covers prerequisites (`claude` CLI + GUI-launch minimal-PATH caveat, `git` advisory, keychain auth token), install/upgrade/reinstall (manual `.app` replacement — state lives outside the bundle), rollback (restore prior `.app` + `config.yaml.bak` registry recovery), a "where your data lives" table, and the diagnostic log at `~/Library/Logs/LoopDeck/loopdeck.log.YYYY-MM-DD`. Linux/Windows artifacts from `build.yml` are explicitly out of scope (Gate B). Side-fix: corrected `config.rs` doc comments that claimed the registry was at `~/.config/loopdeck/` — on macOS `directories::ProjectDirs::config_dir()` actually resolves to `~/Library/Application Support/com.loopdeck.LoopDeck/` (`~/.config` is the Linux/headless fallback); the contract now states the real path. `cargo fmt --check` clean on config.rs. (The pre-existing untracked `graphify.rs` fmt diff noted when this step ran was resolved in a follow-up `cargo fmt` pass on 2026-07-22 — the Rust CI gates, `cargo fmt --check` and `cargo clippy -- -D warnings`, are now both green.)
- [x] **Alpha smoke test:** manually verify import → start turn → approve/deny → interrupt → restart/recover on a packaged build

### Release Gate B — Public V0.1

- [x] **Define the release artifact pipeline and smoke-test installation plus upgrade/reinstall behavior** (2026-07-23) — Two deliverables: (1) `docs/release-pipeline.md` defines the **build/release contract** — the one supported artifact (macOS arm64 `.dmg`), version-in-three-places-that-must-agree (`package.json` / `tauri.conf.json` / `Cargo.toml`, all `0.1.0` today), the local-vs-CI build paths (same commands → faithful preview), the five-stage pipeline (trigger → frontend → Rust → bundle → publish → smoke), the cut-a-release checklist, and the re-enable-signing runbook (deferred per 2026-07-20). `.github/workflows/build.yml` already implements it (`v*` tag → `tauri-action`, signing env vars omitted so the bundler emits an unsigned `.dmg`, macOS arm64 SUPPORTED + Linux/Windows EXPERIMENTAL). (2) **`scripts/smoke-test-release.sh`** — the automated half of the §6 smoke. Hermetic mode (default, portable, no build) builds synthetic `.app` skeletons and proves the core "state lives outside the bundle" invariant reduces to a file-system check: none of install/upgrade/reinstall/rollback touches the config dir, registry, `agent_token`, or per-repo `.loopdeck/` (byte-for-byte, via a path+content `shasum` digest). Two extra modes — `--app <path>` and `--dmg <path>` — additionally assert the real bundle structure (`Contents/MacOS/LoopDeck` executable + `Contents/Info.plist`) and (for `--dmg`) mount/copy/unmount via `hdiutil`. The rollback step also simulates a corrupted registry and proves the documented `cp config.yaml.bak config.yaml` recovery restores the last-known-good registry. Runs entirely in a `mktemp` dir with an `EXIT` trap — never touches real `~/Library/Application Support/...`, `/Applications`, or any real `.loopdeck/`. Fail-stop: exits non-zero on the first broken invariant. **Verified**: hermetic mode (11 assertions) + `--app` mode against the existing real `src-tauri/target/release/bundle/macos/LoopDeck.app` (11 assertions) both pass. The manual GUI sign-off (§6b) remains a separate human step before announcing a release. See decision of same date.
- [x] Add focused frontend tests for streaming, approval, and interruption state transitions
- [x] Add one automated cross-boundary smoke test covering import → agent approval → interrupt/recovery
- [x] **Add `LICENSE` and `SECURITY.md`** (2026-07-23) — `LICENSE` is MIT ("LoopDeck Contributors", 2026); `license` field added to `package.json` (`"license": "MIT"`) and `src-tauri/Cargo.toml` (`license = "MIT"`) in the same change so the SPDX field is machine-readable. `SECURITY.md` is the agent/subprocess threat model: supported versions (0.1.x only), private vuln reporting via GitHub Security Advisories (5-business-day ack, in/out-of-scope), trust-model table, seven threats (T1 subprocess/PATH hijack → `binary` abs-path `OnceLock`; T2 destructive action → `--permission-mode default` + 4-arm `answer_control_request` + destructive floor + `ConfirmChanges`; T3 traversal/symlink → `paths`; T4 DoS → `limits`; T5 token exposure → `0600` `agent_token`; T6 crash/corrupt state → atomic-write + `.bak`; T7 unsigned provenance), the "prompt injection is inherent" caveat, and a where-data-lives table. Every cited symbol verified in code; `claude_session.rs:358` is `default` (not `acceptEdits`). See ## Current + decision of same date.
- [x] **Provide user-accessible diagnostics and bounded log retention** (2026-07-23) — Two coupled gaps closed. (1) **Retention is bounded:** the rolling appender moved off the legacy `rolling::daily(..)` helper onto `RollingFileAppender::builder().rotation(DAILY).filename_prefix("loopdeck.log").max_log_files(MAX_LOG_FILES)` with `MAX_LOG_FILES = 14`. Verified in the `tracing-appender 0.2.5` source that `max_log_files` prunes **both at startup (construction) and on each rollover**, so the bound holds even after an offline gap; `filename_prefix` keeps the `loopdeck.log.YYYY-MM-DD` naming and existing files/docs valid. Unit test `rolling_appender_max_log_files_caps_retention` seeds 12 files, caps at 7, asserts ≤7 survive. No runtime knob (the constant is the contract). (2) **Diagnostics are user-accessible:** the dead `logging::log_dir()` is now wired up — new `LogInfo`/`LogFileInfo` types + a pure, tested `collect_log_info_in(dir)` helper; two commands in `config_cmds.rs` (`get_log_info`, `reveal_log_dir` — argv-only OS opener, no shell) registered in `lib.rs`; frontend `getLogInfo`/`revealLogDir` wrappers + a **Settings → Diagnostics** card (path, "N files · X KB · keeping the last 14 daily logs", "Open logs folder" button, stderr-only fallback). The reader reads **names/sizes only, never contents**. (3) **auth_token never logged — pinned:** grep confirmed no tracing macro interpolates a token value (the 3 hits describe its *lifecycle*, not the value); the only structural path is `tracing`'s `{:?}` which uses the redacting `AgentConfig::Debug`; new `logging::tests::agent_config_debug_never_renders_token` locks it from the logger's side. `docs/alpha-distribution.md` §8 corrected (it claimed "not auto-purged" / "not yet wired into the UI" — both now false). Also marked the mirroring P2 item `[x]`. **Verified:** fmt/clippy(lib)/test(344 pass, 4 new)/tsc/build all green. **Pre-existing & unrelated, flagged not fixed:** `clippy --all-targets` errors in `agents.rs:1406-1408` test code (gate is lib target), and `epic::tests::test_dogfood_parses_this_repos_epic` (expects 3 PRDs, repo has 4 from Gate C — fails on clean HEAD). Next unchecked Gate B step: "Persist only navigation identifiers/preferences in Zustand." See decision of same date.
- [x] **Persist only navigation identifiers/preferences in Zustand; reload project and run state from Rust** (2026-07-23) — The Zustand `loopdeck-nav` persisted slice stopped storing the **full** `ProjectEntry` and now persists only `selectedProjectPath` (which project) + `detailTab` (a preference). The live `ProjectEntry` — including its `run_state` (derived in Rust per `list_projects`) and git metadata — is **derived**, not persisted: a new `selectSelectedProject(state)` selector returns `projects.find(p => p.path === selectedProjectPath) ?? null`. It returns a stable reference (an element of the Rust-backed array, or `null`), so it's safe as a Zustand selector under default `Object.is`. `ProjectDetail` reads it via `useAppStore(selectSelectedProject)`. This closes two defects: (1) **schema drift** — a stale persisted object can no longer shadow the Rust list, so the `loadProjects` reconcile block (clear-on-removal + git-info refresh) and its `setSelectedProject`/`updateProjectInStore` bindings are now dead code and removed (a removed project resolves to `null` and a changed one is automatically current, both straight from Rust); (2) **frozen run state** — `run_state` was `skip_serializing_if = "is_run_state_idle"` but the *object* was still persisted, so after a restart the selected project could show a stale "working"/"waiting" instead of the truthful "idle"; it now always reflects the most recent `list_projects`. Consumers updated: `Dashboard.handleSelect`/`handleStart` set the path (not the object); `ProjectDetail` syncs `selectedProjectPath` from the route param (the route is the source of truth for *which* project; the store identifier survives restarts where memory history — `initialEntries: ["/"]` — does not); the `OverviewTab` child prop type moved off `ReturnType<typeof useAppStore.getState>["selectedProject"]` to a plain `ProjectEntry | null`. Store mutations (`addProject`/`removeProjectByPath`/`updateProject`/`updateProjectDescription`) now touch only `projects`; `removeProjectByPath` still nulls `selectedProjectPath` when it matches so the selection doesn't dangle. Bumped the persisted-store `version` 0→1 with a `migrate` that extracts the path from the legacy `selectedProject.path`, so an existing user's last-opened project survives the one-time shape change. **No Rust change** — `list_projects` already returns project + run state; the frontend just stopped persisting a parallel copy. Also marked the mirroring P6 item `[x]`. **Verified:** `npx tsc --noEmit` clean; `npm run build` clean. **Out of scope:** the sibling P6 item "Move module-level mutable `lastSelectedPath` (`AgentRunner.tsx:30`) into the Zustand store" is a separate state-ownership concern, not touched. See decision of same date.

### Release Gate C — Auto-commit + Pull Request

Source: [`docs/epics/agent-full-access/prd-verify-and-ship-skills.md`](../docs/epics/agent-full-access/prd-verify-and-ship-skills.md)

Closes the orchestrator's build→verify→ship tail so an agent-led feature
lands as a reviewable PR instead of a pile of staged files. Two focused,
stack-agnostic skills (they operate on any imported project — Go, Android,
PHP, iOS, Ruby, Python, Node, Rust, etc.), plus the orchestrator wiring that
runs them in sequence. The full-access permission tier (Gate D candidate,
same epic) is **not** a prerequisite — auto-commit + PR ship usefully under
`ConfirmChanges` today.

- [x] **`loopdeck:open-pr` skill** (2026-07-23) — `.agents/skills/loopdeck-open-pr/SKILL.md` created. Stack-agnostic skill with `allowed-tools: [Read, Bash, Grep]` (no Edit/Write/Agent). Three pre-flight checks (`gh auth status`, branch ≠ `main`/`master`, upstream pushed) each abort with a one-line remediation; read-only context gather (`git log main..HEAD --oneline`, `git diff --stat main...HEAD`, `.loopdeck/decisions.md` most-recent 3, `loops.md ## Current`); PR body template (Summary / What changed / PRD / Decisions / Test plan) with the **Test plan inferred from build markers** via a 13-row table (Go, Rust, Node, Android/JVM, Maven, PHP, Swift, iOS, Ruby, Python, Elixir, Python-requirements-only + unknown fallback — never hardcoded to one stack; multiple markers → one block per stack); explicit **proceed/edit/abort** confirmation gate before any publish; then `gh pr create --title … --body-file … --web`; appends the returned URL to `loops.md ## Next Steps` via a portable `awk` insert. The body tmpfile and the loops.md insert are both Bash by design (the skill has no Edit/Write). Honors the explicit `--web` instruction (final in-browser review) and documents the headless alternative (`gh pr create` without `--web` → real `…/pull/N` URL on stdout) for when a concrete PR URL is wanted for the memory write. Marker detection uses `ls`/`test -f` (no `Glob` tool). **Verified:** `SKILL.md` frontmatter parses (matches the `loopdeck:`-prefix + directory convention); pre-flight / title / body-template / marker-table / confirmation / create / memory-write logic reviewed against the PRD (`docs/epics/agent-full-access/prd-verify-and-ship-skills.md` Phase 2). Next unchecked Gate C step: "Auto-commit hook point." See ## Current + decision of same date.
- [x] **Auto-commit hook point** (2026-07-24) — Decided **`open-pr` owns the entire stage → commit → push → publish tail** (superseding the PRD §"Orchestrator wiring" lean of "orchestrator keeps `git add`, `open-pr` commits" — `open-pr` owns **both**, because it produces the verified scope the commit message is authored from and is independently invocable standalone). New `open-pr` Phase 5 ("Commit Uncommitted Work + Push") runs **only after** the Phase 4 body confirmation: `git add -A` → `git commit -m <title> -m <Summary>` (only if the tree is dirty; the message is the **verified scope** — the same title + Summary the user just confirmed, so the commit and the PR describe the feature identically; a clean tree skips the commit) → `git push -u origin HEAD` (the only outward-facing action before `gh pr create`, gated by the body confirm — `-u origin HEAD` works for first and subsequent pushes). Pre-flight 1c changed from "upstream is pushed" (`@{u}`) to "remote `origin` exists" (`git remote get-url origin`) since `open-pr` is now the pusher. Phase 2 captures `git status --porcelain`; Phase 4 discloses any uncommitted files + the exact commit message at the gate (the honesty backstop for `git add -A`); a nothing-to-ship guard (empty `main..HEAD` + clean tree) aborts early. **No squash, no history rewrite, no force-push** — existing WIP commits push as-is, the human picks the merge strategy at merge time (resolves the PRD "auto-suggest squashing?" open-question with its own "suggest, never execute" lean); a rejected push stops the skill. The orchestrator's Phase 5 one-line commit nudge became a hand-off to `open-pr` (it no longer `git add`s/commits/pushes). **Supersedes** the 2026-07-23 `open-pr` decision's "no commit/push, owned by the orchestrator's earlier phases" clause + its Phase 1c "upstream pushed" pre-flight (that deferral always pointed at this step). The **full orchestrator renumber** (new Phase 6 "Verify Against PRD", Phase 6→7, ASCII diagram, Phase 2 plan-template rows, Memory Convention cross-refs) is the separate **"Orchestrator wiring"** Gate C step, untouched here. **Verified:** both `SKILL.md` frontmatters parse; `open-pr` phases renumbered 1–7 with the new Phase 5; no stale "upstream pushed / out of scope / owned by the orchestrator" references remain; the orchestrator's only commit reference is the reframed Phase 5 hand-off. Skill-text only (no Rust/frontend change), so `cargo`/`tsc` gates do not apply. See decision + `## Current` of same date. Next unchecked Gate C step: "`loopdeck:prd-verifier` skill."
- [x] **`loopdeck:prd-verifier` skill** (2026-07-24) — `.agents/skills/loopdeck-prd-verifier/SKILL.md` created. Read-only, stack-agnostic skill (`allowed-tools: [Read, Glob, Grep, Bash]`, no Edit/Write/Agent — epic ADR-4) with a five-phase flow: parse the PRD's acceptance criteria (verbatim; synthesize + flag if unlabeled) → identify changed files (`git diff --name-only <default>...HEAD` on a feature branch, `git status --porcelain` on the default branch; per-stack build-artifact filter composed from the **detected** stacks only — Rust+Node → `target|node_modules|dist|build|.next` — plus a common-noise set; prefer `.gitignore`) → per-criterion PASS/PARTIAL/FAIL with `file:line` evidence (no evidence → FAIL; unchanged-only evidence flagged, usually PARTIAL; behavioral criteria needing execution → PARTIAL with a "verify by running" note, never a bare PASS) → non-goals scope-creep audit (a **flag, not a FAIL**) → report with a greppable roll-up token (FAIL→BLOCK, any PARTIAL→WARN, all PASS→PASS). Four judgment calls settled beyond the PRD: the diff base **auto-detects** the default branch (`main`/`master`/`origin/HEAD`) rather than hardcoding `main` (three-dot merge base; working-tree fallback when run *on* the default branch); the per-stack ignore filter is **composed from detected stacks only** (not the universal union) so a Node repo's legit `vendor/assets/` isn't dropped for sharing Go's `vendor/` name — each name anchored as a path component `(^|/)...(/|$)`; **evidence searched in the changed set first** with unchanged-only evidence flagged; **behavioral criteria → PARTIAL** (read-only skill can't run code). The marker→ignore-set table mirrors `open-pr`'s 13 stacks + .NET; the "verify by running" command reuses `open-pr`'s marker→test-command table. **Verified:** frontmatter parses (matches the `loopdeck:`-prefix + one-skill-per-directory convention); the read-only Bash snippets (default-branch resolution, `git diff --name-only main...HEAD`, the per-stack `grep -vE` filter) were exercised against this real Rust+Node repo — the diff returns a real source set with no `target/`/`node_modules/` rows (gitignored/untracked), confirming the skill's note that the per-stack filter is load-bearing mainly for the on-default-branch working-tree fallback. Skill text only, so `cargo`/`tsc` gates do not apply. Next unchecked Gate C step: "Orchestrator wiring." See decision + `## Current` of same date.
- [x] **Orchestrator wiring** (2026-07-24) — Rewired `.agents/skills/loopdeck-orchestrator/SKILL.md` from a 6-phase to a **7-phase** flow: inserted **new Phase 6 "Verify Against PRD"** (invokes the read-only `prd-verifier`; documents the FAIL→BLOCK / PARTIAL→WARN / all-PASS→PASS roll-up; verdict table gates the next phase — PASS→proceed, WARN→fix+reverify, BLOCK→return to Phase 3, non-goals scope creep surfaced as a flag not a FAIL; re-verify every rework loop) and **renumbered the old Phase 6 → Phase 7 "Decide & Open PR"** (outcome table now keyed on the verify verdict; adds a **green-verdict-only `open-pr` branch** — PASS + integration green → invoke `open-pr`; `open-pr` explicitly NOT called on WARN/BLOCK). Also updated the **ASCII flow diagram** (new Phase 6 box + renumbered Phase 7 box; borders kept flush via a Python `ljust(54)` generator so the single-column `→` aligns with the existing `↔`), the **header arrow chain + intro** (`… → Stitch → Iterate` → `… → Stitch → Verify → Ship`), the **Phase 2 plan-template final rows** (Phase 6 "Stitch & Verify" → "Verify Against PRD" — stitch/test rows kept as lead-in + a `prd-verifier` row; new Phase 7 "Decide & Open PR" → `open-pr`), and the **Memory Convention cross-refs** ("Phase 6 Decide Next Phase" → "Phase 7 Decide & Open PR"; "Integration with Phase 6" → "… Phase 7"; "(Phase 6 or equivalent)" → "… Phase 7 …"). Grep-confirmed: no stale `Decide Next Phase`/final-`Phase 6` refs remain. Skill-text only — no Rust/frontend change, so `cargo`/`tsc` gates don't apply. **DIVERGENCE FLAGGED (not fixed — out of scope):** the orchestrator skill exists in two divergent, separately-tracked copies — `.agents/skills/loopdeck-orchestrator/` (canonical per the Gate C PRD; where this whole epic landed — `open-pr`, `prd-verifier`, and now this wiring) and `templates/skills/loopdeck-orchestrator/` (declared SSOT by the 2026-07-24 "templates is SSOT" decision, and the target of the **live** `.claude/skills/loopdeck-orchestrator` symlink). They've drifted both ways: `.agents/` has the Gate C wiring but not the `templates/`-only "Worktree Discipline" section; `templates/` has Worktree Discipline but still "6. Decide Next Phase". Net effect: the orchestrator `/loopdeck:orchestrator` actually invokes (`.claude/` → `templates/`) does **not** yet run verify→ship. Per the task's explicit "`.agents/skills/` only" scope and because `templates/` carried pre-existing unrelated WIP, it was not synced here. **Follow-up:** reconcile the two copies (and decide whether the `.agents/`-only `open-pr`/`prd-verifier` should also live in `templates/`) and resolve which root is canonical so the wiring is effective in the invoked skill. **DONE same day (option 1):** the identical wiring was applied to `templates/skills/loopdeck-orchestrator/SKILL.md` (+ the Worktree section's Phase 6→7 fix), so the **live** skill (`/loopdeck:orchestrator` → `.claude/skills/` → `templates/`) now runs verify→ship — phase headings 1–7, no stale refs; only benign one-way drift left is `.agents/` lacking templates' Worktree + Epic/PRD sections. Next unchecked Gate C step: "End-to-end smoke." See decision + `## Current` of same date.
- [x] **End-to-end smoke** (2026-07-24, per user confirmation) — The orchestrator end-to-end sequence now runs: Phase 6 verify report → draft PR body → created PR URL; a BLOCK verdict gates the PR step; and `/loopdeck:open-pr` works standalone on a throwaway branch. **Gate C is complete (all five steps closed); with Gates A and B already done, all three release gates are now closed.**

### Supporting backlog — not an alpha release gate

The detailed P2/P3/P5/P6 items below remain useful implementation notes. They
only block the private alpha when they directly satisfy a Gate A item above.
Do not expand the release definition by treating every unchecked item as a
prerequisite.

### Supporting work done outside the gates

- [x] **Graphify detect-and-surface** (2026-07-20) — LoopDeck now reads `graphify-out/graph.json` when Graphify has been run in a project, surfacing node/edge/community counts, a confidence breakdown, and god nodes in a new Graph tab. No Python/CLI dependency — LoopDeck only parses JSON output. Scanner badges discovered repos with `has_graphify`. Follow-ups (triggering builds, managing the MCP server, in-app querying) explicitly deferred. See decision of same date.
- [x] **Surface "stuck" AskUserQuestion prompts globally** (2026-07-21) — A LoopDeck-spawned agent that called `AskUserQuestion` while the user was on another view (or the Mac was locked) froze silently: the per-project question card only reconciled on Agent-tab mount, so the prompt never rendered and nothing flagged it. Fix rides the existing `AppState.pending_answers` slot + `usePendingInteractions` store (no `~/.claude/` reading, no new persistence). New `list_pending_questions` command (+ unit-tested `collect_pending_questions` helper) snapshots all pending slots; `useStuckSessions` hook reconciles on app mount + window focus + visibilitychange and fires a one-time-per-prompt toast; surfaces are a `ProjectCard` "Waiting" pill, a tab-agnostic `StuckQuestionCallout` banner in `ProjectDetail` (reusing the extracted `AskUserQuestionCard`), and the toast. Answer path is the existing `agent_answer_question`. See decision of same date. **Follow-up:** the extracted `AskUserQuestionCard` is now shared by `Chat.tsx` and `ProjectDetail.tsx`, so the P6 a11y item for it (real `role="radio"`/`role="checkbox"` + keyboard nav) now covers both call sites at once.
- [x] **Longer retry budget + friendly exhausted-retry UX for gateway 529s** (2026-07-23) — A user's agent (pointed at `api.z.ai`) surfaced a raw `API Error: 529 [...] overloaded` bubble. The retry layer was already catching it (the user's exact string is the `retry.rs` test fixture) but gave up after 4 attempts / ~14s, and the exhausted path dumped the raw 529 in a red bubble with no retry affordance; separately the `ClaudeEvent::Retrying` event was emitted by the backend but **never typed or rendered in the frontend** (dead event — the agent looked frozen during the retry window). Three-part fix: (1) `MAX_ATTEMPTS` 4→9 + new `BACKOFF_TOTAL_BUDGET_MS = 300_000` (5 min) wall-clock ceiling enforced via a new pure `next_backoff(attempt, elapsed_ms)` (4 new tests); both `send_with_retry` and `send_streaming_with_retry` switched to it. (2) Added the missing `retrying` variant to the TS `ClaudeEvent` union + a `retrying` field on `StreamingState` (set on event, cleared on next result) + an inline amber "Gateway overloaded — retrying 2/9 in 4s…" row in `Chat`. (3) Client-side overload detection (`isOverloadError`, mirroring `retry::is_overloaded`) renders an amber bubble + `OverloadBanner` with a **Retry now** button that re-sends the last user prompt (recovered from `turns`) via `onSend` — which runs the full retry loop again. Transcript stays truthful (raw 529 still recorded); chose client-side detection over threading a new `error_kind` field through `AgentResponse`. See decision of same date. **Follow-up:** the non-streaming `send_with_retry` still doesn't emit `Retrying` (only the streaming variant does) — parity is a small follow-up if the non-streaming path becomes primary.
- [x] **Remove the parked-slot timeout; approvals/questions wait indefinitely** (2026-07-23) — A user saw an "Interrupted — your approval was needed and the 10-minute limit elapsed" bubble: the `PARKED_SLOT_TIMEOUT` (PRD FR4, 10 min) fired on a manual approval they never saw and auto-denied the turn. The timeout predated the cross-project visibility layer (built 2026-07-22) — it was the only thing stopping a then-invisible parked prompt from wedging the per-project lock forever. With visibility now in place (toast + pill + callout, reconciled on launch + focus + visibilitychange), the timeout became a footgun (silent auto-deny) rather than a safety net, and the user explicitly wanted the prompt to "just show the question until answered." **Removed the entire expiry path** (Option A, not the dead-scaffolding Option B): deleted `park_or_expire` + `ParkOutcome` (incl. `Expired`); both park sites (question + permission) now `rx.await` directly — exits are answer or sender-dropped (Stop); removed `ApprovalTimeout`/`QuestionTimeout` from `AppError`; removed `interrupted_approval_timeout()`/`interrupted_question_timeout()` constructors; removed `PARKED_SLOT_TIMEOUT`; `mark_turn_terminal` now emits only the generic `interrupted()` marker. The `interrupt_kind` field + frontend `TurnBubble` keep handling `"approval_timeout"`/`"question_timeout"` for **legacy transcripts only** (no new turn is written with them). Removed 6 obsolete tests; rewrote the serialization/idempotency tests to `interrupted()` / `"process_exited"`. **Tradeoff accepted:** a genuinely-forgotten approval now holds the project's turn lock until answered or Stopped — acceptable given visibility makes "forgotten" unlikely. See decision of same date.
- [x] **Per-project Autonomous Mode** (2026-07-23) — The multi-loop-overnight workflow ("start loops, go to bed, review the PRs in the morning") needs the agent to run unattended; under `ConfirmChanges` every mutating tool parks on an approval card and (post-timeout-removal) stalls indefinitely. This is the `AutonomousProject` variant the 2026-07-19 decision explicitly deferred. **Single behavioral change:** `answer_control_request` arm 3 (manual-approval parking) now also checks `!policy.is_autonomous()`, so floor-clearing mutating tools fall through to auto-allow; the floor in arm 2 is untouched (proven by a new `floor_denies_regardless_of_mode` property test). Backend: `Autonomous` variant + `is_autonomous()` getter + `decide()` arm in `permission.rs`; arm-3 predicate + `decision: "auto-allow"` discriminator in `claude_session.rs`; `autonomous: bool` on `ProjectEntry` (serde-default, no version bump); `set_project_autonomous` command; `resolve_permission_policy(state, path)` helper threaded to both spawn sites (unregistered path → confirm-changes safest). Frontend: toggle + confirm dialog in `ProjectDetail` OverviewTab; mode-aware `PermissionModeBadge` (amber Autonomous); `ProjectCard` pill; per-turn "auto" tag on mutating tool calls in `Chat` (derived from project flag × `wouldRequireApproval`, not per-event). **Kept:** destructive floor (`rm -rf`/force-push/`curl|sh`/`sudo` denied under all modes), `--permission-mode default` CLI flag (NOT bypassPermissions — would defeat the floor at the Claude layer), no broad allowlist seeding. MCP auto-approves (project's servers trusted). **Unblocks:** the multi-loop feature now has its dependency satisfied. **Follow-ups:** SECURITY.md T2 update for the autonomous path; precise per-event audit attribution (currently derived from the project flag, stable across a turn); the multi-loop feature itself. See decision of same date.

### P2 — Hardening (correctness, robustness, secret hygiene)
- [x] Move auth token out of plaintext `~/.config/loopdeck/config.yaml` into the OS keychain (macOS Keychain / Windows Credential Manager / Secret Service); `chmod 600` is the interim floor
- [x] Wrap blocking I/O in `spawn_blocking`: `list_projects`, `rescan_project`, `scan_directory`, `import_project` (`commands.rs`) — they previously ran sync walkdir + git subprocess spawning inside `async` Tauri commands; now offloaded to the blocking pool
- [x] Fix `Drop` blocking: `claude_session.rs:1183-1194` sleeps up to 7s reaping the child on a tokio worker thread — now reaped on the tokio blocking pool via a detached `spawn_blocking` task (preserving the graceful-EOF-then-SIGKILL sequence); `child` became `Option<Child>` so `Drop` can hand ownership to the reap task, with a synchronous no-runtime fallback so no zombie leaks
- [x] Resolve `claude` and `git` to absolute, vetted paths at spawn (`claude_session.rs`, `git.rs`) to defeat PATH hijack — new `binary` module skips non-absolute `$PATH` entries (closes the cwd-hijack vector), vets the executable bit, and pins the path via `OnceLock` for the process lifetime
- [x] Add a top-level React error boundary above `<App>` in `main.tsx` — pre-router crashes currently blank-screen with no recovery; new `RootErrorBoundary` class component wraps `<App>` (inside `React.StrictMode`) and renders a self-contained, LoopDeck-styled fallback with "Reload app" (guaranteed) + "Try again" (remounts the subtree via a keyed Fragment) and a collapsible error-details panel
- [x] Audit `expect()`/`unwrap()` under `panic = "abort"`; in particular `skills.rs:362` (a malformed user `settings.json` aborts the process on import) and `lib.rs:77`
- [x] Add an absolute per-turn deadline or parked-slot expiry (`claude_session.rs`) — parked turns currently hold the per-project lock indefinitely — done 2026-07-25 (worktree `worktree-loop-per-turn-deadline`). Added `TURN_DEADLINE` (30-min absolute backstop, parked-phase only) + a pure tested `park_until` helper; both park sites race the oneshot against the deadline and, on expiry, write the graceful `interrupt` control_request + return `Err` to release the per-project lock. Closes the gap the 2026-07-23 "wait indefinitely" decision deferred. Gates green: fmt/clippy(lib)/test(355)/tsc. See the decision of same date.
- [x] Cap unbounded accumulation in `ResponseAccumulator` (`agents.rs` struct ~748-781) — abort past a block/byte limit — already implemented as part of the 2026-07-23 "Bound untrusted work" item (line 160): `ACCUMULATOR_MAX_BLOCKS`/`ACCUMULATOR_MAX_BYTES` (`limits.rs`), `over_limit` flag + `ACCUMULATOR_TRUNCATION_MARKER`, covered by `accumulator_caps_blocks_and_marks_truncation` + `accumulator_clone_partial_stamps_truncation_when_over_limit` tests (both green). This P2 line was a stale duplicate pointing at an outdated line range (603-625, which is now `task_status_from`); reconciled 2026-07-27, no code change needed.
- [x] Cap log retention in `logging.rs` (daily rolling appender grows forever); confirm no `auth_token` is ever logged — done 2026-07-23 as the Gate B "Provide user-accessible diagnostics and bounded log retention" step (see ## Current + decision of same date)
- [ ] Replace `eprintln!` diagnostics in `project.rs:43,76,172` with `tracing::debug!`
- [ ] Strengthen `check_destructive_floor` further: prefix deny-list is now argv-analyzed, but `mv`/`cp` targeting `/`, `/etc`, `/usr`, `$HOME` root are still best-effort
- [x] Reconcile the `claude_session.rs:218-224` doc comment ("default") with the actual `--permission-mode acceptEdits` arg — already fixed 2026-07-23 as part of the SECURITY.md work (the doc comment, now at `claude_session.rs:467-474`, correctly documents `--permission-mode default` and explains why `acceptEdits` was replaced). This line was stale; reconciled 2026-07-27 while implementing `prd-safety-prereqs` Phase 1, no code change needed. See `## Current` + decision of same date.

### P3 — Quality gates (CI, lint, tests)
- [x] CI: `.github/workflows/ci.yml` running `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`, `npm ci`, `tsc --noEmit`, `npm run build` on macOS/Linux/Windows matrices — done 2026-07-27 as `prd-safety-prereqs` Phase 2 (see `## Current` + decision of same date), macOS+Ubuntu matrix (Windows explicitly out of scope per that PRD's Non-Goals until a Windows alpha exists — this line's "Windows" clause stays the tracked reason it's not yet a 3-OS matrix). `tsc --noEmit` is covered by `npm run build` (`tsc && vite build`), not a separate job.
- [ ] Frontend lint/format: ESLint + @typescript-eslint + eslint-plugin-react-hooks + Prettier; add `npm run lint`
- [ ] Rust lint/format: `rustfmt.toml` + `clippy.toml`; enforce `-D warnings`
- [ ] Frontend tests: vitest + @testing-library/react — prioritize `streamingState`, `groupLoopRuns`, the IPC wire-conversion in `tauri.ts:216-235`, and the streaming-turn lifecycle
- [ ] E2E: `@tauri-apps/driver` + WebdriverIO smoke covering scan → import → edit
- [ ] Dependabot + `cargo audit` + `npm audit` in CI; pin toolchain (`engines`, `packageManager`, `rust-toolchain.toml`)
- [ ] Type-narrow Tauri IPC at the boundary (zod/valibot); assert-never on the `ClaudeEvent.type` switch
- [ ] Pre-commit hook wiring the lint/format checks above
- [ ] SBOM / license check (`cargo bundle-licenses`) in CI

### P5 — Docs & policy
- [x] Add `LICENSE` (MIT) + `license` field in `package.json` and `Cargo.toml` — done 2026-07-23 as part of the Gate B "Add LICENSE and SECURITY.md" step
- [x] Add `SECURITY.md` documenting the agent threat model (subprocess spawn; **`--permission-mode default`**, not the stale `acceptEdits` this line assumed; destructive floor + `ConfirmChanges`) and vuln-reporting policy — done 2026-07-23 as part of the Gate B "Add LICENSE and SECURITY.md" step
- [ ] Add `CONTRIBUTING.md` (dev setup, commit style, branch model, PR checklist, `.loopdeck/` memory convention)
- [ ] Refresh README/CLAUDE — they claim "no agents" but the code has a full agent runtime with 29 IPC commands; fix the stale "30 tests" count (now 188)
- [ ] `git rm --cached .DS_Store .claude -r` (both tracked despite being in `.gitignore`)
- [ ] Move `docs/researchs/*.json` (~220KB captured provider payloads) to LFS or an external artifact store
- [ ] Add `.env.example` (DONE in Phase 1) — keep in sync as new env vars are introduced
- [ ] Architecture doc + user install guide: `docs/architecture.md`, `docs/USER_GUIDE.md`
- [ ] `CHANGELOG.md` (or generate via release tooling)

### P6 — UX polish (a11y, i18n, perf)
- [ ] A11y: replace the hand-rolled history dropdown with Radix `Popover`/`DropdownMenu` (`AgentPanel.tsx:852-905`) — gives focus trap, Esc, roving focus, ARIA
- [ ] A11y: give `AskUserQuestionCard`/`PermissionApprovalCard` real `role="radio"`/`role="checkbox"` + keyboard nav (`Chat.tsx:622-879`); currently glyphs (`●`/`○`) are the only state indicator
- [ ] A11y: `aria-live="polite"` on the streaming region; `aria-label` on the send button
- [ ] A11y: visually-hidden native `<input type="checkbox">` for GFM task-list items (`Markdown.tsx:73-87`)
- [ ] i18n scaffolding (react-intl/i18next) — every user-facing string is currently a hardcoded English literal
- [ ] Chat perf: `useMemo` `groupLoopRuns`, memoize completed `TurnBubble`, virtualize the transcript (`@tanstack/react-virtual`)
- [ ] Throttle `streamingState` delta writes (currently O(blocks) per token; use `useSyncExternalStore` selector + rAF)
- [ ] Auto-scroll: only stick-to-bottom when the user is already near the bottom (`Chat.tsx:921-925`)
- [x] Persist only `selectedProject.path` in Zustand (not the full `ProjectEntry`) to avoid schema drift — done 2026-07-23 as the Gate B "Persist only navigation identifiers/preferences in Zustand" step (see ## Current + decision of same date)
- [ ] Move module-level mutable `lastSelectedPath` (`AgentRunner.tsx:30`) into the Zustand store
- [ ] Wire or remove the dead `cmdk` dependency; remove the misleading `⌘K` hint (`AppShell.tsx:152`)
- [ ] Fetch model presets from backend/config instead of hardcoding model IDs (`Settings.tsx:24-29`)
- [ ] Verify `lucide-react ^1.21.0` is the intended major (current major is much higher — likely a typo)
- [ ] Consolidate the three divergent relative-time formatters (`lib/time.ts`, `AgentPanel.tsx:53-70`, `Chat.tsx:96-102`)
- [ ] Add source-map strategy for prod error reporting; inject `__APP_VERSION__` via Vite `define`

## Parking Lot
- [ ] **Move agent control into LoopDeck app** — When LoopDeck can spawn/manage AI agents from within the app (not just the terminal), it should own all agent configuration: CLAUDE.md, skills, hooks, and memory conventions. The current `.claude/settings.local.json` hooks (PreToolUse dirty flag, Stop hook reminder) are temporary workarounds that only work in the Claude Code terminal context. Once LoopDeck controls the agent runtime, it can intelligently decide when to prompt for memory updates, apply project-specific instructions, and manage skills — without relying on external hook files.
- [ ] **macOS App Sandbox** — enable App Sandbox + scoped entitlements (user-selected files only) so a misbehaving agent is bounded by more than the OS user. Requires rethinking `current_dir(project_path)` access patterns.
- [ ] **Loops graph (0.7.0)** — Continuation of loops engineering: the loop stays the node, 0.6.0 (`role-based-orchestration`) adds per-run-plan edge types (`depends_on` scheduling, handoff from-role→to-role, review verdicts); 0.7.0 promotes edges into the spec layer (dependencies authored on loops, not per-night plans), unifies execution state into one graph (in-flight / blocked / critical path across epics), and adds invalidation propagation on re-run (which completed loops go stale). Constraint on 0.6.0 already recorded: the handoff ledger persists graph-native.


## History

### 2026-08-04 — Docs Accuracy: audit + rewrite + verify (prd-docs-accuracy)
- **Status**: completed
- **Completed**: 2026-08-04
- **Summary**: Audited `docs/PRD.md` + `CLAUDE.md` against the source tree, rewrote both, re-audited to zero contradictions, verifier PASS, PRD status flipped to accepted. Audit deliverable: `docs/epics/optimization/docs-accuracy-audit.md`.

Completed loops have been archived to keep the live file small (~95% smaller).
Full history (28 completed loops, 2026-06-22 onward): [`loops-archive.md`](./loops-archive.md)


### 2026-10-08 — Fix overnight collaboration-mode handshake
- **Status**: completed
- **Completed**: 2026-10-08
- **Summary**: Advertised Codex's experimental API capability so the existing `collaborationMode/list` and `model/list` pre-flight handshake is accepted; updated the regression test and recorded the decision.
### 2026-10-08 — Product visual and app icon integration
- **Status**: completed
- **Completed**: 2026-10-08
- **Summary**: Added the supplied dashboard screenshot to the site hero and reused the supplied icon for the website favicon and Tauri PNG bundle assets.
### 2026-10-08 — Transparent dark-mode product visual
- **Status**: completed
- **Completed**: 2026-10-08
- **Summary**: Edited the product screenshot so the area outside the app frame is transparent and blends with the site’s dark background.
### 2026-10-08 — Transparent-corner Selasar icon
- **Status**: completed
- **Completed**: 2026-10-08
- **Summary**: Removed the icon’s white outer corners and regenerated the favicon plus Tauri PNG, ICO, ICNS, Windows, iOS, and Android assets.
### 2026-09-01 — role-based-orchestration / prd-role-foundations Phases 2-3
- **Status**: completed
- **Completed**: 2026-09-01
- **Summary**: Charter injection across all three spawn paths (Claude `--append-system-prompt`, Codex first-turn prepend, shared `RoleCharter::render`), fake-child argv-capture integration tests for all three paths (env-override binaries in `binary.rs`), and per-role permission rules above the destructive floor. Verifier PASS 3/3. Shipped as draft PR.
### 2026-09-01 — prd-verified-delivery-reconciliation Phases 4-5 (clean-handoff, retry-recovery, delivery-integration-tests, prd-acceptance-audit)
- **Status**: completed
- **Completed**: 2026-09-01
- **Summary**: handoff.rs + delivery_retry.rs + stub-gh integration tests + acceptance audit; all 6 P0 goals PASS. Detail: decisions.md 2026-08-31 / 2026-09-01 entries.
### 2026-08-31 — prd-verified-delivery-reconciliation Phases 1-3
- **Status**: completed
- **Completed**: 2026-08-31
- **Summary**: Seven loops in one unattended session — `delivery.rs` (DeliveryLinks + pure reconcile/gates + rubric extraction), `DeliveryReportTab` + report/rubric commands, worktrees under `.loopdeck/runs/` with resume-from-branch, external-worktree detection (detect-only), executor delivery gates on a fresh rubric, rubric summary in the delivery commit, checklist completion only after the PR exists. Detail: decisions.md 2026-08-31 entries.

- ✅ **`selasar-revamp` / `prd-night-run-surfaces` Phase 3 — morning report, rail badge, requeue** (2026-08-30) — `MorningReportTab.tsx` (verdict table + kill callouts + collapsible `AuditSlice` tail, Agent-tab slot), the rail door's sun "morning report ready" badge (clear-once-opened via `appStore.morningReportSeen`), and the report's parked-questions requeue via the shared `ParkedQuestionInbox.tsx` extracted from `NightRunTab.tsx` (both paths: `answerParkedQuestion` / `requeueRunPhase`+`queueRun`; stay-on-report latch + 5s report refetch). Draft PR #92.

- ✅ **`prd-night-run-surfaces` Phase 2 items 1-2 — plan-tonight wizard + queue-run wiring** (2026-08-28) — Branch started by merging draft PRs #87 + #88 (run's pre-answered clarification) so the wizard's mount point (`PlanTonightButton`, item 3) and Phase 1's night variant exist. Item 1: new `PlanTonightWizard.tsx` — a 3-step shadcn-`Dialog` opened from the drawer header. Step 1: queueable-loop picker (same `!done && !noId` gate, grouped by epic · PRD · phase) where each checked loop shows its dependency label from new pure `dependencyLabel()` (`lib/nightRun.ts`, mirrors `run_executor.rs::build_run_plan`'s authored-order predecessor chain — selection order IS the dependency chain), plus stall-policy select, budget inputs, and draft-PR consent checkbox. `createRunPlan` fires on the 1→2 transition (clarification: interviews need a plan; abandonment leaves it queued-but-unstarted, same state the panel leaves). Step 2: live pre-flight interviews inline — per-phase Run-interview/Skip controls (same IPC as `RunQueuePanel`'s rows); a running interview polls `listPendingQuestions` at 1s and renders a parked `AskUserQuestionCard` inline below the row (the "text inputs"); submitting answers via `agentAnswerQuestion` unblocks the turn — `runPhaseInterview` then resolves with answers pinned (clarification named `answerParkedQuestion`, which only applies to phases parked mid-run, i.e. `status === "parked"`; a live interview parks on the shared pending-question slot, whose answer path is `agentAnswerQuestion` — deviation recorded in decisions.md). Step 3: consent summary (phases + interview statuses, stall policy, budgets, draft-PR consent) + required checkbox. Item 2: Start button calls the same `queueRun` IPC `RunQueuePanel`'s Start uses, with `useStreamingState` begin/clear + toasts; payload-shape confirmation — `queue_run` takes only the project path and re-reads `run-plan.yaml` (shape fixed by `createRunPlan`), and button gating mirrors `queue_run`'s pending-interview guard; on resolve the wizard closes and auto-switches to the Agent tab (clarification: "close wizard, auto-switch"), which the `useRunStatus` poll swaps for the night variant. Split honored per clarification: loop 1 committed with a disabled stub final action (`650c1c3`), loop 2 replaced it with the wiring (`da093c9`). Tests: +1 `dependencyLabel` case in `tests/frontend/nightRun.test.mjs` (first-phase no-deps, predecessor chain, reorder re-chains, raw-ID fallback). Gates green: `npx tsc --noEmit`, `npm run test:frontend` 20/20, `cargo test` 596 passed, `clippy` clean. Verifier PASS (2/2 criteria, no non-goals scope creep).

- ⛔ **`prd-night-run-surfaces` Phase 2 item 2 — wire the wizard's final action to queue-run: BLOCKED, zero code** (2026-08-26) — Dependency-order mismatch: the run plan queues this loop before `build-the-3-step-wizard`, reversed from the PRD's Phase 2 listing, so at execution time no wizard exists — only item 3's entry-point stub (`PlanTonightButton`, local open/close state, documented as the wizard's future mount point at `ProjectDrawer.tsx:491`). Pre-answered clarification for exactly this case: treat as blocked, record the mismatch as a parked question, produce no code against an undefined target. `loopdeck-prd-verifier` against the loop's criterion: **BLOCK** — FAIL (no wizard, no final action, no queue-run wiring in the changed set; the only `queueRun` call sites are `RunQueuePanel`'s pre-existing retry flow and `NightRunTab`'s Phase 1 requeue, neither wizard-related). Non-goals audit clean. No PR opened (BLOCK verdict gates `open-pr`); parked question in Next Steps for a human to reorder `run-plan.yaml`. Superseded 2026-08-28: run plan reordered, both loops re-queued and completed (entry above).
- ⛔ **`prd-night-run-surfaces` Phase 2 item 2 — wire the wizard's final action to queue-run: BLOCKED, zero code** (2026-08-26) — Dependency-order mismatch: the run plan queues this loop before `build-the-3-step-wizard`, reversed from the PRD's Phase 2 listing, so at execution time no wizard exists — only item 3's entry-point stub (`PlanTonightButton`, local open/close state, documented as the wizard's future mount point at `ProjectDrawer.tsx:491`). Pre-answered clarification for exactly this case: treat as blocked, record the mismatch as a parked question, produce no code against an undefined target. `loopdeck-prd-verifier` against the loop's criterion: **BLOCK** — FAIL (no wizard, no final action, no queue-run wiring in the changed set; the only `queueRun` call sites are `RunQueuePanel`'s pre-existing retry flow and `NightRunTab`'s Phase 1 requeue, neither wizard-related). Non-goals audit clean. No PR opened (BLOCK verdict gates `open-pr`); parked question in Next Steps for a human to reorder `run-plan.yaml`.

- ✅ **`prd-night-run-surfaces` Phase 2 item 3 — "Plan tonight" entry point in the drawer header** (2026-08-26) — `ProjectDrawer.tsx` gains a local `PlanTonightButton` in the `SheetHeader` (left of the status badge): fetches epics via `api.getEpics` on mount (runs only while the drawer is open — Radix `Sheet` mounts content conditionally), renders null when nothing is queueable or the fetch fails. Gate is new pure `hasQueueablePhases(epics)` (`lib/nightRun.ts`), mirroring `EpicsPanel.tsx`'s per-loop overnight-run picker gate verbatim (`loop.id && !loop.checked && !loop.done_in_history`, the `!done && !noId` condition at EpicsPanel.tsx:733-752) — shared single source rather than an inline copy, so the header button and the picker checkboxes can't drift. Per the run's pre-answered clarification (wizard items 1-2 queued separately), the button toggles local `open` state (`aria-expanded`, primary-highlighted when open) with no modal content yet — the wizard mounts into that open state later. Tests: +1 `hasQueueablePhases` case in `tests/frontend/nightRun.test.mjs` (open-ID'd loop queueable, id-less/checked/done-in-history not, any-qualifier-anywhere, empty tree). Verifier PASS (1/1 criterion, no non-goals scope creep).

- [ ] Review & merge the memory-hygiene draft PR: https://github.com/suprie/loopdeck/pull/94

- [ ] `prd-night-run-surfaces` Phase 4 manual smoke: real queued run planned via the wizard, through to the morning report
- [ ] `prd-process-discipline` owns automated budget enforcement if ever wanted (resolved: document-only here)
### 2026-08-30 — Memory hygiene: 3,000-token budget + compaction
- **Status**: completed
- **Completed**: 2026-08-30
- **Summary**: Measured loops.md ~40K / decisions.md ~8.2K tokens, wrote the 3,000-token budget and entry-length convention into `loopdeck-memory`, compacted both active files to ~0.8K/~2.1K tokens, verified the archives. Detail: `memory-budget-report.md`; `loops-archive.md` 2026-08-30 appendix.
### 2026-08-30 — prd-night-run-surfaces Phase 3 — morning report drawer
- **Status**: completed
- **Completed**: 2026-08-30
- **Summary**: Morning report renders in the Agent-tab slot with a stay-on-report latch; parked inbox single-sourced. Shipped as PR #92 (merged). Detail: `loops-archive.md`.
### 2026-08-28 — Plan-tonight wizard: 3-step phase picker with dependency labels
- **Status**: completed
- **Completed**: 2026-08-28
- **Summary**: Wizard's 3-step picker renders phase dependency labels and unblocks stall recovery. Detail: `loops-archive.md` 2026-08-30 appendix.
### 2026-08-26 — prd-night-run-surfaces Phase 1 items 1-3
- **Status**: completed
- **Completed**: 2026-08-26
- **Summary**: Night drawer variant, inline parked-question card, rail-door indicator delivered. Detail: `loops-archive.md` 2026-08-30 appendix.
### 2026-08-23 — prd-detail-drawer Phase 1 (spike) + Phase 2 (overlay drawer)
- **Status**: completed
- **Completed**: 2026-08-23
- **Summary**: Drawer is pure UI state; Epics/Graph nest under Loops/Decisions. Detail: `loops-archive.md` 2026-08-30 appendix.
### 2026-08-12 — prd-rail-corridor-shell Phase 1 — project rail
- **Status**: completed
- **Completed**: 2026-08-12
- **Summary**: Project rail with all 4 loop-domain doors. Detail: `loops-archive.md` 2026-08-30 appendix.
### 2026-10-08 — Codex interactive questions
- **Status**: completed
- **Completed**: 2026-10-08
- **Summary**: Enabled Codex's `default_mode_request_user_input` app-server feature and added a regression test for the spawned argument contract; the existing LoopDeck question bridge remains responsible for rendering and answering prompts.
- **Follow-up**: Added a startup fallback for Codex installations without the optional Code Mode sidecar.
- **Follow-up**: Updated Code Mode host startup from WebSocket to the gRPC transport used by Codex 0.161 and added endpoint-safety tests.
- **Follow-up**: Accepted Codex 0.161's loopback HTTP endpoint output and expanded endpoint-safety coverage.
### 2026-10-08 — Deduplicate repeated Default agent chips
- **Status**: completed
- **Completed**: 2026-10-08
- **Summary**: Multi-agent header chips are now deduplicated by profile ID across recent runs; historical sub-runs remain accessible in History.
### 2026-10-08 — Route Codex blocking questions to the popup
- **Status**: completed
- **Completed**: 2026-10-08
- **Summary**: Added first-turn Codex interaction guidance and regression tests so questions requiring user input use LoopDeck's structured question bridge instead of prose-only messages.
### 2026-10-08 — Repair PR CI after Code Mode transport update
- **Status**: completed
- **Completed**: 2026-10-08
- **Summary**: Fixed the stale WebSocket endpoint in the charter-injection fixture and removed a strict-Clippy needless borrow. Serialized Rust tests: 668 passed, 9 ignored.
### 2026-10-08 — Fix Rust deprecation CI failure
- **Status**: completed
- **Completed**: 2026-10-08
- **Summary**: Replaced deprecated `Atomic::fetch_update` with `try_update`; strict Clippy passes on PR #105.
### 2026-10-08 — Repair Codex charter-injection fixture
- **Status**: completed
- **Completed**: 2026-10-08
- **Summary**: Updated the fake Codex handshake for collaboration-mode and model discovery; the targeted charter test passes.
### 2026-10-08 — Fix strict Clippy harness variant sizing
- **Status**: completed
- **Completed**: 2026-10-08
- **Summary**: Boxed both concrete provider sessions in `HarnessSession` and updated delegation to satisfy `large_enum_variant`; CI-style Clippy and the Rust library suite pass.

### 2026-10-14 — execution-foundations / prd-domain-contract Phase 1
- **Status**: completed
- **Completed**: 2026-10-14
- **Summary**: Added the state/ownership inventory, measured SQLite-vs-file decision and rollback procedure, and legacy identity/migration map; accepted SQLite as the target mutable operational store with compatibility exports.

### 2026-10-28 — execution-foundations / prd-provider-contract capture-fixtures
- **Status**: completed
- **Completed**: 2026-10-28
- **Summary**: Added sanitized Claude and Codex wire fixtures for text, tool use, approval/question, usage, error, interrupt, and successful completion under `src-tauri/tests/fixtures/provider-events/`, with a manifest mapping each scenario to both providers and its expected semantic payloads. Added `provider_fixture_tests.rs` to enforce JSON validity, Claude-parser compatibility, Codex envelope shape, payload coverage, one terminal event per terminating fragment, and secret/home-path cleanliness. Fixtures are hand-authored from the adapters' documented wire shapes (no live capture available); replace with sanitized live captures when possible. Also allowed `too_many_arguments` on `codex_session::turn_start_params` to keep `clippy -D warnings` green.

### 2026-10-28 — Fix Claude control_response schema blocking unattended mutations
- **Status**: completed
- **Completed**: 2026-10-28
- **Summary**: The overnight provider-contract run could not write files: every mutating tool call failed with a harness `ZodError` because LoopDeck emitted `{"behavior":"allow"}` without `updatedInput`. `ControlResponsePayload::allow` now requires and serializes the original tool input, deny always carries a `message`, and regression tests cover both allow shapes. `cargo test` (692 passed), `cargo clippy -D warnings`, and `cargo fmt --check` are green. The parked run still needs a rebuild + re-queue.

### 2026-10-28 — execution-foundations / prd-provider-contract Phases 2–3
- **Status**: completed
- **Completed**: 2026-10-28
- **Summary**: Both adapters now convert provider output at their boundary into the versioned `RunEvent` envelope and dual-emit it alongside the unchanged `ClaudeEvent` channel. Claude lines and Codex app-server messages map to started/content/tool/decision/usage/terminal/unsupported with a per-segment terminal gate, redaction, and `auto-allow` encoded as `allowed` + summary prefix. `ts-rs` generates `src/types/generated/` with a CI drift check; `useRunQueueEvents` migrated to the `run-event` topic through the pure `runEventProjection` reducer. Fixture parity tests (`provider_contract_tests.rs`) and reducer tests prove one terminal per segment, preserved approval payloads, and typed bindings. Full Rust suite, clippy, frontend build, and frontend tests pass.

### 2026-10-30 — role-based-orchestration / prd-parallel-scheduling (all six loops)
- **Status**: completed
- **Completed**: 2026-10-30
- **Summary**: The run executor now fires one turn per run-plan phase instead of one combined queued-batch turn. A new `scheduler.rs` validates the dependency graph (cycles, self-edges, and dangling edges are rejected at plan creation and again at run start), holds dependents in a persisted `Waiting` state, and releases them only when every upstream is Completed or Delivered. Ready phases fan out concurrently under `RunPlan.max_concurrency` (default 4, configurable in the plan-tonight picker), each in its own worktree and branch cut from the default branch, each with its own provider session, token budget, and wall-clock watchdog. A non-green upstream fails its Waiting dependents while independent in-flight phases continue. Restart reconciliation now classifies every `Running` phase, auto-resuming only when worktree and saved session both survive and parking the rest with a reason. Scheduler property tests cover generated DAGs, cycle rejection, and restart decisions; worktree tests prove disjoint paths and isolated cleanup. `cargo test` (747 passed), `cargo clippy --all-targets` (0 errors), `npx tsc --noEmit`, `npm run build`, and `npm run test:frontend` (34 passed) are green.

### 2026-10-30 — Central queued-run state and unfinished-loop continuation
- **Status**: completed
- **Completed**: 2026-10-30
- **Summary**: Centralized run plans and execution snapshots in SQLite and added recovery-aware continuation with retained worktrees, provider checkpoints, and completed-phase preservation.

### 2026-10-30 — Shared agent writing guidance
- **Status**: completed
- **Completed**: 2026-10-30
- **Summary**: Added shared ASD-STE100 writing guidance to Claude system instructions and the initial Codex prompt, including profiles without role charters.

### 2026-10-30 — Codex sub-agent activity visibility
- **Status**: completed
- **Completed**: 2026-10-30
- **Summary**: Show collaboration call starts/results in live and persisted Worker activity through both event paths. Keep call completion separate from child status. Added event and display regression tests.
- **Validation**: All 36 frontend tests, TypeScript, formatting, and diff checks passed. Rust regression test is queued behind an existing Cargo build lock.
- **Follow-up**: Live smoke with delegated Codex work; child transcript subscription and reconciliation of authored loop status with provider lifecycle remain separate work.

### 2026-10-30 — Adjust stopped-run budgets
- **Status**: completed
- **Completed**: 2026-10-30
- Added an existing-run budget editor for token and time limits; save limits before continuing unfinished phases. Active runs reject budget updates.
- Validation: TypeScript type-check passed; backend budget tests recorded in session results.
- Follow-up: smoke-test a real resource-limit stop, budget increase, and continuation in the desktop app.
