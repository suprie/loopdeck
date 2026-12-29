# Run permission records

**Status** Accepted · 2026-12-28

The morning report counted permission decisions by searching the shared daily logs. It matched text that the logger never wrote, so floor denials were always missing. It also missed Codex, mixed overlapping runs, and used a time window that started when the plan was created.

- `RunEventSink` saves each approval to the `permission_decisions` table in SQLite. Claude and Codex both use this path.
- Each record holds the project, run, phase, attempt, and whether the policy or the user decided. The report selects by project and run, not by time.
- The report counts policy approvals and lists policy denials. A user's answer is saved but is not counted as either.
- Tool input and reasons are redacted and shortened before they are saved.
- The existing `decisions` table is for questions that wait for an answer. It has no allowed or denied status, and live runs do not write to it.
- Claude streaming turns now open a `RunEventSink`. Before this change only the non-streaming path did, so queued Claude phases sent no run events or activity.

## Limits

- Runs from before this change have no records. The report says that nothing was recorded instead of showing zero denials.
- A failed write is logged and does not stop the agent, so a report can miss that decision.
- Automatic plan approvals are not included.
- Versions of Selasar before this change cannot open the upgraded database.
