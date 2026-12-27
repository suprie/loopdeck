# Local work status

Status describes branches, so storing it in a branch makes it wrong until that branch merges. The Board previously read PRD checkboxes from the main checkout, which required a merge and a pull before finished work appeared.

Each fact now has one owner:

| Fact | Owner |
|---|---|
| Scope, acceptance criteria, stable loop IDs, decisions | Repository files |
| Run progress, manual completion marks, PRD position on the Board | SQLite, shared by linked worktrees |
| Standalone tasks, their checklists, and their agent attempts | SQLite, shared by linked worktrees |
| Open, merged, or closed | GitHub, cached in SQLite with the time of the last check |

## Completion

A loop with a pull request is done when that pull request merges. An open one is in review. One closed without merging needs attention and can run again. Work without a pull request is done when its local record completes.

Before the first successful check, a delivered loop counts as in review unless its PRD checkbox is checked. A checkbox also completes a loop with no local record, so existing projects keep their history.

A manual mark applies until a newer execution record exists. A Board status applies while the PRD still has the `status:` it had when the card moved, so a later edit to the file wins. A PRD is done when all its loops are done.

## Finding pull requests

A pull request names the loops it finishes in its description, one line per loop:

```text
Selasar-Loop: branch-summary/read-git
```

Selasar adds these lines to the pull requests it opens, and the `loopdeck-open-pr` skill adds them elsewhere. This lets every computer reach the same status without a local run record. Lines in code fences and quotes are ignored.

When several pull requests name a loop, a merged one wins, then an open one, then the latest closed one. A pull request that closed before the loop's local record completed is ignored. A queued or running loop shows its local state. A manual mark applies until a newer pull request state replaces it.

Anyone can open a pull request from a fork, so a fork's claims count only after it merges.

## Checking GitHub

Progress reads return cached state and start a background check at most once a minute, or every five seconds after a Refresh. Merged is final and is not checked again. Checks match the saved pull request URL because squash merges replace the original commit. A failed check keeps the last known state.

## Limits

Manual marks, PRD positions, and standalone tasks stay on one computer. Work without a marked or saved pull request needs a manual mark. Discovery reads the 200 most recent pull requests, and a merge into any base branch counts. Loops without an ID still use their PRD checkbox. The quick-start action still reads the to-do list in `loops.md`, so its agent ticks that one step in the same commit as the work.
