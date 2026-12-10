# SQLite schema initialization and connection settings

[SQLite pool and reactive persistence PRD](prd-sqlite-pool-and-persistence.md)

Initialize the schema and check its version when opening the shared pool. Apply connection settings to each physical connection.
Keep the runtime alive between synchronous calls so SQLx can finish background tasks that return connections to the pool.
