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
