//! Voice channel activity logging.
//!
//! Port of cogs/voice_logging: posts an embed to the configured log channel
//! when a member joins, leaves or moves between voice channels.

// poise's generated parser calls `.into()` on String's `Infallible` parse
// error, which rustc >= 1.100 reports as an unreachable call.
#![allow(unreachable_code)]

use poise::serenity_prelude as serenity;
use sqlx::PgPool;

use crate::bot::{Command, Context, Data, Error};
use crate::cogs::ten_minute_channel::{
    cached_channel_exists, convert_text_channel, require_permission,
};

/// discord.py's Color.green(), .red() and .orange().
const GREEN: u32 = 0x2ecc71;
const RED: u32 = 0xe74c3c;
const ORANGE: u32 = 0xe67e22;

pub fn commands() -> Vec<Command> {
    vec![voicelog()]
}

pub async fn start(_ctx: &serenity::Context, _data: &Data) {}

pub async fn on_event(
    ctx: &serenity::Context,
    event: &serenity::FullEvent,
    data: &Data,
) -> Result<(), Error> {
    let serenity::FullEvent::VoiceStateUpdate { old, new } = event else {
        return Ok(());
    };
    let Some(guild_id) = new.guild_id else {
        return Ok(());
    };

    let Some(log_channel_id) = db::get_log_channel(&data.pool, guild_id.get() as i64).await? else {
        return Ok(());
    };
    let log_channel = serenity::ChannelId::new(log_channel_id as u64);
    if !cached_channel_exists(ctx, log_channel) {
        return Ok(());
    }

    let member = match &new.member {
        Some(m) => m.clone(),
        None => guild_id.member(ctx, new.user_id).await?,
    };
    let before = old.as_ref().and_then(|s| s.channel_id);
    let Some(embed) = voice_embed(&member, before, new.channel_id) else {
        return Ok(());
    };

    if let Err(e) = log_channel
        .send_message(ctx, serenity::CreateMessage::new().embed(embed))
        .await
    {
        tracing::error!("Failed to send voice log message: {e}");
    }
    Ok(())
}

/// What happened between the two voice states, as (title, description, color).
fn describe_change(
    member_id: serenity::UserId,
    before: Option<serenity::ChannelId>,
    after: Option<serenity::ChannelId>,
) -> Option<(&'static str, String, u32)> {
    match (before, after) {
        (None, Some(after)) => Some((
            "🎤 Voice Channel Joined",
            format!("<@{member_id}> joined <#{after}>"),
            GREEN,
        )),
        (Some(before), None) => Some((
            "🔇 Voice Channel Left",
            format!("<@{member_id}> left <#{before}>"),
            RED,
        )),
        (Some(before), Some(after)) if before != after => Some((
            "🔄 Voice Channel Moved",
            format!("<@{member_id}> moved from <#{before}> to <#{after}>"),
            ORANGE,
        )),
        // Mute, deafen, stream etc.: nothing to log.
        _ => None,
    }
}

/// discord.py's `member.avatar.url`: the user's own (not per-server) avatar, or none.
fn avatar_url(user: &serenity::User) -> Option<String> {
    let hash = user.avatar.as_ref()?;
    let ext = if hash.is_animated() { "gif" } else { "png" };
    Some(format!(
        "https://cdn.discordapp.com/avatars/{}/{hash}.{ext}?size=1024",
        user.id
    ))
}

fn voice_embed(
    member: &serenity::Member,
    before: Option<serenity::ChannelId>,
    after: Option<serenity::ChannelId>,
) -> Option<serenity::CreateEmbed> {
    let (title, description, color) = describe_change(member.user.id, before, after)?;
    let mut author = serenity::CreateEmbedAuthor::new(member.display_name());
    if let Some(url) = avatar_url(&member.user) {
        author = author.icon_url(url);
    }
    Some(
        serenity::CreateEmbed::new()
            .title(title)
            .description(description)
            .color(color)
            .timestamp(serenity::Timestamp::now())
            .author(author),
    )
}

async fn manage_guild(ctx: Context<'_>) -> Result<bool, Error> {
    require_permission(ctx, serenity::Permissions::MANAGE_GUILD, "Manage Server").await
}

fn simple_embed(title: &str, description: String, color: u32) -> serenity::CreateEmbed {
    serenity::CreateEmbed::new()
        .title(title)
        .description(description)
        .color(color)
}

/// Voice logging configuration commands
#[poise::command(
    prefix_command,
    subcommands("voicelog_setup", "voicelog_disable", "voicelog_enable"),
    check = "manage_guild",
    discard_spare_arguments
)]
async fn voicelog(ctx: Context<'_>) -> Result<(), Error> {
    ctx.say("Available commands: `setup`, `disable`, `enable`")
        .await?;
    Ok(())
}

