#!/usr/bin/env bash
# Proves the sqlx baseline is equivalent to the Flyway history it replaced.
#
#   1. Replay ci/flyway-history/V*.sql on a scratch database (= prod's schema).
#   2. Run `zhenpai migrate` on it: the baseline must be a no-op there.
#   3. Run `zhenpai migrate` on an empty database: the result must match (1).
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

for db in mig_replay mig_fresh; do
  psql_admin -c "DROP DATABASE IF EXISTS $db" -c "CREATE DATABASE $db"
done

echo "replaying Flyway history"
for f in $(ls "$here"/flyway-history/V*.sql | sort -V); do
  psql "$server/mig_replay" -v ON_ERROR_STOP=1 -q < "$f"
done
dump mig_replay > "$work/replay.sql"

echo "migrate on an existing schema (must be a no-op)"
DATABASE_URL="$server/mig_replay" "$bin" migrate
dump mig_replay > "$work/replay_migrated.sql"
diff -u "$work/replay.sql" "$work/replay_migrated.sql"

echo "migrate on an empty database (must match the Flyway schema)"
DATABASE_URL="$server/mig_fresh" "$bin" migrate
dump mig_fresh > "$work/fresh.sql"
diff -u "$work/replay.sql" "$work/fresh.sql"

for db in mig_replay mig_fresh; do psql_admin -c "DROP DATABASE $db"; done
echo "migrations OK: baseline matches the Flyway history"
