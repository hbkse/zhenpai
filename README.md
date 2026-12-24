# zhenpai

Community discord bot for people who #pretend-to-learn-to-code.

Written in Rust ([serenity](https://github.com/serenity-rs/serenity) + [poise](https://github.com/serenity-rs/poise),
[sqlx](https://github.com/launchbadge/sqlx) for Postgres) and hosted on [Railway](https://railway.app/).

## Tests and checks

There is no CI. The formatter, linter and tests are run in a Claude cloud session before each push to `master`;
`CLAUDE.md` explains how. Nothing runs them on pull requests, including Dependabot's.

## Database migrations

Migrations are plain SQL files in `migrations/`, named `<number>_<description>.sql`, applied in order by sqlx and
recorded in the `_sqlx_migrations` table. They are compiled into the binary.

- Add a change: create the next file, e.g. `migrations/0004_add_foo.sql`, and update `.sqlx/` if you
  changed any queries (see `CLAUDE.md`).
- Never edit a migration that has already been merged. sqlx stores a checksum and refuses to start if one changes.
- Keep migrations additive. Anything that drops or rewrites data needs a fresh backup first (see below).

`0001_baseline.sql` creates the starting schema. It is skipped on a database that already has it, which is the case in
prod. Its comments mention files that no longer exist, but fixing them would change its checksum.

## How deploys work

Merging to `master` is a prod deploy:

1. Railway builds the `Dockerfile`. If the code doesn't compile, the deploy stops there.
2. The pre-deploy command `zhenpai migrate` applies pending migrations. If it fails, the deploy stops and the
   previous version keeps running.
3. Railway starts `zhenpai` and waits for `GET /health` to return 200 before switching traffic.

To roll back, redeploy the previous deployment from the Railway dashboard (zhenpai service → Deployments).

The bot listens on `PORT` (5757), which must match the public domain's port in `.railway/railway.ts`.
Slash commands sync to every server each time the bot starts (`/stats` only to the servers in
`src/features/activity/mod.rs`, the only ones whose activity is recorded), so a deploy adds, updates and removes them. Startup also
clears the `TESTING_GUILD_ID` server's own copies, which would show up twice. `!sync global` does the same sync by hand.
`APEX_API_KEY` is only needed for `!map`, and `CLAUDE_CODE_OAUTH_TOKEN` for `/claude`.

## Railway setup

`.railway/railway.ts` describes the whole Railway project: the bot, the Postgres 18 database (`database`), `pg-backup`,
the backup bucket and the bucket for tag files (`zhenpai-tags`).
Secrets are written as `preserve()`, which keeps the value stored in Railway.

Committing the file doesn't change Railway. To change a setting, edit the file, then plan and apply it from a computer
that is signed in to Railway (`npx @railway/cli login`):

```sh
(cd .railway && npm ci)
npx @railway/cli config plan --project 51e9946b-e9fd-4427-80b9-205092a03f12 --environment production --verbose
```

Read the plan before running the same command with `apply` in place of `plan`. Never apply a plan that deletes or
replaces a database, a volume or a bucket. If someone changes a setting in the dashboard, the next plan shows it as a
difference: copy it into the file, or the next apply undoes it.

## Asking Claude

`/claude` sends a question to Claude and posts the answer. Only the bot's owner can use it, because it runs on the
owner's own Claude plan and counts toward that plan's usage limits. That means `OWNER_ID` and the owner's other Discord
accounts, whose user ids go in `CLAUDE_USER_IDS`, separated by commas.
[Anthropic doesn't allow](https://code.claude.com/docs/en/legal-and-compliance) answering other people's requests with a
personal plan, so opening it to anyone else means switching to a Claude API key.

- The bot runs Claude Code (`claude -p`) once per question. It can search and read web pages. It can't run commands,
  read files or see the bot's secrets or earlier questions.
- With `read_channel`, the channel's last 100 messages go to Claude along with the question. This only works where the
  bot is in the server and can read the channel's history.
- To sign it in, run `claude setup-token` on a computer and save the result in Railway as `CLAUDE_CODE_OAUTH_TOKEN` on
  the `zhenpai` service. The token lasts a year. When it stops working, `/claude` says so, and the same steps replace it.
- The Claude Code version is pinned in the `Dockerfile` and doesn't update itself. New Claude models can need a newer one.

## Tag files

When someone saves a tag with a picture or a Discord file link, the bot keeps its own copy in the private `zhenpai-tags`
bucket and posts that copy, so the tag still works after the original is deleted. `tags.content` always keeps the
original link, and the bot posts that if there is no copy.

- Files are named after their contents and are never deleted, even when the tag is. Don't add cleanup or expiry.
- Only attachments and links to Discord's own file servers are copied, up to 10 MB. Other links are saved as links.
- The bot reads the bucket's settings from `TAG_BUCKET`, `TAG_BUCKET_ENDPOINT`, `TAG_BUCKET_REGION`,
  `TAG_BUCKET_ACCESS_KEY_ID` and `TAG_BUCKET_SECRET_KEY`. Without `TAG_BUCKET`, tags only store links.
- `pg-backup` doesn't cover the bucket.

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

Prod runs Postgres 18. Restore with the Postgres image that the backup uses, `postgres:18-alpine`, as below. It also
opens the older dumps. Dumps from before the move to Postgres 18 (24 December 2026) include the TimescaleDB extension,
which prod no longer has; `--schema=public` leaves it out.

1. Get the bucket credentials from the Railway dashboard (`zhenpai-backups` → Credentials) and download a dump:
   `aws --endpoint-url "$ENDPOINT" s3 cp s3://<bucket>/zhenpai-<timestamp>.dump .`
2. Check it locally first:
   ```sh
   docker run -d --name restore-test -e POSTGRES_PASSWORD=x postgres:18-alpine
   docker exec restore-test psql -U postgres -c 'create database r'
   docker run --rm --network container:restore-test -v "$PWD":/in postgres:18-alpine \
     pg_restore --schema=public --no-owner --no-privileges -d postgres://postgres:x@localhost/r /in/zhenpai-<timestamp>.dump
   docker exec restore-test psql -U postgres -d r -c '\dt'
   ```
3. Restoring into prod replaces live data, so take a fresh dump first and stop the bot. Then run
   `pg_restore --clean --if-exists --single-transaction --schema=public --no-owner --no-privileges -d "<prod DATABASE_URL>"`
   from the same `postgres:18-alpine` image. This is a manual step for a human; it is not automated anywhere.
