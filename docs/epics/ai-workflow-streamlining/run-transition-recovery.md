# Transition validation during retry and delivery recovery

[SQLite pool and reactive persistence PRD](prd-sqlite-pool-and-persistence.md)

Preflight checks, cancellation, or dependency policy can park, fail, or kill a queued phase before dispatch.
An upstream failure can also fail a waiting phase before dispatch.
Retry starts a new attempt for a parked, failed, interrupted, or killed phase.

The caller must verify delivery evidence before reconciling a phase against it.
When delivery verification finds that the original execution attempt has ended, record a new attempt and its completion together.
