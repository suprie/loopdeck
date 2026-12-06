<!--
Sync Impact Report
Version change: unversioned scaffold → 1.0.0 (initial adoption)
Modified principles: none. The previous file contained template placeholders.
Added principles: I. Spec before code, II. Evidence before delivery,
III. Explicit automation, IV. Safe recovery, V. Preserve existing behavior,
VI. Leave the workspace clean.
Added sections: Planning and execution, Review and delivery, and Governance rules.
Removed sections: none.
Follow-up TODOs: none.
Remove this report before committing the constitution.
-->
# LoopDeck Constitution

## Core Principles

### I. Spec before code

Before implementing a behavior change, the people responsible for the change MUST agree on
observable examples and acceptance criteria and record them in the spec. Each change MUST be
small enough to review and verify independently.

### II. Evidence before delivery

Before delivery can advance, the recorded results MUST show that the required checks passed
on the exact candidate commit. An agent's PASS verdict alone MUST NOT satisfy a check.
Missing or conflicting evidence MUST block delivery.

### III. Explicit automation

The execution plan MUST define what agents may do, the conditions for each workflow branch,
and the maximum number of retries. Agents MUST stay within their granted permissions and
MUST NOT grant themselves additional permissions, bypass required approval, or auto-merge.

### IV. Safe recovery

The workflow MUST persist decisions before dispatching work. On restart, it MUST reconcile
work already started with the recorded state before any retry. If reconciliation leaves the
state uncertain, the workflow MUST pause and explain what it could not establish.

### V. Preserve existing behavior

New execution semantics MUST require an explicit opt-in. Existing workflows MUST keep their
current behavior without that opt-in. Changes to shared scheduling, recovery, or delivery
code MUST include regression coverage for the affected existing behavior.

### VI. Leave the workspace clean

Before marking a task done, the implementer MUST review the diff and Git status and keep
only intentional task changes. The implementer MUST remove task-owned scratch files,
temporary scripts, and stale bookkeeping once they are no longer needed, and MUST retain
the spec, tests, and evidence needed for review or recovery. The implementer MUST NOT reset
or delete pre-existing user changes. The completion summary MUST identify any remaining
workspace items that need to stay and explain why.

## Planning and execution

The plan MUST connect the spec's acceptance criteria to the checks that will verify them.
For automated work, the plan MUST identify approval points, branching conditions, and retry
limits before dispatch. Any retry MUST stay within those limits and follow the recovery
rules in Principle IV.

## Review and delivery

Reviewers MUST verify the candidate against the agreed acceptance criteria and check that
the recorded results apply to the candidate commit. A change to the candidate commit
requires evidence tied to the new commit before delivery can advance. Reviewers MUST check
for the regression coverage required by Principle V when shared code in its scope changes.

## Governance

This constitution governs LoopDeck engineering work. Plans and pull request reviews MUST
check compliance with the applicable principles. Reviewers MUST record violations and
verify their resolution before advancing the work.

Amendments MUST document the proposed change, its rationale, and any migration needed for
affected workflows. A project maintainer MUST approve the amendment before it takes effect.
Record the new version and amendment date, and retain the original ratification date.

Use semantic versioning. Increment MAJOR for incompatible changes, including principle
removals or redefinitions. Increment MINOR for new principles or sections or materially
expanded guidance. Increment PATCH for clarifications and other non-semantic edits.

**Version**: 1.0.0 | **Ratified**: 2026-11-29 | **Last Amended**: 2026-11-29
