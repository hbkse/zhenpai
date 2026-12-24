//! Records voice sessions.
//!
//! Joins, leaves and moves are written down as they happen. Every few seconds
//! the database is also compared with who Discord says is in voice, which moves
//! the end of every ongoing session forward. If the bot stops, each session is
//! left ending at the last time the bot saw it.
//!
//! When the bot comes back it can't know what happened in between, even for
//! someone who is in the same channel as before. So it ends the old sessions
//! where they were left and starts new ones from now.
//!
//! During a deploy the old and the new bot run side by side for a moment. Both
//! may record the same thing, which is why every write here can safely be repeated.

use std::collections::HashSet;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::Utc;
use poise::serenity_prelude as serenity;
use sqlx::PgPool;
use tokio::sync::Mutex;

use super::db;
use crate::bot::Error;

const SYNC_EVERY: Duration = Duration::from_secs(15);

/// Servers whose voice activity has been followed without a gap since their last
/// full sync. The lock is held for each write, which keeps them in order.
static FOLLOWED: LazyLock<Mutex<HashSet<serenity::GuildId>>> = LazyLock::new(Mutex::default);

/// Whether the connection to Discord is up. While it's down, the cache is out of
/// date and must not move sessions forward.
static CONNECTED: AtomicBool = AtomicBool::new(false);

/// Keeps `CONNECTED` right. Poise doesn't pass this event on, so it needs its own handler.
pub struct ConnectionWatcher;

#[serenity::async_trait]
impl serenity::EventHandler for ConnectionWatcher {
    async fn shard_stage_update(
        &self,
        _ctx: serenity::Context,
        event: serenity::ShardStageUpdateEvent,
    ) {
        let connected = event.new == serenity::ConnectionStage::Connected;
        CONNECTED.store(connected, Ordering::SeqCst);
    }
}

pub async fn run(ctx: serenity::Context, pool: PgPool) {
    let mut interval = tokio::time::interval(SYNC_EVERY);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        let mut followed = FOLLOWED.lock().await;
        if !CONNECTED.load(Ordering::SeqCst) {
            continue;
        }
        for guild_id in ctx.cache.guilds() {
            if let Err(e) = sync(&ctx, &pool, &mut followed, guild_id).await {
                tracing::error!("could not update voice sessions: {e}");
                break;
            }
        }
    }
}

pub async fn on_event(
    ctx: &serenity::Context,
    event: &serenity::FullEvent,
    pool: &PgPool,
) -> Result<(), Error> {
    let now = Utc::now();
    match event {
        // A new connection. Anything could have happened since the last one. A
        // connection that is only resumed replays what was missed and doesn't get here.
        serenity::FullEvent::Ready { .. } => FOLLOWED.lock().await.clear(),
        serenity::FullEvent::GuildCreate { guild, .. } => {
            let mut followed = FOLLOWED.lock().await;
            followed.remove(&guild.id);
            db::add_server(pool, guild.id, now).await?;
            sync(ctx, pool, &mut followed, guild.id).await?;
        }
        // Discord is having an outage in this server, or the bot was removed from it.
        serenity::FullEvent::GuildDelete { incomplete, .. } => {
            let mut followed = FOLLOWED.lock().await;
            if followed.remove(&incomplete.id) {
                db::sync_voice(pool, incomplete.id, &[], now, false).await?;
            }
        }
        serenity::FullEvent::VoiceStateUpdate { old, new } => {
            let Some(guild_id) = new.guild_id else {
                return Ok(());
            };
            // Mute, deafen, stream etc.
            if old.as_ref().is_some_and(|o| o.channel_id == new.channel_id)
                || new.member.as_ref().is_some_and(|m| m.user.bot)
            {
                return Ok(());
            }
            let afk = ctx.cache.guild(guild_id).and_then(|g| afk_channel(&g));
            let channel_id = new.channel_id.filter(|c| Some(*c) != afk);
            let followed = FOLLOWED.lock().await;
            // If not followed yet, the first sync will pick this up.
            if followed.contains(&guild_id) {
                db::change_voice_channel(pool, guild_id, new.user_id, channel_id, now).await?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Make the database agree with who is in voice right now.
async fn sync(
    ctx: &serenity::Context,
    pool: &PgPool,
    followed: &mut HashSet<serenity::GuildId>,
    guild_id: serenity::GuildId,
) -> Result<(), Error> {
    let Some(in_voice) = ctx.cache.guild(guild_id).map(|g| people_in_voice(&g)) else {
        return Ok(());
    };
    let after_gap = !followed.contains(&guild_id);
    db::sync_voice(pool, guild_id, &in_voice, Utc::now(), after_gap).await?;
    followed.insert(guild_id);
    Ok(())
}

fn people_in_voice(guild: &serenity::Guild) -> Vec<(serenity::UserId, serenity::ChannelId)> {
    let afk = afk_channel(guild);
    guild
        .voice_states
        .iter()
        .filter(|(user_id, _)| !guild.members.get(user_id).is_some_and(|m| m.user.bot))
        .filter_map(|(user_id, state)| Some((*user_id, state.channel_id?)))
        .filter(|(_, channel_id)| Some(*channel_id) != afk)
        .collect()
}

pub fn afk_channel(guild: &serenity::Guild) -> Option<serenity::ChannelId> {
    guild.afk_metadata.as_ref().map(|afk| afk.afk_channel_id)
}
