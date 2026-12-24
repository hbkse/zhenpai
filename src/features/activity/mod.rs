//! Records who chats where and when, and who is in which voice channel when, and
//! shows it with `/stats`. Message text is never stored.
//!
//! - `chat`     new messages, one row each
//! - `voice`    voice sessions, kept right across restarts and lost connections
//! - `history`  fills in messages and voice sessions from before tracking started
//! - `db`       the queries. What each table means is described in
//!   `migrations/0005_add_activity.sql`
//! - `show`     the `/stats` commands and buttons, and what is kept private
//! - `summary`  turns what was recorded into numbers and words
//! - `cards`    draws the pictures
//!
//! Only the servers in [`SERVERS`] are recorded, and only they have the `/stats` command.
//! `/stats optout` stops recording someone and deletes what was recorded.

use std::time::Duration;

use chrono::Utc;
use poise::serenity_prelude as serenity;

use crate::bot::{Command, Context, Data, Error};

mod cards;
mod chat;
mod db;
mod history;
mod show;
mod summary;
mod voice;

/// The servers whose activity is recorded. Nothing about any other server is stored.
pub const SERVERS: &[serenity::GuildId] = &[
    serenity::GuildId::new(228684239758032896), // Gentleman's TeamSpeak
];

pub fn is_enabled(guild_id: serenity::GuildId) -> bool {
    SERVERS.contains(&guild_id)
}

/// Commands that only the servers above have.
pub fn is_activity_command(command: &Command) -> bool {
    command.name == "stats"
}

const CONFIRM_WITHIN: Duration = Duration::from_secs(60);

pub fn commands() -> Vec<Command> {
    vec![stats()]
}

pub async fn start(ctx: &serenity::Context, data: &Data) {
    if let Err(e) = db::end_sessions_elsewhere(&data.pool, SERVERS).await {
        tracing::error!("could not end voice sessions in servers that aren't recorded: {e}");
    }
    tokio::spawn(voice::run(ctx.clone(), data.clone()));
    tokio::spawn(history::run(ctx.clone(), data.pool.clone()));
}

pub async fn on_event(
    ctx: &serenity::Context,
    event: &serenity::FullEvent,
    data: &Data,
) -> Result<(), Error> {
    chat::on_event(ctx, event, &data.pool).await?;
    voice::on_event(ctx, event, &data.pool).await?;
    show::on_event(ctx, event, data).await
}

/// Activity stats
#[poise::command(
    slash_command,
    subcommands("show::member", "show::server", "show::private", "optout", "optin")
)]
async fn stats(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Stop recording your activity in every server, and delete what was recorded
#[poise::command(slash_command, ephemeral)]
async fn optout(ctx: Context<'_>) -> Result<(), Error> {
    let confirm_id = format!("stats-optout-{}", ctx.id());
    let button = serenity::CreateButton::new(&confirm_id)
        .label("Delete my activity")
        .style(serenity::ButtonStyle::Danger);
    let question = ctx
        .send(
            poise::CreateReply::default()
                .content(
                    "This stops recording your chat and voice activity in every server, and \
                     deletes everything recorded so far. It can't be undone.",
                )
                .components(vec![serenity::CreateActionRow::Buttons(vec![button])]),
        )
        .await?;
    let pressed = serenity::ComponentInteractionCollector::new(ctx)
        .author_id(ctx.author().id)
        .filter(move |press| press.data.custom_id == confirm_id)
        .timeout(CONFIRM_WITHIN)
        .await;
    let text = match pressed {
        Some(press) => {
            press.defer(ctx).await?;
            let user_id = ctx.author().id.get() as i64;
            db::opt_out(&ctx.data().pool, user_id, Utc::now()).await?;
            "Your activity is no longer recorded, and what was recorded is deleted. Backups \
             that still have it are removed within about a month. `/stats optin` starts again \
             from scratch."
        }
        None => "Nothing was changed.",
    };
    let answer = poise::CreateReply::default()
        .content(text)
        .components(vec![]);
    question.edit(ctx, answer).await?;
    Ok(())
}

/// Start recording your activity again, from now on
#[poise::command(slash_command, ephemeral)]
async fn optin(ctx: Context<'_>) -> Result<(), Error> {
    let user_id = ctx.author().id.get() as i64;
    let text = if db::opt_in(&ctx.data().pool, user_id, Utc::now()).await? {
        "Your activity is recorded again, starting now."
    } else {
        "You haven't opted out, so your activity is already recorded."
    };
    ctx.say(text).await?;
    Ok(())
}
