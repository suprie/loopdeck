#!/usr/bin/env bash

set -uo pipefail


PASS=0
FAILED=0

ok()   { printf '  \033[32m✓\033[0m %s\n' "$1"; PASS=$((PASS + 1)); }
fail() { printf '  \033[31m✗\033[0m %s\n' "$1" >&2; FAILED=$((FAILED + 1)); }

die() { printf '\n\033[31mFATAL\033[0m: %s\n' "$1" >&2; exit 1; }

assert_eq() {
  if [ "$1" = "$2" ]; then ok "$3"; else fail "$3"; fail "    expected [$2]"; fail "    got      [$1]"; exit 1; fi
}

assert_neq() {
  if [ "$1" != "$2" ]; then ok "$3"; else fail "$3"; fail "    expected [$1] != [$2]"; exit 1; fi
}

uname_s() { uname -s 2>/dev/null || echo unknown; }

mode_of() {
  if [ "$(uname_s)" = "Darwin" ]; then stat -f '%Lp' "$1" 2>/dev/null
  else stat -c '%a' "$1" 2>/dev/null; fi
}

strip_quarantine() {
  if [ "$(uname_s)" = "Darwin" ]; then
    xattr -dr com.apple.quarantine "$1" 2>/dev/null || true
  fi
}

digest() {
  local p
  {
    for p in "$@"; do
      if [ -d "$p" ]; then
        ( cd "$p" && find . -type f 2>/dev/null | sort | while IFS= read -r f; do
            printf '%s\t' "$f"; shasum "$f" | awk '{print $1}'
          done )
      elif [ -f "$p" ]; then
        printf '%s\t' "$(basename "$p")"; shasum "$p" | awk '{print $1}'
      fi
    done
  } | shasum | awk '{print $1}'
}


WORK="$(mktemp -d -t loopdeck-smoke)" || die "could not create temp dir"
cleanup() { rm -rf "$WORK"; }
trap cleanup EXIT

APPS="$WORK/Apps"
CFGDIR="$WORK/config/com.loopdeck.LoopDeck"
REPO="$WORK/repo"
BUILDS="$WORK/builds"
mkdir -p "$APPS" "$CFGDIR" "$REPO/.loopdeck/sessions" "$BUILDS"

GOOD_REGISTRY="version: 1
projects:
  - path: $REPO
    name: smoke-repo
    added_at: 2026-07-23T00:00:00Z
settings:
  base_url: https://api.example.com
  model: claude-sonnet-5
  effort: high
"
printf '%s\n' "$GOOD_REGISTRY" > "$CFGDIR/config.yaml"
printf '%s\n' "$GOOD_REGISTRY" > "$CFGDIR/config.yaml.bak"

printf 'sk-smoke-secret-token\n' > "$CFGDIR/agent_token"
chmod 600 "$CFGDIR/agent_token"

printf 'name: smoke-repo\ndescription: hermetic smoke repo\n' > "$REPO/.loopdeck/project.yaml"
printf '# Decisions\n\n## 2026-07-23 — smoke\n- Status: accepted\n' > "$REPO/.loopdeck/decisions.md"
printf '# Loops\n\n## Current\n- Status: in_progress\n' > "$REPO/.loopdeck/loops.md"
printf '{"type":"user","text":"hi"}\n' > "$REPO/.loopdeck/sessions/active.jsonl"

INVARIANT_PATHS=(
  "$CFGDIR/agent_token"
  "$CFGDIR/config.yaml.bak"
  "$REPO/.loopdeck"
)
REGISTRY_PRIMARY="$CFGDIR/config.yaml"


APP_REAL=""
DMG_REAL=""

make_skeleton() {
  local app="$1" label="$2"
  rm -rf "$app"
  mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
  cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key>
  <string>Selasar</string>
  <key>CFBundleIdentifier</key>
  <string>com.selasar.app</string>
  <key>CFBundleShortVersionString</key>
  <string>${label}</string>
  <key>CFBundleVersion</key>
  <string>${label}</string>
</dict>
</plist>
EOF
  printf '#!/bin/sh\n# Selasar stub binary (smoke skeleton) %s\nexit 0\n' "$label" \
    > "$app/Contents/MacOS/Selasar"
  chmod +x "$app/Contents/MacOS/Selasar"
}

