//! Channels where messages are automatically deleted after a configurable time.
//!
//! Port of cogs/ten_minute_channel. Registered channels live in the
//! `ten_minute_channels` table and are mirrored in memory. Every message in a
//! registered channel is deleted after the channel's period; as with discord.py's
//! `message.delete(delay=...)`, pending deletions are not persisted across restarts.
//!
//! Also home to two helpers other cogs use: [`require_permission`], which matches
//! discord.py's `commands.has_permissions`, and [`cached_channel_exists`], which
//! matches `bot.get_channel(id) is not None`.

// poise's generated parser calls `.into()` on String's `Infallible` parse
// error, which rustc >= 1.100 reports as an unreachable call.
#![allow(unreachable_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use indexmap::IndexMap;
use poise::serenity_prelude as serenity;
use serenity::ArgumentConvert as _;
use sqlx::PgPool;

use crate::bot::{Command, Context, Data, Error};

/// (guild_id, channel_id) -> delete_after_minutes, in database load order and
/// then insertion order (like the Python dict).
static REGISTERED: LazyLock<Mutex<IndexMap<(u64, u64), i32>>> =
    LazyLock::new(|| Mutex::new(IndexMap::new()));
static LOADED: AtomicBool = AtomicBool::new(false);

const MIN_MINUTES: i64 = 1;
const MAX_MINUTES: i64 = 1440;

pub fn commands() -> Vec<Command> {
    vec![create10min(), delete10min(), list10min(), configure10min()]
}

pub async fn start(_ctx: &serenity::Context, data: &Data) {
    match db::get_all_channels(&data.pool).await {
        Ok(channels) => {
            let mut registered = REGISTERED.lock().unwrap();
            for record in channels {
                registered.insert(
                    (record.guild_id as u64, record.channel_id as u64),
                    record.delete_after_minutes,
                );
            }
            tracing::info!(
                "Loaded {} registered auto-delete channels from database",
                registered.len()
            );
            LOADED.store(true, Ordering::SeqCst);
        }
        // Python's cog_load would fail and the cog wouldn't load at all.
        Err(e) => tracing::error!("could not load auto-delete channels: {e}"),
    }
}

/// Schedule deletion of every message posted in a registered channel.
pub async fn on_event(
    ctx: &serenity::Context,
    event: &serenity::FullEvent,
    _data: &Data,
) -> Result<(), Error> {
    let serenity::FullEvent::Message {
        new_message: message,
    } = event
    else {
        return Ok(());
    };
    let Some(guild_id) = message.guild_id else {
        return Ok(());
    };
    if !LOADED.load(Ordering::SeqCst) {
        return Ok(());
    }
    let Some(minutes) = registered_minutes(guild_id.get(), message.channel_id.get()) else {
        return Ok(());
    };

    let http = ctx.http.clone();
    let (channel_id, message_id) = (message.channel_id, message.id);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(minutes as u64 * 60)).await;
        // discord.py swallows HTTP errors from delayed deletes; so do we.
        let _ = channel_id.delete_message(&http, message_id).await;
    });
    tracing::debug!("Scheduled deletion of message {message_id} in {minutes} minutes");
    Ok(())
}

fn registered_minutes(guild_id: u64, channel_id: u64) -> Option<i32> {
    REGISTERED
        .lock()
        .unwrap()
        .get(&(guild_id, channel_id))
        .copied()
}

fn plural(n: i64) -> &'static str {
    if n != 1 { "s" } else { "" }
}

/// The validation replies shared by create10min and configure10min.
fn validate_minutes(minutes: i64) -> Result<(), &'static str> {
    if minutes < MIN_MINUTES {
        Err("Delete period must be at least 1 minute.")
    } else if minutes > MAX_MINUTES {
        Err("Delete period cannot exceed 1440 minutes (24 hours).")
    } else {
        Ok(())
    }
}

/// A check failure whose text is shown to the user, like a discord.py CheckFailure.
#[derive(Debug)]
pub(crate) struct CheckFailure(pub String);

