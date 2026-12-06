# ADR — Recover from desktop shell render failures

**Status** Accepted

## Context

A route error boundary can handle errors once the router renders a route.
Errors while mounting the shell or its providers need a boundary above
`App`.

## Decision

Mount the root error boundary before the application providers. Its fallback
uses base CSS tokens and has no dependency on Tauri IPC, the router, the theme
provider, or the application store. That lets it render even when a provider
fails during setup.

“Try again” remounts the application subtree using a keyed Fragment. A reload
restarts the frontend and can recover transient failures. Persistent failures
can recur after either action. The boundary covers render and lifecycle errors
in its descendants. Asynchronous operations and event handlers report errors
through their own paths.
