#!/bin/bash
# Restores the newest backup into a throwaway Postgres in this container and
# compares it with the live database (read-only). Writes to neither the bucket
# nor the database. Prints no row contents.
set -euo pipefail
: "${LIVE_URL:?}" "${S3_ENDPOINT:?}" "${S3_BUCKET:?}"
export AWS_DEFAULT_REGION="$S3_REGION"
command -v aws >/dev/null || apk add --no-cache -q aws-cli
s3() { aws --endpoint-url "$S3_ENDPOINT" s3 "$@"; }
s3 ls "s3://$S3_BUCKET/"
key="$(s3 ls "s3://$S3_BUCKET/" | awk '{print $4}' | grep '^zhenpai-.*\.dump$' | sort | tail -1)"
s3 cp --only-show-errors "s3://$S3_BUCKET/$key" /tmp/backup.dump
chmod 644 /tmp/backup.dump
pg_restore --list /tmp/backup.dump | grep -E 'Dumped (from|by)'

mkdir -p /tmp/pg && chown postgres /tmp/pg
gosu postgres initdb -D /tmp/pg -U postgres --auth=trust >/dev/null
gosu postgres pg_ctl -D /tmp/pg -w -o "-c listen_addresses='' -k /tmp" start >/dev/null
# The restore command from the README.
RESTORED="postgresql:///postgres?host=/tmp&user=postgres"
pg_restore --schema=public --no-owner --no-privileges -d "$RESTORED" /tmp/backup.dump
echo "restored $key without errors"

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
fp() { PGOPTIONS='-c default_transaction_read_only=on -c timezone=UTC' psql "$1" -XAtq -v ON_ERROR_STOP=1 -f /tmp/fp.sql | LC_ALL=C sort; }
for _ in $(seq 60); do pg_isready -q -d "$LIVE_URL" && break; sleep 2; done
fp "$RESTORED" > /tmp/restored
fp "$LIVE_URL" > /tmp/live
grep -E '^(table|sequence) ' /tmp/restored | sed -E 's/^(table [^ ]+ [0-9]+ .{8}).*/\1/'
if diff /tmp/live /tmp/restored; then echo "BACKUP OK: $key matches the live database"; else echo "BACKUP DIFFERS from the live database" >&2; exit 1; fi
