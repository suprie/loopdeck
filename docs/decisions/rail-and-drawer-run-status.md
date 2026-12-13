# ADR — Derive rail and drawer indicators from run plans

**Status** Accepted

## Context

Project doors and the detail drawer need a common source for overnight and
morning indicators. The [drawer spike](../epics/selasar-revamp/README.md)
left the choice of representation to the overnight surfaces work.

## Decision

Use run-plan status for the rail's moon badge and the drawer's overnight
variant. A running project or one with queued or running phases keeps that
variant, including plans that parked a phase and still have work queued. This
uses the existing status endpoint and adds no new run-state value.

The morning report indicator becomes eligible once the project leaves the
overnight variant and a plan has a phase that progressed beyond queued.
The intended read state is per plan ID so a later plan can rearm the badge.
The current rail only checks readiness. Opening the inline report in the run
queue does not clear the badge.

Keep the rail useful when the project count first exceeds its limit. Show
recently active doors if there are no pins. Once projects are pinned, show
pinned doors and a route back to the corridor.
