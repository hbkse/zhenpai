#!/bin/bash
# Copies the public schema from SRC_URL (read-only) to DST_URL, then compares
# every table, sequence, column, constraint and index. Prints no row contents.
set -euo pipefail
: "${SRC_URL:?}" "${DST_URL:?}"
# A new deployment's private network can take a few seconds to come up.
for url in "$SRC_URL" "$DST_URL"; do
  for _ in $(seq 60); do pg_isready -q -d "$url" && break; sleep 2; done
  pg_isready -q -d "$url" || { echo "database not reachable" >&2; exit 1; }
done
ro() { PGOPTIONS='-c default_transaction_read_only=on -c timezone=UTC' psql "$SRC_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
rw() { PGOPTIONS='-c timezone=UTC' psql "$DST_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
sid='select system_identifier from pg_control_system()'
[ "$(ro -c "$sid")" != "$(rw -c "$sid")" ] || { echo "SRC and DST are the same server" >&2; exit 1; }
case "$(rw -c 'show server_version_num')" in 18*) ;; *) echo "DST is not Postgres 18" >&2; exit 1;; esac
# The copy replaces DST's contents, so refuse once anything else (the bot) uses it.
[ "$(rw -c "select count(*) from pg_stat_activity where datname = current_database() and backend_type = 'client backend' and pid <> pg_backend_pid()")" = 0 ] \
  || { echo "DST is in use, refusing to overwrite it" >&2; exit 1; }

cat > /tmp/fp.sql <<'S'
select format('select %L || count(*) || '' '' || coalesce(md5(string_agg(t::text, chr(10) order by t::text collate "C")), ''-'') from %s t',
              'table ' || c.relname || ' ', c.oid::regclass)
from pg_class c where c.relnamespace = 'public'::regnamespace and c.relkind = 'r'
  and not exists (select 1 from pg_depend d where d.objid = c.oid and d.deptype = 'e')
order by c.relname \gexec
select format('select %L || last_value || '' '' || is_called from %s', 'sequence ' || c.relname || ' ', c.oid::regclass)
from pg_class c where c.relnamespace = 'public'::regnamespace and c.relkind = 'S'
  and not exists (select 1 from pg_depend d where d.objid = c.oid and d.deptype = 'e')
order by c.relname \gexec
select format('column %s.%s %s %s %s %s', c.relname, a.attname, format_type(a.atttypid, a.atttypmod), a.attnotnull, a.attidentity, pg_get_expr(ad.adbin, ad.adrelid))
from pg_class c join pg_attribute a on a.attrelid = c.oid and a.attnum > 0 and not a.attisdropped
left join pg_attrdef ad on ad.adrelid = c.oid and ad.adnum = a.attnum
where c.relnamespace = 'public'::regnamespace and c.relkind = 'r'
  and not exists (select 1 from pg_depend d where d.objid = c.oid and d.deptype = 'e') order by 1;
-- Postgres 18+ also lists NOT NULL as constraints; the columns above cover those.
select format('constraint %s %s %s', conrelid::regclass, conname, pg_get_constraintdef(oid))
from pg_constraint where connamespace = 'public'::regnamespace and contype <> 'n' and conrelid <> 0
  and not exists (select 1 from pg_depend d where d.objid = conrelid and d.deptype = 'e') order by 1;
select 'index ' || indexdef from pg_indexes where schemaname = 'public'
  and not exists (select 1 from pg_depend d where d.objid = format('public.%I', tablename)::regclass and d.deptype = 'e') order by 1;
S

ro -f /tmp/fp.sql | LC_ALL=C sort > /tmp/src.before
pg_dump --schema=public --no-owner --no-privileges -Fc -f /tmp/copy.dump "$SRC_URL"
rw -c 'drop schema public cascade' 2>/dev/null
pg_restore --exit-on-error --single-transaction --no-owner --no-privileges -d "$DST_URL" /tmp/copy.dump
rw -c 'analyze'
ro -f /tmp/fp.sql | LC_ALL=C sort > /tmp/src.after
rw -f /tmp/fp.sql | LC_ALL=C sort > /tmp/dst
grep -E '^(table|sequence) ' /tmp/dst | sed -E 's/^(table [^ ]+ [0-9]+ .{8}).*/\1/'
echo "checked: $(grep -c '^table ' /tmp/dst) tables, $(grep -c '^sequence ' /tmp/dst) sequences, $(grep -c '^column ' /tmp/dst) columns, $(grep -c '^constraint ' /tmp/dst) constraints, $(grep -c '^index ' /tmp/dst) indexes"
cmp -s /tmp/src.before /tmp/src.after || echo "NOTE: the source changed during the copy"
if diff /tmp/src.after /tmp/dst; then echo "COPY OK: source and target are identical"; else echo "COPY MISMATCH" >&2; exit 1; fi
