#!/usr/bin/env bash
# Selasar memory auto-write helper (Approach B — shell fallback).
#
# Gated by .loopdeck/ directory (only active in Selasar-tracked projects)
# and .claude/.session-dirty (only fires when file changes occurred).
#
# This is a mechanical fallback — the primary mechanism is
# Approach A (prompt-based via loopdeck-stop-hook.py), which gives richer output.

set -euo pipefail

# Codex parses every Stop-command's stdout as one JSON hook response. Keep the
# memory fallback silent apart from this response, including its no-op paths.
emit_stop_response() {
  printf '%s\n' '{"hookSpecificOutput":{"hookEventName":"Stop"}}'
}
trap emit_stop_response EXIT

# Gate: only fire in Selasar-tracked projects
LOOPDECK_DIR=".loopdeck"
if [ ! -d "$LOOPDECK_DIR" ]; then
  exit 0
fi

DIRTY_FILE=".claude/.session-dirty"
if [ ! -f "$DIRTY_FILE" ]; then
  exit 0
fi
rm -f "$DIRTY_FILE"

DECISIONS_FILE="$LOOPDECK_DIR/decisions.md"

# Initialize decisions.md if absent
if [ ! -f "$DECISIONS_FILE" ]; then
  printf "# Decisions\n\n" > "$DECISIONS_FILE"
fi
