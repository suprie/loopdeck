# ADR — Ratchet source comments against the target revision

**Status** Accepted

## Context

LoopDeck has existing source comments that need review before deletion.
A count-only lint can hide a newly added comment behind an unrelated removal.

## Decision

Compare each file's comment text and occurrences against the target Git
revision. Reject additions, edits, and extra copies of existing comments.
Unchanged comments can move within their file without triggering the check.
Moving a comment to a new path is an addition there. Once a removal reaches the
target branch, future changes cannot reintroduce it. There is no editable
allowlist. CI uses the pull request target commit or the previous commit on
`main`.

The lint covers the application, first-party tests and scripts, website
source, hook templates, and supported build configuration and workflows.
The machine-generated bindings and test fixtures are outside the lint scope.
A leading interpreter directive is allowed in executable scripting
languages. Existing compiler and tooling directives are part of the
baseline. Decisions belong in ADRs.

Run the lint using a Python environment that has
`scripts/comment-lint-requirements.txt` installed.

```sh
python scripts/comment-lint.py
python scripts/comment-lint.py --base <target-revision>
python scripts/comment-lint.py --inventory
```

Locally the default base is the merge base with `origin/main`, or `HEAD`
when the local checkout has no such merge base. The JSON inventory lists
comment text, source ranges, and physical lines containing only comments.
Comments inside strings, including fixture payloads and embedded workflow
shell bodies, belong to the enclosing language's data.
