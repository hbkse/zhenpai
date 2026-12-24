//! Records new messages as they are posted.

use poise::serenity_prelude as serenity;
use sqlx::PgPool;

use super::{db, is_enabled};
use crate::bot::Error;

/// Where a message counts: its channel, and the thread if it's in one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub channel_id: serenity::ChannelId,
    pub thread_id: Option<serenity::ChannelId>,
}

pub async fn on_event(
    ctx: &serenity::Context,
    event: &serenity::FullEvent,
    pool: &PgPool,
) -> Result<(), Error> {
    let serenity::FullEvent::Message { new_message } = event else {
        return Ok(());
    };
    let Some(guild_id) = new_message.guild_id else {
        return Ok(());
    };
    if !is_enabled(guild_id) || !is_from_a_person(new_message) {
        return Ok(());
    }
    if let Some(place) = find_place(ctx, guild_id, new_message.channel_id).await? {
        db::add_messages(pool, guild_id, place, &[db::Post::from(new_message)]).await?;
    }
    Ok(())
}

/// Something a person wrote, as opposed to a bot's message or a notice such as
/// "X joined the server".
pub fn is_from_a_person(message: &serenity::Message) -> bool {
    !message.author.bot
        && message.webhook_id.is_none()
        && matches!(
            message.kind,
            serenity::MessageType::Regular | serenity::MessageType::InlineReply
        )
}

async fn find_place(
    ctx: &serenity::Context,
    guild_id: serenity::GuildId,
    id: serenity::ChannelId,
) -> Result<Option<Place>, Error> {
    let cached = ctx.cache.guild(guild_id).and_then(|guild| {
        let thread = || guild.threads.iter().find(|t| t.id == id);
        guild.channels.get(&id).or_else(thread).map(place)
    });
    match cached {
        Some(place) => Ok(place),
        // For example an old thread that was archived until just now.
        None => Ok(id.to_channel(ctx).await?.guild().as_ref().and_then(place)),
    }
}

/// `None` for private threads, which aren't recorded.
pub fn place(channel: &serenity::GuildChannel) -> Option<Place> {
    match channel.kind {
        serenity::ChannelType::PrivateThread => None,
        serenity::ChannelType::PublicThread | serenity::ChannelType::NewsThread => Some(Place {
            channel_id: channel.parent_id?,
            thread_id: Some(channel.id),
        }),
        _ => Some(Place {
            channel_id: channel.id,
            thread_id: None,
        }),
    }
}
