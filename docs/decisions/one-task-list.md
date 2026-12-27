# One task list

**Status** Accepted · 2026-12-27

The Board stored ideas in `docs/tasks.md`, while agent tasks lived in SQLite. An idea could not start an agent, and every edit left the checkout dirty. Both now use the task records in `task_run`.

- A task without an attempt is a saved idea. Its text can change, and it can be deleted. Its starting commit is chosen when it starts, so an old idea begins from current code.
- Before the first attempt, the user places the card. Afterwards its column follows the latest attempt, and the user can only mark it done or reopen it. A new attempt clears the done mark. Moving a card never starts an agent.
- A worker saves only its own attempt. It holds a copy of the task for the whole run, so saving the full record would undo checklist changes made meanwhile.
- The agent receives the checklist with the task text.

## Import

The first time tasks load, Selasar imports `docs/tasks.md` for the project. The tasks and the imported count are saved in one transaction. A file that cannot be read completely imports nothing and shows the reason. A missing or empty file is not recorded as imported, because another branch may contain it.

Text under a task heading becomes part of the task, including headings without a task ID. The file itself is never changed.

## Limits

Tasks stay on one computer. A second computer imports the file separately. Versions of Selasar before this change cannot read the new task records.
