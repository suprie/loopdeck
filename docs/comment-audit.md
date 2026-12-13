# Source comment audit

The first pass removed 558 comment tokens across 62 files. One line-comment
block may contain several tokens. Line savings count unique physical lines
occupied entirely by comments.

| Classification | Comment tokens | Comment-only lines removed |
| --- | ---: | ---: |
| Tautology | 349 | 320 |
| Stale | 17 | 24 |
| Excuse | 13 | 13 |
| Decision Record | 179 | 240 |
| **Total** | **558** | **597** |

The starting inventory found 11,888 comment-only lines across tracked files in
the lint scope. The remaining inventory contains 11,291 comment-only lines and
9,592 comment tokens, including seven interpreter directives. Roughly 12,000
physical lines is the upper-bound estimate for the tracked codebase before the
pass. Inline comments share a line with executable syntax, so their removal
does not reduce the physical line count. Generated source, vendored skill
scripts, interpreter directives, and other tool-consumed comments reduce the
practical savings. Local prototypes and build outputs were outside the tracked
audit.

## Follow-up pass — 2026-12-05

The tracked starting inventory contained 9,653 unique comment-only lines. The
pass also reviewed files moved by the Rust refactor that were untracked at the
time. It removed 242 comment-only lines across 67 files, including 179 tracked
lines and 63 lines in untracked files.

| Classification | Comment-only lines removed |
| --- | ---: |
| Tautology | 224 |
| Stale | 17 |
| Decision Record | 1 |
| Excuse | 0 |

The stale notes described sequential scheduling, a single plan writer, legacy
ID-less PRDs, and an en-dash parser branch. The existing [atomic state file
ADR](decisions/atomic-state-file-replacement.md) records the write protocol
removed from the execution save path. The [operational recovery
decision](epics/execution-foundations/operational-recovery.md) records current
run-plan ownership. Compatibility notes and implementation limitations that
need further judgment remain in the source. This pass filed no issues.

The repository ratchet flagged 1,396 comments before the pass and 1,359 after
it, largely because it treats comments in moved Rust files as additions. A
per-file comparison against the working tree at the start of this pass found
zero added or changed comments.

## PR #128 — Apply the ratchet to the module split

The unchanged per-file ratchet rejected 1,339 comment occurrences in 34 files. Of those, 1,283 matched comment text in files from the target revision. The cleanup removed 1,343 comment-only lines. A syntax-token comparison confirmed that the source edits only removed comments and whitespace. The [module boundaries ADR](decisions/agent-session-and-queue-boundaries.md) records the invariants that span the extracted modules.

## Desktop and execution state audit — 2026-12-13

The tracked inventory started with 7,522 comments and 9,128 unique
comment-only lines across 137 files. After cleanup it contained 7,033 comments
and 8,646 comment-only lines. The pass changed 63 source and test files.

| Classification | Comment tokens removed | Comment-only lines removed |
| --- | ---: | ---: |
| Tautology | 294 | 224 |
| Stale | 59 | 81 |
| Decision Record | 136 | 177 |
| Excuse | 0 | 0 |
| **Total** | **489** | **482** |

The counts exclude braces around JSX comments and whitespace. Removing
trailing comments left their code lines in place. The ratchet initially
flagged two PRD status comments and passed after the cleanup.

- [Queue and PRD editing](decisions/agent-session-and-queue-boundaries.md) covers plan replacement, dependency defaults, and preserving the PRD body during a board move.
- [Operational recovery](epics/execution-foundations/operational-recovery.md) covers SQLite ownership, progress fallback, and interrupted legacy migration.
- [Rail and drawer status](decisions/rail-and-drawer-run-status.md) distinguishes the current readiness badge from the intended per-plan read state.

Retained the compatibility notes in `src/hooks/useRunQueueEvents.ts` while
both event topics are emitted. The historical timeout explanation in
`src/components/detail/Chat.tsx` needs incident evidence before classifying
it. No implementation workaround was removed and no issue was filed.

## Decision records and tracked follow-ups

- CI coverage, release signing, the smoke test contract, and generated bindings.
  [Release and CI checks](decisions/release-and-ci-checks.md)
