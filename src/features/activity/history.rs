//! Fills in activity from before the bot was tracking it, and from while it was offline.
//!
//! Chat is read back from Discord, 100 messages per request, one request at a time and
//! slowly enough to leave the rate limits to the bot's normal work. Progress is stored
//! with every page, so a restart carries on where it stopped. The same pass then runs
//! every few hours, to pick up what was posted while the bot was offline and channels
//! that are new or that it has only now been given access to.
//!
//! Voice can't be read back from Discord. But servers with `!voicelog` have a post for
//! every join, leave and move, which is enough to work out who was where.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use poise::serenity_prelude as serenity;
use regex::Regex;
use serenity::MessagePagination::{After, Before};
use serenity::{ChannelId, ChannelType, GuildId, MessageId, UserId};
use sqlx::PgPool;
use tokio::time::timeout;

use super::chat::{Place, is_from_a_person, place};
use super::db::{self, PastSession, Post, Progress};
use super::voice::afk_channel;
use crate::bot::Error;
use crate::util::boxed_http_status;

/// Leaves time for the first connection, and for the old bot to stop after a deploy.
const START_AFTER: Duration = Duration::from_secs(60);
const REPEAT_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);
const PAUSE: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 1 });
/// Serenity's requests have no time limit of their own.
const TIMEOUT: Duration = Duration::from_secs(120);
const LOG_EVERY: u64 = 100;
/// The most Discord returns at once, for messages and for threads.
const PAGE: u8 = 100;

#[derive(Debug, Clone, Copy)]
enum History {
    Chat,
    VoiceLog,
}

/// Chat and voice are read side by side, because either can take hours.
pub async fn run(ctx: serenity::Context, pool: PgPool) {
    tokio::time::sleep(START_AFTER).await;
    tokio::join!(
        keep_filling(&ctx, &pool, History::Chat),
        keep_filling(&ctx, &pool, History::VoiceLog),
    );
}

async fn keep_filling(ctx: &serenity::Context, pool: &PgPool, history: History) {
    loop {
        let mut wait = REPEAT_EVERY;
        for guild_id in ctx.cache.guilds() {
            let result = match history {
                History::Chat => fill_chat(ctx, pool, guild_id).await,
                History::VoiceLog => fill_voice(ctx, pool, guild_id).await,
            };
            if let Err(e) = result {
                wait = RETRY_AFTER;
                tracing::error!("could not read the {history:?} history of server {guild_id}: {e}");
            }
        }
        tracing::info!("Finished a pass over the {history:?} history of every server");
        tokio::time::sleep(wait).await;
    }
}

/// Turn "no access" and "deleted" into `None`: that channel is skipped.
fn skip_unreadable<T>(result: Result<T, Error>) -> Result<Option<T>, Error> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if matches!(boxed_http_status(&e), Some(403 | 404)) => Ok(None),
        Err(e) => Err(e),
    }
}

async fn fill_chat(ctx: &serenity::Context, pool: &PgPool, guild_id: GuildId) -> Result<(), Error> {
    let (channels, active_threads) = {
        let Some(guild) = ctx.cache.guild(guild_id) else {
            return Ok(());
        };
        let channels: Vec<_> = guild.channels.values().cloned().collect();
        (channels, guild.threads.clone())
    };
    for channel in channels.iter().chain(&active_threads) {
        read_channel(&ctx.http, pool, channel).await?;
    }
    for channel in &channels {
        if matches!(
            channel.kind,
            ChannelType::Text | ChannelType::News | ChannelType::Forum
        ) {
            let threads = skip_unreadable(archived_threads(&ctx.http, channel.id).await)?;
            for thread in threads.iter().flatten() {
                read_channel(&ctx.http, pool, thread).await?;
            }
        }
    }
    db::set_chat_history_done(pool, guild_id, Utc::now()).await?;
    Ok(())
}

/// Read everything in a channel or thread that hasn't been read yet.
async fn read_channel(
    http: &serenity::Http,
    pool: &PgPool,
    channel: &serenity::GuildChannel,
) -> Result<(), Error> {
    let (Some(place), Some(last)) = (place(channel), channel.last_message_id) else {
        return Ok(());
    };
    let progress = db::get_progress(pool, channel.id).await?;
    if progress.is_some_and(|p| p.reached_start && p.newest_id >= last.get() as i64) {
        return Ok(());
    }
    let read = read_messages(http, pool, channel, place, last, progress).await;
    if skip_unreadable(read)?.is_none() {
        tracing::debug!("no access to the history of channel {}", channel.id);
    }
    Ok(())
}

