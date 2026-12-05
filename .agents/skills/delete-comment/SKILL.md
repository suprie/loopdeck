---
name: delete-comment
description: Audit LoopDeck source comments, remove tautologies and stale notes, file issues for implementation excuses, move decisions to ADRs, and verify the comment ratchet. Use for /delete-comment, comment cleanup, or estimating comment-only lines.
---

# Delete comments

Use the requested path or subsystem. With no argument, inventory all files covered by [the comment lint](../../../scripts/comment-lint.py). Install the dependencies from `scripts/comment-lint-requirements.txt` in a Python environment and run `python scripts/comment-lint.py --inventory`. Filter the JSON by path. Review excluded tracked files separately if the request covers them.

Read each comment alongside the code and check linked decisions, tests, or callers when the classification depends on them. Treat contiguous lines that explain one idea as a unit.

| Category | Action |
| --- | --- |
| Tautology | Delete narration, labels, and descriptions that the code already shows. |
| Stale | Confirm that the referenced behavior has changed, then delete the obsolete text. |
| Excuse | Identify the implementation problem and its impact. Search for an existing issue, then file one when authorized for the pass. Record its link before deleting the explanation. |
| Decision Record | Preserve the rationale, constraints, and consequences in the relevant ADR under `docs/decisions/` or the owning epic. Confirm the ADR covers the detail before deleting it. |

Preserve behavior-bearing syntax such as shebangs, linter and compiler directives, generator input, and license notices. Preserve quoted examples and fixture contents. Defer ambiguous comments when you cannot establish the context. For a mixed comment, preserve the valid rationale before removing stale or redundant text. Keep implementation fixes in the linked issues.

Run `python scripts/comment-lint.py` and the affected checks. Use `--base <target-revision>` when reviewing a branch with a different target. Report categories and links, any paths or comments still awaiting judgment, and the count of unique `(path, line)` pairs from `comment_only_lines` in the pre-edit inventory. Inline comments do not reduce the physical line count.
