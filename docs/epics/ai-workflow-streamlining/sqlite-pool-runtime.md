# SQLite pool runtime and legacy import

[SQLite pool and reactive persistence PRD](prd-sqlite-pool-and-persistence.md)

Run store tasks on the shared runtime. SQLx needs this runtime to finish background tasks that return connections to the pool.
Use `block_in_place` for synchronous callers on multithreaded Tokio so the executor can move other tasks to a different worker.
Pool initialization must survive cancellation of the request that started it.

Validate legacy data before import. Use the execution loader for execution snapshots to preserve backup recovery.
