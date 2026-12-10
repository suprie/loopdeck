# SQLite contention and reactive refresh test isolation

[SQLite pool and reactive persistence PRD](prd-sqlite-pool-and-persistence.md)

Run each contention test in a child process with a temporary directory. All workers in the child share one database.
The database stays isolated when the shared pool is enabled. The parent leaves the environment of other tests and workers alone.

The frontend test loader substitutes React hooks and the Tauri transport so tests control listener timing.
The subscription test emits a change during setup to verify that the first read covers it.
