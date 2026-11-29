# zhenpai

Community discord bot for people who #pretend-to-learn-to-code.

Currently hosting and deploying to [Railway](https://railway.app/)

## Running locally

Local dev uses the `zhenpai-test` bot and a local Postgres in Docker. It never touches prod.

1. Create `.env` from `.env.example`. Use the zhenpai-test bot token from the [Discord Developer Portal](https://discord.com/developers/applications), and point the `PG*` / `DATABASE_URL` values at `localhost:5432` (user, password and database `zhenpai`).
2. Start Postgres and apply migrations: `docker compose up -d postgres-db && docker compose run --rm flyway`
3. Create a venv (Python 3.10+; prod currently uses 3.8 but deps have moved on): `uv venv -p 3.12 myenv`
4. Install packages: `VIRTUAL_ENV=myenv uv pip install -r requirements.txt`
5. Run: `myenv/bin/python start.py`

Reset the local database: `docker compose down -v`.

## Backups

Railway's Hobby plan has no built-in database backups, so the `pg-backup` Railway service (source in `backup/`) runs
`pg_dump` every day at 10:00 UTC and uploads a compressed dump to the `zhenpai-backups` Railway bucket. Dumps older
than 30 days are pruned, but the newest 7 are always kept. A failed dump exits non-zero and prunes nothing.

To trigger a backup now, use the Railway dashboard: `pg-backup` service → Deployments → Redeploy.

### Restore from backup

1. Get the bucket credentials from the Railway dashboard (`zhenpai-backups` → Credentials) and download a dump:
   `aws --endpoint-url "$ENDPOINT" s3 cp s3://<bucket>/zhenpai-<timestamp>.dump .`
2. Check it locally first: `docker compose up -d postgres-db`, then
   `pg_restore --no-owner --no-privileges -d postgresql://zhenpai:zhenpai@localhost:5432/<scratch db> zhenpai-<timestamp>.dump`
3. Restoring into prod replaces live data, so take a fresh dump first. Then run
   `pg_restore --clean --if-exists --no-owner --no-privileges -d "<prod DATABASE_URL>" zhenpai-<timestamp>.dump`.
   This is a manual step for a human; it is not automated anywhere.