impl std::fmt::Display for CheckFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CheckFailure {}

/// discord.py's `@commands.has_permissions(...)`: the author's permissions in the
/// invoking channel must include `required`, otherwise the check fails with
/// discord.py's message. `name` is discord.py's display name for the
/// permission ("Manage Channels", "Manage Server").
pub(crate) async fn require_permission(
    ctx: Context<'_>,
    required: serenity::Permissions,
    name: &str,
) -> Result<bool, Error> {
    let Some(guild_id) = ctx.guild_id() else {
        return Err(CheckFailure("This command cannot be used in private messages.".into()).into());
    };
    let member = match ctx.author_member().await {
        Some(m) => m.into_owned(),
        None => guild_id.member(ctx, ctx.author().id).await?,
    };
    let permissions = {
        let guild = ctx.guild().ok_or("guild not in cache")?;
        let channel_id = ctx.channel_id();
        let channel = guild.channels.get(&channel_id).or_else(|| {
            // Threads use their parent channel's permissions.
            let thread = guild.threads.iter().find(|t| t.id == channel_id)?;
            guild.channels.get(&thread.parent_id?)
        });
        match channel {
            Some(channel) => guild.user_permissions_in(channel, &member),
            #[allow(deprecated)]
            None => guild.member_permissions(&member),
        }
    };
    if permissions.contains(required) {
        Ok(true)
    } else {
        Err(CheckFailure(format!(
            "You are missing {name} permission(s) to run this command."
        ))
        .into())
    }
}

async fn manage_channels(ctx: Context<'_>) -> Result<bool, Error> {
    require_permission(
        ctx,
        serenity::Permissions::MANAGE_CHANNELS,
        "Manage Channels",
    )
    .await
}

/// `bot.get_channel(id) is not None`: a guild channel or thread in the cache.
pub(crate) fn cached_channel_exists(ctx: &serenity::Context, id: serenity::ChannelId) -> bool {
    ctx.cache.guilds().into_iter().any(|guild_id| {
        ctx.cache
            .guild(guild_id)
            .is_some_and(|g| g.channels.contains_key(&id) || g.threads.iter().any(|t| t.id == id))
    })
}

/// discord.py's TextChannel converter: a text (or news) channel by id, mention or name.
/// `None` means the argument didn't name one ("Invalid argument(s)." in Python).
pub(crate) async fn convert_text_channel(
    ctx: Context<'_>,
    arg: &str,
) -> Option<serenity::GuildChannel> {
    let channel = serenity::GuildChannel::convert(
        ctx.serenity_context(),
        ctx.guild_id(),
        Some(ctx.channel_id()),
        arg,
    )
    .await
    .ok()?;
    matches!(
        channel.kind,
        serenity::ChannelType::Text | serenity::ChannelType::News
    )
    .then_some(channel)
}

fn is_forbidden(error: &serenity::Error) -> bool {
    matches!(error, serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(r))
        if r.status_code == serenity::StatusCode::FORBIDDEN)
}

/// Parse an optional integer argument like discord.py's `int` converter.
/// `Err(())` means the user typed something that isn't an integer.
fn parse_int(arg: Option<&str>, default: i64) -> Result<i64, ()> {
    match arg {
        None => Ok(default),
        Some(s) => s.trim().parse().map_err(|_| ()),
    }
}

