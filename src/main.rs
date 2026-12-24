//! zhenpai: community Discord bot.
//!
//! `zhenpai`          run the bot and the /health server, and DM the owner if it
//!                    crashes (on a terminal, same as `zhenpai bot`)
//! `zhenpai bot`      run the bot and the /health server
//! `zhenpai migrate`  apply pending database migrations, then exit
//!                    (Railway runs this as the pre-deploy command)

// poise 0.7's command macros convert `String` arguments through an `Infallible`
// error type, which rustc flags as unreachable code in every command.
#![allow(unreachable_code)]

mod alerts;
mod bot;
mod config;
mod features;
mod health;
mod logbuf;
mod supervisor;
mod util;

use std::io::IsTerminal;

use anyhow::{Context as _, bail};
use sqlx::postgres::PgPoolOptions;

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!();

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Local dev reads .env; on Railway the environment is injected.
    let _ = dotenvy::dotenv();
    logbuf::init_tracing();

    let mode = std::env::args().nth(1);
    let database_url = config::database_url()?;

    match mode.as_deref() {
        Some("migrate") => {
            let pool = PgPoolOptions::new()
                .max_connections(1)
                .connect(&database_url)
                .await
                .context("connecting to database")?;
            MIGRATOR.run(&pool).await.context("running migrations")?;
            tracing::info!("migrations up to date");
            Ok(())
        }
        // Nobody needs a DM about a crash they are watching in their terminal.
        None if !std::io::stdout().is_terminal() => {
            supervisor::run(config::Config::from_env()?).await
        }
        None | Some("bot") => {
            let config = config::Config::from_env()?;
            alerts::start(&config.discord_bot_token, config.owner_id);
            let pool = PgPoolOptions::new()
                .min_connections(2)
                .max_connections(8)
                .connect(&database_url)
                .await
                .context("connecting to database")?;
            tokio::spawn(health::serve(config.port));
            bot::run(config, pool).await
        }
        Some(other) => {
            bail!("unknown command {other:?} (expected no argument, `bot` or `migrate`)")
        }
    }
}
