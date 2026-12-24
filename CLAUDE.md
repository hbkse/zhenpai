# Working on zhenpai

There is no local development setup. Changes are made in Claude cloud sessions, checked with the tests below, and
deployed by pushing to `master` (see `README.md`). Don't start the bot in a session: that needs a Discord token, and
the prod token would connect a second copy of the bot.

## Throwaway Postgres

Cloud sessions come with Rust and Postgres installed, but Postgres isn't running. Start it and create an empty database:

```sh
service postgresql start
su postgres -c "psql -c \"CREATE ROLE zhenpai LOGIN CREATEDB PASSWORD 'zhenpai'\" -c 'CREATE DATABASE zhenpai OWNER zhenpai'"
export DATABASE_URL=postgres://zhenpai:zhenpai@localhost:5432/zhenpai
```

It disappears with the session. Never set `DATABASE_URL` to prod's database here.

## Checks

There is no CI, and every push to `master` goes live, so nothing else catches a failing test. Run all of these before
every push:

```sh
rustup update stable        # get the latest rustfmt and clippy
export SQLX_OFFLINE=true    # check queries against the committed .sqlx data
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo run --locked -- migrate
cargo test --locked         # each #[sqlx::test] gets its own temporary database
```

## Changing a query or migration

Install the tool once per session, apply the migrations, then regenerate `.sqlx/` and commit it:

```sh
cargo install sqlx-cli --version '^0.9' --no-default-features --features postgres,rustls --locked
cargo sqlx migrate run
cargo sqlx prepare -- --all-targets
```

To only check that `.sqlx/` is up to date, add `--check` after `prepare`.