/// Create a new channel where messages are automatically deleted after a specified time.
///
/// Usage: !create10min <channel_name> [delete_after_minutes]
/// Example: !create10min quick-chat
/// Example: !create10min urgent-matters 5
#[poise::command(prefix_command, check = "manage_channels", discard_spare_arguments)]
async fn create10min(
    ctx: Context<'_>,
    channel_name: String,
    delete_after_minutes: Option<String>,
) -> Result<(), Error> {
    let Ok(minutes) = parse_int(delete_after_minutes.as_deref(), 10) else {
        ctx.say("Invalid argument(s).").await?;
        return Ok(());
    };
    if let Err(reply) = validate_minutes(minutes) {
        ctx.say(reply).await?;
        return Ok(());
    }
    let guild_id = ctx.guild_id().ok_or("create10min outside a guild")?;

    // Same category as the invoking channel, if that's a text channel.
    let category = ctx.guild().and_then(|g| {
        g.channels
            .get(&ctx.channel_id())
            .filter(|c| {
                matches!(
                    c.kind,
                    serenity::ChannelType::Text | serenity::ChannelType::News
                )
            })
            .and_then(|c| c.parent_id)
    });

    let result: Result<serenity::GuildChannel, Error> = async {
        let reason = format!("Auto-delete channel created by {}", ctx.author().tag());
        let mut builder = serenity::CreateChannel::new(&channel_name)
            .kind(serenity::ChannelType::Text)
            .audit_log_reason(&reason);
        if let Some(category) = category {
            builder = builder.category(category);
        }
        let channel = guild_id.create_channel(ctx, builder).await?;
        db::add_channel(
            &ctx.data().pool,
            guild_id.get() as i64,
            channel.id.get() as i64,
            minutes as i32,
        )
        .await?;
        REGISTERED
            .lock()
            .unwrap()
            .insert((guild_id.get(), channel.id.get()), minutes as i32);
        Ok(channel)
    }
    .await;

    match result {
        Ok(channel) => {
            ctx.say(format!(
                "Created <#{}> with {minutes}-minute message deletion enabled. Messages will be automatically deleted after {minutes} minutes.",
                channel.id
            ))
            .await?;
            tracing::info!(
                "Created auto-delete channel {} ({channel_name}) with {minutes} min period in guild {guild_id}",
                channel.id
            );
        }
        Err(e)
            if e.downcast_ref::<serenity::Error>()
                .is_some_and(is_forbidden) =>
        {
            ctx.say("I don't have permissions to create channels.")
                .await?;
        }
        Err(e) => {
            ctx.say(format!("Error creating channel: {e}")).await?;
            tracing::error!("Error creating auto-delete channel: {e}");
        }
    }
    Ok(())
}

/// Delete an auto-delete channel.
///
/// Usage: !delete10min #channel
#[poise::command(prefix_command, check = "manage_channels", discard_spare_arguments)]
async fn delete10min(ctx: Context<'_>, channel: String) -> Result<(), Error> {
    let Some(channel) = convert_text_channel(ctx, &channel).await else {
        ctx.say("Invalid argument(s).").await?;
        return Ok(());
    };
    let guild_id = ctx.guild_id().ok_or("delete10min outside a guild")?;
    let key = (guild_id.get(), channel.id.get());

    if registered_minutes(key.0, key.1).is_none() {
        ctx.say(format!("<#{}> is not an auto-delete channel.", channel.id))
            .await?;
        return Ok(());
    }

    let result: Result<(), Error> = async {
        db::remove_channel(&ctx.data().pool, key.0 as i64, key.1 as i64).await?;
        REGISTERED.lock().unwrap().shift_remove(&key);
        let reason = format!("Auto-delete channel deleted by {}", ctx.author().tag());
        ctx.http().delete_channel(channel.id, Some(&reason)).await?;
        Ok(())
    }
    .await;

    match result {
        Ok(()) => {
            ctx.say(format!("Deleted auto-delete channel: {}", channel.name))
                .await?;
            tracing::info!(
                "Deleted auto-delete channel {} ({}) in guild {guild_id}",
                channel.id,
                channel.name
            );
        }
        Err(e)
            if e.downcast_ref::<serenity::Error>()
                .is_some_and(is_forbidden) =>
        {
            ctx.say("I don't have permissions to delete that channel.")
                .await?;
        }
        Err(e) => {
            ctx.say(format!("Error deleting channel: {e}")).await?;
            tracing::error!("Error deleting auto-delete channel: {e}");
        }
    }
    Ok(())
}

