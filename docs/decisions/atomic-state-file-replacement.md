# ADR — Replace state files with a synced sibling

**Status** Accepted

## Context

State files must survive interrupted writes. Opening the destination for a
truncate-and-write can leave the file partial or empty after a write failure.

## Decision

Write to a sibling file in the destination directory, flush and sync it, close
the handle, then rename it into place. Keeping both files in one directory
keeps the rename on the same filesystem. Closing the handle before rename also
supports Windows file replacement. Return sync failures to the caller. Leave
permission policy with the caller and preserve the original write error if temp
cleanup also fails.

The helper currently uses a PID-based sibling name. Concurrent writes in one
process need distinct temporary paths. [Issue #122](https://github.com/suprie/loopdeck/issues/122)
tracks that correction.
