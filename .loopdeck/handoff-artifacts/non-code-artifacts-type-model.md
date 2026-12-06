---
artifact: non-code-artifacts-type-model
author_role: planner
phase: non-code-artifacts/type-model
type: plan
created: 2026-11-29
summary: Defines the phase output types and the Markdown each type requires.
---
## Summary

Use the phase's `output_type` to select a delivery contract. Keep the handoff's `type` to describe its purpose.

## Requirements

- R1: A phase uses `code-branch`, `doc`, or `content`. A missing `output_type` defaults to `code-branch`.
- R2: Supply queue-time output types in `outputTypes`, keyed by execution ID. Omitted phases use `code-branch`.
- R3: A `code-branch` phase uses the existing branch delivery flow. Its optional handoff follows the common Markdown contract.
- R4: A `doc` phase needs an explicit handoff topic. Its artifact must set `output_type: doc` and include its text under `## Document`.
- R5: A `content` phase needs an explicit handoff topic. Its artifact must set `output_type: content` and include its text under `## Draft`.
- R6: Validate the artifact output type against the plan before copying the handoff into the project store.
- R7: Keep `type` independent of `output_type`. A legacy artifact with `type: content` and no `output_type` retains both its purpose and the `code-branch` default.

## Constraints

- C1: Apply the common metadata, section, and size rules to each handoff. Preserve existing topics.
- C2: Preserve the output type in the artifact and ledger for downstream use.

## Non-Goals

Phase 2 owns execution without worktrees and review gates for document and content phases. Publishing integrations and binary assets are outside this contract.