- Crash recovery, same-directory replacement, and handle closure.
  [Atomic state file replacement](decisions/atomic-state-file-replacement.md)
- Provider-independent render recovery.
  [Desktop shell render recovery](decisions/desktop-shell-render-recovery.md)
- Shared overnight and morning indicators.
  [Rail and drawer run status](decisions/rail-and-drawer-run-status.md)
- Concurrent temp-file collisions, run audit reports based on shared logs, and
  task lifecycle status inferred from human-readable output.
  [#122](https://github.com/suprie/loopdeck/issues/122)
  [#123](https://github.com/suprie/loopdeck/issues/123)
  [#124](https://github.com/suprie/loopdeck/issues/124)

## Classification by source line

The line numbers refer to the [starting revision](https://github.com/suprie/loopdeck/tree/dbf41f7a394aa59922716f6f820370d7868bb2b4).
The table records the comments classified and removed in this pass. The
remaining ordinary comments await semantic review. Regenerate their source
locations with `python scripts/comment-lint.py --inventory`. The
[ratchet ADR](decisions/comment-lint-ratchet.md) describes the enforcement scope.

| File | Tautology | Stale | Excuse | Decision Record |
| --- | --- | --- | --- | --- |
| `.github/workflows/build.yml` | 15–16, 33, 36, 58 | 38 | — | 1–10, 19, 27–29, 59–77 |
| `.github/workflows/ci.yml` | 36, 46, 90, 92, 100–101 | 13–14, 63–67 | — | 3–12, 38–39, 62, 76–82 |
| `scripts/prune-worktrees.sh` | 2 | — | — | — |
| `scripts/smoke-test-release.sh` | 46–48, 61, 65, 71–72, 80, 90, 105–107, 113–116, 119, 139, 148, 156–158, 160, 166, 191–192, 202, 212, 220–222, 242, 269, 283, 288, 295–297, 308–310, 321, 328–330, 339–341, 344, 357, 361–362, 366–368 | — | — | 2–42, 56–58, 77–79, 86–89, 120–121, 135, 143–145, 163–165, 200–201, 209–211, 263–267, 350–353 |
| `src-tauri/Cargo.toml` | — | — | — | 35–36 |
| `src-tauri/src/agents.rs` | 148, 787, 1054, 1089, 1215, 1463, 1488, 1687, 1742 | 134–137 | 650–655 | — |
| `src-tauri/src/charter_injection_tests.rs` | 36, 225 | — | — | — |
| `src-tauri/src/claude_session.rs` | 1375, 1526, 2125, 2200 | — | — | — |
| `src-tauri/src/commands/agent.rs` | 28, 983 | — | — | — |
| `src-tauri/src/commands/composer.rs` | 532, 602, 678 | — | — | — |
| `src-tauri/src/commands/config_cmds.rs` | 284 | — | — | — |
| `src-tauri/src/commands/delivery.rs` | 271 | — | — | — |
| `src-tauri/src/commands/run_queue.rs` | 1052, 1064–1065, 1075, 1079, 1081, 1104, 3192 | — | 1032–1034 | — |
| `src-tauri/src/config.rs` | 9, 897, 1090, 1188, 1539, 1646, 1706 | — | — | — |
| `src-tauri/src/conversation.rs` | 28, 372, 397, 847, 868, 1188, 1318, 1522, 1625, 1697, 1711, 1769, 1989 | — | — | — |
| `src-tauri/src/delivery.rs` | 15, 78, 100, 204, 267 | — | — | — |
| `src-tauri/src/delivery_retry.rs` | 625, 698, 744, 769, 804 | — | — | — |
| `src-tauri/src/epic.rs` | 26, 68, 139, 312, 672, 794, 1064, 1241, 1336, 1467, 1581, 1612, 1724, 1842, 2098, 2160, 2232, 2308, 2403, 2514, 2577, 2601, 2637, 2931 | — | — | — |
| `src-tauri/src/execution.rs` | 37, 144, 512, 530, 846, 878, 906, 988, 1020, 1112, 1228 | — | — | — |
| `src-tauri/src/git.rs` | 1038, 1126 | — | — | — |
| `src-tauri/src/graphify.rs` | 279 | — | — | — |
| `src-tauri/src/handoff.rs` | 1092, 1149 | — | — | — |
| `src-tauri/src/limits.rs` | 29, 53, 74, 96, 146, 184, 202 | — | — | — |
| `src-tauri/src/logging.rs` | 244 | — | — | — |
| `src-tauri/src/memory.rs` | 11, 70, 204, 473, 529, 542, 659, 778, 816, 886, 903, 916, 962 | — | — | — |
| `src-tauri/src/migration.rs` | 31, 118, 152, 325, 354, 405, 575 | — | — | — |
| `src-tauri/src/paths.rs` | 24, 68, 212, 244, 269, 330, 386 | — | — | — |
| `src-tauri/src/permission.rs` | 25, 61, 193, 231, 277, 690, 702, 716, 806, 852, 882, 940, 962, 1037, 1088 | — | — | — |
| `src-tauri/src/persist.rs` | 41–42, 47–49, 93–95, 113–114, 161, 174–177, 181, 184 | 96–99 | 21–24 | 1–15, 29–39, 60–62, 67–70, 72–73, 79–80, 85–87 |
| `src-tauri/src/provider_normalize.rs` | 274, 380, 528 | — | — | — |
| `src-tauri/src/role_demo_tests.rs` | 279 | — | — | — |
| `src-tauri/src/run_executor.rs` | 1150, 1227, 1326 | — | — | — |
| `src-tauri/src/runplan.rs` | 340 | — | — | — |
| `src-tauri/src/scanner.rs` | 573 | — | — | — |
| `src-tauri/src/skills.rs` | 7, 37, 46, 348, 375, 425, 482, 646, 768, 842, 955 | — | — | — |
| `src/components/activity/ActivityFeed.tsx` | 14, 19, 24, 108, 166 | — | — | — |
| `src/components/dashboard/ProjectList.tsx` | 31, 72 | — | — | — |
| `src/components/decisions/DecisionsView.tsx` | 8, 15, 29, 34, 39, 44, 47, 92, 106, 131, 150 | — | — | — |
| `src/components/detail/AgentPanel.tsx` | 28, 77, 80, 264, 493, 503, 1038, 1049 | — | — | — |
| `src/components/detail/Chat.tsx` | 55, 57, 190 | — | — | — |
| `src/components/detail/EpicsPanel.tsx` | 41 | — | — | — |
| `src/components/detail/FileMentionMenu.tsx` | 6, 84, 221, 476 | — | — | — |
| `src/components/detail/PlanTonightWizard.tsx` | 708 | — | — | — |
| `src/components/detail/ProjectDrawer.tsx` | 374, 552, 623 | — | — | — |
| `src/components/detail/SkillMenu.tsx` | 6, 62, 88, 291 | — | — | — |
| `src/components/epics/EpicsView.tsx` | 19, 29, 68, 73, 78, 167, 273, 387 | — | — | — |
| `src/components/import/ImportFlow.tsx` | 179 | — | — | — |
| `src/components/loops/LoopsView.tsx` | 9, 16, 21, 26, 77, 94 | — | — | — |
| `src/components/settings/Settings.tsx` | 369, 465 | — | — | — |
| `src/components/shared/Markdown.tsx` | 145 | — | — | — |
| `src/components/shared/RootErrorBoundary.tsx` | 9, 55–56, 81–82 | — | — | 11, 15–43 |
| `src/hooks/useActivityEvents.tsx` | 35, 55, 128, 203 | — | — | — |
| `src/hooks/useNightRunStatuses.ts` | — | — | — | 9, 11–14, 16–18, 31–39 |
| `src/lib/rail.ts` | 6, 11 | — | — | 3, 20–28, 44–52, 59–67 |
| `src/lib/tauri.ts` | 449, 673, 744, 812 | — | — | — |
| `src/lib/utils.ts` | 20 | — | — | — |
| `src/router.tsx` | 16, 28, 53, 103, 193, 208 | — | — | — |
| `src/store/appStore.ts` | 58 | — | — | — |
| `src/store/pendingInteractions.ts` | 84 | — | — | — |
| `src/store/streamingState.ts` | 103 | — | — | — |
| `src/styles.css` | 149, 176, 222–228 | — | — | — |
| `src/types/index.ts` | 684 | 1048–1056 | — | — |