assert_bundle_structure() {
  local app="$1"
  [ -f "$app/Contents/Info.plist" ] || die "missing $app/Contents/Info.plist"
  [ -f "$app/Contents/MacOS/Selasar" ] || die "missing $app/Contents/MacOS/Selasar (main binary)"
  [ -x "$app/Contents/MacOS/Selasar" ] || die "Selasar binary not executable"
  ok "bundle structure valid: $app"
}

install_app() {
  local src="$1"
  [ -d "$src" ] || die "source app not found: $src"
  cp -R "$src" "$APPS/Selasar.app"
  strip_quarantine "$APPS/Selasar.app"
}

replace_app() {
  local src="$1"
  [ -d "$src" ] || die "source app not found: $src"
  rm -rf "$APPS/Selasar.app"
  cp -R "$src" "$APPS/Selasar.app"
  strip_quarantine "$APPS/Selasar.app"
}


usage() {
  sed -n '2,/^set -uo pipefail$/p' "$0" | sed 's/^# \{0,1\}//'
  exit "${1:-0}"
}

while [ $# -gt 0 ]; do
  case "$1" in
    --app) APP_REAL="$2"; shift 2;;
    --dmg) DMG_REAL="$2"; shift 2;;
    -h|--help) usage 0;;
    *) echo "unknown arg: $1" >&2; usage 1;;
  esac
done

if [ -n "$APP_REAL" ] && [ -n "$DMG_REAL" ]; then
  die "--app and --dmg are mutually exclusive"
fi

REAL_APP_SRC=""
if [ -n "$DMG_REAL" ]; then
  [ "$(uname_s)" = "Darwin" ] || die "--dmg requires macOS (hdiutil)"
  command -v hdiutil >/dev/null || die "hdiutil not found"
  [ -f "$DMG_REAL" ] || die "dmg not found: $DMG_REAL"
  REAL_APP_SRC="$BUILDS/Selasar.app"
  mnt="$WORK/mnt"
  mkdir -p "$mnt"
  printf 'mounting %s ...\n' "$DMG_REAL"
  hdiutil attach -nobrowse -mountpoint "$mnt" "$DMG_REAL" >/dev/null \
    || die "hdiutil attach failed for $DMG_REAL"
  [ -d "$mnt/Selasar.app" ] || { hdiutil detach "$mnt" -quiet; die "no Selasar.app in dmg"; }
  cp -R "$mnt/Selasar.app" "$REAL_APP_SRC"
  hdiutil detach "$mnt" -quiet || true
elif [ -n "$APP_REAL" ]; then
  [ -d "$APP_REAL" ] || die "app not found: $APP_REAL"
  REAL_APP_SRC="$BUILDS/Selasar.app"
  cp -R "$APP_REAL" "$REAL_APP_SRC"
fi

if [ -n "$REAL_APP_SRC" ]; then
  APP_PRIOR="$REAL_APP_SRC"
  APP_NEW="$REAL_APP_SRC"
  MODE="real-artifact"
else
  make_skeleton "$BUILDS/Selasar-v1.app" "0.1.0"
  make_skeleton "$BUILDS/Selasar-v2.app" "0.1.1"
  APP_PRIOR="$BUILDS/Selasar-v1.app"
  APP_NEW="$BUILDS/Selasar-v2.app"
  MODE="hermetic"
fi

printf '\n=== Selasar release smoke test [%s] ===\n' "$MODE"
printf 'workspace: %s\n\n' "$WORK"

BASE_INVARIANT="$(digest "${INVARIANT_PATHS[@]}")"
BASE_REGISTRY="$(digest "$REGISTRY_PRIMARY")"
BASE_TOKEN_MODE="$(mode_of "$CFGDIR/agent_token")"

