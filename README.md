# zhenpai

Community discord bot for people who #pretend-to-learn-to-code.

Written in Rust ([serenity](https://github.com/serenity-rs/serenity) + [poise](https://github.com/serenity-rs/poise),
[sqlx](https://github.com/launchbadge/sqlx) for Postgres) and hosted on [Railway](https://railway.app/).

## Running locally

Local dev uses the `zhenpai-test` bot and a local Postgres in Docker. It never touches prod.

1. `cp .env.example .env` and fill in the zhenpai-test token from the
   [Discord Developer Portal](https://discord.com/developers/applications), your `OWNER_ID`, and a `TESTING_GUILD_ID`
   (slash commands register there on startup).
2. Start Postgres: `docker compose up -d`
3. Create or update the schema: `cargo run -- migrate`
4. Run the bot: `cargo run`

Reset the local database: `docker compose down -v`.

## Tests and checks

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test                 # DB tests use #[sqlx::test]; needs the local Postgres running
```

CI (`.github/workflows/ci.yaml`) runs the same checks on every PR and every push to `master`. It also
runs the migrations on an empty database and checks that `.sqlx/` is up to date.

## Database migrations

Migrations are plain SQL files in `migrations/`, named `<number>_<description>.sql`, applied in order by sqlx and
recorded in the `_sqlx_migrations` table. They are compiled into the binary.

- Add a change: create the next file, e.g. `migrations/0003_add_foo.sql`, run `cargo run -- migrate`, then
  `cargo sqlx prepare -- --all-targets` if you changed any queries, and commit the `.sqlx/` changes.
- Never edit a migration that has already been merged. sqlx stores a checksum and refuses to start if one changes.
- Keep migrations additive. Anything that drops or rewrites data needs a fresh backup first (see below).

`0001_baseline.sql` creates the starting schema. It is skipped on a database that already has it, which is the case in
prod. Its comments mention files that no longer exist, but fixing them would change its checksum.

## How deploys work

Merging to `master` is a prod deploy:

1. GitHub Actions CI runs. Railway's "Wait for CI" setting holds the deploy until CI passes.
2. Railway builds the `Dockerfile`.
3. The pre-deploy command `zhenpai migrate` applies pending migrations. If it fails, the deploy stops and the
   previous version keeps running.
4. Railway starts `zhenpai` and waits for `GET /health` to return 200 before switching traffic.

To roll back, redeploy the previous deployment from the Railway dashboard (zhenpai service → Deployments).

Railway service settings (set in the dashboard or with the Railway API; they are not stored in the repo):

| Setting | Value |
| --- | --- |
| Source | `hbkse/zhenpai`, branch `master`, root directory `/` |
| Builder | Dockerfile |
| Pre-deploy command | `zhenpai migrate` |
| Healthcheck path | `/health` |
| Restart policy | On failure |
| Watch paths | ignore `backup/**`, `**/*.md` |
| Wait for CI | on |
| Variables | `DISCORD_BOT_TOKEN`, `OWNER_ID`, `TESTING_GUILD_ID`, `DATABASE_URL` (`${{Postgres.DATABASE_URL}}`), `APEX_API_KEY`, `PORT=5757` |

## Error alerts

The bot DMs the owner (`OWNER_ID`) when something breaks:

- **Errors and panics** (`src/alerts.rs`): everything logged with `tracing::error!`, and every panic. Log at `warn` for
  anything that shouldn't alert. A new error is sent at once; repeats are counted and sent as a summary, first after
  10 minutes and then less and less often. There are never more than 5 of these DMs in 10 minutes.
- **Crashes** (`src/supervisor.rs`): `zhenpai` runs the bot as a child process, `zhenpai bot`. If the child dies without
  a deploy stopping it, the parent DMs its last output and exits with an error so that Railway restarts it. More
  crashes within an hour edit that DM instead of sending another. On a terminal the bot runs directly, without this.

Nothing can be sent while Discord is unreachable, the token is invalid, or the whole container is killed at once.

## Backups

Railway's Hobby plan has no built-in database backups, so the `pg-backup` Railway service (source in `backup/`) runs
`pg_dump` every day at 10:00 UTC and uploads a compressed dump to the `zhenpai-backups` Railway bucket. Dumps older
than 30 days are pruned, but the newest 7 are always kept. A failed dump exits non-zero and prunes nothing.

To trigger a backup now, use the Railway dashboard: `pg-backup` service → Deployments → Redeploy.

### Restore from backup

Prod runs Postgres 15 with the `timescaledb` and `timescaledb_toolkit` extensions installed, so restore into a
TimescaleDB image (for example `timescale/timescaledb-ha:pg15`), not plain Postgres.

The dumps are made with a newer `pg_dump` than prod's server (see `backup/Dockerfile`), and an older `pg_restore` can't
open them. Always restore with the same Postgres image that the backup uses, `postgres:19-alpine`, as below. It also
opens the older dumps made with version 15.

1. Get the bucket credentials from the Railway dashboard (`zhenpai-backups` → Credentials) and download a dump:
   `aws --endpoint-url "$ENDPOINT" s3 cp s3://<bucket>/zhenpai-<timestamp>.dump .`
2. Check it locally first:
   ```sh
   docker run -d --name restore-test -e POSTGRES_PASSWORD=x timescale/timescaledb-ha:pg15
   docker exec restore-test psql -U postgres -c 'create database r'
   docker exec restore-test psql -U postgres -d r -c 'create extension if not exists timescaledb; create extension if not exists timescaledb_toolkit; select timescaledb_pre_restore();'
   docker run --rm --network container:restore-test -v "$PWD":/in postgres:19-alpine \
     pg_restore --no-owner --no-privileges -d postgres://postgres:x@localhost/r /in/zhenpai-<timestamp>.dump
   docker exec restore-test psql -U postgres -d r -c 'select timescaledb_post_restore();'
   ```
   One error, `unrecognized configuration parameter "transaction_timeout"`, is expected and harmless: Postgres 15
   doesn't have that setting. It makes `pg_restore` exit with status 1 and report "errors ignored on restore: 1".
   Errors about Timescale catalog objects that already exist are harmless too. Look into any others.
3. Restoring into prod replaces live data, so take a fresh dump first. Use the same pre/post-restore steps, and run
   `pg_restore --clean --if-exists --no-owner --no-privileges -d "<prod DATABASE_URL>"` from the same
   `postgres:19-alpine` image. This is a manual step for a human; it is not automated anywhere.
