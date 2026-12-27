---
name: loopdeck:open-pr
description: Ship the current branch as a reviewable pull request. Use when the user says "open a PR", "create pull request", "ship this", "ready to ship", or when an orchestrated feature is complete and verified. Runs pre-flight checks (gh auth, feature branch, remote origin), gathers context from .loopdeck memory + git log + working-tree status, generates a PR body (Summary / What changed / PRD / Decisions / Test plan) with the Test plan inferred from the project's stack markers, shows the body for confirmation, then — only after the user confirms — commits any uncommitted work (message authored from the verified scope), pushes, and runs gh pr create --web. No commit, push, or publish before the body confirmation. For a run pre-authorized by an unattended overnight queue, Phase 4's confirmation and Phase 6's --web are skipped in favor of a --draft PR — see Phase 4.
allowed-tools: [Read, Bash, Grep]
---

# Open PR — pre-flight → draft body → confirm → commit + push → gh pr create --web

Open a reviewable pull request for the work on the current branch. The skill is
**stack-agnostic**: it infers the Test plan from the project's build markers, so
it works on a Go, Rust, Node, Android/JVM, Maven, PHP, Swift, iOS, Ruby, Python,
or Elixir project — never hardcoded to one stack. LoopDeck imports any of those,
so the skill must not assume which one.

This skill is the **auto-commit hook point** for an orchestrated feature: the
orchestrator builds and verifies the work; `open-pr` owns the stage → commit →
push → publish tail. The commit message is authored from the **verified scope**
(the same title + Summary the user confirms in the PR body), so the commit and
the PR describe the feature identically.

Two outward-facing actions — `git push` and `gh pr create` — are both gated
behind a single **user confirmation** of the drafted PR body (Phase 4). Before
that confirmation the skill is entirely read-only; nothing is staged, committed,
pushed, or published. After confirmation it commits any uncommitted work, pushes,
and opens the PR.

## Full Flow

```
┌──────────────────────────────────────────────────────┐
│  1. Pre-flight                                         │
│     gh auth · not on main/master · remote origin       │
│     (abort with a one-line remediation on failure)     │
├──────────────────────────────────────────────────────┤
│  2. Gather context (read-only)                         │
│     git log main..HEAD · git diff --stat ·             │
│     git status --porcelain · .loopdeck/decisions.md ·  │
│     loops.md ## Current                                │
├──────────────────────────────────────────────────────┤
│  3. Generate PR body                                   │
│     Summary / What changed / PRD / Decisions /         │
│     Test plan (marker-inferred) + commit message       │
│     (= title + Summary, from the verified scope)       │
├──────────────────────────────────────────────────────┤
│  4. Show body → user confirms (proceed/edit/abort)     │
│     (the gate for commit + push + publish; discloses   │
│     any uncommitted files + the commit message)        │
│     — SKIPPED when the invoking prompt states           │
│       unattended pre-authorization                      │
├──────────────────────────────────────────────────────┤
│  5. Stage → secret-scan (unattended only) → commit →   │
│     push (gated by Phase 4, or by the stated            │
│     pre-authorization). The scan runs on the staged     │
│     diff BEFORE commit or push — a hit aborts here,      │
│     nothing is ever pushed.                              │
├──────────────────────────────────────────────────────┤
│  6. gh pr create --title … --body-file … --web          │
│     (or --draft, no --web, when pre-authorized)         │
├──────────────────────────────────────────────────────┤
│  7. Verify the PR and record loop completion          │
└──────────────────────────────────────────────────────┘
```

## Phase 1: Pre-flight Checks

Run each check in order; abort on the first failure with the exact remediation.
Do not proceed past a failed check. All three are read-only.

### 1a. `gh` is authenticated

```bash
gh auth status
```

- **Exit 0** → authenticated; continue.
- **Non-zero** → abort:
  > `gh` is not authenticated. Run `gh auth login` first, then re-run this skill.

### 1b. Not on the default branch

```bash
git rev-parse --abbrev-ref HEAD
```

- If the output is `main` or `master` → abort:
  > You are on `main`. Create a feature branch first: `git switch -c feat/<short-description>`.
- Otherwise → remember the branch name; continue.

### 1c. Remote `origin` exists

This skill **pushes** the branch (Phase 5), so a remote is required — unlike a
skill that only opens a PR on already-pushed work. We do **not** require the
upstream to be pushed yet, because pushing is this skill's job.

```bash
git remote get-url origin
```

- **Exit 0** → `origin` is configured; continue.
- **Non-zero** → abort:
  > No `origin` remote. Add one (`git remote add origin <url>`) before shipping.

