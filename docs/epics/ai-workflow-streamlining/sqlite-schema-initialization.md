# SQLite schema initialization and connection settings

[SQLite pool and reactive persistence PRD](prd-sqlite-pool-and-persistence.md)

Run the versioned migrations when opening the shared document pool. Apply SQLite connection settings to each physical connection.

Synchronous persistence callers serialize database work on worker threads. Provider execution runs outside that lock. Keep the runtime alive between calls so SQLx can finish the background tasks that return connections to the pool.
