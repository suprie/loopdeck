---
artifact: non-code-artifacts-doc-pipeline
author_role: planner
phase: non-code-artifacts/doc-pipeline
type: plan
created: 2026-12-03
summary: Run document and content phases in project artifact folders and require reviewer approval before downstream phases start.
---

## Summary

A queued document or content phase writes a Markdown draft in its project artifact folder. A separate phase reviews the draft and records its decision.

## Requirements

- R1: Set `phase_kind` to `doc` or `content` for the author and `review-gate` for the reviewer.
- R2: Set the review gate's `review_phase_id` to the author's execution ID.
- R3: Write the draft to `artifact.md` in the author's directory under `.loopdeck/artifacts/<run-id>/`. Use the exact path in the phase prompt.
- R4: The reviewer reads the author's draft and ends its response with `**Review:** approve`, `**Review:** revise`, or `**Review:** reject`, then `**Rationale:** <reason>`.
- R5: Downstream phases wait for review approval. They read the executor's `approved.md` copy from the review gate's artifact directory.
- R6: The morning reports show the draft path, approved copy path, and review decision.

## Constraints

- C1: Document, content, and review phases use the run's phase budgets. They require neither a Git worktree nor draft PR consent.
- C2: Plans that omit `phase_kind` use the existing code-branch pipeline.

## Non-Goals

- The artifact type model and the BA-to-marketing approval demo each have their own PRD loop.
- Publishing integrations, binary assets, and multimodal outputs are outside this phase.