/// List all auto-delete channels in this server.
#[poise::command(prefix_command, check = "manage_channels", discard_spare_arguments)]
async fn list10min(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("list10min outside a guild")?.get();
    let channels: Vec<(u64, i32)> = REGISTERED
        .lock()
        .unwrap()
        .iter()
        .filter(|((g, _), _)| *g == guild_id)
        .map(|((_, c), m)| (*c, *m))
        .collect();

    if channels.is_empty() {
        ctx.say("No auto-delete channels in this server.").await?;
        return Ok(());
    }

    let lines: Vec<String> = channels
        .into_iter()
        .map(|(channel_id, minutes)| {
            let name = if cached_channel_exists(
                ctx.serenity_context(),
                serenity::ChannelId::new(channel_id),
            ) {
                format!("<#{channel_id}>")
            } else {
                format!("<Unknown channel {channel_id}>")
            };
            format!("{name} - {minutes} minute{}", plural(minutes as i64))
        })
        .collect();
    ctx.say(format!("Auto-delete channels:\n{}", lines.join("\n")))
        .await?;
    Ok(())
}

/// Configure the deletion period for an auto-delete channel.
///
/// Usage: !configure10min #channel <minutes>
/// Example: !configure10min #quick-chat 5
#[poise::command(prefix_command, check = "manage_channels", discard_spare_arguments)]
async fn configure10min(
    ctx: Context<'_>,
    channel: String,
    delete_after_minutes: String,
) -> Result<(), Error> {
    // discord.py converts every argument before running the command body.
    let Some(channel) = convert_text_channel(ctx, &channel).await else {
        ctx.say("Invalid argument(s).").await?;
        return Ok(());
    };
    let Ok(minutes) = parse_int(Some(&delete_after_minutes), 0) else {
        ctx.say("Invalid argument(s).").await?;
        return Ok(());
    };
    let guild_id = ctx.guild_id().ok_or("configure10min outside a guild")?;
    let key = (guild_id.get(), channel.id.get());

    if registered_minutes(key.0, key.1).is_none() {
        ctx.say(format!("<#{}> is not an auto-delete channel.", channel.id))
            .await?;
        return Ok(());
    }
    if let Err(reply) = validate_minutes(minutes) {
        ctx.say(reply).await?;
        return Ok(());
    }

    let result = db::update_delete_after_minutes(
        &ctx.data().pool,
        key.0 as i64,
        key.1 as i64,
        minutes as i32,
    )
    .await;
    match result {
        Ok(_) => {
            REGISTERED.lock().unwrap().insert(key, minutes as i32);
            ctx.say(format!(
                "Updated <#{}> to delete messages after {minutes} minute{}.",
                channel.id,
                plural(minutes)
            ))
            .await?;
            tracing::info!(
                "Updated auto-delete period for channel {} to {minutes} minutes in guild {guild_id}",
                channel.id
            );
        }
        Err(e) => {
            ctx.say(format!("Error updating channel configuration: {e}"))
                .await?;
            tracing::error!("Error updating auto-delete channel configuration: {e}");
        }
    }
    Ok(())
}

mod db {
    use super::PgPool;

    #[derive(Debug)]
    pub struct TenMinuteChannelRecord {
        pub guild_id: i64,
        pub channel_id: i64,
        pub delete_after_minutes: i32,
    }