async fn read_messages(
    http: &serenity::Http,
    pool: &PgPool,
    channel: &serenity::GuildChannel,
    place: Place,
    last: MessageId,
    progress: Option<Progress>,
) -> Result<(), Error> {
    let mut progress = match progress {
        Some(mut progress) => {
            // First what was posted since last time, oldest first.
            loop {
                let after = MessageId::new(progress.newest_id as u64);
                let page = get_page(http, channel.id, Some(After(after))).await?;
                if let Some(newest) = page.iter().map(|m| m.id).max() {
                    progress.newest_id = newest.get() as i64;
                }
                let done = page.len() < PAGE as usize;
                if done {
                    // The last message may have been deleted since.
                    progress.newest_id = progress.newest_id.max(last.get() as i64);
                }
                save(pool, channel.guild_id, place, &page, progress).await?;
                if done {
                    break progress;
                }
            }
        }
        // Start just after the last message, so that it gets included.
        None => Progress {
            oldest_id: last.get() as i64 + 1,
            newest_id: last.get() as i64,
            reached_start: false,
        },
    };
    // Then back towards the first message.
    while !progress.reached_start {
        let before = MessageId::new(progress.oldest_id as u64);
        let page = get_page(http, channel.id, Some(Before(before))).await?;
        if let Some(oldest) = page.iter().map(|m| m.id).min() {
            progress.oldest_id = oldest.get() as i64;
        }
        progress.reached_start = page.len() < PAGE as usize;
        save(pool, channel.guild_id, place, &page, progress).await?;
    }
    Ok(())
}

async fn get_page(
    http: &serenity::Http,
    channel_id: ChannelId,
    from: Option<serenity::MessagePagination>,
) -> Result<Vec<serenity::Message>, Error> {
    static REQUESTS: AtomicU64 = AtomicU64::new(0);
    let page = timeout(TIMEOUT, http.get_messages(channel_id, from, Some(PAGE))).await??;
    let requests = REQUESTS.fetch_add(1, Ordering::Relaxed) + 1;
    if requests.is_multiple_of(LOG_EVERY)
        && let Some(message) = page.first()
    {
        tracing::info!(
            "Reading history: {requests} requests so far, now at {} in channel {channel_id}",
            message.id.created_at()
        );
    }
    tokio::time::sleep(PAUSE).await;
    Ok(page)
}

async fn save(
    pool: &PgPool,
    guild_id: GuildId,
    place: Place,
    page: &[serenity::Message],
    progress: Progress,
) -> sqlx::Result<()> {
    let posts: Vec<Post> = page
        .iter()
        .filter(|m| is_from_a_person(m))
        .map(Post::from)
        .collect();
    db::add_history(pool, guild_id, place, &posts, progress).await
}

/// A channel's archived public threads, or a forum's archived posts.
async fn archived_threads(
    http: &serenity::Http,
    channel_id: ChannelId,
) -> Result<Vec<serenity::GuildChannel>, Error> {
    let mut threads: Vec<serenity::GuildChannel> = Vec::new();
    loop {
        let mut params = vec![("limit", PAGE.to_string())];
        // Discord wants a time here, but serenity's own method only takes a number.
        let oldest = threads.last().and_then(|t| t.thread_metadata.as_ref());
        if let Some(archived_at) = oldest.and_then(|t| t.archive_timestamp) {
            let time = archived_at.format("%Y-%m-%dT%H:%M:%S%.6fZ");
            params.push(("before", time.to_string()));
        }
        let route = serenity::Route::ChannelArchivedPublicThreads { channel_id };
        let request = serenity::Request::new(route, serenity::LightMethod::Get);
        let request = http.fire(request.params(Some(params)));
        let page: serenity::ThreadsData = timeout(TIMEOUT, request).await??;
        tokio::time::sleep(PAUSE).await;
        let done = !page.has_more || page.threads.is_empty();
        threads.extend(page.threads);
        if done {
            return Ok(threads);
        }
    }
}