assert_eq "$BASE_TOKEN_MODE" "600" "agent_token is owner-only (0600) at baseline"

if [ "$MODE" = "real-artifact" ]; then
  assert_bundle_structure "$REAL_APP_SRC"
fi

printf '\n[1/4] install\n'
install_app "$APP_PRIOR"
[ -d "$APPS/Selasar.app" ] || die "install did not place Selasar.app"
ok "Selasar.app present in Applications dir"
[ "$(digest "${INVARIANT_PATHS[@]}")" = "$BASE_INVARIANT" ] \
  || die "install mutated user data (invariant paths changed)"
[ "$(digest "$REGISTRY_PRIMARY")" = "$BASE_REGISTRY" ] \
  || die "install mutated the registry"
ok "install left config dir, registry, agent_token, and .loopdeck/ untouched"

printf '\n[2/4] upgrade\n'
replace_app "$APP_NEW"
[ -d "$APPS/Selasar.app" ] || die "upgrade removed Selasar.app"
ok "new Selasar.app in place after upgrade"
[ "$(digest "${INVARIANT_PATHS[@]}")" = "$BASE_INVARIANT" ] \
  || die "upgrade mutated user data"
[ "$(digest "$REGISTRY_PRIMARY")" = "$BASE_REGISTRY" ] \
  || die "upgrade mutated the registry"
ok "upgrade left config dir, registry, agent_token, and .loopdeck/ byte-for-byte unchanged"

if [ "$MODE" = "hermetic" ]; then
  NEW_VER="$(grep -A1 CFBundleShortVersionString "$APPS/Selasar.app/Contents/Info.plist" \
    | grep string | sed -E 's/.*<string>(.*)<\/string>.*/\1/')"
  assert_eq "$NEW_VER" "0.1.1" "upgrade installed the newer bundle (CFBundleShortVersionString)"
fi

printf '\n[3/4] reinstall\n'
replace_app "$APP_NEW"
[ "$(digest "${INVARIANT_PATHS[@]}")" = "$BASE_INVARIANT" ] \
  || die "reinstall mutated user data"
[ "$(digest "$REGISTRY_PRIMARY")" = "$BASE_REGISTRY" ] \
  || die "reinstall mutated the registry"
ok "reinstall (same build) is a safe no-op on user data"

printf '\n[4/4] rollback\n'

replace_app "$APP_PRIOR"
[ "$(digest "${INVARIANT_PATHS[@]}")" = "$BASE_INVARIANT" ] \
  || die "rollback (.app restore) mutated user data"
ok "restoring prior .app left agent_token, config.yaml.bak, and .loopdeck/ unchanged"

printf 'CORRUPTED-GARBAGE-FROM-A-BAD-ALPHA\n' > "$REGISTRY_PRIMARY"
assert_neq "$(digest "$REGISTRY_PRIMARY")" "$BASE_REGISTRY" \
  "registry primary is corrupted before recovery"
cp "$CFGDIR/config.yaml.bak" "$REGISTRY_PRIMARY"
assert_eq "$(digest "$REGISTRY_PRIMARY")" "$BASE_REGISTRY" \
  "cp config.yaml.bak config.yaml restored the last-known-good registry"
assert_eq "$(digest "${INVARIANT_PATHS[@]}")" "$BASE_INVARIANT" \
  ".loopdeck/, agent_token, and config.yaml.bak untouched by rollback + recovery"

printf '\n=== %s: %d assertion(s) passed ===\n' "$MODE" "$PASS"
printf 'workspace cleaned up: %s\n' "$WORK"

if [ "$MODE" = "hermetic" ]; then
  printf '\nNOTE: hermetic mode validated file-system invariants only.\n'
  printf 'Before tagging, also run against a real build:\n'
  printf '  scripts/smoke-test-release.sh --app src-tauri/target/release/bundle/macos/Selasar.app\n'
  printf 'and complete the manual GUI sign-off (docs/release-pipeline.md §6b).\n'
fi

printf '\n\033[32mSMOKE TEST PASSED\033[0m\n'
exit 0