## Phase 2: Gather Context (read-only)

Collect everything the body and the commit need. No mutating git commands here.

```bash
# Commits unique to this branch (subjects feed "What changed")
git log main..HEAD --oneline

# High-level shape of the committed diff
git diff --stat main...HEAD

# Uncommitted changes that Phase 5 will fold into the ship commit.
# This is what makes the commit honest: the body (Phase 3) and the confirm
# gate (Phase 4) disclose these, so the user sees exactly what gets committed.
git status --porcelain
```

Then read:

- `.loopdeck/decisions.md` — take the **3 most recent** entries (by the date in
  the `## YYYY-MM-DD — Title` heading) for the **Decisions** section.
- `.loopdeck/loops.md` → `## Current` — the **Goal** text feeds the **Summary**,
  and any `**PRD**:` / `**Epic**:` / `Source:` back-reference (the orchestrator
  writes these on promote) feeds the **PRD** section.

If `.loopdeck/` does not exist (not a LoopDeck-tracked project), the Summary,
Decisions, and PRD sections degrade to commit-derived content and an `N/A` PRD —
the skill still works.

### Unattended pre-authorized runs only: verify report + run metadata

When the invoking prompt states unattended pre-authorization (Phase 4a),
also gather, from **this same turn's own scrollback** (do not re-run
anything to produce these — they were already produced earlier this turn):

- The most recent `loopdeck-prd-verifier` report: its `## PRD Verification`
  per-criterion table and `**Verdict:**` line, copied verbatim.
