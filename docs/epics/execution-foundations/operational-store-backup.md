# Back up and restore the operational store

Create a timestamped backup outside the repository before legacy import. Keep the SQLite snapshot and legacy files in that directory. They serve different recovery steps.

Quit LoopDeck and stop all CLI processes that write to the database or the checkout. The database holds operational state for all registered projects. Restore it only when you intend to return all projects to the backup point.

## Locate the database and prepare the backup directory

Set `db` to the absolute path of `operational.sqlite3` for the current user.

| System | Database path |
|---|---|
| macOS | `~/Library/Application Support/com.loopdeck.LoopDeck/operational.sqlite3` |
| Linux | `$XDG_DATA_HOME/loopdeck/operational.sqlite3`, with `~/.local/share` as the default data directory |
| Windows | `%LOCALAPPDATA%\loopdeck\LoopDeck\data\operational.sqlite3` |

Run the commands in a POSIX shell with the `sqlite3` CLI. Use Git Bash on Windows and give `db` in that shell's path syntax. Set `repo` to the absolute path of the canonical checkout. Set `backup_parent` to an existing private directory outside the checkout, such as a directory in the current user's app data directory.

```sh
set -eu
umask 077
repo=$(cd "$repo" && pwd -P)
backup_parent=$(cd "$backup_parent" && pwd -P)
case "$backup_parent/" in
  "$repo/"*) printf '%s\n' 'Choose a backup directory outside the repository.' >&2; exit 1 ;;
esac
backup=$(mktemp -d "$backup_parent/pre-import-$(date -u +%Y%m%dT%H%M%SZ)-XXXXXX")
printf 'Backup directory: %s\n' "$backup"
```

## Snapshot and check SQLite

Use SQLite's backup operation to capture committed data, including data still in the write-ahead log (WAL). If the database has never existed, record that fact and continue to the legacy snapshot.

```sh
check_snapshot() {
  file=$1
  check=$(sqlite3 -batch -bail -readonly "$file" 'PRAGMA integrity_check;') || return 1
  if [ "$check" != ok ]; then
    printf 'SQLite integrity check failed: %s\n' "$check" >&2
    return 1
  fi
  violations=$(sqlite3 -batch -bail -readonly "$file" 'PRAGMA foreign_key_check;') || return 1
  if [ -n "$violations" ]; then
    printf 'SQLite foreign key check failed:\n%s\n' "$violations" >&2
    return 1
  fi
  version=$(sqlite3 -batch -bail -readonly "$file" 'SELECT version FROM schema_meta WHERE id = 1;') || return 1
  case "$version" in
    1|2) printf 'Operational schema version: %s\n' "$version" ;;
    *) printf 'Unexpected operational schema version: %s\n' "$version" >&2; return 1 ;;
  esac
}

if [ -e "$db" ] || [ -L "$db" ]; then
  test -f "$db"
  (
    cd "$backup"
    sqlite3 -batch -bail -readonly "$db" '.backup operational.sqlite3'
    mode=$(sqlite3 -batch -bail operational.sqlite3 'PRAGMA journal_mode=DELETE;')
    test "$mode" = delete
    check_snapshot operational.sqlite3
  )
else
  for suffix in -wal -shm -journal; do
    if [ -e "$db$suffix" ] || [ -L "$db$suffix" ]; then
      printf 'Found a SQLite sidecar without its database: %s\n' "$db$suffix" >&2
      exit 1
    fi
  done
  printf '%s\n' 'No operational database existed before import.' > "$backup/database-absent.txt"
fi
```

Record the schema version and a known run ID or execution revision. Use the same query on the backup and the restored database. For an execution document, find the checkout's `project_key` and its YAML `revision`:

```sh
sqlite3 -batch -bail -readonly "$db" \
  "SELECT project_key, payload FROM operational_documents WHERE kind = 'execution';"
```

For a normalized run in version 2, replace `run-EXAMPLE` with the recorded run ID:

```sh
sqlite3 -batch -bail -readonly "$db" \
  "SELECT id, revision FROM runs WHERE id = 'run-EXAMPLE';"
```

## Copy and verify legacy inputs

Copy from the canonical checkout. Include `project.yaml` as identity evidence, the last-known-good execution snapshot, and the mutable operational inputs. Skip missing optional entries. The allowlist excludes managed worktrees and authored specifications.

```sh
legacy="$backup/legacy"
source="$repo/.loopdeck"
mkdir "$legacy"
test -f "$source/project.yaml"
for item in project.yaml execution.yaml execution.yaml.bak run-plan.yaml \
            handoff.yaml delivery-retry.yaml sessions agent-runs; do
  if [ -e "$source/$item" ] || [ -L "$source/$item" ]; then
    special=$(find "$source/$item" ! -type f ! -type d -print)
    if [ -n "$special" ]; then
      printf 'Resolve links and special files before backup:\n%s\n' "$special" >&2
      exit 1
    fi
    cp -PR "$source/$item" "$legacy/"
  fi
done
(
  cd "$legacy"
  if command -v sha256sum >/dev/null 2>&1; then
    set -- sha256sum
  else
    set -- shasum -a 256
  fi
  find . -type f ! -path './manifest.sha256' -exec "$@" {} + > manifest.sha256
  "$@" -c manifest.sha256
  cd "$source"
  "$@" -c "$legacy/manifest.sha256"
)
```

Keep the backup unchanged after import starts. Verify `manifest.sha256` from the `legacy` directory before any rollback. Keep the source files in place during import.

## Restore the SQLite snapshot

1. Keep LoopDeck and its CLI writers stopped. Set `backup` to the verified backup directory and define `check_snapshot` from the SQLite section.
2. Run the commands below. They stage the snapshot in the data directory and save the current database and its sidecars in a private recovery directory.

```sh
set -eu
umask 077
check_snapshot "$backup/operational.sqlite3"
data_dir=$(dirname "$db")
mkdir -p "$data_dir"
stage=$(mktemp -d "$data_dir/restore-XXXXXX")
cp "$backup/operational.sqlite3" "$stage/operational.sqlite3"
check_snapshot "$stage/operational.sqlite3"
mkdir "$stage/previous"
printf 'Previous database set: %s\n' "$stage/previous"
if [ -f "$db" ]; then
  cp -p "$db" "$stage/previous/operational.sqlite3"
fi
for suffix in -wal -shm -journal; do
  if [ -f "$db$suffix" ]; then
    mv "$db$suffix" "$stage/previous/operational.sqlite3$suffix"
  fi
done
mv -f "$stage/operational.sqlite3" "$db"
check_snapshot "$db"
```

3. Check the known run ID or execution revision in the restored database. Use an app version that supports the restored schema. Start the app and confirm it reads that state.
4. Keep `previous` until validation finishes. If installation stops after any sidecar move, keep LoopDeck stopped. Complete the swap or return the previous file set, including its own sidecars, before opening the database again.

## Roll back a legacy import or pilot

1. Stop LoopDeck and disable the pilot read path if it was enabled. Retain the SQLite database for diagnosis.
2. Verify the legacy manifest. If an intentional pilot write changed an existing compatibility file, put back that file from `legacy`. Move aside any pilot-created compatibility file that was absent at backup time.
3. Reopen with the previous read path and check the recorded run or revision. Keep `project.yaml`, specifications, and authored decisions in place throughout rollback.

If the backup contains `database-absent.txt`, there is no SQLite snapshot to restore. Keep the database created during import for diagnosis and reopen with the file-only read path.
