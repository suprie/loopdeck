# Reading worktree activity

Use NUL-delimited worktree records so paths can contain newlines. Older Git versions reject `-z` with exit code 129, so retry with line delimiters only in that case. For an unborn branch, ask Git to hash the empty tree using the repository’s object format.

In NUL-delimited numstat output a rename has separate old and new paths. Consume both to keep the next record aligned. Count binary files in the file total and omit their unavailable line counts.