    /// Returns false if the channel was already registered.
    pub async fn add_channel(
        pool: &PgPool,
        guild_id: i64,
        channel_id: i64,
        minutes: i32,
    ) -> sqlx::Result<bool> {
        let result = sqlx::query!(
            "INSERT INTO ten_minute_channels (guild_id, channel_id, delete_after_minutes)
             VALUES ($1, $2, $3)
             ON CONFLICT (guild_id, channel_id) DO NOTHING",
            guild_id,
            channel_id,
            minutes
        )
        .execute(pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn remove_channel(
        pool: &PgPool,
        guild_id: i64,
        channel_id: i64,
    ) -> sqlx::Result<bool> {
        let result = sqlx::query!(
            "DELETE FROM ten_minute_channels WHERE guild_id = $1 AND channel_id = $2",
            guild_id,
            channel_id
        )
        .execute(pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn get_all_channels(pool: &PgPool) -> sqlx::Result<Vec<TenMinuteChannelRecord>> {
        sqlx::query_as!(
            TenMinuteChannelRecord,
            "SELECT guild_id, channel_id, delete_after_minutes FROM ten_minute_channels"
        )
        .fetch_all(pool)
        .await
    }

    pub async fn update_delete_after_minutes(
        pool: &PgPool,
        guild_id: i64,
        channel_id: i64,
        minutes: i32,
    ) -> sqlx::Result<bool> {
        let result = sqlx::query!(
            "UPDATE ten_minute_channels SET delete_after_minutes = $3 WHERE guild_id = $1 AND channel_id = $2",
            guild_id,
            channel_id,
            minutes
        )
        .execute(pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[sqlx::test]
        async fn add_list_update_remove(pool: PgPool) {
            assert!(add_channel(&pool, 1, 10, 10).await.unwrap());
            assert!(
                !add_channel(&pool, 1, 10, 5).await.unwrap(),
                "duplicate is a no-op"
            );
            assert!(add_channel(&pool, 1, 11, 3).await.unwrap());

            let all = get_all_channels(&pool).await.unwrap();
            assert_eq!(all.len(), 2);
            assert_eq!(
                all.iter()
                    .find(|r| r.channel_id == 10)
                    .unwrap()
                    .delete_after_minutes,
                10
            );

            assert!(update_delete_after_minutes(&pool, 1, 10, 7).await.unwrap());
            assert!(!update_delete_after_minutes(&pool, 1, 99, 7).await.unwrap());
            let all = get_all_channels(&pool).await.unwrap();
            assert_eq!(
                all.iter()
                    .find(|r| r.channel_id == 10)
                    .unwrap()
                    .delete_after_minutes,
                7
            );

            assert!(remove_channel(&pool, 1, 10).await.unwrap());
            assert!(!remove_channel(&pool, 1, 10).await.unwrap());
            assert_eq!(get_all_channels(&pool).await.unwrap().len(), 1);
        }

        #[sqlx::test]
        async fn default_period_is_ten_minutes(pool: PgPool) {
            sqlx::query!("INSERT INTO ten_minute_channels (guild_id, channel_id) VALUES (1, 2)")
                .execute(&pool)
                .await
                .unwrap();
            assert_eq!(
                get_all_channels(&pool).await.unwrap()[0].delete_after_minutes,
                10
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_messages() {
        assert_eq!(
            validate_minutes(0),
            Err("Delete period must be at least 1 minute.")
        );
        assert_eq!(
            validate_minutes(-3),
            Err("Delete period must be at least 1 minute.")
        );
        assert_eq!(validate_minutes(1), Ok(()));
        assert_eq!(validate_minutes(1440), Ok(()));
        assert_eq!(
            validate_minutes(1441),
            Err("Delete period cannot exceed 1440 minutes (24 hours).")
        );
    }

    #[test]
    fn int_arguments_like_discord_py() {
        assert_eq!(parse_int(None, 10), Ok(10));
        assert_eq!(parse_int(Some("5"), 10), Ok(5));
        assert_eq!(parse_int(Some("+5"), 10), Ok(5));
        assert_eq!(parse_int(Some("-2"), 10), Ok(-2));
        assert_eq!(parse_int(Some("five"), 10), Err(()));
        assert_eq!(parse_int(Some("5.0"), 10), Err(()));
    }

    #[test]
    fn pluralisation() {
        assert_eq!(format!("{} minute{}", 1, plural(1)), "1 minute");
        assert_eq!(format!("{} minute{}", 5, plural(5)), "5 minutes");
    }
}
