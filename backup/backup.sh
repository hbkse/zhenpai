#!/bin/sh
# Dump Postgres -> upload to S3-compatible bucket -> prune old dumps.
# Required env: DATABASE_URL, S3_ENDPOINT, S3_BUCKET, S3_REGION,
#               AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY
# Optional env: RETENTION_DAYS (default 30), MIN_KEEP (default 7)
#
# Nothing here involves AWS. Railway buckets speak the S3 protocol, and aws-cli
# is just the standard S3 client; it reads credentials from AWS_ACCESS_KEY_ID /
# AWS_SECRET_ACCESS_KEY. On Railway these reference the zhenpai-backups bucket's
# own credentials, and every call is pinned to the bucket via --endpoint-url.
set -eu

: "${DATABASE_URL:?}" "${S3_ENDPOINT:?}" "${S3_BUCKET:?}" "${S3_REGION:?}"
: "${AWS_ACCESS_KEY_ID:?}" "${AWS_SECRET_ACCESS_KEY:?}"
RETENTION_DAYS="${RETENTION_DAYS:-30}"
MIN_KEEP="${MIN_KEEP:-7}"
export AWS_DEFAULT_REGION="$S3_REGION"

s3() { aws --endpoint-url "$S3_ENDPOINT" s3 "$@"; }

ts="$(date -u +%Y%m%dT%H%M%SZ)"
key="zhenpai-${ts}.dump"
file="/tmp/${key}"

# Railway's private network can take a few seconds to come up in a new container.
for _ in $(seq 30); do
  pg_isready -q -d "$DATABASE_URL" && break
  sleep 2
done

echo "dumping database -> ${key}"
pg_dump --format=custom --compress=9 --dbname="$DATABASE_URL" --file="$file"

# Sanity check: the archive must be readable and contain table data.
entries="$(pg_restore --list "$file" | grep -c 'TABLE DATA' || true)"
if [ "$entries" -eq 0 ]; then
  echo "dump contains no table data, refusing to upload" >&2
  exit 1
fi
echo "dump ok: $(du -h "$file" | cut -f1), ${entries} tables with data"

s3 cp --only-show-errors "$file" "s3://${S3_BUCKET}/${key}"
rm -f "$file"
echo "uploaded s3://${S3_BUCKET}/${key}"

# Prune dumps older than RETENTION_DAYS, but always keep the newest MIN_KEEP.
# Dates come from the object key, so clock skew in LastModified doesn't matter.
cutoff="$(date -u -d "@$(( $(date +%s) - RETENTION_DAYS * 86400 ))" +%Y%m%d)"
keys="$(s3 ls "s3://${S3_BUCKET}/" | awk '{print $4}' | grep '^zhenpai-.*\.dump$' | sort)"
total="$(printf '%s\n' "$keys" | grep -c . || true)"
prunable=$(( total - MIN_KEEP ))
for k in $keys; do
  [ "$prunable" -gt 0 ] || break
  d="${k#zhenpai-}"; d="${d%%T*}"
  if [ "$d" -lt "$cutoff" ]; then
    s3 rm --only-show-errors "s3://${S3_BUCKET}/${k}"
    echo "pruned ${k}"
    prunable=$(( prunable - 1 ))
  fi
done

echo "backup complete"
