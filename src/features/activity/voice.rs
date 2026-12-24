//! Records voice sessions.
//!
//! Joins, leaves and moves are written down as they happen. Every few seconds
//! the database is also compared with who Discord says is in voice, which moves
//! the end of every ongoing session forward. If the bot stops, each session is
//! left ending at the last time the bot saw it.
//!
//! When the bot comes back it can't know what happened in between, even for
//! someone who is in the same channel as before. So it ends the old sessions
//! where they were left and starts new ones from now. The same goes for a connection
//! that was lost for too long to resume it.
//!
//! During a deploy the old and the new bot run side by side for a moment. Both
//! may record the same thing, which is why every write here can safely be repeated.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use poise::serenity_prelude as serenity;
use sqlx::PgPool;
use tokio::sync::Mutex;

use super::db::{self, Before};
use super::is_enabled;
use crate::bot::{Data, Error};

const SYNC_EVERY: Duration = Duration::from_secs(15);
/// Discord answers a heartbeat about every 41 seconds. If nothing at all has arrived for
/// this long, the connection is down.
const MAX_SILENCE: TimeDelta = TimeDelta::seconds(90);

/// The lock is held for each write, which keeps them in order.
static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

#[derive(Default)]
struct State {
    /// The recorded servers the bot is in, and whether everything in them has been seen without a
    /// gap since their last sync.
    followed: HashMap<serenity::GuildId, bool>,
    /// The last sign of life from Discord. Serenity doesn't say when a connection is lost,
    /// it only shows afterwards.
    heard_at: Option<DateTime<Utc>>,
    /// The last sign of life before the current connection, if there was an earlier one.
    lost_at: Option<DateTime<Utc>>,
    was_connected: bool,
    ready_is_late: bool,
    synced_at: Option<DateTime<Utc>>,
    /// Measured with every answered heartbeat, so a new value is a sign of life.
    latency: Option<Duration>,
}

/// A new connection starts with Ready, followed by a GuildCreate for every server. But
/// events are handled in parallel, so these can get here in any order.
impl State {
    fn on_ready(&mut self) {
        let already_noticed = std::mem::take(&mut self.ready_is_late);
        if std::mem::replace(&mut self.was_connected, true) && !already_noticed {
            self.on_new_connection();
        }
    }

    fn on_guild_create(&mut self, guild_id: serenity::GuildId) {
        // Discord doesn't send this for a server that is being followed, unless the
        // connection is new.
        if self.is_followed(guild_id) {
            self.on_new_connection();
            self.ready_is_late = true;
        }
        self.followed.insert(guild_id, false);
    }

    /// Anything could have happened since the last connection. One that is only resumed
    /// replays what was missed, and has no Ready or GuildCreate.
    fn on_new_connection(&mut self) {
        self.lost_at = self.heard_at;
        self.followed.values_mut().for_each(|f| *f = false);
    }

    fn is_followed(&self, guild_id: serenity::GuildId) -> bool {
        self.followed.get(&guild_id) == Some(&true)
    }
}

pub async fn run(ctx: serenity::Context, data: Data) {
    let mut interval = tokio::time::interval(SYNC_EVERY);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // The first tick is immediate. The servers are only just arriving then.
    interval.tick().await;
    loop {
        interval.tick().await;
        let latency = {
            let runners = data.shard_manager.runners.lock().await;
            runners.values().find_map(|shard| shard.latency)
        };
        let now = Utc::now();
        let mut state = STATE.lock().await;
        if latency.is_some() && latency != state.latency {
            state.latency = latency;
            // It was answered at some point since the last sync.
            state.heard_at = state.heard_at.max(state.synced_at);
        }
        state.synced_at = Some(now);
        if state.heard_at.is_none_or(|heard| now - heard > MAX_SILENCE) {
            continue;
        }
        let guild_ids: Vec<_> = state.followed.keys().copied().collect();
        for guild_id in guild_ids {
            if let Err(e) = sync(&ctx, &data.pool, &mut state, guild_id).await {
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
    let mut state = STATE.lock().await;
    match event {
        serenity::FullEvent::Ready { .. } => state.on_ready(),
        serenity::FullEvent::GuildCreate { guild, .. } if is_enabled(guild.id) => {
            state.on_guild_create(guild.id);
            db::add_server(pool, guild.id, now).await?;
            sync(ctx, pool, &mut state, guild.id).await?;
            // Not counted as a sign of life, in case Ready is still to come and needs to
            // know when the last connection was lost.
            return Ok(());
        }
        // Discord is having an outage in this server, or the bot was removed from it.
        serenity::FullEvent::GuildDelete { incomplete, .. } => {
            if state.followed.remove(&incomplete.id) == Some(true) {
                db::sync_voice(pool, incomplete.id, &[], now, Before::Followed).await?;
            }
        }
        serenity::FullEvent::VoiceStateUpdate { old, new } => {
            let old_channel = old.as_ref().and_then(|o| o.channel_id);
            let is_bot = new.member.as_ref().is_some_and(|m| m.user.bot);
            // The channel stays the same on mute, deafen, stream etc.
            if let Some(guild_id) = new.guild_id
                && old_channel != new.channel_id
                && !is_bot
                // If not followed yet, the first sync will pick this up.
                && state.is_followed(guild_id)
            {
                let afk = ctx.cache.guild(guild_id).and_then(|g| afk_channel(&g));
                let channel_id = new.channel_id.filter(|c| Some(*c) != afk);
                db::change_voice_channel(pool, guild_id, new.user_id, channel_id, now).await?;
            }
        }
        _ => {}
    }
    state.heard_at = state.heard_at.max(Some(now));
    Ok(())
}

/// Make the database agree with who is in voice right now.
async fn sync(
    ctx: &serenity::Context,
    pool: &PgPool,
    state: &mut State,
    guild_id: serenity::GuildId,
) -> Result<(), Error> {
    let Some(in_voice) = ctx.cache.guild(guild_id).map(|g| people_in_voice(&g)) else {
        return Ok(());
    };
    let before = if state.is_followed(guild_id) {
        Before::Followed
    } else {
        Before::Gap(state.lost_at)
    };
    db::sync_voice(pool, guild_id, &in_voice, Utc::now(), before).await?;
    state.followed.insert(guild_id, true);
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

#[cfg(test)]
mod tests {
    use super::*;

    const A: serenity::GuildId = serenity::GuildId::new(1);
    const B: serenity::GuildId = serenity::GuildId::new(2);

    #[test]
    fn notices_a_new_connection_in_any_order() {
        let at = |seconds| DateTime::from_timestamp(seconds, 0);
        // `None` is Ready.
        for order in [
            [None, Some(A), Some(B)],
            [Some(A), None, Some(B)],
            [Some(B), Some(A), None],
        ] {
            let mut state = State::default();
            // Three connections, each heard from once more after 10 seconds.
            for (number, last_heard) in [None, at(10), at(110)].into_iter().enumerate() {
                for event in order {
                    match event {
                        None => state.on_ready(),
                        Some(guild_id) => {
                            state.on_guild_create(guild_id);
                            assert!(!state.is_followed(guild_id), "it needs a full sync");
                            assert_eq!(state.lost_at, last_heard);
                            state.followed.insert(guild_id, true);
                        }
                    }
                }
                assert!(state.is_followed(A) && state.is_followed(B));
                state.heard_at = at(number as i64 * 100 + 10);
            }
        }
    }
}
