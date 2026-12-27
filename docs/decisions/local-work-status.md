# Local work status

Status describes branches, so storing it in a branch makes it wrong until that branch merges. The Board previously read PRD checkboxes from the main checkout, which required a merge and a pull before finished work appeared.

Each fact now has one owner:

| Fact | Owner |
|---|---|
| Scope, acceptance criteria, stable loop IDs, decisions | Repository files |
| Run progress, manual completion marks, PRD position on the Board | SQLite, shared by linked worktrees |
| Open, merged, or closed | GitHub, cached in SQLite with the time of the last check |

## Completion

A loop with a pull request is done when that pull request merges. An open one is in review. One closed without merging needs attention and can run again. Work without a pull request is done when its local record completes.

Before the first successful check, a delivered loop counts as in review unless its PRD checkbox is checked. A checkbox also completes a loop with no local record, so existing projects keep their history.

A manual mark applies until a newer execution record exists. A Board status applies while the PRD still has the `status:` it had when the card moved, so a later edit to the file wins. A PRD is done when all its loops are done.

## Checking GitHub

Progress reads return cached state and start a background check at most once a minute, or every five seconds after a Refresh. Merged is final and is not checked again. Checks match the saved pull request URL because squash merges replace the original commit. A failed check keeps the last known state.

## Limits

Manual marks and PRD positions stay on one computer. Work delivered outside Selasar has no saved pull request, so mark it done on the Board. Loops without an ID still use their PRD checkbox. Standalone Board tasks remain in `docs/tasks.md`. The quick-start action still reads the to-do list in `loops.md`, so its agent ticks that one step in the same commit as the work.