- The run metadata the invoking prompt itself stated (phase id, epic, PRD,
  phase, and the run's token/wall-clock budget caps) — the prompt spells
  these out explicitly for exactly this purpose. Quote them verbatim; do not
  recompute or estimate them.

These feed the `## Verify Verdict` and `## Run metadata` sections of Phase 3's
body template. Skip both sections entirely for an interactively-invoked ship
with no verify step in this session.

### Nothing-to-ship guard

If `git log main..HEAD --oneline` is empty **and** `git status --porcelain` is
empty → abort:

> Nothing to ship: no commits ahead of `main` and a clean working tree.

(If the default branch is `master`, mentally substitute it for `main` throughout.)
Otherwise continue — there is either committed work on the branch or uncommitted
work in the tree (or both) to ship.

## Phase 3: Generate the PR Body

Fill this template. Keep it honest: do not invent tests that were run or
decisions that were not made. The Test plan is a *checklist for the reviewer*,
not a claim of what passed.

```markdown
## Summary
<one paragraph — from loops.md ## Current Goal, or a synthesis of the commit
subjects if there is no .loopdeck memory>

## What changed
- <commit subject>
- <commit subject>
- _(collapse near-duplicate subjects; keep the list scannable)_
- _(if `git status --porcelain` is non-empty, add: "Plus N uncommitted file(s) \
committed by this skill before push: <list>" so the reviewer sees the full scope)_

## PRD
<relative path to the PRD from loops.md ## Current, e.g.
docs/epics/<slug>/prd-<name>.md — or `N/A` if not orchestrator-driven>

Selasar-Loop: <stable loop ID, one line per loop this PR finishes; omit if none>

## Decisions
- **<YYYY-MM-DD> — <title>** (<status>): <one-line consequence>
- **<YYYY-MM-DD> — <title>** (<status>): <one-line consequence>
- _(most-recent 3 from .loopdeck/decisions.md; omit the whole section if none)_

## Test plan
<stack-inferred checklist from the table below>
- [ ] Manual: <the PRD's top success criterion, or "verify the feature end-to-end">
```

**Unattended pre-authorized runs only** (omit both sections entirely for an
interactive ship with no verify step this session):

```markdown
## Verify Verdict
<the `## PRD Verification` per-criterion table and **Verdict:** line from
this turn's own loopdeck-prd-verifier report, copied verbatim>

## Run metadata
- Phase: `<execution_id>` — "<PRD phase title>" (<epic> / <PRD> / <phase>)
- Budgets: <token cap> tokens/phase cap · <phase wall-clock cap>s/phase ·
  <total-run wall-clock cap>s total-run
- _(both lines copied verbatim from the invoking prompt's stated run metadata —
  never invented or recomputed)_
```

### Loop markers

The app matches a PR to its loops by the `Selasar-Loop:` lines in the body, and
shows those loops as in review, then done when the PR merges. Write each ID as it
appears in the PRD checklist, for example `Selasar-Loop: branch-summary/read-git`.
Take it from the invoking prompt or handoff, or from the PRD item this branch
implements. Keep the line outside code fences and quotes.

List only loops this PR finishes. Omit the marker for partial work, and ask the
user when the match is unclear. In an unattended run, use only the IDs the
invoking prompt states.

### Title

Derive the PR title from the **branch name**: strip a leading type prefix
(`feat/`, `fix/`, `chore/`, `docs/`, `refactor/`, `build/`), replace `-` and `_`
with spaces, and Title Case it. Example: `feat/project-management` →
`Project Management`. The user can edit it at the confirmation gate. Fallback if
the branch is opaque: the oldest commit subject in the range
(`git log main..HEAD --format=%s | tail -1`).

### Commit message (for Phase 5)

The ship commit's message is authored from the **same verified scope** as the
body — it is not a separate artifact:

- **Subject**: the derived PR title (above).
- **Body**: the **Summary** paragraph verbatim.

So the commit and the PR describe the feature identically, and the user confirms
both at the Phase 4 gate. If the working tree is clean (everything already
committed in earlier phases), Phase 5 makes **no** new commit — it skips straight
to push.

### Test plan — marker → command inference

Detect build markers **at the repository root** via `ls` / `test -f` (Bash — the
skill has no `Glob` tool). Emit the matching checklist lines. A repo with
**multiple** markers (e.g. a Go backend + Node frontend) emits one block per
detected stack. **Never hardcode a stack** — if no marker is recognized, emit the
fallback line.

| Marker(s) at repo root | Test command | Lint command (append if present) |
|---|---|---|
| `go.mod` | `go test ./...` | `go vet ./...` |
| `Cargo.toml` | `cargo test` | `cargo clippy -- -D warnings` |
| `package.json` | `npm test` (use `pnpm test` if `pnpm-lock.yaml` exists; `yarn test` if `yarn.lock` exists) | `npx tsc --noEmit` when `tsconfig.json` is present |
| `build.gradle` / `build.gradle.kts` | `./gradlew test` | `./gradlew lint` |
| `pom.xml` | `mvn test` | `mvn verify` |
| `composer.json` | `composer test` (or `vendor/bin/phpunit` if no `test` script) | `composer lint` if a `lint` script exists |
| `Package.swift` | `swift test` | — |
| `*.xcodeproj` / `*.xcworkspace` | `xcodebuild test -scheme <scheme>` | — |
| `Gemfile` | `bundle exec rake test` (or `bundle exec rspec`) | `bundle exec rubocop` if `.rubocop.yml` is present |
| `pyproject.toml` / `setup.py` | `pytest` (or `python -m pytest`) | `ruff check .` if a `ruff` config is present |
| `mix.exs` | `mix test` | — |
| `requirements.txt` (only) | `pytest` | — |
| _none recognized_ | `Run the project's test suite` | — |

Render the detected entries as a checklist, one block per stack:

```markdown
## Test plan
- [ ] `go test ./...`
- [ ] `go vet ./...`
- [ ] Manual: <PRD success criterion>
```

### `package.json` detail

For Node: confirm a `test` script exists (`jq -e '.scripts.test' package.json`
or `grep '"test"' package.json`) before emitting `npm test`; if there is no test
script, emit `Run the project's test suite` instead. Detect `pnpm-lock.yaml` →
prefer `pnpm`; `yarn.lock` → prefer `yarn`.

## Phase 4: Show the Body for Confirmation (the commit + push + publish gate)

### 4a. Unattended pre-authorization check

Before printing anything, check whether **the prompt that invoked this skill**
explicitly states that this run was pre-authorized at queue time to open a
draft pull request unattended (LoopDeck's run-queue executor writes this
exact framing into the turn prompt when `RunConsent.draft_pr_authorized` was
set at queue time — see `run_executor.rs::build_phase_prompt`). Do **not**
infer this from context, tone, or the absence of a human in the
conversation — only an explicit statement in the invoking prompt counts.

- **Explicitly pre-authorized** → skip straight to Phase 5 (no confirmation
  prompt). Use the **`--draft`, no `--web`** variant of Phase 6 (a draft PR,
  never auto-readied — a human must still ready or merge it by hand).
- **Not explicitly pre-authorized** (the default — including every
  interactively-invoked run of this skill) → continue with the confirmation
  gate below, exactly as always.

### 4b. Confirmation gate (default path)

**Print the complete drafted PR body** (in a fenced code block), the derived
title, and — if `git status --porcelain` (Phase 2) is non-empty — an explicit
**disclosure** of:

- the uncommitted files that Phase 5 will commit, and
- the commit message that will be used (the title + the Summary paragraph).

Then explicitly ask the user:

> Drafted PR — proceed, edit, or abort?

- **proceed** → continue to Phase 5 (commit + push), then Phase 6 (`gh pr create`).
  The body confirmation authorizes the commit, the push, and the publish in a
  single gate — nothing is committed, pushed, or published before the user says
  proceed.
- **edit** → accept a revised body from the user, or open the draft in their
  `$EDITOR` (`"${EDITOR:-vi}" <tmpfile>`), then re-confirm the edited body
  before proceeding.
- **abort** → stop. No commit, no push, no publish.

Do **not** stage, commit, push, or call `gh pr create` until the user says
proceed, **unless 4a found explicit unattended pre-authorization**. This gate
is the only thing standing between a drafted-but-unreviewed body and a
commit + push + public publish.

## Phase 5: Commit Uncommitted Work + Push (gated by Phase 4)

Runs **only after** the user confirms the body in Phase 4. Three steps: stage
and (for an unattended run) secret-scan the staged diff, fold any uncommitted
work into one coherent commit (message from the verified scope), then push.
This is where an orchestrated feature's WIP becomes a pushable, PR-able
branch tip.

### 5a. Stage, scan (unattended only), commit (only if the working tree is dirty)

```bash
# Stage the whole feature — the body the user just confirmed lists this scope.
git add -A || exit $?

# Unattended pre-authorized runs only (Phase 4a). Scan the STAGED diff for
# credential-shaped content now, before it is committed or pushed — this is
# the earliest point a hit can still be stopped instead of already sitting on
# a remote. A hit is a hard stop: abort the whole ship step, leave the phase
# parked, and report the offending line. Interactive runs skip this — Phase
# 4's human confirmation is the review gate instead, and the body/diff are
# already on screen for the user to catch.
if <this run is unattended pre-authorized (Phase 4a)>; then
  loopdeck secret-scan --path .
  scan_status=$?
  if [ "$scan_status" -eq 1 ]; then
    echo "secret-scan: possible credential found in the staged diff — aborting the unattended ship, nothing pushed" >&2
    exit 1
  elif [ "$scan_status" -ne 0 ]; then
    echo "secret-scan: could not run (see stderr above) — aborting the unattended ship rather than push unscanned" >&2
    exit 1
  fi
fi

# Commit only if something is staged; skip cleanly if the tree was already clean.
if ! git diff --cached --quiet; then
  git commit -m "<derived title>" -m "<Summary paragraph verbatim>" || exit $?
fi
```

- The commit message (title + Summary) is the verified scope the user just
  confirmed in the body, so the commit and the PR describe the feature
  identically.
- If the working tree was already clean (everything committed in earlier phases),
  `git diff --cached --quiet` is true and the commit is skipped — Phase 5 just
  scans (if unattended) and pushes the existing commits. `git diff --cached`
  is empty in that case, so `loopdeck secret-scan` scans zero lines and passes
  trivially — the already-committed history was never re-scanned here, only
  what this skill itself is about to add.
- **No squash, no history rewrite.** Existing WIP commits on the branch are
  pushed as-is. The human picks the merge strategy (squash-merge vs. merge) at
  merge time; this skill never rewrites published history. (If there are many
  tiny WIP commits, the body may *suggest* "consider squash-merge: N commits" as
  a reviewer note — it never executes it.)

### 5b. Push

```bash
git push -u origin HEAD
```

- `-u origin HEAD` sets the upstream on the first push and is a no-op for the
  upstream binding on subsequent pushes, so it works whether or not the branch
  was pushed before.
- This is the only outward-facing action before `gh pr create`, and it is gated
  by the Phase 4 body confirmation. If the push fails (e.g. rejected non-fast
  -forward), stop and report — do **not** force-push and do **not** proceed to
  `gh pr create`.

## Phase 6: Create the PR

The branch is now committed and pushed (Phase 5), so the upstream exists. Write
the **confirmed** body to a temp file, then open the PR. Capture the URL `gh`
prints.

```bash
tmpfile="$(mktemp)"   # portable: $TMPDIR on macOS, /tmp on Linux
cat > "$tmpfile" <<'BODY'
<confirmed PR body verbatim>
BODY

gh pr create --title "<derived title>" --body-file "$tmpfile" --web
status=$?
rm -f "$tmpfile"
exit $status
```

`--web` opens the browser with the title and body **pre-filled** (passed as query
params), so the human has a final review click before the PR is actually created.

Report the compare link as a browser step. After the user creates the PR,
resume at Phase 7. If the user explicitly authorizes headless creation, run
the same command without `--web` and continue after it returns a PR URL.

### 6a. Unattended variant (`--draft`, no `--web`)

If Phase 4a found explicit pre-authorization, open the PR as a **draft**,
headlessly, instead:

The staged-diff secret scan already ran in Phase 5a, **before** the commit and
the push — by this point the branch is already on the remote, so a scan here
would be too late to stop anything. There is nothing left to check; proceed
straight to creating the draft PR.

```bash
tmpfile="$(mktemp)"
cat > "$tmpfile" <<'BODY'
<confirmed PR body verbatim>
BODY

gh pr create --title "<derived title>" --body-file "$tmpfile" --draft
status=$?
rm -f "$tmpfile"
exit $status
```

No `--web` — there is no human to click through the browser confirmation
overnight; this form returns a real `…/pull/N` URL on stdout directly. **The
PR is opened as a draft and nothing in this skill ever readies it or merges
it** — that stays a manual human action regardless of consent.

Report the URL `gh` returned (in an unattended run it flows into Phase 7
exactly like the interactive path).

## Phase 7: Verify the PR and record completion

For a structured loop handed off with a stable ID, save the passing verifier
report to a temporary file and run from the feature worktree:

```bash
loopdeck state finalize-pr "<loop-id>" --rubric "<report file>"
```

This checks the pull request against the worktree branch and commit and
records completion. If PR creation is still pending, keep the loop open.
When a prior attempt already created the PR, run this step again using the
same worktree and loop ID. A standalone ship without a loop ID reports the
actual PR URL without changing the project's active loop.

Do not commit the PR link, a ticked PRD checkbox, or a `loops.md` update. The
app reads the pull request and shows when it merges.

For a legacy project with only `.loopdeck/loops.md`, confirm the PR exists
and its head matches the feature branch and commit. Then use
`loopdeck:memory` to record completion for the explicitly linked loop.

## Important Rules

- **Stack-agnostic.** The Test plan is *inferred* from markers, never hardcoded.
  A missing marker yields the generic "Run the project's test suite" line —
  never a wrong command.
- **Commit + push are owned here, gated by the body confirmation.** Phases 1–4
  are read-only (`gh auth status`, `git log`, `git diff`, `git status`,
  `git rev-parse`, `git remote`). Phase 5 is the only mutating phase: it stages
  (`git add -A`), commits uncommitted work with a message authored from the
  verified scope (the confirmed title + Summary), and pushes (`git push -u origin
  HEAD`). It runs **only after** the user confirms the body in Phase 4 — no
  staging, no commit, no push, and no `gh pr create` before that. This is the
  **auto-commit hook point**: the orchestrator builds and verifies; `open-pr`
  owns the stage → commit → push → publish tail so the commit message is
  authored from the verified scope and the WIP is grouped into one coherent
  commit before push.
- **The secret scan runs before anything is pushed, not after.** For an
  unattended pre-authorized run, Phase 5a runs `loopdeck secret-scan` on the
  staged diff immediately after `git add -A` and before the commit — the
  earliest point a hit can still be stopped. A match aborts the whole ship
  step (exit non-zero, nothing committed further, nothing pushed) rather than
  being caught after the branch is already on the remote. Interactive runs
  don't run this scan — the human reviewing the Phase 4 body is the gate
  instead.
- **No squash, no history rewrite, no force-push.** Existing WIP commits are
  pushed as-is; the human chooses the merge strategy at merge time. A rejected
  push stops the skill — it is never forced past.
- **Confirm before publishing, unless explicitly pre-authorized for an
  unattended run.** `git push` and `gh pr create` are the two outward-facing
  actions. By default both run only after the user approves the drafted body
  (Phase 4), which also discloses any uncommitted files and the commit
  message. The only exception is a run whose invoking prompt explicitly
  states unattended pre-authorization (Phase 4a) — that path skips the
  confirmation prompt but is still bound by the next rule.
- **Pre-authorized runs still only ever produce a draft.** Unattended
  pre-authorization (Phase 4a) permits skipping the Phase 4 confirmation and
  using `gh pr create --draft` (no `--web`) at Phase 6 — it never permits
  marking the PR ready for review or merging it. That step always requires a
  human, with or without consent.
- **Honest body + honest commit.** Do not list tests as run if they were not.
  The Test plan is a reviewer checklist. The commit message is the same title +
  Summary the user confirmed — never an invented or generic "WIP" message.
- **No sub-agents.** The skill runs synchronously and confirms directly with the
  user. Do not spawn agents.
- **Resume from Git state.** A failed commit leaves the staged changes in the
  same worktree. Report the error and retry shipping after it is fixed. If a
  commit already exists, continue at push or PR verification as appropriate.