/// Set up voice logging for this server
#[poise::command(
    prefix_command,
    rename = "setup",
    check = "manage_guild",
    discard_spare_arguments
)]
async fn voicelog_setup(ctx: Context<'_>, channel: Option<String>) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("voicelog setup outside a guild")?;
    let channel_id = match channel {
        None => ctx.channel_id(),
        Some(arg) => match convert_text_channel(ctx, &arg).await {
            Some(c) => c.id,
            None => {
                ctx.say("Invalid argument(s).").await?;
                return Ok(());
            }
        },
    };

    db::set_log_channel(
        &ctx.data().pool,
        guild_id.get() as i64,
        channel_id.get() as i64,
    )
    .await?;
    let embed = simple_embed(
        "✅ Voice Logging Configured",
        format!("Voice channel activity will now be logged to <#{channel_id}>"),
        GREEN,
    );
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// Disable voice logging for this server
#[poise::command(
    prefix_command,
    rename = "disable",
    check = "manage_guild",
    discard_spare_arguments
)]
async fn voicelog_disable(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("voicelog disable outside a guild")?;
    db::disable_logging(&ctx.data().pool, guild_id.get() as i64).await?;
    let embed = simple_embed(
        "🔇 Voice Logging Disabled",
        "Voice channel activity logging has been disabled".into(),
        RED,
    );
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// Enable voice logging for this server
#[poise::command(
    prefix_command,
    rename = "enable",
    check = "manage_guild",
    discard_spare_arguments
)]
async fn voicelog_enable(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("voicelog enable outside a guild")?;
    db::enable_logging(&ctx.data().pool, guild_id.get() as i64).await?;
    let embed = simple_embed(
        "✅ Voice Logging Enabled",
        "Voice channel activity logging has been enabled".into(),
        GREEN,
    );
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

mod db {
    use super::PgPool;

    pub async fn set_log_channel(
        pool: &PgPool,
        guild_id: i64,
        channel_id: i64,
    ) -> sqlx::Result<()> {
        sqlx::query!(
            "INSERT INTO voice_log_config (guild_id, log_channel_id, updated_at)
             VALUES ($1, $2, NOW())
             ON CONFLICT (guild_id)
             DO UPDATE SET log_channel_id = $2, updated_at = NOW()",
            guild_id,
            channel_id
        )
        .execute(pool)
        .await?;
        Ok(())
    }

    /// The log channel, if logging is configured and enabled.
    pub async fn get_log_channel(pool: &PgPool, guild_id: i64) -> sqlx::Result<Option<i64>> {
        sqlx::query_scalar!(
            "SELECT log_channel_id FROM voice_log_config WHERE guild_id = $1 AND enabled = true",
            guild_id
        )
        .fetch_optional(pool)
        .await
    }

    pub async fn disable_logging(pool: &PgPool, guild_id: i64) -> sqlx::Result<()> {
        sqlx::query!(
            "UPDATE voice_log_config SET enabled = false, updated_at = NOW() WHERE guild_id = $1",
            guild_id
        )
        .execute(pool)
        .await?;
        Ok(())
    }

    pub async fn enable_logging(pool: &PgPool, guild_id: i64) -> sqlx::Result<()> {
        sqlx::query!(
            "UPDATE voice_log_config SET enabled = true, updated_at = NOW() WHERE guild_id = $1",
            guild_id
        )
        .execute(pool)
        .await?;
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[sqlx::test]
        async fn configure_disable_enable(pool: PgPool) {
            assert_eq!(get_log_channel(&pool, 1).await.unwrap(), None);

            set_log_channel(&pool, 1, 100).await.unwrap();
            assert_eq!(get_log_channel(&pool, 1).await.unwrap(), Some(100));

            set_log_channel(&pool, 1, 200).await.unwrap();
            assert_eq!(
                get_log_channel(&pool, 1).await.unwrap(),
                Some(200),
                "setup again moves the channel"
            );

            disable_logging(&pool, 1).await.unwrap();
            assert_eq!(get_log_channel(&pool, 1).await.unwrap(), None);

            enable_logging(&pool, 1).await.unwrap();
            assert_eq!(get_log_channel(&pool, 1).await.unwrap(), Some(200));

            // Enabling an unconfigured guild is a silent no-op.
            enable_logging(&pool, 2).await.unwrap();
            assert_eq!(get_log_channel(&pool, 2).await.unwrap(), None);
        }

        #[sqlx::test]
        async fn setup_after_disable_keeps_it_disabled(pool: PgPool) {
            // Python's upsert doesn't touch `enabled`, so re-running setup on a
            // disabled guild leaves logging off until `voicelog enable`.
            set_log_channel(&pool, 1, 100).await.unwrap();
            disable_logging(&pool, 1).await.unwrap();
            set_log_channel(&pool, 1, 300).await.unwrap();
            assert_eq!(get_log_channel(&pool, 1).await.unwrap(), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(id: u64) -> Option<serenity::ChannelId> {
        Some(serenity::ChannelId::new(id))
    }

    #[test]
    fn describes_voice_changes() {
        let user = serenity::UserId::new(42);
        assert_eq!(
            describe_change(user, None, ch(7)),
            Some(("🎤 Voice Channel Joined", "<@42> joined <#7>".into(), GREEN))
        );
        assert_eq!(
            describe_change(user, ch(7), None),
            Some(("🔇 Voice Channel Left", "<@42> left <#7>".into(), RED))
        );
        assert_eq!(
            describe_change(user, ch(7), ch(8)),
            Some((
                "🔄 Voice Channel Moved",
                "<@42> moved from <#7> to <#8>".into(),
                ORANGE
            ))
        );
        assert_eq!(
            describe_change(user, ch(7), ch(7)),
            None,
            "mute/deafen in the same channel"
        );
        assert_eq!(describe_change(user, None, None), None);
    }
}
