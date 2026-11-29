# Nightly pg_dump of the zhenpai Postgres into a Railway storage bucket.
# Runs as a Railway cron service (root directory: backup/). Exits when done.
FROM postgres:15-alpine

RUN apk add --no-cache aws-cli

COPY backup.sh /usr/local/bin/backup.sh
RUN chmod +x /usr/local/bin/backup.sh

CMD ["/usr/local/bin/backup.sh"]
