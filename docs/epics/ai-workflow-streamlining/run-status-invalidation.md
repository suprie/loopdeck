# Run status change notifications

[SQLite pool and reactive persistence PRD](prd-sqlite-pool-and-persistence.md)

The standalone state CLI shares the persistence code. Writes can succeed without a desktop event emitter.
Register the change listener before reading the initial snapshot. That read covers changes that occurred before the listener was ready.
The `queueRun` command starts a background run and returns immediately. Use `listenRunStatusChanges` to follow the run.
The command rejects an absent plan, an active run, a plan with no queued phase, or an execution with a current loop.

The run queue and morning report share the parked-question inbox.
Route structured questions through `AskUserQuestionCard` and `answerParkedQuestion`. For raw questions, call `requeueRunPhase` and then `queueRun`.
Hide resolved cards while the caller refreshes the plan.