/// Rebuild a server's voice sessions from its voice log, unless that's already done.
async fn fill_voice(
    ctx: &serenity::Context,
    pool: &PgPool,
    guild_id: GuildId,
) -> Result<(), Error> {
    let Some(server) = db::get_server(pool, guild_id).await? else {
        return Ok(());
    };
    if server.voice_history_done_at.is_some() {
        return Ok(());
    }
    let Some(log_channel) = db::get_voice_log_channel(pool, guild_id).await? else {
        return Ok(());
    };
    let bot_id = ctx.cache.current_user().id;
    let afk = ctx.cache.guild(guild_id).and_then(|g| afk_channel(&g));
    let events = voice_log(&ctx.http, log_channel, bot_id).await;
    let Some(events) = skip_unreadable(events)? else {
        return Ok(());
    };
    let mut sessions = rebuild_sessions(&events, afk);
    let people: HashSet<UserId> = sessions.iter().map(|s| s.user_id).collect();
    for user_id in people {
        if is_bot(ctx, user_id).await? {
            sessions.retain(|s| s.user_id != user_id);
        }
    }
    tracing::info!(
        "Rebuilt {} voice sessions from {} voice log posts in server {guild_id}, tracked since {}",
        sessions.len(),
        events.len(),
        server.tracking_since
    );
    let oldest_post = events.first().map(|e| e.at);
    db::add_voice_history(pool, guild_id, &sessions, oldest_post, Utc::now()).await?;
    Ok(())
}

async fn is_bot(ctx: &serenity::Context, user_id: UserId) -> Result<bool, Error> {
    let user = user_id.to_user(ctx).await.map_err(Error::from);
    Ok(skip_unreadable(user)?.is_some_and(|u| u.bot))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VoiceLogEvent {
    at: DateTime<Utc>,
    user_id: UserId,
    from: Option<ChannelId>,
    to: Option<ChannelId>,
}

/// Every join, leave and move in a voice log channel, oldest first.
async fn voice_log(
    http: &serenity::Http,
    log_channel: ChannelId,
    bot_id: UserId,
) -> Result<Vec<VoiceLogEvent>, Error> {
    let mut events = Vec::new();
    let mut from = None;
    loop {
        let page = get_page(http, log_channel, from).await?;
        let posts = page.iter().filter(|m| m.author.id == bot_id);
        events.extend(posts.filter_map(parse_voice_log_post));
        match page.iter().map(|m| m.id).min() {
            Some(oldest) if page.len() == PAGE as usize => from = Some(Before(oldest)),
            _ => break,
        }
    }
    events.sort_by_key(|e| e.at);
    Ok(events)
}

/// Reads the descriptions written by `voice_logging::describe_change`.
fn parse_voice_log_post(message: &serenity::Message) -> Option<VoiceLogEvent> {
    static DESCRIPTION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^<@!?(?<user>\d+)> (?:joined <#(?<joined>\d+)>|left <#(?<left>\d+)>|moved from <#(?<from>\d+)> to <#(?<to>\d+)>)$",
        )
        .unwrap()
    });
    let captures = DESCRIPTION.captures(message.embeds.first()?.description.as_deref()?)?;
    let id = |name| captures.name(name)?.as_str().parse::<u64>().ok();
    let channel = |a, b| id(a).or_else(|| id(b)).map(ChannelId::new);
    Some(VoiceLogEvent {
        // The time in the embed was wrong when the bot ran outside UTC. This is right.
        at: *message.id.created_at(),
        user_id: UserId::new(id("user")?),
        from: channel("left", "from"),
        to: channel("joined", "to"),
    })
}

/// Pair joins with leaves. Where the log has a hole because the bot was offline, the
/// posts around it don't fit together, and the stays they belong to are left out
/// rather than guessed.
fn rebuild_sessions(events: &[VoiceLogEvent], afk: Option<ChannelId>) -> Vec<PastSession> {
    let mut sessions = Vec::new();
    let mut in_voice: HashMap<UserId, (ChannelId, DateTime<Utc>)> = HashMap::new();
    for event in events {
        if let Some((channel_id, started_at)) = in_voice.remove(&event.user_id)
            && event.from == Some(channel_id)
            && afk != Some(channel_id)
        {
            sessions.push(PastSession {
                user_id: event.user_id,
                channel_id,
                started_at,
                ended_at: event.at,
            });
        }
        if let Some(channel_id) = event.to {
            in_voice.insert(event.user_id, (channel_id, event.at));
        }
    }
    sessions
}

#[cfg(test)]
mod tests;
