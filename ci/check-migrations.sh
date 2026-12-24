#!/usr/bin/env bash
# Proves the sqlx baseline is equivalent to the Flyway history it replaced, and
# that later migrations give the same schema on prod's database and a new one.
#
#   1. Replay ci/flyway-history/V*.sql on a scratch database (= prod's old schema).
#   2. Apply the baseline to it: it must be a no-op there.
#   3. Apply the baseline to an empty database: the result must match (1).
#   4. Run `zhenpai migrate` on (1) and on an empty database: the results must match.
#
# Usage: ci/check-migrations.sh <server url without db, e.g. postgres://u:p@localhost:5432> <zhenpai binary>
set -euo pipefail

server="${1:?server url}"
bin="${2:?path to zhenpai binary}"
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

psql_admin() { psql "$server/postgres" -v ON_ERROR_STOP=1 -qtA "$@"; }
dump() {
  pg_dump "$server/$1" --schema-only --schema=public --no-owner --no-privileges \
    --exclude-table=public._sqlx_migrations --exclude-table=public.flyway_schema_history \
    | grep -vE '^(--|SET |SELECT pg_catalog|\\restrict|\\unrestrict|$)'
}

for db in mig_replay mig_baseline mig_fresh; do
  psql_admin -c "DROP DATABASE IF EXISTS $db" -c "CREATE DATABASE $db"
done

echo "replaying Flyway history"
for f in $(ls "$here"/flyway-history/V*.sql | sort -V); do
  psql "$server/mig_replay" -v ON_ERROR_STOP=1 -q < "$f"
done
dump mig_replay > "$work/replay.sql"

baseline="$here/../migrations/0001_baseline.sql"

echo "baseline on an existing schema (must be a no-op)"
psql "$server/mig_replay" -v ON_ERROR_STOP=1 -q < "$baseline"
dump mig_replay > "$work/replay_baseline.sql"
diff -u "$work/replay.sql" "$work/replay_baseline.sql"

echo "baseline on an empty database (must match the Flyway schema)"
psql "$server/mig_baseline" -v ON_ERROR_STOP=1 -q < "$baseline"
dump mig_baseline > "$work/baseline.sql"
diff -u "$work/replay.sql" "$work/baseline.sql"

echo "all migrations on the existing schema and on an empty database (must match)"
DATABASE_URL="$server/mig_replay" "$bin" migrate
DATABASE_URL="$server/mig_fresh" "$bin" migrate
dump mig_replay > "$work/replay_migrated.sql"
dump mig_fresh > "$work/fresh_migrated.sql"
diff -u "$work/replay_migrated.sql" "$work/fresh_migrated.sql"

for db in mig_replay mig_baseline mig_fresh; do psql_admin -c "DROP DATABASE $db"; done
echo "migrations OK: baseline matches the Flyway history, and both paths end at the same schema"
